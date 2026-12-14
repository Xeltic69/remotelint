//! Core analysis: find server handlers in one Luau file and apply the rules.
//!
//! The analysis is syntactic but position-aware inside a handler: a check
//! protects a use only when it dominates it (it comes before the use, in a
//! block that still holds there, and rejects in the right direction), and
//! same-file helper functions are judged by what their bodies check. Every
//! finding carries a confidence (see docs/confidence.md).

use crate::config::{Config, RuleSetting, SinkKind, last_segment};
use crate::rules::{Confidence, Level, find_rule};
use full_moon::LuaVersion;
use full_moon::ast::{
    Assignment, Block, Call, Expression, Field, FunctionArgs, FunctionBody, FunctionCall,
    FunctionDeclaration, GenericFor, If, Index, LastStmt, LocalAssignment, LocalFunction,
    NumericFor, Parameter, Prefix, Stmt, Suffix, UnOp, Var,
};
use full_moon::node::Node;
use full_moon::tokenizer::{TokenReference, TokenType};
use full_moon::visitors::{Visit, Visitor};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

mod follow;
use crate::modules::ModCtx;
pub(crate) use follow::ModuleInfo;
use follow::{EffectKind, Env, Found};

/// Facts a guard leaf establishes (name, signature) and the positions it covers.
type LeafSigs = (BTreeSet<(String, Sig)>, Vec<Pos>);

/// One reported problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule_id: String,
    pub rule_name: String,
    pub level: Level,
    /// How sure the linter is that this is a real, exploitable problem.
    pub confidence: Confidence,
    pub message: String,
    pub path: String,
    pub line: usize,
    pub column: usize,
    /// Client argument the finding is about, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub param: Option<String>,
    /// Remote expression, e.g. `Remotes.Buy`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Instance path of the script (`ServerScriptService.Shop.Handler`) when
    /// `path` is a place or model file; `line`/`column` are in its Source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Script facts for SARIF output when `path` is a place or model file
    /// (not part of the JSON format).
    #[serde(skip)]
    pub script: Option<ScriptRef>,
}

/// A script inside a place or model file, for SARIF output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRef {
    /// The script's own instance name (control characters escaped).
    pub name: String,
    /// Stable identity of the finding inside the place file (see
    /// `scan::fingerprint`), emitted as SARIF `primaryLocationLineHash`.
    pub fingerprint: String,
}

/// Result of linting one file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FileReport {
    pub findings: Vec<Finding>,
    /// Number of server handlers that were analysed.
    pub handlers: usize,
    /// Handlers found but not analysable (e.g. wrapped in a call).
    pub unresolved_handlers: usize,
    /// The file mentions remotes (`RemoteEvent`, `FireClient`, ...): used to
    /// hint at a missing `listeners` entry when no handler was found.
    #[serde(skip)]
    pub mentions_remotes: bool,
}

/// Parse error for one file.
#[derive(Debug, Clone, Serialize)]
pub struct ParseFailure {
    pub path: String,
    /// Instance path of the script when `path` is a place or model file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub message: String,
}

type Pos = (usize, usize);

fn pos_of(node: &impl Node) -> Pos {
    node.start_position()
        .map(|p| (p.line(), p.character()))
        .unwrap_or((0, 0))
}

fn ident(t: &TokenReference) -> Option<&str> {
    match t.token_type() {
        TokenType::Identifier { identifier } => Some(identifier.as_str()),
        _ => None,
    }
}

/// Source text of a node without comments/whitespace.
fn compact(node: &impl Node) -> String {
    let mut s = String::new();
    for t in node.tokens() {
        s.push_str(&t.token().to_string());
    }
    s
}

/// Strip parentheses and `::` type assertions.
fn strip(mut e: &Expression) -> &Expression {
    loop {
        match e {
            Expression::Parentheses { expression, .. } => e = expression,
            Expression::TypeAssertion { expression, .. } => e = expression,
            _ => return e,
        }
    }
}

/// `Some(name)` if the expression is a bare identifier.
fn as_name(e: &Expression) -> Option<&str> {
    match strip(e) {
        Expression::Var(Var::Name(t)) => ident(t),
        _ => None,
    }
}

/// Identifiers referenced by a node, skipping field names after `.`/`:`.
fn referenced_names(node: &impl Node) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut prev_is_access = false;
    for t in node.tokens() {
        let text = t.token().to_string();
        if let Some(name) = ident(t)
            && !prev_is_access
        {
            out.insert(name.to_string());
        }
        prev_is_access = text == "." || text == ":";
    }
    out
}

/// True if `e` nests more than `limit` operators (binary or unary) on some
/// path. Stops at the limit, so the cost is bounded by the subtree size.
fn operator_depth_exceeds(e: &Expression, limit: usize) -> bool {
    match e {
        Expression::BinaryOperator { lhs, rhs, .. } => {
            limit == 0
                || operator_depth_exceeds(lhs, limit - 1)
                || operator_depth_exceeds(rhs, limit - 1)
        }
        Expression::UnaryOperator { expression, .. } => {
            limit == 0 || operator_depth_exceeds(expression, limit - 1)
        }
        Expression::Parentheses { expression, .. }
        | Expression::TypeAssertion { expression, .. } => operator_depth_exceeds(expression, limit),
        _ => false,
    }
}

/// Operands of a comparison nested deeper than this are not inspected for
/// checks. Walking their tokens at every level of a long chain such as
/// `a == a == a ...` is super-linear; real checks have small operands.
const COMPARISON_OPERAND_DEPTH: usize = 32;

enum Literal {
    Str(String),
    Other,
    Nil,
}

fn literal(e: &Expression) -> Option<Literal> {
    match strip(e) {
        Expression::String(t) => match t.token_type() {
            TokenType::StringLiteral { literal, .. } => Some(Literal::Str(literal.to_string())),
            _ => Some(Literal::Other),
        },
        Expression::Number(_) => Some(Literal::Other),
        Expression::Symbol(t) => {
            if t.token().to_string() == "nil" {
                Some(Literal::Nil)
            } else {
                Some(Literal::Other)
            }
        }
        _ => None,
    }
}

/// One call inside a call chain such as `a.b:c(x)(y)`.
struct CallInfo<'a> {
    callee: String,
    method: Option<String>,
    /// True when the receiver/callee chain mentions a name (computed lazily).
    receiver_names: HashSet<String>,
    /// Name of the chain's root if it is a plain identifier.
    root: Option<String>,
    /// True when this call is the first suffix after the root identifier.
    receiver_is_root: bool,
    args: &'a FunctionArgs,
    pos: Pos,
}

fn call_chain(fc: &FunctionCall) -> Vec<CallInfo<'_>> {
    let mut out = Vec::new();
    let (mut path, root, mut names) = match fc.prefix() {
        Prefix::Name(t) => {
            let n = ident(t).unwrap_or_default().to_string();
            let mut set = HashSet::new();
            set.insert(n.clone());
            (n.clone(), Some(n), set)
        }
        Prefix::Expression(e) => (compact(e.as_ref()), None, referenced_names(e.as_ref())),
        _ => (String::new(), None, HashSet::new()),
    };
    for (i, s) in fc.suffixes().enumerate() {
        match s {
            Suffix::Index(Index::Dot { name, .. }) => {
                path.push('.');
                path.push_str(&name.token().to_string());
            }
            Suffix::Index(Index::Brackets { expression, .. }) => {
                path.push('[');
                path.push_str(&compact(expression.as_ref()));
                path.push(']');
                names.extend(referenced_names(expression.as_ref()));
            }
            Suffix::Call(Call::AnonymousCall(args)) => {
                out.push(CallInfo {
                    callee: path.clone(),
                    method: None,
                    receiver_names: names.clone(),
                    root: root.clone(),
                    receiver_is_root: false,
                    args,
                    pos: pos_of(s),
                });
                names.extend(referenced_names(args.as_ref()));
                path.push_str("()");
            }
            Suffix::Call(Call::MethodCall(mc)) => {
                let m = mc.name().token().to_string();
                out.push(CallInfo {
                    callee: format!("{path}:{m}"),
                    method: Some(m.clone()),
                    receiver_names: names.clone(),
                    root: root.clone(),
                    receiver_is_root: i == 0 && root.is_some(),
                    args: mc.args(),
                    pos: pos_of(s),
                });
                names.extend(referenced_names(mc.args()));
                path.push(':');
                path.push_str(&m);
                path.push_str("()");
            }
            _ => {}
        }
    }
    out
}

fn arg_exprs(args: &FunctionArgs) -> Vec<&Expression> {
    match args {
        FunctionArgs::Parentheses { arguments, .. } => arguments.iter().collect(),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Handler discovery
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandlerKind {
    Event,
    Invoke,
    /// Knit service client method: `function Service.Client:Method(player, ...)`.
    KnitMethod,
    /// Knit RemoteSignal listened to on the server: `self.Client.Signal:Connect(fn)`.
    KnitSignal,
    /// A server-side listener of a networking library (see docs/libraries.md),
    /// labelled with the library and API, e.g. "BridgeNet2 Connect".
    Library(&'static str),
}

impl HandlerKind {
    fn label(self) -> &'static str {
        match self {
            HandlerKind::Event => "OnServerEvent",
            HandlerKind::Invoke => "OnServerInvoke",
            HandlerKind::KnitMethod => "Knit client method",
            HandlerKind::KnitSignal => "Knit client signal",
            HandlerKind::Library(label) => label,
        }
    }
}

enum HandlerTarget {
    Body(Box<FunctionBody>),
    Named(String),
    /// A handler passed through a wrapper call such as
    /// `RateLimit.wrap(function(player, x) ... end)` or `guard(onBuy, schema)`.
    Wrapped {
        candidates: Vec<HandlerTarget>,
        /// The wrapper receives another argument that looks like a schema
        /// (table constructor, call such as `t.tuple(...)`, or a name that
        /// contains "schema" or "validat"). Plain names like `cooldown` do not count.
        has_schema: bool,
    },
    Unresolvable,
}

/// Does a wrapper argument look like a validation schema? Bare names and
/// member accesses only count when they say so (`schema`, `validator`).
fn schema_like(e: &Expression, calls_count: bool) -> bool {
    match strip(e) {
        Expression::TableConstructor(_) => true,
        Expression::FunctionCall(_) => calls_count,
        Expression::Var(v) => {
            let l = compact(v).to_ascii_lowercase();
            l.contains("schema") || l.contains("validat")
        }
        _ => false,
    }
}

struct HandlerSite {
    remote: String,
    kind: HandlerKind,
    pos: Pos,
    target: HandlerTarget,
    /// Leading parameters before the sending Player (`self` of a Knit client
    /// method written with `.`).
    skip_params: usize,
    /// The library passes `(data, player)` instead of `(player, ...)` (ByteNet).
    data_first: bool,
    /// The library deserializes the arguments against a declared schema, so
    /// their types are enforced (Blink, Zap, ByteNet, Packet, Red validators).
    typed: bool,
    /// The same call also registers a client-side listener (`Net:Connect`,
    /// ByteNet `listen`, generated Blink/Zap `On`): only a handler in a file
    /// without client evidence counts.
    server_context_only: bool,
    /// Parameter (counted after `skip_params`) whose name must look like a
    /// Player (`player`, `plr`, ...) for the site to count; used where the call
    /// shape alone is too generic (`x.listen(fn)`, `Net.Event.On(fn)`).
    player_hint: Option<usize>,
    /// The library object has a built-in rate limit (BridgeNet2 `:RateLimit`).
    rate_limited: bool,
}

impl HandlerSite {
    fn new(remote: String, kind: HandlerKind, pos: Pos, target: HandlerTarget) -> Self {
        HandlerSite {
            remote,
            kind,
            pos,
            target,
            skip_params: 0,
            data_first: false,
            typed: false,
            server_context_only: false,
            player_hint: None,
            rate_limited: false,
        }
    }
}

/// `Service.Client` prefix of a Knit client member path (`a.Client.b` → true).
/// The service is a name or a field path (`self`, `ShopService`,
/// `self.MatchService`); instance paths rooted at `workspace`, `game` or
/// `script`, or going through `.Parent`, are not Knit services.
fn knit_client_member(path: &str) -> Option<(&str, &str)> {
    let (head, member) = path.rsplit_once(['.', ':'])?;
    let service = head.strip_suffix(".Client")?;
    let mut segments = service.split('.');
    let root = segments.next().unwrap_or("");
    let ok =
        service.split('.').all(|seg| {
            !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }) && !matches!(
            root,
            "workspace" | "Workspace" | "game" | "script" | "plugin" | "shared" | "_G"
        ) && !segments.any(|seg| seg == "Parent")
            && !member.is_empty()
            && member
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
    ok.then_some((head, member))
}

// ---------------------------------------------------------------------------
// Networking libraries (docs/libraries.md)
// ---------------------------------------------------------------------------

/// What a local name or field path holds, as far as networking libraries are
/// concerned. Only same-file bindings are seen.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Binding {
    /// `require(path)`; the lower-cased path text.
    Require(String),
    /// BridgeNet2 `ServerBridge(name)` (`server`) or `ReferenceBridge(name)`.
    Bridge { server: bool },
    /// Warp 1.1 server object `Warp.Server()`.
    WarpServer,
    /// Warp 1.0 remote `Warp.Server("Remote")`.
    WarpRemote,
    /// Comm `ServerComm.new(parent, namespace)`.
    ServerComm,
    /// Comm `serverComm:CreateSignal(name)`.
    CommSignal,
    /// Packet (Suphi) object `Packet(name, ...)`, the Packet module, or a
    /// module, or a table whose fields are all Packet objects.
    Packet,
    /// Red 2.0 event `Red.Event(name, Validate)`.
    RedEvent,
    /// Red 2.0 server event object: `:Server()` of a Red event, a required
    /// event module or a field of one (`require(...):Server()`).
    RedServer,
}

/// Last segment of a lower-cased `require` path:
/// `replicatedstorage:waitforchild("packets")` → `packets`.
fn require_tail(path: &str) -> &str {
    path.trim_end_matches([')', '"', '\'', '`', ' '])
        .rsplit(['.', ':', '/', '(', '"', '\'', '`'])
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

#[derive(Default)]
struct Bindings {
    map: HashMap<String, Binding>,
    /// Bridges whose last rate-limit call is `:RateLimit(...)` (not
    /// `:DisableRateLimit()`).
    rate_limited: HashSet<String>,
}

/// A segment of a lower-cased `require` path that names a server-side module
/// (`server`, `servernet`, `net_server`), as opposed to a server service
/// (`serverscriptservice`, `serverstorage`) or a word that merely contains
/// `server` (`observers`).
fn server_segment(seg: &str) -> bool {
    seg.contains("server")
        && !seg.contains("observer")
        && !matches!(seg, "serverscriptservice" | "serverstorage")
}

impl Bindings {
    fn get(&self, path: &str) -> Option<&Binding> {
        self.map.get(path)
    }

    fn require_tail(&self, name: &str) -> Option<&str> {
        match self.map.get(name) {
            Some(Binding::Require(p)) => Some(require_tail(p)),
            _ => None,
        }
    }

    /// The Packet module itself, a module of Packet objects
    /// (`require(...Packets)`), or a Packet object.
    fn is_packet(&self, name: &str) -> bool {
        self.map.get(name) == Some(&Binding::Packet)
            || self
                .require_tail(name)
                .is_some_and(|t| t.contains("packet"))
    }

    /// Required module, Red event, or a field of a required module: what
    /// `:Server()` turns into a Red server event object.
    fn red_event(&self, path: &str) -> bool {
        let root = path.split(['.', '[']).next().unwrap_or(path);
        matches!(
            self.get(path),
            Some(Binding::RedEvent | Binding::Require(_))
        ) || (root != path && matches!(self.get(root), Some(Binding::Require(_))))
    }

    fn binding_of(&self, e: &Expression) -> Option<Binding> {
        match strip(e) {
            Expression::Var(v) => self.map.get(&compact(v)).cloned(),
            Expression::FunctionCall(fc) => match call_chain(fc).as_slice() {
                [call] => self.call_binding(&call.callee, &arg_exprs(call.args)),
                // Red: `require(event):Server()`, `Red.Event(...):Server()`.
                [first, second] if second.callee == format!("{}():Server", first.callee) => {
                    matches!(
                        self.call_binding(&first.callee, &arg_exprs(first.args)),
                        Some(Binding::Require(_) | Binding::RedEvent)
                    )
                    .then_some(Binding::RedServer)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// What the result of the call `callee(args)` holds (`callee` is a path
    /// such as `BridgeNet2.ServerBridge` or `comm:CreateSignal`).
    fn call_binding(&self, callee: &str, args: &[&Expression]) -> Option<Binding> {
        if callee == "require" {
            return args
                .first()
                .map(|a| Binding::Require(compact(*a).to_ascii_lowercase()));
        }
        if let Some((recv, m)) = callee.rsplit_once(':') {
            return match m {
                "CreateSignal" if self.get(recv) == Some(&Binding::ServerComm) => {
                    Some(Binding::CommSignal)
                }
                "Server" if self.red_event(recv) => Some(Binding::RedServer),
                _ => None,
            };
        }
        let root = callee.split(['.', '[']).next().unwrap_or(callee);
        let last = callee.rsplit('.').next().unwrap_or(callee);
        if callee != last && last == "ServerBridge" {
            Some(Binding::Bridge { server: true })
        } else if callee != last && last == "ReferenceBridge" {
            Some(Binding::Bridge { server: false })
        } else if callee.ends_with("ServerComm.new") {
            Some(Binding::ServerComm)
        } else if callee != last && last == "Server" && root.to_ascii_lowercase().contains("warp") {
            Some(if args.is_empty() {
                Binding::WarpServer
            } else {
                Binding::WarpRemote
            })
        } else if callee == format!("{root}.Event")
            && (root == "Red" || self.require_tail(root) == Some("red"))
        {
            Some(Binding::RedEvent)
        } else if callee == root && self.require_tail(root).is_some_and(|t| t == "packet") {
            Some(Binding::Packet)
        } else {
            None
        }
    }

    /// Bind (or unbind) the result of a chained call such as
    /// `Warp.Server("X")` while its chain is visited, so that
    /// `Warp.Server("X"):Connect(fn)` is seen like a local bound to it. The
    /// key ends in `()` and never collides with a local or field name.
    fn set_chained(&mut self, key: String, b: Option<Binding>) {
        match b {
            Some(b) => {
                self.map.insert(key, b);
            }
            None => {
                self.map.remove(&key);
            }
        }
    }

    fn bind(&mut self, name: String, e: &Expression) {
        if let Some(b) = self.binding_of(e) {
            self.map.insert(name, b);
            return;
        }
        // `local Packets = { Buy = Packet("Buy", ...) }`, `{ Buy = BridgeNet2.ServerBridge("Buy") }`.
        if let Expression::TableConstructor(tc) = strip(e) {
            // The table itself counts as Packet only when every field is a
            // Packet object; a plain remote next to one keeps RL001.
            let mut all_packet = true;
            let mut any = false;
            for f in tc.fields() {
                match f {
                    Field::NameKey { key, value, .. } => {
                        let b = ident(key).zip(self.binding_of(value));
                        all_packet &= b.as_ref().is_some_and(|(_, b)| *b == Binding::Packet);
                        if let Some((k, b)) = b {
                            self.map.insert(format!("{name}.{k}"), b);
                        }
                    }
                    _ => all_packet = false,
                }
                any = true;
            }
            if any && all_packet {
                self.map.insert(name, Binding::Packet);
            }
        }
    }
}

impl Visitor for Bindings {
    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        let exprs: Vec<&Expression> = la.expressions().iter().collect();
        for (i, name) in la.names().iter().enumerate() {
            if let (Some(n), Some(e)) = (ident(name), exprs.get(i)) {
                self.bind(n.to_string(), e);
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        let exprs: Vec<&Expression> = a.expressions().iter().collect();
        for (i, var) in a.variables().iter().enumerate() {
            if let Some(e) = exprs.get(i) {
                self.bind(compact(var), e);
            }
        }
    }

    fn visit_function_call(&mut self, fc: &FunctionCall) {
        for call in call_chain(fc) {
            // BridgeNet2 `RateLimit` / `DisableRateLimit` set `RateLimitActive`
            // (ServerBridge.luau v1.0.0); the last call in the file wins.
            if let Some((recv, m)) = call.callee.rsplit_once(':')
                && matches!(self.get(recv), Some(Binding::Bridge { .. }))
            {
                match m {
                    "RateLimit" => {
                        self.rate_limited.insert(recv.to_string());
                    }
                    "DisableRateLimit" => {
                        self.rate_limited.remove(recv);
                    }
                    _ => {}
                }
            }
        }
    }
}

/// `player`, `plr`, `Player`, `sender`: a parameter name that says it is the
/// sending Player.
fn player_like(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.contains("player") || l.starts_with("plr") || l == "sender"
}

fn string_literal(e: &Expression) -> Option<String> {
    match literal(e) {
        Some(Literal::Str(s)) => Some(s),
        _ => None,
    }
}

/// A function that registers its callback argument on a remote
/// (`local function listen(remote, fn) remote.OnServerEvent:Connect(fn) end`).
struct RegisterWrapper {
    remote_param: usize,
    callback_param: usize,
    invoke: bool,
    /// Parameter names, to drop the wrapper's own (unresolvable) registration.
    remote_name: String,
    callback_name: String,
}

/// Finds [`RegisterWrapper`]s by function name.
#[derive(Default)]
struct WrapperScan {
    found: HashMap<String, RegisterWrapper>,
}

struct RegisterCalls<'a> {
    params: &'a [String],
    hit: Option<(usize, usize, bool)>,
}

impl Visitor for RegisterCalls<'_> {
    fn visit_function_call(&mut self, fc: &FunctionCall) {
        let mut path = match fc.prefix() {
            Prefix::Name(t) => ident(t).unwrap_or_default().to_string(),
            _ => return,
        };
        for s in fc.suffixes() {
            match s {
                Suffix::Index(i) => path.push_str(&compact(i)),
                Suffix::Call(Call::MethodCall(mc)) => {
                    let m = mc.name().token().to_string();
                    if matches!(m.as_str(), "Connect" | "connect" | "Once")
                        && let Some(remote) = path.strip_suffix(".OnServerEvent")
                        && let Some(r) = self.params.iter().position(|p| p == remote)
                        && let Some(cb) = arg_exprs(mc.args()).first().and_then(|a| as_name(a))
                        && let Some(c) = self.params.iter().position(|p| p == cb)
                    {
                        self.hit = Some((r, c, false));
                    }
                    path.push(':');
                    path.push_str(&m);
                    path.push_str("()");
                }
                _ => {}
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        for (var, rhs) in a.variables().iter().zip(a.expressions().iter()) {
            let target = compact(var);
            if let Some(remote) = target.strip_suffix(".OnServerInvoke")
                && let Some(r) = self.params.iter().position(|p| p == remote)
                && let Some(cb) = as_name(rhs)
                && let Some(c) = self.params.iter().position(|p| p == cb)
            {
                self.hit = Some((r, c, true));
            }
        }
    }
}

impl WrapperScan {
    fn check(&mut self, name: String, body: &FunctionBody) {
        let params: Vec<String> = body
            .parameters()
            .iter()
            .filter_map(|p| match p {
                Parameter::Name(t) => ident(t).map(str::to_string),
                _ => None,
            })
            .collect();
        if params.len() < 2 {
            return;
        }
        let mut rc = RegisterCalls {
            params: &params,
            hit: None,
        };
        body.block().visit(&mut rc);
        if let Some((r, c, invoke)) = rc.hit {
            let remote_name = params[r].clone();
            let callback_name = params[c].clone();
            self.found.insert(
                name,
                RegisterWrapper {
                    remote_param: r,
                    callback_param: c,
                    invoke,
                    remote_name,
                    callback_name,
                },
            );
        }
    }
}

impl Visitor for WrapperScan {
    fn visit_local_function(&mut self, lf: &LocalFunction) {
        if let Some(n) = ident(lf.name()) {
            self.check(n.to_string(), lf.body());
        }
    }

    fn visit_function_declaration(&mut self, fd: &FunctionDeclaration) {
        self.check(compact(fd.name()), fd.body());
    }

    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        for (n, e) in la.names().iter().zip(la.expressions().iter()) {
            if let (Some(n), Expression::Function(f)) = (ident(n), strip(e)) {
                self.check(n.to_string(), f.body());
            }
        }
    }
}

#[derive(Default)]
struct Discovery {
    wrappers: HashMap<String, RegisterWrapper>,
    handlers: Vec<HandlerSite>,
    /// Function declarations by name: (line, body).
    functions: HashMap<String, Vec<(usize, FunctionBody)>>,
    invoke_client: Vec<(Pos, String)>,
    bindings: Bindings,
    /// Display names of chained library objects, keyed like
    /// `Bindings::set_chained`: `Warp.Server()` → `Warp.Server("Buy")`.
    chained_names: HashMap<String, String>,
    /// `listeners` of the config: calls that register a server handler.
    listeners: Vec<String>,
}

impl Discovery {
    /// A call to a configured listener (`NetworkGuard.Listen(remote, fn)`,
    /// `net:on("Buy", fn)`): the handler is the last argument that is a
    /// function or a name, the remote the first argument (or the callee).
    fn custom_listener(&mut self, callee: &str, args: &[&Expression], pos: Pos) {
        if !self
            .listeners
            .iter()
            .any(|n| crate::config::matches_pattern(n.trim(), callee))
        {
            return;
        }
        let Some(at) = args.iter().rposition(|a| {
            matches!(
                strip(a),
                Expression::Function(_) | Expression::Var(_) | Expression::FunctionCall(_)
            )
        }) else {
            return;
        };
        let remote = if at > 0 {
            match string_literal(args[0]) {
                Some(n) => format!("{callee}({n:?})"),
                None => compact(args[0]),
            }
        } else {
            callee.to_string()
        };
        let target = Discovery::target_from_expr(args[at]);
        if !matches!(target, HandlerTarget::Unresolvable) {
            self.handlers.push(HandlerSite::new(
                remote,
                HandlerKind::Library("custom listener"),
                pos,
                target,
            ));
        }
    }

    /// `Net.onServerInvoke("Name", fn)` / `net:OnServerEvent("Name", fn)`: a
    /// wrapper (usually from another module) named after the remote member
    /// that takes the remote's name and the handler.
    fn named_registration(&mut self, callee: &str, args: &[&Expression], pos: Pos) {
        if self.wrappers.contains_key(callee) {
            return;
        }
        let last = last_segment(callee).to_ascii_lowercase();
        let kind = match last.as_str() {
            "onserverinvoke" => HandlerKind::Invoke,
            "onserverevent" => HandlerKind::Event,
            _ => return,
        };
        let [name, .., handler] = args else {
            return;
        };
        if string_literal(name).is_none()
            || !matches!(
                strip(handler),
                Expression::Function(_) | Expression::Var(_) | Expression::FunctionCall(_)
            )
        {
            return;
        }
        let target = Discovery::target_from_expr(handler);
        if !matches!(target, HandlerTarget::Unresolvable) {
            let remote = format!("{callee}({:?})", string_literal(name).unwrap_or_default());
            self.handlers
                .push(HandlerSite::new(remote, kind, pos, target));
        }
    }

    /// A call that registers a handler by the name of the remote event it
    /// listens to: `network:create(name, "RemoteFunction", "OnServerInvoke",
    /// fn)`, `bind(remote, "OnServerEvent", fn)`. The arguments hold a string
    /// `OnServerEvent`/`OnServerInvoke` and a function (or the name of one).
    fn string_dispatch(&mut self, callee: &str, args: &[&Expression], pos: Pos) {
        let literals: Vec<(usize, String)> = args
            .iter()
            .enumerate()
            .filter_map(|(i, a)| string_literal(a).map(|s| (i, s)))
            .collect();
        let Some((at, member)) = literals
            .iter()
            .find(|(_, s)| matches!(s.as_str(), "OnServerEvent" | "OnServerInvoke"))
            .cloned()
        else {
            return;
        };
        // A Bindable never leaves the server.
        if literals.iter().any(|(_, s)| s.starts_with("Bindable")) {
            return;
        }
        let Some(h) = args
            .iter()
            .enumerate()
            .rev()
            .find(|(i, a)| {
                *i != at
                    && matches!(
                        strip(a),
                        Expression::Function(_) | Expression::Var(_) | Expression::FunctionCall(_)
                    )
                    && string_literal(a).is_none()
            })
            .map(|(i, _)| i)
            .filter(|i| matches!(strip(args[*i]), Expression::Function(_)) || *i > at)
        else {
            return;
        };
        let remote = literals
            .iter()
            .find(|(i, s)| *i < at && !s.starts_with("Remote") && !s.starts_with("Unreliable"))
            .map(|(_, s)| format!("{callee}({s:?})"))
            .unwrap_or_else(|| match args.first() {
                Some(a) if string_literal(a).is_none() => compact(*a),
                _ => callee.to_string(),
            });
        let target = Discovery::target_from_expr(args[h]);
        if !matches!(target, HandlerTarget::Unresolvable) {
            let kind = if member == "OnServerInvoke" {
                HandlerKind::Invoke
            } else {
                HandlerKind::Event
            };
            self.handlers
                .push(HandlerSite::new(remote, kind, pos, target));
        }
    }

    fn target_from_expr(e: &Expression) -> HandlerTarget {
        match strip(e) {
            Expression::Function(f) => HandlerTarget::Body(Box::new(f.body().clone())),
            Expression::Var(Var::Name(t)) => match ident(t) {
                Some(n) => HandlerTarget::Named(n.to_string()),
                None => HandlerTarget::Unresolvable,
            },
            Expression::Var(v @ Var::Expression(_)) => HandlerTarget::Named(compact(v)),
            Expression::FunctionCall(fc) => Discovery::wrapped_target(fc),
            _ => HandlerTarget::Unresolvable,
        }
    }

    /// Resolve `wrapper(handler, ...)` / `wrapper(..., handler)`: a function
    /// literal argument is the handler; otherwise every plain or dotted name
    /// argument is a candidate (resolved against the file's functions later).
    fn wrapped_target(fc: &FunctionCall) -> HandlerTarget {
        let calls = call_chain(fc);
        let [only] = calls.as_slice() else {
            return HandlerTarget::Unresolvable;
        };
        let args = arg_exprs(only.args);
        let literal = args
            .iter()
            .position(|a| matches!(strip(a), Expression::Function(_)));
        let (candidates, has_schema) = if let Some(i) = literal {
            let schema = args
                .iter()
                .enumerate()
                .any(|(j, a)| j != i && schema_like(a, true));
            (vec![Discovery::target_from_expr(args[i])], schema)
        } else {
            let nonliteral: Vec<&&Expression> = args
                .iter()
                .filter(|a| {
                    matches!(
                        strip(a),
                        Expression::Var(_)
                            | Expression::TableConstructor(_)
                            | Expression::FunctionCall(_)
                    )
                })
                .collect();
            let names: Vec<HandlerTarget> = nonliteral
                .iter()
                .filter(|a| !matches!(strip(a), Expression::TableConstructor(_)))
                .map(|a| Discovery::target_from_expr(a))
                .collect();
            // A call only counts as a schema next to a name that can be the
            // handler: `guard(onBuy, t.tuple(...))`.
            let others = nonliteral.len() > 1;
            let schema = nonliteral.iter().any(|a| schema_like(a, others));
            (names, schema)
        };
        if candidates.is_empty()
            || candidates
                .iter()
                .all(|c| matches!(c, HandlerTarget::Unresolvable))
        {
            return HandlerTarget::Unresolvable;
        }
        HandlerTarget::Wrapped {
            candidates,
            has_schema,
        }
    }

    /// `OnServerEvent` / `OnServerInvoke` of a Packet (Suphi) object: the root
    /// of the remote path (or the path itself) is a Packet binding.
    fn packet_remote(&self, remote: &str) -> bool {
        let root = remote.split(['.', '[', ':']).next().unwrap_or(remote);
        self.bindings.is_packet(remote) || self.bindings.is_packet(root)
    }

    /// Record the binding and display name of the chained call `callee(args)`
    /// whose result is the path `key` (ending in `()`).
    fn chain_call(&mut self, callee: &str, args: &[&Expression], key: String) {
        let b = self.bindings.call_binding(callee, args);
        match b.as_ref().and(args.first().and_then(|a| string_literal(a))) {
            Some(n) => self
                .chained_names
                .insert(key.clone(), format!("{callee}(\"{n}\")")),
            None => self.chained_names.remove(&key),
        };
        self.bindings.set_chained(key, b);
    }

    /// Path of a library object for messages.
    fn shown(&self, path: &str) -> String {
        self.chained_names
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.to_string())
    }

    fn add_function(&mut self, name: String, line: usize, body: &FunctionBody) {
        self.functions
            .entry(name)
            .or_default()
            .push((line, body.clone()));
    }
}

impl Discovery {
    /// Library handler shapes on a method call `recv:m(args)`.
    fn library_method_call(&mut self, recv: &str, m: &str, args: &[&Expression], pos: Pos) {
        let target_at = |i: usize| {
            args.get(i)
                .map(|e| Discovery::target_from_expr(e))
                .unwrap_or(HandlerTarget::Unresolvable)
        };
        let named = |i: usize| match args.get(i).and_then(|e| string_literal(e)) {
            Some(n) => format!("{recv}.{n}"),
            None => recv.to_string(),
        };
        let shown = self.shown(recv);
        let mut site = match (self.bindings.get(recv), m) {
            // BridgeNet2 v1: `bridge:Connect(function(player, content))`.
            (Some(Binding::Bridge { server }), "Connect" | "Once") => {
                let mut s =
                    HandlerSite::new(shown, HandlerKind::Library("BridgeNet2"), pos, target_at(0));
                s.server_context_only = !server;
                s.rate_limited = self.bindings.rate_limited.contains(recv);
                s
            }
            // Warp 1.0: `Warp.Server("Remote"):Connect(function(player, ...))`,
            // also chained (the chained constructor is bound by `set_chained`).
            (Some(Binding::WarpRemote), "Connect" | "Once") => {
                HandlerSite::new(shown, HandlerKind::Library("Warp"), pos, target_at(0))
            }
            // Comm: `signal:Connect(function(player, ...))` and, chained,
            // `serverComm:CreateSignal(name):Connect(fn)`.
            (Some(Binding::CommSignal), "Connect") => HandlerSite::new(
                shown,
                HandlerKind::Library("Comm signal"),
                pos,
                target_at(0),
            ),
            // Comm: `serverComm:BindFunction(name, function(player, ...))`.
            (Some(Binding::ServerComm), "BindFunction") => HandlerSite::new(
                named(0),
                HandlerKind::Library("Comm BindFunction"),
                pos,
                target_at(1),
            ),
            // RbxUtil Net: `Net:Connect(name, fn)` connects OnServerEvent on the
            // server and OnClientEvent on the client; `Net:Handle` is server-only.
            (_, "Connect" | "ConnectUnreliable" | "Handle")
                if self.bindings.require_tail(recv) == Some("net")
                    && args.first().is_some_and(|a| string_literal(a).is_some()) =>
            {
                let mut s = HandlerSite::new(
                    named(0),
                    HandlerKind::Library(if m == "Handle" {
                        "Net Handle"
                    } else {
                        "Net Connect"
                    }),
                    pos,
                    target_at(1),
                );
                s.server_context_only = m != "Handle";
                s
            }
            // Red 2.0: `Event:Server():On(function(player, ...))` or
            // `local E = require(event):Server()` then `E:On(fn)`; the event's
            // Validate function runs on the arguments first. The receiver of
            // `:Server()` must be a Red event or a required (event) module.
            (Some(Binding::RedServer), "On") => {
                let mut s = HandlerSite::new(
                    recv.trim_end_matches(":Server()").to_string(),
                    HandlerKind::Library("Red"),
                    pos,
                    target_at(0),
                );
                s.typed = true;
                s
            }
            _ => return,
        };
        site.pos = pos;
        self.handlers.push(site);
    }

    /// Library handler shapes on a plain call `path(args)`.
    fn library_call(&mut self, path: &str, args: &[&Expression], pos: Pos) {
        let Some((obj, f)) = path.rsplit_once('.') else {
            return;
        };
        let target_at = |i: usize| {
            args.get(i)
                .map(|e| Discovery::target_from_expr(e))
                .unwrap_or(HandlerTarget::Unresolvable)
        };
        let root = obj.split(['.', '[']).next().unwrap_or(obj);
        let site = match f {
            // ByteNet: `packets.buy.listen(function(data, player))`.
            "listen" => {
                let mut s = HandlerSite::new(
                    obj.to_string(),
                    HandlerKind::Library("ByteNet listen"),
                    pos,
                    target_at(0),
                );
                s.data_first = true;
                s.typed = true;
                s.server_context_only = true;
                s.player_hint = Some(1);
                s
            }
            // Warp 1.1: `Server.Connect("Remote", function(player, ...))`.
            "Connect" | "Once" if self.bindings.get(obj) == Some(&Binding::WarpServer) => {
                let remote = match args.first().and_then(|a| string_literal(a)) {
                    Some(n) => format!("{obj}.{n}"),
                    None => obj.to_string(),
                };
                HandlerSite::new(remote, HandlerKind::Library("Warp"), pos, target_at(1))
            }
            // Blink / Zap generated server module:
            // `Net.Buy.On(function(player, ...))`, `Net.Buy.SetCallback(...)`.
            "On" | "on" | "SetCallback" | "setCallback" | "set_callback"
                if obj != root && !obj.contains(['(', '[', ':']) =>
            {
                let Some(tail) = self.bindings.require_tail(root) else {
                    return;
                };
                // A generated server module (`Server`, `ServerNet`); a module
                // that only lives under ServerScriptService does not count.
                let server_module = match self.bindings.get(root) {
                    Some(Binding::Require(p)) => p
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .any(server_segment),
                    _ => false,
                } || server_segment(tail);
                let mut s = HandlerSite::new(
                    obj.to_string(),
                    HandlerKind::Library("Blink/Zap"),
                    pos,
                    target_at(0),
                );
                s.typed = true;
                s.server_context_only = true;
                s.player_hint = (!server_module).then_some(0);
                s
            }
            _ => return,
        };
        if !matches!(site.target, HandlerTarget::Unresolvable) {
            self.handlers.push(site);
        }
    }
}

impl Visitor for Discovery {
    fn visit_function_call(&mut self, fc: &FunctionCall) {
        let mut path = match fc.prefix() {
            Prefix::Name(t) => ident(t).unwrap_or_default().to_string(),
            Prefix::Expression(e) => compact(e.as_ref()),
            _ => String::new(),
        };
        for s in fc.suffixes() {
            match s {
                Suffix::Index(i) => path.push_str(&compact(i)),
                Suffix::Call(Call::MethodCall(mc)) => {
                    let m = mc.name().token().to_string();
                    if matches!(
                        m.as_str(),
                        "Connect" | "connect" | "Once" | "ConnectParallel"
                    ) && let Some(remote) = path.strip_suffix(".OnServerEvent")
                    {
                        let target = arg_exprs(mc.args())
                            .first()
                            .map(|e| Discovery::target_from_expr(e))
                            .unwrap_or(HandlerTarget::Unresolvable);
                        let mut site = HandlerSite::new(
                            remote.to_string(),
                            HandlerKind::Event,
                            pos_of(fc),
                            target,
                        );
                        if self.packet_remote(remote) {
                            site.typed = true;
                            site.kind = HandlerKind::Library("Packet OnServerEvent");
                        }
                        self.handlers.push(site);
                    } else if matches!(m.as_str(), "Connect" | "Once")
                        && !path.contains(':')
                        && knit_client_member(&path).is_some()
                    {
                        let target = arg_exprs(mc.args())
                            .first()
                            .map(|e| Discovery::target_from_expr(e))
                            .unwrap_or(HandlerTarget::Unresolvable);
                        self.handlers.push(HandlerSite::new(
                            path.clone(),
                            HandlerKind::KnitSignal,
                            pos_of(fc),
                            target,
                        ));
                    } else {
                        let args = arg_exprs(mc.args());
                        let recv = path.clone();
                        self.library_method_call(&recv, &m, &args, pos_of(fc));
                    }
                    if m == "InvokeClient" {
                        self.invoke_client.push((pos_of(s), path.clone()));
                    }
                    let callee = format!("{path}:{m}");
                    self.custom_listener(&callee, &arg_exprs(mc.args()), pos_of(fc));
                    self.string_dispatch(&callee, &arg_exprs(mc.args()), pos_of(fc));
                    self.named_registration(&callee, &arg_exprs(mc.args()), pos_of(fc));
                    path.push(':');
                    path.push_str(&m);
                    path.push_str("()");
                    self.chain_call(&callee, &arg_exprs(mc.args()), path.clone());
                }
                Suffix::Call(Call::AnonymousCall(args)) => {
                    let args = arg_exprs(args);
                    let callee = path.clone();
                    if let Some(w) = self.wrappers.get(&callee)
                        && let (Some(remote), Some(cb)) =
                            (args.get(w.remote_param), args.get(w.callback_param))
                    {
                        let kind = if w.invoke {
                            HandlerKind::Invoke
                        } else {
                            HandlerKind::Event
                        };
                        self.handlers.push(HandlerSite::new(
                            compact(*remote),
                            kind,
                            pos_of(fc),
                            Discovery::target_from_expr(cb),
                        ));
                    }
                    self.library_call(&callee, &args, pos_of(fc));
                    self.custom_listener(&callee, &args, pos_of(fc));
                    self.string_dispatch(&callee, &args, pos_of(fc));
                    self.named_registration(&callee, &args, pos_of(fc));
                    path.push_str("()");
                    self.chain_call(&callee, &args, path.clone());
                }
                _ => {}
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        let exprs: Vec<&Expression> = a.expressions().iter().collect();
        for (i, var) in a.variables().iter().enumerate() {
            let target = compact(var);
            let Some(rhs) = exprs.get(i) else { continue };
            if let Some(remote) = target.strip_suffix(".OnServerInvoke") {
                let mut site = HandlerSite::new(
                    remote.to_string(),
                    HandlerKind::Invoke,
                    pos_of(var),
                    Discovery::target_from_expr(rhs),
                );
                if self.packet_remote(remote) {
                    site.typed = true;
                    site.kind = HandlerKind::Library("Packet OnServerInvoke");
                }
                if let Some(Binding::Bridge { server }) = self.bindings.get(remote) {
                    // BridgeNet2: `bridge.OnServerInvoke = function(player, content)`.
                    // `RateLimitActive` is only checked in the `:Connect` wrapper,
                    // not in the invoke dispatch (ServerBridge.luau v1.0.0,
                    // `ServerProcess.connect` in the constructor), so
                    // `:RateLimit` does not apply here.
                    site.kind = HandlerKind::Library("BridgeNet2 OnServerInvoke");
                    site.server_context_only = !server;
                }
                self.handlers.push(site);
            } else if let Expression::Function(f) = strip(rhs) {
                if knit_client_member(&target).is_some() {
                    // `Service.Client.Method = function(self, player, ...)`.
                    let mut site = HandlerSite::new(
                        target.clone(),
                        HandlerKind::KnitMethod,
                        pos_of(var),
                        HandlerTarget::Body(Box::new(f.body().clone())),
                    );
                    site.skip_params = 1;
                    self.handlers.push(site);
                }
                self.add_function(target, pos_of(var).0, f.body());
            }
        }
    }

    fn visit_local_function(&mut self, lf: &LocalFunction) {
        if let Some(n) = ident(lf.name()) {
            self.add_function(n.to_string(), pos_of(lf).0, lf.body());
        }
    }

    fn visit_function_declaration(&mut self, fd: &FunctionDeclaration) {
        // Method declarations (`function M:f`) have an implicit `self` and are
        // keyed with `:` so they never match a `.`-style reference.
        let name = compact(fd.name());
        // `function remote.OnServerInvoke(player, ...)`.
        if fd.name().method_name().is_none()
            && let Some(remote) = name.strip_suffix(".OnServerInvoke")
        {
            let mut site = HandlerSite::new(
                remote.to_string(),
                HandlerKind::Invoke,
                pos_of(fd),
                HandlerTarget::Body(Box::new(fd.body().clone())),
            );
            if self.packet_remote(remote) {
                site.typed = true;
                site.kind = HandlerKind::Library("Packet OnServerInvoke");
            }
            self.handlers.push(site);
        }
        if knit_client_member(&name).is_some() {
            // `function S.Client:M(player, ...)` has an implicit `self`;
            // `function S.Client.M(self, player, ...)` names it.
            let mut site = HandlerSite::new(
                name.clone(),
                HandlerKind::KnitMethod,
                pos_of(fd),
                HandlerTarget::Body(Box::new(fd.body().clone())),
            );
            site.skip_params = usize::from(fd.name().method_name().is_none());
            self.handlers.push(site);
        }
        self.add_function(name, pos_of(fd).0, fd.body());
    }

    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        let exprs: Vec<&Expression> = la.expressions().iter().collect();
        for (i, name) in la.names().iter().enumerate() {
            if let (Some(n), Some(Expression::Function(f))) =
                (ident(name), exprs.get(i).map(|e| strip(e)))
            {
                self.add_function(n.to_string(), pos_of(name).0, f.body());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Per-handler analysis
// ---------------------------------------------------------------------------

/// Members that only exist on Instances (evidence that a value is an Instance).
const INSTANCE_MEMBERS: &[&str] = &[
    "Parent",
    "Destroy",
    "Clone",
    "FindFirstChild",
    "FindFirstChildOfClass",
    "FindFirstChildWhichIsA",
    "FindFirstAncestor",
    "FindFirstAncestorOfClass",
    "FindFirstAncestorWhichIsA",
    "WaitForChild",
    "GetChildren",
    "GetDescendants",
    "GetAttribute",
    "GetAttributes",
    "SetAttribute",
    "ClassName",
    "IsA",
    "IsDescendantOf",
    "IsAncestorOf",
    "Anchored",
    "CanCollide",
    "ClearAllChildren",
    "PivotTo",
    "GetPivot",
];

/// Methods that modify (or duplicate) an Instance.
const MUTATING_METHODS: &[&str] = &[
    "Destroy",
    "Remove",
    "ClearAllChildren",
    "Clone",
    "SetAttribute",
    "BreakJoints",
    "TakeDamage",
    "PivotTo",
    "SetPrimaryPartCFrame",
    "SetNetworkOwner",
    "ApplyImpulse",
    "MoveTo",
];

const OWNERSHIP_METHODS: &[&str] = &[
    "IsDescendantOf",
    "IsAncestorOf",
    "FindFirstAncestor",
    "FindFirstAncestorOfClass",
    "FindFirstAncestorWhichIsA",
    "GetPlayerFromCharacter",
];

const DATASTORE_WRITES: &[&str] = &["SetAsync", "UpdateAsync", "IncrementAsync", "RemoveAsync"];

const MOVEMENT_PROPS: &[&str] = &[
    "CFrame",
    "Position",
    "Orientation",
    "Velocity",
    "AssemblyLinearVelocity",
    "AssemblyAngularVelocity",
    "WalkSpeed",
    "JumpPower",
    "JumpHeight",
    "Size",
];

const MOVEMENT_METHODS: &[&str] = &["PivotTo", "SetPrimaryPartCFrame", "TranslateBy"];

/// Calls that make a handler "costly or state-changing" for RL005.
const COSTLY_CALLS: &[&str] = &[
    "SetAsync",
    "UpdateAsync",
    "IncrementAsync",
    "RemoveAsync",
    "GetAsync",
    "PublishAsync",
    "PostAsync",
    "RequestAsync",
    "Raycast",
    "Blockcast",
    "Spherecast",
    "Shapecast",
    "ComputeAsync",
    "Clone",
    "TakeDamage",
    "LoadCharacter",
    "GetPartBoundsInBox",
    "GetPartBoundsInRadius",
    "GetPartsInPart",
];

const RATE_WORDS: &[&str] = &[
    "cooldown",
    "debounce",
    "ratelimit",
    "rate_limit",
    "throttle",
    "lastfire",
    "last_fire",
    "lastfired",
    "lastuse",
    "last_use",
    "lastused",
    "lastrequest",
    "lastcall",
    "lastclick",
    "lasttime",
    "last_time",
    "lasthit",
    "lastattack",
    "spam",
    "limiter",
    "bucket",
    "canfire",
    "canuse",
    "isbusy",
    "busy",
    "processing",
    "inprogress",
];

const TIME_CALLS: &[&str] = &[
    "tick",
    "os.clock",
    "os.time",
    "time",
    "DateTime.now",
    "workspace:GetServerTimeNow",
    "Workspace:GetServerTimeNow",
];

/// A source range `(start, end)` in `(line, column)` positions.
type Range = (Pos, Pos);

/// The whole handler (checks that hold from the first line on).
const ALL: Range = ((0, 0), (usize::MAX, usize::MAX));

/// The checks a client argument can pass. Each one holds only over the
/// source ranges it dominates: from the check to the end of the block it
/// stands in (an early-exit guard), or the branch it guards.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Chk {
    /// A type check (`typeof`, `type`, `tonumber`, `assert`, a validator).
    Typed,
    /// `tonumber(p)` (not a typeof check of the value itself).
    NumberTyped,
    /// Checked to be a number value (`typeof(p) == "number"` or a validator).
    NumberChecked,
    Finite,
    /// A bound that limits the value (an upper limit, a lookup, a distance).
    Bounded,
    /// The value itself is range-limited, not only its length.
    ValueBounded,
    /// A check rejects values <= 0 (`p < 1`, `p <= 0`, `p > 0`, a lookup or
    /// a validator). `p < 0` is not enough: 0 is still allowed.
    Lower,
    Owned,
    /// Passed to a validator (by name, config, `t` or a wrapper schema).
    Validated,
    /// Compared through `.Magnitude` / `DistanceFromCharacter`.
    Distance,
}

const CHECKS: usize = 10;

impl Chk {
    /// What a condition must establish for this check to count.
    fn sigs(self) -> &'static [Sig] {
        match self {
            Chk::Typed => &[Sig::Type, Sig::Call, Sig::Eq],
            Chk::NumberTyped | Chk::NumberChecked => &[Sig::Type, Sig::Call],
            Chk::Finite => &[Sig::Finite, Sig::Call],
            Chk::Bounded | Chk::ValueBounded => &[Sig::Upper, Sig::Eq, Sig::Call, Sig::Dist],
            Chk::Lower => &[Sig::Lower, Sig::Eq, Sig::Call],
            Chk::Owned => &[Sig::Own, Sig::Eq, Sig::Call],
            Chk::Validated => &[Sig::Call],
            Chk::Distance => &[Sig::Dist],
        }
    }
}

/// A fact a guard condition establishes about a client value.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Sig {
    Type,
    Finite,
    Upper,
    Lower,
    /// Equal to a known value, or a member of a server table.
    Eq,
    Own,
    /// A validator call that passed.
    Call,
    Dist,
    /// The sender passed an admin or permission check.
    Admin,
}

#[derive(Default, Debug, Clone)]
struct Cov(Vec<Range>);

impl Cov {
    fn any(&self) -> bool {
        !self.0.is_empty()
    }
    fn covers(&self, pos: Pos) -> bool {
        self.0.iter().any(|(s, e)| *s <= pos && pos <= *e)
    }
    fn add(&mut self, r: Range) {
        if !self.0.contains(&r) {
            self.0.push(r);
        }
    }
}

#[derive(Default, Debug)]
struct Facts {
    c: [Cov; CHECKS],
    instance_evidence: bool,
    /// Every use of the value that needs a type check.
    direct_uses: Vec<(Pos, &'static str)>,
    /// Numeric uses; the flag says the use is outside a comparison (NaN
    /// inside a comparison only makes the comparison false).
    numeric_uses: Vec<(Pos, bool)>,
    /// Non-hostile changes of a client-chosen Instance.
    mutations: Vec<(Pos, String)>,
    /// Damage or health changes of a client-chosen target.
    hostiles: Vec<(Pos, String)>,
    /// First action on a client-chosen Player (kick, respawn, teleport, ban).
    player_action: Option<(Pos, String)>,
    /// `not typeof(p) == "T"`, which is always false.
    broken_guard: Option<(Pos, String)>,
    /// `p.Parent` is compared with a server object (a fixed container).
    anchored: bool,
}

impl Facts {
    fn has(&self, c: Chk) -> bool {
        self.c[c as usize].any()
    }
    fn at(&self, c: Chk, pos: Pos) -> bool {
        self.c[c as usize].covers(pos)
    }
    fn set_all(&mut self, c: Chk) {
        self.c[c as usize].add(ALL);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SinkCond {
    Always,
    IfUnbounded,
    IfUnboundedAndUnowned,
    /// A decrease of player state: needs a check that rejects values <= 0.
    IfNoLowerBound,
    /// The credit side of a transfer (the same client value was debited from
    /// another counter first): needs a lower and an upper bound.
    IfTransfer,
    /// A configured sink (`sinks` in remotelint.toml): needs a lower and an
    /// upper bound, or a lookup in a server table.
    IfBounds,
}

struct SinkHit {
    /// Tracked name (a client argument or a local alias of one).
    name: String,
    /// The value is read through a field of the client value (`data.price`).
    via_field: bool,
    sink: String,
    pos: Pos,
    cond: SinkCond,
    level: Option<Level>,
}

/// A call whose arguments carry client values (or the sender), followed
/// into a same-file function for RL004.
struct HelperCall {
    callee: String,
    /// Where the call stands (the caller's checks must dominate it).
    pos: Pos,
    /// Tracked names flowing into each argument.
    args: Vec<Vec<(String, bool)>>,
}

struct HandlerAnalysis<'c> {
    cfg: &'c Config,
    /// Client arguments (reported). `facts` also holds their local aliases.
    params: Vec<String>,
    facts: BTreeMap<String, Facts>,
    sinks: Vec<SinkHit>,
    /// Costly work: description, position, and whether it creates an
    /// Instance (`Instance.new`, `:Clone()`).
    costly: Vec<(String, Pos, bool)>,
    /// Name of the first parameter (the sending Player).
    sender: Option<String>,
    /// Rate-limit evidence for the whole handler (wrapper, library limit).
    rate_evidence: bool,
    /// Positions of rate-limit evidence inside the handler (sender-keyed
    /// state writes, limiter calls, rate-limit names). Evidence in one branch
    /// of an `if` does not cover work in a sibling branch.
    rate_at: Vec<Pos>,
    /// Positions of time reads (`tick()`, `os.clock()`): evidence only when
    /// a timestamp is also written somewhere in the file.
    time_at: Vec<Pos>,
    /// `T[p]` reads (the argument, the key's position and the end of its
    /// block), and the positions of `T[p] = v` writes (writes are not lookups).
    lookups: Vec<(String, Pos, Pos)>,
    key_writes: HashSet<Pos>,
    /// Local aliases of client values: name -> tracked names its value
    /// comes from (`local a = amount`, `local cost = price * qty`, loop
    /// variables over a client table).
    aliases: HashMap<String, Vec<String>>,
    /// Aliases read through a field of a client value (`local p = data.price`).
    alias_via_field: HashSet<String>,
    /// Locals holding a leaderstats value object
    /// (`local s = player.leaderstats.Coins`): `s.Value = s.Value + n` is a
    /// currency write like the full path.
    stat_locals: HashSet<String>,
    /// Locals computed from client values in any way, calls included
    /// (`local root = hum.Parent:FindFirstChild("HumanoidRootPart")`).
    derived: HashMap<String, Vec<String>>,
    /// Locals derived from the sender only (`local char = player.Character`).
    sender_locals: HashSet<String>,
    /// Locals declared in the handler.
    locals: HashSet<String>,
    /// Client arguments unpacked from `...`.
    vararg_params: HashSet<String>,
    /// Byte offsets of the `local x = ...` names declaring them. A vararg
    /// argument is only tracked after such a declaration and inside its
    /// block; another `local x` (a sibling branch) is a different variable.
    vararg_decls: HashSet<usize>,
    /// Source ranges whose calls are not checks: arguments of
    /// `print`/`warn`/`error`, the message of `assert`, broken guards.
    void_ranges: Vec<(Pos, Pos)>,
    /// Source ranges of comparisons.
    cmp_ranges: Vec<(Pos, Pos)>,
    /// Comparisons that are themselves a NaN check (`x ~= math.floor(x)`):
    /// the use of `x` inside them is not an unchecked use.
    idiom_ranges: Vec<(Pos, Pos)>,
    /// Guard conditions that establish a NaN check of a name: the whole
    /// condition runs before the guarded block, so a use of the name earlier
    /// in it (`x < 1 or x % 1 ~= 0`) is covered too.
    finite_conds: Vec<(String, Pos, Pos)>,
    /// Tracked names whose value leaves the handler: stored, passed to a
    /// function, used as a key, a loop bound or a method receiver.
    escaped: HashSet<String>,
    /// Tracked names whose value the server keeps (RL002: NaN in state).
    stored: HashSet<String>,
    /// Client values written into server state: assigned to a non-local
    /// target or handed to a function that sets, saves or inserts it.
    kept: HashSet<String>,
    helper_calls: Vec<HelperCall>,
    /// Per open block: locals declared in it, with the alias state they
    /// shadow (restored when the block ends).
    scopes: Vec<Vec<Shadowed>>,
    /// Locals of ended blocks: a later use of the name is another variable.
    dead: HashSet<String>,
    /// Locals returned by a call that takes a client value as an argument
    /// (`local stats = getComponent(instance, Stats)`): local -> arguments.
    call_derived: HashMap<String, Vec<String>>,
    /// `local left = T - p`: the local, the text of `T` and the subtracted
    /// client values.
    decrements: HashMap<String, (String, Vec<(String, bool)>)>,
    /// `local x = Instance.new(...)`: source range of the declaration.
    created: Vec<(String, (Pos, Pos))>,
    /// First `x.Parent = ...` per local.
    parented: HashMap<String, Pos>,
    /// End of every open block: a check dominates the rest of its block.
    block_ends: Vec<Pos>,
    /// End of the block a loop over a literal list of arguments sits in: a
    /// guard that returns inside such a loop has checked every element.
    loop_end: Option<Pos>,
    /// Loop variables over a literal list of arguments: a check of the
    /// variable is a check of every listed argument.
    list_vars: HashMap<String, Vec<String>>,
    /// Condition leaves understood by [`HandlerAnalysis::guard_if`]: what the
    /// leaf's `if` establishes and where.
    leaves: HashMap<Pos, LeafCtx>,
    /// `local copy = x`: the name stands for the argument itself.
    copy_of: HashMap<String, String>,
    /// Source ranges of all blocks (a rate limit covers the rest of its block).
    blocks: Vec<Range>,
    /// Where the sender has passed an admin or permission check.
    admin: Cov,
    /// Calls that may be same-file helpers: callee and position.
    plain_calls: Vec<(String, Pos)>,
    /// `local hum = target:FindFirstChildOfClass("Humanoid")`: a member of a
    /// client-chosen Instance, by the client argument it hangs off.
    member_of: HashMap<String, String>,
    /// Client values already subtracted from a counter (`from.Value -= n`).
    debited: HashSet<String>,
    /// Sender-keyed reads (`last[player]`) and the condition ranges of `if`s:
    /// a read inside a condition is a check of per-player state.
    rate_reads: Vec<Pos>,
    cond_ranges: Vec<Range>,
    /// Start of every assignment target (those are writes, not reads).
    write_targets: HashSet<Pos>,
    /// `local dist = (a - b).Magnitude`: the arguments the distance is of.
    dist_locals: HashMap<String, HashSet<String>>,
    /// Same-file functions, to look into validators (the file's own).
    functions: Option<&'c Functions>,
    /// Locals built by a type-checking library (`local C = t.interface{...}`,
    /// `local C = gt.build(...)`): `C:assert(x)`, `C:Check(x)` and `C(x)`
    /// validate `x`.
    checkers: Option<&'c HashSet<String>>,
    /// `local e = T[id]` / `local e = getEntity(id)`: a server object picked
    /// by a client value: local -> (client argument, table or getter).
    entity_locals: HashMap<String, (String, String)>,
    /// `local method = obj[name]` with a client name: the local holds a member
    /// of `obj` chosen by the client (name and whether it came through a field).
    dispatch_locals: HashMap<String, (String, Pos, String)>,
    /// Positions of those client names that are called: the lookup is not a
    /// membership check.
    dispatch_keys: HashSet<Pos>,
    /// Changes of such objects with client data, and client values stored as
    /// the sender's equipped item (see [`EntityUse`]).
    entity_uses: Vec<EntityUse>,
    /// Names in every condition: (where, names).
    cond_refs: Vec<(Pos, HashSet<String>)>,
    /// Functions of this script and of the modules it requires, for
    /// following calls and return values.
    env: Option<&'c Env<'c>>,
    /// `return` statements of the analysed function (not of closures in it):
    /// where, and the tracked names flowing into the value.
    returns: Vec<(Pos, Vec<(String, bool)>)>,
    /// Nesting of function bodies being visited.
    fn_depth: usize,
    /// Nesting of helper analyses (a helper's helpers are not followed).
    depth: u8,
}

/// A server object chosen by a client value that is changed with client
/// data, or a client value stored as the sender's equipped item.
struct EntityUse {
    /// The client argument that picks the object / is equipped.
    key: String,
    /// The local holding the object, if any.
    local: Option<String>,
    pos: Pos,
    what: String,
    /// `true`: an equip of an item the sender may not own (low confidence).
    equip: bool,
}

/// Words in an identifier that say what the sender owns or may do: a
/// condition mentioning one of them next to the client value is taken as an
/// ownership, turn or membership check.
const OWNERSHIP_WORDS: &[&str] = &[
    "owner",
    "own",
    "member",
    "turn",
    "team",
    "party",
    "host",
    "creator",
    "allowed",
    "permit",
    "whitelist",
    "unlocked",
    "inventory",
    "purchased",
    "equipped",
    "friend",
    "invited",
    "joined",
    "participant",
    "authorized",
    "access",
    "player",
];

/// Names of fields that store what the player has equipped.
const EQUIP_WORDS: &[&str] = &[
    "equipped", "equip", "loadout", "outfit", "skin", "cosmetic", "costume",
];

/// What the `if` around a condition leaf establishes.
struct LeafCtx {
    /// Facts the whole condition implies in the region it guards.
    allowed: std::rc::Rc<BTreeSet<(String, Sig)>>,
    /// Last position the guard covers.
    end: Pos,
    /// The truth value the leaf has in that region.
    truth: bool,
}

/// State of a name before a `local` in a nested block shadowed it.
struct Shadowed {
    name: String,
    /// Whether the name was out of scope before (vararg arguments only).
    was_dead: bool,
    alias: Option<Vec<String>>,
    via_field: bool,
    derived: Option<Vec<String>>,
}

/// `t` library checks that only pass numbers: `t.number`, `t.integer`,
/// `t.numberMin`, `t.numberConstrained`, ... Other `t` checks (`t.string`,
/// combinators such as `t.union`) say nothing about `tonumber(p)`.
fn t_checks_number(callee: &str) -> bool {
    callee
        .strip_prefix("t.")
        .is_some_and(|n| n.starts_with("number") || n.starts_with("integer"))
}

/// `t` checks with a lower limit (`t.numberPositive`, `t.numberMin(1)`,
/// `t.numberConstrained(1, 10)`).
fn t_checks_lower(callee: &str) -> bool {
    t_checks_number(callee)
        && ["Positive", "Min", "Constrained", "Range"]
            .iter()
            .any(|w| callee.contains(w))
}

/// First words of validator names: `validate`, `checkAmount`, `verify_id`.
const VALIDATOR_WORDS: &[&str] = &[
    "valid",
    "validate",
    "validates",
    "validator",
    "validation",
    "validated",
    "check",
    "checks",
    "checker",
    "checked",
    "verify",
    "verifies",
    "verified",
    "verifier",
    "sanitize",
    "sanitise",
    "sanitizer",
    "sanitiser",
    "sanitized",
    "sanitised",
    "assert",
    "asserts",
    "ensure",
    "ensures",
    "guard",
    "guards",
];

/// The first word of a camelCase, PascalCase or snake_case name.
fn first_word(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c == '_' || c.is_ascii_digit() || (i > 0 && c.is_ascii_uppercase()) {
            break;
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn validator_by_name(last: &str) -> bool {
    // A plain `assert(x)` only checks that `x` is truthy (handled apart).
    if last == "assert" {
        return false;
    }
    // `isValid`, `is_number`, `IsOwner`: "is" followed by an upper-case letter or `_`.
    let b = last.as_bytes();
    if b.len() > 2
        && (b[0] == b'i' || b[0] == b'I')
        && b[1] == b's'
        && (b[2].is_ascii_uppercase() || b[2] == b'_')
    {
        return !matches!(last, "IsA" | "IsDescendantOf" | "IsAncestorOf");
    }
    // The first word must be a validator word on its own: `checkAmount`,
    // `validate_input`, `Verify`, but not `checkpointReached`.
    VALIDATOR_WORDS.contains(&first_word(last).as_str())
}

/// Calls that neither store nor act on their arguments: passing a client
/// value to them does not let it leave the handler.
fn pure_call(callee: &str) -> bool {
    let last = last_segment(callee);
    matches!(
        callee,
        "typeof"
            | "type"
            | "tostring"
            | "tonumber"
            | "print"
            | "warn"
            | "error"
            | "assert"
            | "select"
            | "pairs"
            | "ipairs"
            | "next"
            | "rawequal"
            | "rawlen"
            | "rawget"
            | "table.find"
            | "table.concat"
            | "table.unpack"
            | "unpack"
    ) || ["math.", "string.", "utf8.", "os.", "bit32.", "buffer.len"]
        .iter()
        .any(|p| callee.starts_with(p))
        || matches!(
            last,
            "FindFirstChild"
                | "FindFirstChildOfClass"
                | "FindFirstChildWhichIsA"
                | "FindFirstAncestor"
                | "FindFirstAncestorOfClass"
                | "FindFirstAncestorWhichIsA"
                | "WaitForChild"
                | "GetAttribute"
                | "IsA"
                | "IsDescendantOf"
                | "IsAncestorOf"
                | "GetChildren"
                | "GetDescendants"
                | "GetPlayerFromCharacter"
                | "GetPlayerByUserId"
                | "GetPivot"
                | "DistanceFromCharacter"
        )
}

/// Methods of a client value that only read it (string methods, Instance
/// queries).
fn pure_method(m: &str) -> bool {
    matches!(
        m,
        "lower"
            | "upper"
            | "sub"
            | "len"
            | "match"
            | "gmatch"
            | "gsub"
            | "find"
            | "rep"
            | "reverse"
            | "split"
            | "format"
            | "byte"
    ) || pure_call(m)
}

/// A call that decodes a value (`msgpack.decode(x)`, `HttpService:JSONDecode(x)`,
/// `buffer.readu32(b, 0)`, a configured `decoders` entry): what comes out is
/// still what the client sent.
fn decoder_call(callee: &str, cfg: &Config) -> bool {
    let last = last_segment(callee).to_ascii_lowercase();
    cfg.is_decoder(callee)
        || [
            "decode",
            "deserialize",
            "unserialize",
            "unpack",
            "unmarshal",
        ]
        .iter()
        .any(|p| last.starts_with(p))
        || last == "jsondecode"
        || last == "fromjson"
        || callee.starts_with("buffer.read")
        || callee == "buffer.tostring"
}

/// Player arguments of TeleportService methods (0-based).
fn teleport_player_arg(m: &str) -> Option<usize> {
    match m {
        "Teleport" | "TeleportAsync" | "TeleportPartyAsync" => Some(1),
        "TeleportToPlaceInstance" | "TeleportToPrivateServer" | "TeleportToSpawnByName" => Some(2),
        _ => None,
    }
}

/// `x or {}` / `x or default`: the operand the default stands in for.
fn or_default_operand(e: &Expression) -> &Expression {
    if let Expression::BinaryOperator { lhs, binop, .. } = strip(e)
        && binop.token().token().to_string() == "or"
    {
        return strip(lhs);
    }
    e
}

fn range_of(node: &impl Node) -> (Pos, Pos) {
    let at = |p: Option<full_moon::tokenizer::Position>| {
        p.map(|p| (p.line(), p.character())).unwrap_or((0, 0))
    };
    (at(node.start_position()), at(node.end_position()))
}

fn within(pos: Pos, ranges: &[(Pos, Pos)]) -> bool {
    ranges.iter().any(|(s, e)| *s <= pos && pos <= *e)
}

/// The name a numeric `for` bound is computed from: `n`, `-n`, `n + 1`,
/// `n * 2` (one name and number literals).
fn loop_bound_name(e: &Expression) -> Option<String> {
    match strip(e) {
        Expression::UnaryOperator {
            unop: UnOp::Minus(_),
            expression,
        } => loop_bound_name(expression),
        Expression::BinaryOperator { lhs, binop, rhs }
            if matches!(binop.token().token().to_string().as_str(), "+" | "-" | "*") =>
        {
            match (number_literal(lhs), number_literal(rhs)) {
                (Some(_), None) => loop_bound_name(rhs),
                (None, Some(_)) => loop_bound_name(lhs),
                _ => None,
            }
        }
        other => as_name(other).map(str::to_string),
    }
}

/// A numeric literal (also `-1`).
fn number_literal(e: &Expression) -> Option<f64> {
    match strip(e) {
        Expression::Number(t) => t.token().to_string().parse::<f64>().ok(),
        Expression::UnaryOperator {
            unop: UnOp::Minus(_),
            expression,
        } => number_literal(expression).map(|n| -n),
        _ => None,
    }
}

/// `x < lit` (or the mirrored forms) is a check that rejects values <= 0:
/// `x < 1`, `x <= 0`, `x > 0`, `x >= 1` with a small literal. Larger
/// literals are upper bounds; `x < 0` and `x >= 0` still allow 0.
fn mirror_cmp(op: &str) -> &'static str {
    match op {
        "<" => ">",
        ">" => "<",
        "<=" => ">=",
        ">=" => "<=",
        "==" => "==",
        _ => "~=",
    }
}

/// Whether a block ends by leaving the handler or the loop iteration.
fn exits(b: &Block) -> bool {
    match b.last_stmt() {
        Some(LastStmt::Return(_) | LastStmt::Break(_)) => true,
        Some(other) => matches!(other, LastStmt::Continue(_)),
        None => matches!(b.stmts().last(), Some(Stmt::FunctionCall(fc))
            if compact(fc.prefix()) == "error"),
    }
}

/// `T[key]` as the last step of a variable expression (or `rawget(T, key)`):
/// the key and its position.
fn bracket_key(e: &Expression) -> Option<(&Expression, Pos)> {
    if let Expression::FunctionCall(fc) = strip(e)
        && let [call] = call_chain(fc).as_slice()
        && matches!(call.callee.as_str(), "rawget" | "table.find")
        && let Some(key) = arg_exprs(call.args).get(1).copied()
    {
        return Some((key, pos_of(key)));
    }
    let Expression::Var(Var::Expression(ve)) = strip(e) else {
        return None;
    };
    match ve.suffixes().last() {
        Some(Suffix::Index(Index::Brackets { expression, .. })) => {
            Some((expression.as_ref(), pos_of(expression.as_ref())))
        }
        _ => None,
    }
}

/// Names assigned (not declared) in a block.
#[derive(Default)]
struct AssignedNames(HashSet<String>);

impl Visitor for AssignedNames {
    fn visit_assignment(&mut self, a: &Assignment) {
        for v in a.variables() {
            if let Var::Name(t) = v
                && let Some(n) = ident(t)
            {
                self.0.insert(n.to_string());
            }
        }
    }
}

fn sigs_of_check(c: Chk) -> &'static [Sig] {
    match c {
        Chk::Typed | Chk::NumberTyped | Chk::NumberChecked => &[Sig::Type],
        Chk::Finite => &[Sig::Finite],
        Chk::Bounded | Chk::ValueBounded => &[Sig::Upper],
        Chk::Lower => &[Sig::Lower],
        Chk::Owned => &[Sig::Own],
        Chk::Distance => &[Sig::Dist],
        Chk::Validated => &[Sig::Call],
    }
}

/// First argument of a method call suffix.
fn mc_first_arg(s: &Suffix) -> Option<&Expression> {
    match s {
        Suffix::Call(Call::MethodCall(mc)) => arg_exprs(mc.args()).first().copied(),
        _ => None,
    }
}

/// `x:IsDescendantOf(workspace)` / `workspace:IsAncestorOf(x)`.
fn world_ownership(call: &CallInfo, args: &[&Expression]) -> bool {
    match call.method.as_deref() {
        Some("IsDescendantOf") => args.first().is_some_and(|a| world_root(a)),
        Some("IsAncestorOf") => matches!(
            call.callee.split(':').next().unwrap_or(""),
            "workspace" | "Workspace" | "game" | "game.Workspace"
        ),
        _ => false,
    }
}

/// `workspace`, `game` and friends: an ownership check against the whole
/// world checks nothing.
fn world_root(e: &Expression) -> bool {
    matches!(
        compact(strip(e)).as_str(),
        "workspace" | "Workspace" | "game" | "game.Workspace" | "game.Players" | "script"
    )
}

/// Words of identifiers that make a condition an admin or permission check.
const ADMIN_WORDS: &[&str] = &[
    "admin",
    "moderator",
    "staff",
    "whitelist",
    "permission",
    "authori",
    "creatorid",
    "rankingroup",
    "roleingroup",
    "isingroup",
    "developer",
    "isdev",
    "isowner",
    "ismod",
];

fn admin_word(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    ADMIN_WORDS.iter().any(|w| l.contains(w))
}

/// Names of lists and checks that say who may use a handler: an owner list
/// (`GuiOwners`, `PrivateServerOwnerId`), an allow list or a trusted list.
/// Only used where the sender is looked up in them (`table.find(Owners,
/// plr.UserId)`), so `plot.Owner == player` (an ownership check of an object)
/// does not count.
const RIGHTS_LIST_WORDS: &[&str] = &[
    "owners",
    "privateserverowner",
    "allowed",
    "allowlist",
    "trusted",
    "hasaccess",
    "accesslist",
    "canaccess",
    "editors",
    "whitelisted",
    "approved",
];

/// Names of libraries that build type checkers (`t`, `gt`, `Guard`, `Schema`).
const CHECKER_LIBS: &[&str] = &[
    "t",
    "gt",
    "guard",
    "guards",
    "check",
    "checks",
    "validator",
    "validators",
    "validate",
    "validation",
    "schema",
    "typeguard",
    "typecheck",
    "typechecker",
    "tcheck",
];

/// Constructor names of checker objects whatever the library is called.
const CHECKER_CTORS: &[&str] = &[
    "build",
    "compile",
    "checker",
    "validator",
    "schema",
    "typecheck",
];

/// Locals assigned the result of a type-checking library call:
/// `local CHECK = t.interface({...})`, `local C = gt.build(spec)`.
fn checker_names(ast: &full_moon::ast::Block) -> HashSet<String> {
    #[derive(Default)]
    struct V(HashSet<String>);
    impl Visitor for V {
        fn visit_local_assignment(&mut self, la: &LocalAssignment) {
            for (n, e) in la.names().iter().zip(la.expressions().iter()) {
                let (Some(n), Expression::FunctionCall(fc)) = (ident(n), strip(e)) else {
                    continue;
                };
                let chain = call_chain(fc);
                let Some(first) = chain.first() else { continue };
                let root = first
                    .callee
                    .split(['.', ':', '['])
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let last = last_segment(&first.callee).to_ascii_lowercase();
                if CHECKER_LIBS.contains(&root.as_str()) && first.callee.contains(['.', ':'])
                    || CHECKER_CTORS.contains(&last.as_str()) && first.callee.contains(['.', ':'])
                {
                    self.0.insert(n.to_string());
                }
            }
        }
    }
    let mut v = V::default();
    ast.visit(&mut v);
    v.0
}

/// A function name that says it writes its argument into state
/// (`SetValues`, `saveProfile`, `table.insert`, `Register`).
fn state_writer_name(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    [
        "set", "save", "update", "insert", "add", "store", "write", "push", "register", "append",
        "put", "assign", "replace", "merge",
    ]
    .iter()
    .any(|w| l.starts_with(w))
}

fn rights_word(n: &str) -> bool {
    if admin_word(n) {
        return true;
    }
    let l = n.to_ascii_lowercase();
    RIGHTS_LIST_WORDS.iter().any(|w| l.contains(w))
}

fn negate_cmp(op: &str) -> &'static str {
    match op {
        "<" => ">=",
        "<=" => ">",
        ">" => "<=",
        ">=" => "<",
        "==" => "~=",
        _ => "==",
    }
}

/// Whether the comparison, in its rejecting form, leaves the value at or
/// above something (`x < m` rejects below `m`).
fn mirrored_lower(reject_op: &str, value_on_left: bool) -> bool {
    let op = if value_on_left {
        reject_op
    } else {
        match reject_op {
            "<" => ">",
            ">" => "<",
            "<=" => ">=",
            ">=" => "<=",
            o => o,
        }
    };
    matches!(op, "<" | "<=")
}

/// A plain path such as `MIN_QTY` or `Config.MinQty` (no calls).
fn pure_value_path(e: &Expression) -> bool {
    match strip(e) {
        Expression::Var(Var::Name(_)) => true,
        Expression::Var(Var::Expression(ve)) => ve
            .suffixes()
            .all(|s| matches!(s, Suffix::Index(Index::Dot { .. }))),
        _ => false,
    }
}

fn lower_bound_check(op: &str, lit: f64, value_on_left: bool) -> bool {
    if !(0.0..=1.0).contains(&lit) {
        return false;
    }
    let op = if value_on_left {
        op
    } else {
        match op {
            "<" => ">",
            ">" => "<",
            "<=" => ">=",
            ">=" => "<=",
            o => o,
        }
    };
    match op {
        "<" | ">=" => lit > 0.0,
        "<=" | ">" => lit >= 0.0,
        _ => false,
    }
}

impl<'c> HandlerAnalysis<'c> {
    fn new(cfg: &'c Config, sender: Option<String>, params: Vec<String>) -> Self {
        let facts = params
            .iter()
            .map(|p| (p.clone(), Facts::default()))
            .collect();
        let locals = params.iter().cloned().chain(sender.clone()).collect();
        HandlerAnalysis {
            cfg,
            params,
            facts,
            sinks: Vec::new(),
            costly: Vec::new(),
            sender,
            rate_evidence: false,
            rate_at: Vec::new(),
            time_at: Vec::new(),
            lookups: Vec::new(),
            key_writes: HashSet::new(),
            aliases: HashMap::new(),
            alias_via_field: HashSet::new(),
            stat_locals: HashSet::new(),
            derived: HashMap::new(),
            sender_locals: HashSet::new(),
            locals,
            vararg_params: HashSet::new(),
            vararg_decls: HashSet::new(),
            void_ranges: Vec::new(),
            cmp_ranges: Vec::new(),
            idiom_ranges: Vec::new(),
            finite_conds: Vec::new(),
            escaped: HashSet::new(),
            stored: HashSet::new(),
            kept: HashSet::new(),
            helper_calls: Vec::new(),
            scopes: Vec::new(),
            dead: HashSet::new(),
            call_derived: HashMap::new(),
            decrements: HashMap::new(),
            created: Vec::new(),
            parented: HashMap::new(),
            block_ends: Vec::new(),
            loop_end: None,
            list_vars: HashMap::new(),
            leaves: HashMap::new(),
            copy_of: HashMap::new(),
            blocks: Vec::new(),
            admin: Cov::default(),
            plain_calls: Vec::new(),
            member_of: HashMap::new(),
            debited: HashSet::new(),
            rate_reads: Vec::new(),
            cond_ranges: Vec::new(),
            write_targets: HashSet::new(),
            dist_locals: HashMap::new(),
            functions: None,
            checkers: None,
            entity_locals: HashMap::new(),
            dispatch_locals: HashMap::new(),
            dispatch_keys: HashSet::new(),
            entity_uses: Vec::new(),
            cond_refs: Vec::new(),
            env: None,
            returns: Vec::new(),
            fn_depth: 0,
            depth: 0,
        }
    }

    /// An index expression keyed by the sender (`player`, `player.UserId`,
    /// `tostring(player.UserId)`).
    fn sender_keyed(&self, key: &Expression) -> bool {
        let names = referenced_names(key);
        self.sender.as_ref().is_some_and(|s| names.contains(s))
            && !names.iter().any(|n| self.tracked(n))
    }

    /// End of the smallest block around `pos` (what a check there dominates).
    fn enclosing_end(&self, pos: Pos) -> Pos {
        self.blocks
            .iter()
            .filter(|(s, e)| *s <= pos && pos <= *e)
            .map(|(_, e)| *e)
            .min()
            .unwrap_or(ALL.1)
    }

    /// Whether a rate limit is in force at the costly work at `at`: state
    /// written before it in a block that still holds, or state written later
    /// but checked before it.
    fn rate_limited_at(&self, at: Pos, branches: &[Vec<(Pos, Pos)>]) -> bool {
        let checked_before = self.rate_reads.iter().any(|r| {
            *r < at
                && at <= self.enclosing_end(*r)
                && within(*r, &self.cond_ranges)
                && !in_sibling_branches(branches, *r, at)
        });
        self.rate_at.iter().any(|e| {
            !in_sibling_branches(branches, *e, at)
                && if *e <= at {
                    at <= self.enclosing_end(*e)
                } else {
                    checked_before
                }
        })
    }

    /// A tracked name, or a field path of one (`target.Position`).
    fn projected(&self, e: &Expression) -> Option<String> {
        if let Some(p) = self.param_of(e) {
            return Some(p);
        }
        if let Expression::Var(Var::Expression(ve)) = strip(e)
            && let Prefix::Name(t) = ve.prefix()
            && let Some(n) = ident(t)
            && self.tracked(n)
            && ve
                .suffixes()
                .all(|s| matches!(s, Suffix::Index(Index::Dot { .. })))
        {
            return Some(n.to_string());
        }
        None
    }

    /// A client argument or an in-scope local alias of one.
    fn tracked(&self, n: &str) -> bool {
        self.facts.contains_key(n) && !self.dead.contains(n)
    }

    /// A tracked name: a client argument or a local alias of one.
    fn param_of(&self, e: &Expression) -> Option<String> {
        as_name(e).filter(|n| self.tracked(n)).map(str::to_string)
    }

    /// `x` compared with `math.floor(x)` / `math.ceil(x)`: the tracked name.
    fn floor_idiom(&self, call_side: &Expression, other: &Expression) -> Option<String> {
        let Expression::FunctionCall(fc) = strip(call_side) else {
            return None;
        };
        let chain = call_chain(fc);
        if chain.len() != 1 || !matches!(chain[0].callee.as_str(), "math.floor" | "math.ceil") {
            return None;
        }
        let inner = *arg_exprs(chain[0].args).first()?;
        let a = self.param_of(inner)?;
        (self.param_of(other)? == a).then_some(a)
    }

    fn is_param(&self, n: &str) -> bool {
        self.params.iter().any(|p| p == n)
    }

    /// Tracked names referenced in a node.
    fn params_in(&self, node: &impl Node) -> Vec<String> {
        let names = referenced_names(node);
        self.facts
            .keys()
            .filter(|p| names.contains(*p) && !self.dead.contains(*p))
            .cloned()
            .collect()
    }

    /// The name an argument or copy of it stands for.
    fn canon(&self, p: &str) -> String {
        let mut n = p;
        for _ in 0..16 {
            match self.copy_of.get(n) {
                Some(next) => n = next,
                None => break,
            }
        }
        n.to_string()
    }

    fn f(&mut self, p: &str) -> &mut Facts {
        let p = self.canon(p);
        self.facts.get_mut(&p).expect("param")
    }

    /// The range a check at `leaf` covers, or `None` when the condition it
    /// stands in does not establish it (an inverted or partial guard).
    fn cover_range(&self, p: &str, chk: Chk, leaf: Pos) -> Option<Range> {
        if leaf == (0, 0) {
            return Some(ALL);
        }
        match self.leaf_range(p, chk, leaf) {
            Some(r) => r,
            None => {
                let end = self.block_ends.last().copied().unwrap_or(ALL.1);
                Some((leaf, end))
            }
        }
    }

    /// For a leaf of a recognised guard condition: the range it covers
    /// (`Some(Some)`), or that the condition does not establish the check
    /// (`Some(None)`). `None` for leaves outside such conditions.
    fn leaf_range(&self, p: &str, chk: Chk, leaf: Pos) -> Option<Option<Range>> {
        let lc = self.leaves.get(&leaf)?;
        let p = self.canon(p);
        let ok = lc
            .allowed
            .iter()
            .any(|(v, s)| *v == p && chk.sigs().contains(s));
        Some(ok.then_some((leaf, lc.end)))
    }

    /// Record that `p` passes check `chk` at `leaf`.
    fn mark(&mut self, p: &str, chk: Chk, leaf: Pos) {
        if let Some(r) = self.cover_range(p, chk, leaf) {
            self.f(p).c[chk as usize].add(r);
        }
        if let Some(members) = self.list_vars.get(p).cloned() {
            for q in members {
                if let Some(r) = self.cover_range(&q, chk, leaf) {
                    self.f(&q).c[chk as usize].add(r);
                }
            }
        }
    }

    fn mark_all(&mut self, p: &str, chk: Chk) {
        self.f(p).set_all(chk);
    }

    fn mark_typed(&mut self, p: &str, pos: Pos) {
        self.mark(p, Chk::Typed, pos);
    }

    fn use_direct(&mut self, p: &str, pos: Pos, kind: &'static str) {
        self.f(p).direct_uses.push((pos, kind));
    }

    fn use_numeric(&mut self, p: &str, pos: Pos) {
        if within(pos, &self.idiom_ranges) {
            return;
        }
        let c = self.canon(p);
        if self
            .finite_conds
            .iter()
            .any(|(v, s, e)| *v == c && *s <= pos && pos <= *e)
        {
            return;
        }
        let outside = !within(pos, &self.cmp_ranges);
        self.f(p).numeric_uses.push((pos, outside));
    }

    fn validate_fully(&mut self, p: &str) {
        self.validate_as(p, true, (0, 0));
        self.mark_all(p, Chk::Lower);
    }

    /// A passing validator. `number` is false for validators known to check
    /// for a non-number type (`t.string`): the argument itself is then still
    /// considered validated, but nothing carries over to `tonumber(p)`.
    fn validate_as(&mut self, p: &str, number: bool, pos: Pos) {
        for c in [
            Chk::Typed,
            Chk::Finite,
            Chk::Bounded,
            Chk::Owned,
            Chk::Validated,
        ] {
            self.mark(p, c, pos);
        }
        if number {
            self.mark(p, Chk::NumberChecked, pos);
            self.mark(p, Chk::ValueBounded, pos);
        }
    }

    fn sink(
        &mut self,
        hit: (String, bool),
        sink: &str,
        pos: Pos,
        cond: SinkCond,
        level: Option<Level>,
    ) {
        self.sinks.push(SinkHit {
            name: hit.0,
            via_field: hit.1,
            sink: sink.to_string(),
            pos,
            cond,
            level,
        });
    }

    /// A member of an object picked by a client-chosen name is called.
    /// `with_self`: the object is passed as the first argument
    /// (`obj[name](obj, ...)`), a method call; otherwise the table may be a
    /// registry of handlers the game filled on purpose.
    fn dispatch_sink(&mut self, p: &str, pos: Pos, with_self: bool) {
        let via = self.alias_via_field.contains(p);
        self.sink(
            (p.to_string(), via),
            if with_self {
                DISPATCH_SINK
            } else {
                DISPATCH_TABLE_SINK
            },
            pos,
            SinkCond::IfUnbounded,
            Some(if with_self {
                Level::Warning
            } else {
                Level::Note
            }),
        );
    }

    fn mark_costly(&mut self, what: &str, pos: Pos, creation: bool) {
        self.costly.push((what.to_string(), pos, creation));
    }

    /// Tracked names whose value flows into `e`: as itself, a field of it
    /// (`data.price`, `args[1]`; not `.Value` of an Instance nor `.Unit`/`.unit`, a
    /// normalised vector), through arithmetic, `and`/`or`, a table
    /// constructor, an if-expression, or a value constructor/conversion such
    /// as `CFrame.new(p)` or `tonumber(p)`. Lookups like `Items[p]` or
    /// `Players:GetPlayerByUserId(p)` select a server-side value and do not
    /// count; comparisons and `not` give booleans.
    fn flows_of(&self, e: &Expression) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        self.flow_into(e, &mut out);
        out.sort();
        out.dedup();
        out
    }

    fn flow_into(&self, e: &Expression, out: &mut Vec<(String, bool)>) {
        match strip(e) {
            Expression::Var(Var::Name(t)) => {
                if let Some(n) = ident(t)
                    && self.tracked(n)
                {
                    out.push((n.to_string(), false));
                }
            }
            Expression::Var(Var::Expression(ve)) => {
                if let Prefix::Name(t) = ve.prefix()
                    && let Some(n) = ident(t)
                    && self.tracked(n)
                {
                    let suffixes: Vec<&Suffix> = ve.suffixes().collect();
                    let only_index = suffixes.iter().all(|s| matches!(s, Suffix::Index(_)));
                    let last = match suffixes.last() {
                        Some(Suffix::Index(Index::Dot { name, .. })) => name.token().to_string(),
                        _ => String::new(),
                    };
                    if only_index && !matches!(last.as_str(), "Unit" | "unit" | "Value") {
                        out.push((n.to_string(), true));
                    }
                }
            }
            Expression::BinaryOperator { lhs, binop, rhs } => {
                let op = binop.token().token().to_string();
                if !matches!(op.as_str(), "<" | ">" | "<=" | ">=" | "==" | "~=") {
                    self.flow_into(lhs, out);
                    self.flow_into(rhs, out);
                }
            }
            Expression::UnaryOperator { unop, expression } => {
                if !matches!(unop, UnOp::Not(_)) {
                    self.flow_into(expression, out);
                }
            }
            Expression::TableConstructor(tc) => {
                for f in tc.fields() {
                    match f {
                        Field::ExpressionKey { value, .. } | Field::NameKey { value, .. } => {
                            self.flow_into(value, out)
                        }
                        Field::NoKey(value) => self.flow_into(value, out),
                        _ => {}
                    }
                }
            }
            Expression::IfExpression(ie) => {
                self.flow_into(ie.if_expression(), out);
                self.flow_into(ie.else_expression(), out);
            }
            Expression::FunctionCall(fc) => {
                let chain = call_chain(fc);
                let [call] = chain.as_slice() else {
                    return;
                };
                let constructor = ["CFrame.", "Vector3.", "Vector2.", "math.", "string.format"]
                    .iter()
                    .any(|pre| call.callee.starts_with(pre))
                    || matches!(call.callee.as_str(), "tonumber" | "tostring");
                if constructor || decoder_call(&call.callee, self.cfg) {
                    for a in arg_exprs(call.args) {
                        self.flow_into(a, out);
                    }
                } else if let Some((flows, checks)) = self.ret_flows(e)
                    && checks.is_empty()
                {
                    // A function that returns (part of) its argument; one that
                    // checks it first is followed through `local x = f(a)`.
                    out.extend(flows);
                }
            }
            _ => {}
        }
    }

    /// Client arguments that `name` comes from, each with the tracked names
    /// on the way (the argument and the aliases in between).
    fn roots(&self, name: &str) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        let mut path = Vec::new();
        self.roots_into(name, &mut path, &mut out);
        out
    }

    fn roots_into(&self, name: &str, path: &mut Vec<String>, out: &mut Vec<(String, Vec<String>)>) {
        if path.iter().any(|p| p == name) || path.len() > 16 {
            return;
        }
        path.push(name.to_string());
        if self.is_param(name) {
            out.push((name.to_string(), path.clone()));
        }
        if let Some(parents) = self.aliases.get(name) {
            for p in parents.clone() {
                self.roots_into(&p, path, out);
            }
        }
        path.pop();
    }

    /// Client arguments a local was computed from in any way (aliases and
    /// derived locals).
    fn loose_roots(&self, name: &str, depth: u8, out: &mut HashSet<String>) {
        if depth > 8 {
            return;
        }
        if self.is_param(name) {
            out.insert(name.to_string());
        }
        for map in [&self.aliases, &self.derived] {
            if let Some(parents) = map.get(name) {
                for p in parents {
                    if p != name {
                        self.loose_roots(p, depth + 1, out);
                    }
                }
            }
        }
    }

    fn escape(&mut self, e: &Expression) {
        for (n, _) in self.flows_of(e) {
            self.escaped.insert(n);
        }
    }

    /// The value is kept by the server: stored outside the handler or passed
    /// on (not only sent back to clients).
    fn store(&mut self, e: &Expression) {
        for (n, _) in self.flows_of(e) {
            self.stored.insert(n.clone());
            self.kept.insert(n.clone());
            self.escaped.insert(n);
        }
    }

    /// Derived from the sender and free of client values.
    fn sender_based(&self, e: &Expression) -> bool {
        let names = referenced_names(e);
        let from_sender = self.sender.as_ref().is_some_and(|s| names.contains(s))
            || self.sender_locals.iter().any(|l| names.contains(l));
        let client = names
            .iter()
            .any(|n| self.tracked(n) || self.derived.contains_key(n));
        from_sender && !client
    }

    /// Costly calls inside an assignment target such as
    /// `Instance.new("Part").Parent = x` or `template:Clone().Parent = x`.
    fn costly_target_calls(&mut self, ve: &full_moon::ast::VarExpression) {
        let mut path = compact(ve.prefix());
        let pos = pos_of(ve);
        for suffix in ve.suffixes() {
            match suffix {
                Suffix::Call(Call::AnonymousCall(_)) if path == "Instance.new" => {
                    self.mark_costly("Instance.new()", pos, true);
                }
                Suffix::Call(Call::MethodCall(mc)) => {
                    let name = mc.name().token().to_string();
                    if COSTLY_CALLS.contains(&name.as_str()) && name != "TakeDamage" {
                        self.mark_costly(&format!("{path}:{name}()"), pos, name == "Clone");
                    }
                }
                _ => {}
            }
            path.push_str(&compact(suffix));
        }
    }

    /// Record uses rooted at a parameter: `p.x`, `p:m()`, `p[k]`.
    fn rooted_use(&mut self, p: &str, first: Option<&Suffix>, pos: Pos) {
        self.use_direct(p, pos, "indexed");
        let member = match first {
            Some(Suffix::Index(Index::Dot { name, .. })) => Some(name.token().to_string()),
            Some(Suffix::Call(Call::MethodCall(mc))) => Some(mc.name().token().to_string()),
            _ => None,
        };
        if let Some(m) = member {
            if INSTANCE_MEMBERS.contains(&m.as_str()) {
                self.f(p).instance_evidence = true;
            }
            if m == "IsA" {
                self.mark_typed(p, pos);
            }
        }
    }

    fn assignment_target(
        &mut self,
        var: &Var,
        rhs: Option<&Expression>,
        compound_op: Option<&str>,
    ) {
        let pos = pos_of(var);
        let mut state_target = false;
        if let (Var::Expression(ve), Some(rhs)) = (var, rhs) {
            let text = compact(var);
            // `e.Position = data.Position` on an object picked by a client id.
            if let Some((src, local)) = self.entity_of_target(ve) {
                let payload = self
                    .flows_of(rhs)
                    .into_iter()
                    .any(|(n, _)| self.canon(&n) != self.canon(&src.0));
                if payload && !self.names_sender(&referenced_names(rhs)) {
                    self.entity_use(src, local, pos, format!("assignment to `{text}`"));
                }
            }
            // `player.Data.Equipped.Value = itemName`.
            let root = text
                .split(['.', '[', ':'])
                .next()
                .unwrap_or_default()
                .to_string();
            let own =
                self.sender.as_deref() == Some(root.as_str()) || self.sender_locals.contains(&root);
            let field = last_segment(&text).to_ascii_lowercase();
            let field = if field == "value" {
                let head = text.trim_end_matches(|c| c != '.').trim_end_matches('.');
                last_segment(head).to_ascii_lowercase()
            } else {
                field
            };
            if compound_op.is_none() && own && EQUIP_WORDS.iter().any(|w| field.contains(w)) {
                for (n, _) in self.flows_of(rhs) {
                    for (key, _) in self.roots(&n) {
                        self.entity_uses.push(EntityUse {
                            key,
                            local: None,
                            pos,
                            what: format!("assignment to `{text}`"),
                            equip: true,
                        });
                    }
                }
            }
        }
        if let Var::Expression(ve) = var {
            let suffixes: Vec<&Suffix> = ve.suffixes().collect();
            // `p.X = ...`: change of a client value.
            if let Prefix::Name(t) = ve.prefix()
                && let Some(n) = ident(t)
                && self.tracked(n)
            {
                let n = n.to_string();
                let prop = compact(ve.as_ref());
                let last = last_segment(&prop).to_string();
                let f = self.f(&n);
                if matches!(last.as_str(), "Health" | "MaxHealth")
                    && (prop.contains("Humanoid") || prop.contains("Character"))
                {
                    f.hostiles.push((pos, format!("assignment to `{prop}`")));
                } else {
                    f.mutations.push((pos, format!("assignment to `{prop}`")));
                }
                self.escaped.insert(n);
            } else {
                state_target = true;
            }
            // `T[p] = v`: client-chosen key write.
            if let Some(Suffix::Index(Index::Brackets { expression, .. })) = suffixes.last() {
                if let Some(p) = self.param_of(expression) {
                    self.key_writes.insert(pos_of(expression.as_ref()));
                    self.use_direct(&p, pos, "used as a table key in a write");
                }
                self.escape(expression);
            }
        }
        let target = compact(var);
        let prop = last_segment(&target).to_string();
        let Some(rhs) = rhs else { return };
        let rhs_op = match strip(rhs) {
            Expression::BinaryOperator { binop, .. } => binop.token().token().to_string(),
            _ => String::new(),
        };
        // Client-controlled gains (`+=`, `x.Value + p`) are always reported;
        // decreases (`-=`, `x.Value - p * price`) need a check that rejects
        // values <= 0 (a negative amount is a gain); other changes need a
        // bounds check.
        let is_gain = compound_op == Some("+=") || (compound_op.is_none() && rhs_op == "+");
        let is_change = compound_op.is_some() || rhs_op == "+" || rhs_op == "-";
        let flows = self.flows_of(rhs);
        let subtracted: Vec<(String, bool)> = if compound_op == Some("-=") {
            flows.clone()
        } else if let Expression::BinaryOperator { lhs, binop, rhs: r } = strip(rhs)
            && binop.token().token().to_string() == "-"
            && compound_op.is_none()
            && compact(lhs.as_ref()) == target
        {
            self.flows_of(r)
        } else if compound_op.is_none()
            && let Some(n) = as_name(rhs)
            && let Some((from, _)) = self.decrements.get(n)
            && *from == target
        {
            // `local left = stock[id] - amount; stock[id] = left`.
            flows.clone()
        } else {
            Vec::new()
        };
        if flows.is_empty() {
            // RL005 counts `Health` changes and `.Value` increments as
            // state-changing even when no client argument reaches them:
            // `leaderstats.Coins.Value += 1000` in a handler without a limit
            // is free currency for anyone who fires the remote in a loop.
            match prop.as_str() {
                "Health" | "MaxHealth" => {
                    // Like `:TakeDamage()` on the sender: lowering the
                    // sender's own health (`player.Character.Humanoid.Health
                    // = 0`, a reset button) is not an abuse vector.
                    let root = target.split(['.', ':', '[']).next().unwrap_or_default();
                    let own = self.sender.as_deref() == Some(root);
                    let lowers = compound_op == Some("-=") || rhs_op == "-" || compact(rhs) == "0";
                    if !(own && lowers) {
                        self.mark_costly(&format!("{prop} change"), pos, false);
                    }
                }
                "Value" => {
                    let self_ref = compact(rhs).contains(target.as_str());
                    if compound_op.is_some() || (is_change && self_ref) {
                        self.mark_costly("value change", pos, false);
                    }
                }
                _ => {}
            }
            return;
        }
        for hit in flows {
            let decrease = subtracted.contains(&hit);
            match prop.as_str() {
                "Health" | "MaxHealth" => {
                    self.mark_costly(&format!("{prop} change"), pos, false);
                    self.sink(
                        hit,
                        &format!("`{target}`"),
                        pos,
                        SinkCond::Always,
                        Some(Level::Error),
                    );
                }
                "Value" => {
                    let leaderstats = target.to_ascii_lowercase().contains("leaderstats")
                        || target
                            .split(['.', '[', ':'])
                            .next()
                            .is_some_and(|r| self.stat_locals.contains(r));
                    if is_gain && (compound_op.is_some() || leaderstats) {
                        self.mark_costly("value change", pos, false);
                        // The same client amount taken from another counter
                        // first makes this a transfer, not a free gain.
                        let cond = if self.debited.contains(&hit.0) {
                            SinkCond::IfTransfer
                        } else {
                            SinkCond::Always
                        };
                        self.sink(
                            hit,
                            &format!("`{target}` (increment)"),
                            pos,
                            cond,
                            Some(Level::Error),
                        );
                    } else if is_change && (compound_op.is_some() || leaderstats) {
                        self.mark_costly("value change", pos, false);
                        if decrease {
                            self.debited.insert(hit.0.clone());
                            self.sink(
                                hit,
                                &format!("`{target}` (decrease)"),
                                pos,
                                SinkCond::IfNoLowerBound,
                                None,
                            );
                        } else {
                            self.sink(
                                hit,
                                &format!("`{target}` (change)"),
                                pos,
                                SinkCond::IfUnbounded,
                                None,
                            );
                        }
                    } else if leaderstats {
                        self.sink(
                            hit,
                            &format!("`{target}`"),
                            pos,
                            SinkCond::IfUnbounded,
                            None,
                        );
                    }
                }
                _ if MOVEMENT_PROPS.contains(&prop.as_str()) => {
                    self.sink(
                        hit,
                        &format!("`{target}`"),
                        pos,
                        SinkCond::IfUnbounded,
                        None,
                    );
                }
                // `stock[id] = stock[id] - amount`, `data.Coins -= cost`:
                // a decrease of server state (not of a client table).
                _ if decrease && state_target => {
                    self.sink(
                        hit,
                        &format!("`{target}` (decrease)"),
                        pos,
                        SinkCond::IfNoLowerBound,
                        None,
                    );
                }
                _ => {}
            }
        }
    }

    /// Whether the sender (or a local made from it) is named.
    fn names_sender(&self, names: &HashSet<String>) -> bool {
        self.sender.as_ref().is_some_and(|s| names.contains(s))
            || self.sender_locals.iter().any(|l| names.contains(l))
    }

    /// `T[id]` or `getX(id)` with a client argument as the key, in a table
    /// that does not belong to the sender: the client argument and the table.
    fn entity_source(&self, e: &Expression) -> Option<(String, String)> {
        match strip(e) {
            Expression::Var(Var::Expression(ve)) => {
                let suffixes: Vec<&Suffix> = ve.suffixes().collect();
                let Some(Suffix::Index(Index::Brackets { expression, .. })) = suffixes.last()
                else {
                    return None;
                };
                let key = self.param_of(expression)?;
                let mut names = referenced_names(e);
                names.remove(&key);
                if self.names_sender(&names) || names.iter().any(|n| self.tracked(n)) {
                    return None;
                }
                let text = compact(e);
                Some((key, text[..text.rfind('[')?].to_string()))
            }
            Expression::FunctionCall(fc) => {
                let chain = call_chain(fc);
                let [call] = chain.as_slice() else {
                    return None;
                };
                self.getter_key(call)
            }
            _ => None,
        }
    }

    /// `getRound(id)`, `Rounds.get(id)`: a lookup function of the project
    /// with a client argument first.
    fn getter_key(&self, call: &CallInfo) -> Option<(String, String)> {
        let last = last_segment(&call.callee).to_ascii_lowercase();
        if pure_call(&call.callee)
            || call.callee.contains(['(', '['])
            || !["get", "find", "fetch", "lookup", "resolve"]
                .iter()
                .any(|w| last.starts_with(w))
        {
            return None;
        }
        let args = arg_exprs(call.args);
        let key = self.param_of(args.first()?)?;
        let names = referenced_names(call.args);
        if self.names_sender(&names) || self.names_sender(&call.receiver_names) {
            return None;
        }
        Some((key, call.callee.clone()))
    }

    /// `T[id]` as the receiver or prefix of a use: the client argument and
    /// the table, when the table is not the sender's own.
    fn bracket_entity(&self, text: &str) -> Option<(String, String)> {
        let inner_end = text.strip_suffix(']')?;
        let open = inner_end.rfind('[')?;
        let (table, key) = (&inner_end[..open], &inner_end[open + 1..]);
        if table.is_empty() || !self.tracked(key) {
            return None;
        }
        let names: HashSet<String> = table
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if self.names_sender(&names) || names.iter().any(|n| self.tracked(n)) {
            return None;
        }
        Some((key.to_string(), table.to_string()))
    }

    /// The object an assignment target hangs off: `e.Field` of an entity
    /// local, or `T[id].Field`.
    fn entity_of_target(
        &self,
        ve: &full_moon::ast::VarExpression,
    ) -> Option<((String, String), Option<String>)> {
        let Prefix::Name(t) = ve.prefix() else {
            return None;
        };
        let n = ident(t)?;
        let suffixes: Vec<&Suffix> = ve.suffixes().collect();
        if let Some(src) = self.entity_locals.get(n)
            && matches!(suffixes.first(), Some(Suffix::Index(Index::Dot { .. })))
        {
            return Some((src.clone(), Some(n.to_string())));
        }
        if let Some(Suffix::Index(Index::Brackets { expression, .. })) = suffixes.first()
            && suffixes.len() >= 2
            && let Some(key) = self.param_of(expression)
            && !self.tracked(n)
            && !self.names_sender(&HashSet::from([n.to_string()]))
        {
            return Some(((key, n.to_string()), None));
        }
        None
    }

    /// A condition before `pos` that ties the client value `key` (or the
    /// object picked with it) to the sender, or names an ownership word.
    fn ownership_evidence(&self, key: &str, local: Option<&str>, pos: Pos) -> bool {
        let f = &self.facts[&self.canon(key)];
        if f.has(Chk::Owned) || f.has(Chk::Validated) {
            return true;
        }
        self.cond_refs.iter().any(|(at, names)| {
            *at < pos
                && (names.contains(key) || local.is_some_and(|l| names.contains(l)))
                && (self.names_sender(names)
                    || names.iter().any(|n| {
                        let l = n.to_ascii_lowercase();
                        OWNERSHIP_WORDS.iter().any(|w| l.contains(w))
                    }))
        })
    }

    /// Record a change of an object picked by a client value.
    fn entity_use(&mut self, src: (String, String), local: Option<String>, pos: Pos, what: String) {
        self.entity_uses.push(EntityUse {
            key: src.0,
            local,
            pos,
            what: format!("{what}, an entry of `{}`", src.1),
            equip: false,
        });
    }

    /// `local x = e` / `x = e` / loop variables: track aliases and derived
    /// locals of client values.
    fn bind_local(&mut self, n: &str, e: Option<&Expression>, via_field: bool) {
        if self.is_param(n) {
            return;
        }
        self.dead.remove(n);
        // `local copy = x`: a check of `copy` is a check of `x`.
        match e
            .and_then(as_name)
            .filter(|src| *src != n && self.tracked(src))
        {
            Some(src) => {
                let root = self.canon(src);
                self.copy_of.insert(n.to_string(), root);
            }
            None => {
                self.copy_of.remove(n);
            }
        }
        self.list_vars.remove(n);
        self.entity_locals.remove(n);
        self.stat_locals.remove(n);
        if let Some(e) = e {
            let text = compact(e).to_ascii_lowercase();
            if text.contains("leaderstats") && !text.ends_with(".value") {
                self.stat_locals.insert(n.to_string());
            }
        }
        let Some(e) = e else {
            self.aliases.remove(n);
            self.derived.remove(n);
            return;
        };
        if let Some(src) = self.entity_source(e) {
            self.entity_locals.insert(n.to_string(), src);
        }
        // `local n = clampQty(qty)`: the value of a function that returns its
        // argument carries the checks the function made.
        let (flows, ret_checks) = match self.ret_flows(e) {
            Some((f, c)) if !c.is_empty() => (f, c),
            _ => (self.flows_of(e), Vec::new()),
        };
        if flows.is_empty() {
            self.aliases.remove(n);
            self.alias_via_field.remove(n);
        } else {
            if via_field || flows.iter().any(|(_, f)| *f) {
                self.alias_via_field.insert(n.to_string());
            }
            self.aliases
                .insert(n.to_string(), flows.into_iter().map(|(p, _)| p).collect());
            self.facts.entry(n.to_string()).or_default();
            for c in ret_checks {
                self.mark_all(n, c);
            }
        }
        self.call_derived.remove(n);
        self.decrements.remove(n);
        self.dist_locals.remove(n);
        self.member_of.remove(n);
        {
            let text = compact(e);
            let root_end = text.find(['.', ':', '[']).unwrap_or(text.len());
            let (root, rest) = text.split_at(root_end);
            let finder = rest.starts_with(":FindFirstChild")
                || rest.starts_with(":WaitForChild")
                || (rest.starts_with('.') && !rest.contains(['(', ':']));
            if finder
                && self.is_param(root)
                && self.tracked(root)
                && rest.matches(':').count() <= 1
                && rest.matches('(').count() <= 1
            {
                self.member_of.insert(n.to_string(), root.to_string());
            }
        }
        {
            let text = compact(e);
            if text.contains(".Magnitude")
                || text.contains(".magnitude")
                || text.contains("DistanceFromCharacter")
            {
                let mut roots = HashSet::new();
                for r in referenced_names(e) {
                    self.loose_roots(&r, 0, &mut roots);
                }
                if !roots.is_empty() {
                    self.dist_locals.insert(n.to_string(), roots);
                }
            }
        }
        if let Expression::BinaryOperator { lhs, binop, rhs } = strip(e)
            && binop.token().token().to_string() == "-"
        {
            let sub = self.flows_of(rhs);
            if !sub.is_empty() && self.flows_of(lhs).is_empty() {
                self.decrements
                    .insert(n.to_string(), (compact(lhs.as_ref()), sub));
            }
        }
        if let Expression::FunctionCall(fc) = strip(e)
            && let Some(call) = call_chain(fc).last()
            && !pure_call(&call.callee)
        {
            let args: Vec<String> = arg_exprs(call.args)
                .iter()
                .filter_map(|a| self.param_of(a))
                .collect();
            if !args.is_empty() {
                self.call_derived.insert(n.to_string(), args);
            }
        }
        let refs = referenced_names(e);
        let parents: Vec<String> = refs
            .iter()
            .filter(|r| r.as_str() != n && (self.tracked(r) || self.derived.contains_key(*r)))
            .cloned()
            .collect();
        let from_sender = self.sender.as_ref().is_some_and(|s| refs.contains(s))
            || self.sender_locals.iter().any(|l| refs.contains(l));
        if parents.is_empty() {
            self.derived.remove(n);
            if from_sender {
                self.sender_locals.insert(n.to_string());
            }
        } else {
            self.derived.insert(n.to_string(), parents);
            self.sender_locals.remove(n);
        }
    }

    /// A call of a checker object (`C(x)`, `C:assert(x)`, `C:Check(x)`).
    fn checker_call(&self, call: &CallInfo) -> bool {
        let Some(checkers) = self.checkers else {
            return false;
        };
        match call.method.as_deref() {
            None => checkers.contains(&call.callee),
            Some(m) => {
                call.receiver_is_root
                    && call.root.as_ref().is_some_and(|r| checkers.contains(r))
                    && matches!(
                        m.to_ascii_lowercase().as_str(),
                        "assert"
                            | "check"
                            | "validate"
                            | "parse"
                            | "test"
                            | "is"
                            | "verify"
                            | "ensure"
                            | "expect"
                            | "matches"
                    )
            }
        }
    }

    /// `T[p]` reads are membership checks of `p`.
    fn finish_lookups(&mut self) {
        for (p, pos, end) in std::mem::take(&mut self.lookups) {
            if self.key_writes.contains(&pos) || self.dispatch_keys.contains(&pos) {
                continue;
            }
            for c in [Chk::Typed, Chk::Bounded, Chk::ValueBounded, Chk::Lower] {
                let r = match self.leaf_range(&p, c, pos) {
                    Some(r) => r,
                    None => Some((pos, end)),
                };
                if let Some(r) = r {
                    self.f(&p).c[c as usize].add(r);
                }
            }
        }
    }

    /// What a same-file function checks about each of its parameters, judged
    /// by its body (`None` when `callee` is not a function of this file).
    fn helper_checks(&self, callee: &str) -> Option<Vec<Vec<Chk>>> {
        if self.depth > 0 {
            return None;
        }
        let hb = resolve_helper(self.functions?, callee)?;
        let names: Vec<Option<String>> = hb
            .parameters()
            .iter()
            .map(|p| match p {
                Parameter::Name(t) => ident(t).map(str::to_string),
                _ => None,
            })
            .collect();
        const KINDS: [Chk; 9] = [
            Chk::Typed,
            Chk::NumberTyped,
            Chk::NumberChecked,
            Chk::Finite,
            Chk::Bounded,
            Chk::ValueBounded,
            Chk::Lower,
            Chk::Owned,
            Chk::Distance,
        ];
        let mut out = Vec::new();
        for n in &names {
            let Some(n) = n else {
                out.push(Vec::new());
                continue;
            };
            let mut h = HandlerAnalysis::new(self.cfg, None, vec![n.clone()]);
            h.depth = self.depth + 1;
            hb.visit(&mut h);
            h.finish_lookups();
            let f = &h.facts[n];
            out.push(KINDS.iter().copied().filter(|c| f.has(*c)).collect());
        }
        Some(out)
    }

    /// Names a check of `p` also establishes facts about: the argument it
    /// was copied or computed from.
    fn names_for(&self, p: &str) -> Vec<String> {
        let mut roots = HashSet::new();
        self.loose_roots(p, 0, &mut roots);
        roots.insert(self.canon(p));
        roots.insert(p.to_string());
        roots.into_iter().collect()
    }

    /// Facts a condition implies in a region where it is known to be `t`
    /// (`or` of failures when `t` is false, `and` of successes when true).
    /// Understood leaves are recorded in `leaves` with their own truth value.
    fn implied(
        &self,
        e: &Expression,
        t: bool,
        leaves: &mut Vec<(Pos, bool, Vec<Pos>)>,
    ) -> BTreeSet<(String, Sig)> {
        let e = strip(e);
        if let Some(inner) = negated(e) {
            return self.implied(inner, !t, leaves);
        }
        if let Expression::BinaryOperator { lhs, binop, rhs } = e {
            let op = binop.token().token().to_string();
            if op == "and" || op == "or" {
                let a = self.implied(lhs, t, leaves);
                let b = self.implied(rhs, t, leaves);
                return if (op == "and") == t {
                    a.union(&b).cloned().collect()
                } else {
                    a.intersection(&b).cloned().collect()
                };
            }
        }
        match self.leaf_sigs(e, t) {
            Some((sigs, extra)) => {
                leaves.push((pos_of(e), t, extra));
                sigs
            }
            None => BTreeSet::new(),
        }
    }

    /// The facts one condition leaf implies when it is `t`. `None` for
    /// leaves that are not understood (their checks keep the plain rule:
    /// valid from the check to the end of its block).
    fn leaf_sigs(&self, e: &Expression, t: bool) -> Option<LeafSigs> {
        let mut out: BTreeSet<(String, Sig)> = BTreeSet::new();
        let mut extra: Vec<Pos> = Vec::new();
        let add = |this: &Self, p: &str, sig: Sig, out: &mut BTreeSet<(String, Sig)>| {
            for n in this.names_for(p) {
                out.insert((this.canon(&n), sig));
            }
        };
        if let Some(valid_when) = self.admin_leaf(e, t) {
            if valid_when {
                out.insert(("<admin>".to_string(), Sig::Admin));
            }
            return Some((out, extra));
        }
        match e {
            Expression::BinaryOperator { lhs, binop, rhs } => {
                let op = binop.token().token().to_string();
                if !matches!(op.as_str(), "<" | ">" | "<=" | ">=" | "==" | "~=") {
                    return None;
                }
                // `not typeof(x) == "T"` is the broken guard of RL001.
                if negated(lhs).is_some() || negated(rhs).is_some() {
                    return None;
                }
                if matches!(op.as_str(), "==" | "~=") {
                    let eq = (op == "==") == t;
                    let mut classified = false;
                    for (side, other) in
                        [(lhs.as_ref(), rhs.as_ref()), (rhs.as_ref(), lhs.as_ref())]
                    {
                        // `T[x] == nil` / `T[x] ~= nil`: membership.
                        if let Some((key, key_pos)) = bracket_key(side)
                            && let Some(p) = self.param_of(key)
                            && matches!(literal(other), Some(Literal::Nil))
                        {
                            classified = true;
                            extra.push(key_pos);
                            if !eq {
                                add(self, &p, Sig::Eq, &mut out);
                            }
                            continue;
                        }
                        let ps = self.params_in(side);
                        if ps.is_empty() {
                            continue;
                        }
                        classified = true;
                        let other_text = compact(other);
                        let side_is_type_call = matches!(strip(side), Expression::FunctionCall(fc)
                            if matches!(compact(fc.prefix()).as_str(), "typeof" | "type"));
                        let direct = self.param_of(side);
                        let other_sender = self.sender_based(other);
                        let zero_div_zero = other_text == "0/0";
                        for p in ps {
                            let is_direct = direct.as_deref() == Some(p.as_str());
                            match literal(other) {
                                Some(Literal::Nil) => {}
                                Some(Literal::Str(_)) if side_is_type_call => {
                                    if eq {
                                        add(self, &p, Sig::Type, &mut out);
                                    }
                                }
                                Some(_) => {
                                    if is_direct && eq {
                                        add(self, &p, Sig::Eq, &mut out);
                                    }
                                }
                                None => {
                                    if other_text.contains("math.huge") {
                                        if !eq {
                                            add(self, &p, Sig::Finite, &mut out);
                                        }
                                    } else if side_is_type_call {
                                        if eq {
                                            add(self, &p, Sig::Type, &mut out);
                                        }
                                    } else if let (Some(a), Some(b)) =
                                        (self.param_of(lhs), self.param_of(rhs))
                                        && a == b
                                    {
                                        // `x ~= x` is false only for numbers
                                        // that are not NaN.
                                        if eq {
                                            add(self, &a, Sig::Finite, &mut out);
                                        }
                                    } else if is_direct && !zero_div_zero {
                                        if eq {
                                            add(self, &p, Sig::Eq, &mut out);
                                        }
                                    } else if other_sender && eq {
                                        add(self, &p, Sig::Own, &mut out);
                                    }
                                }
                            }
                        }
                        // `x == math.floor(x)` holds only for non-NaN numbers.
                        if eq {
                            for (side, other) in
                                [(lhs.as_ref(), rhs.as_ref()), (rhs.as_ref(), lhs.as_ref())]
                            {
                                if let Some(a) = self.floor_idiom(side, other) {
                                    add(self, &a, Sig::Finite, &mut out);
                                }
                            }
                        }
                        // `x % k == 0` and `x - x == 0` hold only for finite numbers.
                        if number_literal(other) == Some(0.0)
                            && eq
                            && let Expression::BinaryOperator {
                                lhs: m_lhs,
                                binop: m_op,
                                rhs: m_rhs,
                            } = strip(side)
                        {
                            let mop = m_op.token().token().to_string();
                            if mop == "%"
                                && number_literal(m_rhs).is_some_and(|k| k != 0.0 && k.is_finite())
                                && let Some(p) = self.param_of(m_lhs)
                            {
                                add(self, &p, Sig::Finite, &mut out);
                            }
                            if mop == "-"
                                && let (Some(a), Some(b)) =
                                    (self.param_of(m_lhs), self.param_of(m_rhs))
                                && a == b
                            {
                                add(self, &a, Sig::Finite, &mut out);
                            }
                        }
                    }
                    return classified.then_some((out, extra));
                }
                // Ordering comparison: the constraint that holds when it is `t`.
                let mut classified = false;
                for (side, other, on_left) in [
                    (lhs.as_ref(), rhs.as_ref(), true),
                    (rhs.as_ref(), lhs.as_ref(), false),
                ] {
                    let ps = self.params_in(side);
                    if ps.is_empty() {
                        continue;
                    }
                    classified = true;
                    let oriented = if on_left {
                        op.clone()
                    } else {
                        mirror_cmp(&op).to_string()
                    };
                    let eff = if t {
                        oriented
                    } else {
                        negate_cmp(&oriented).to_string()
                    };
                    let upper = matches!(eff.as_str(), "<" | "<=");
                    let text = compact(side);
                    let dist = text.contains(".Magnitude")
                        || text.contains(".magnitude")
                        || text.contains("DistanceFromCharacter");
                    let huge = compact(other).contains("math.huge");
                    // `local d = offset.Magnitude` then `d < 20`: the local
                    // is a distance of every client value it was computed from.
                    let dist_roots: Vec<String> = referenced_names(side)
                        .iter()
                        .filter_map(|n| self.dist_locals.get(n))
                        .flatten()
                        .cloned()
                        .collect();
                    for p in ps {
                        if upper {
                            add(self, &p, Sig::Upper, &mut out);
                            if dist {
                                add(self, &p, Sig::Dist, &mut out);
                            }
                            for r in &dist_roots {
                                add(self, r, Sig::Dist, &mut out);
                            }
                        } else {
                            add(self, &p, Sig::Lower, &mut out);
                        }
                        // An ordering comparison that is true is false for NaN:
                        // `if x >= 1 and x <= 10 then ... end` accepts no NaN.
                        if huge || t {
                            add(self, &p, Sig::Finite, &mut out);
                        }
                    }
                }
                classified.then_some((out, extra))
            }
            Expression::FunctionCall(fc) => {
                let chain = call_chain(fc);
                let [call] = chain.as_slice() else {
                    return None;
                };
                let args = arg_exprs(call.args);
                let last = last_segment(&call.callee).to_string();
                let arg_params = self.params_in(call.args);
                match call.callee.as_str() {
                    "typeof" | "type" | "assert" => return None,
                    "math.isfinite" => {
                        if t {
                            for p in &arg_params {
                                add(self, p, Sig::Finite, &mut out);
                            }
                        }
                        return Some((out, extra));
                    }
                    "tonumber" => {
                        if t {
                            for p in &arg_params {
                                add(self, p, Sig::Type, &mut out);
                            }
                        }
                        return Some((out, extra));
                    }
                    // `table.find(serverList, x)` is a membership check.
                    "table.find" if args.first().is_some_and(|l| self.params_in(*l).is_empty()) => {
                        let (key, key_pos) = bracket_key(e)?;
                        let p = self.param_of(key)?;
                        extra.push(key_pos);
                        if t {
                            add(self, &p, Sig::Eq, &mut out);
                        }
                        return Some((out, extra));
                    }
                    _ => {}
                }
                if call.method.as_deref() == Some("IsA") {
                    if t {
                        for p in self.facts.keys() {
                            if call.receiver_names.contains(p) && self.tracked(p) {
                                add(self, p, Sig::Type, &mut out);
                            }
                        }
                    }
                    return Some((out, extra));
                }
                if OWNERSHIP_METHODS.contains(&last.as_str()) {
                    if t && !world_ownership(call, &args) {
                        let mut named: Vec<String> = arg_params.clone();
                        named.extend(
                            self.facts
                                .keys()
                                .filter(|p| call.receiver_names.contains(*p) && self.tracked(p))
                                .cloned(),
                        );
                        for p in named {
                            add(self, &p, Sig::Own, &mut out);
                        }
                    }
                    return Some((out, extra));
                }
                if !self.cfg.is_validator(&call.callee)
                    && let Some(h) = self.helper_checks(&call.callee)
                {
                    if t {
                        for (i, a) in args.iter().enumerate() {
                            if let (Some(p), Some(checks)) = (self.projected(a), h.get(i)) {
                                for c in checks {
                                    for sig in sigs_of_check(*c) {
                                        add(self, &p, *sig, &mut out);
                                    }
                                }
                            }
                        }
                    }
                    return Some((out, extra));
                }
                let is_t_lib = call.callee.starts_with("t.") && call.method.is_none();
                let is_validator = self.cfg.is_validator(&call.callee)
                    || self.checker_call(call)
                    || (call.method.is_none() || !call.receiver_is_root)
                        && validator_by_name(&last)
                        && !is_t_lib;
                if is_t_lib || is_validator {
                    if t {
                        let mut named = arg_params.clone();
                        if args.iter().any(|a| is_varargs(a)) {
                            named.extend(self.vararg_params.iter().cloned());
                        }
                        for p in &named {
                            add(self, p, Sig::Call, &mut out);
                        }
                    }
                    return Some((out, extra));
                }
                None
            }
            Expression::Var(Var::Expression(_)) => {
                // `if not Items[x] then return end`: membership.
                let (key, key_pos) = bracket_key(e)?;
                let p = self.param_of(key)?;
                extra.push(key_pos);
                if t {
                    add(self, &p, Sig::Eq, &mut out);
                }
                Some((out, extra))
            }
            _ => None,
        }
    }

    /// A leaf that checks the sender's rights: `Some(true)` when it passes in
    /// the region where the leaf is `t`. `None` for other leaves.
    fn admin_leaf(&self, e: &Expression, t: bool) -> Option<bool> {
        let sender_ref = {
            let names = referenced_names(e);
            self.sender.as_ref().is_some_and(|s| names.contains(s))
                || self.sender_locals.iter().any(|l| names.contains(l))
                || compact(e).contains("game.CreatorId")
        };
        if !sender_ref || !self.params_in(e).is_empty() {
            return None;
        }
        // A same-file function is admin-like when its body checks rights.
        if let Expression::FunctionCall(fc) = e
            && let [call] = call_chain(fc).as_slice()
            && let Some(f) = self.functions
            && let Some(hb) = resolve_helper(f, &call.callee)
        {
            return any_ident(hb.block(), rights_word).then_some(t);
        }
        if !any_ident(e, rights_word) {
            return None;
        }
        match e {
            Expression::BinaryOperator { lhs, binop, rhs } => {
                let op = binop.token().token().to_string();
                match op.as_str() {
                    "==" | "~=" => Some((op == "==") == t),
                    "<" | ">" | "<=" | ">=" => {
                        // The side that carries the rights (rank, level).
                        let rights_left = any_ident(lhs.as_ref(), rights_word);
                        let oriented = if rights_left {
                            op.clone()
                        } else {
                            mirror_cmp(&op).to_string()
                        };
                        let eff = if t {
                            oriented
                        } else {
                            negate_cmp(&oriented).to_string()
                        };
                        let _ = rhs;
                        Some(matches!(eff.as_str(), ">" | ">="))
                    }
                    _ => None,
                }
            }
            _ => Some(t),
        }
    }

    /// Register the leaves of the condition of `node` when it is a guard:
    /// an early exit (`if bad then return end`), a positive branch or an
    /// `else` that leaves. Conditions with `elseif` and branches that repair
    /// the value (`if typeof(x) ~= "number" then x = 0 end`) keep the plain
    /// rule.
    fn guard_if(&mut self, node: &If) {
        if node.else_if().is_some() {
            return;
        }
        let enclosing = self.block_ends.last().copied().unwrap_or(ALL.1);
        let else_block = node.else_block();
        // `if v:IsDescendantOf(t) then ...; return true end`: a block that
        // exits is a reject branch, unless the condition only establishes a
        // check when it is true; then it is the accepting branch (it guards
        // its own block, not what follows).
        let accepting_exit = exits(node.block()) && else_block.is_none() && {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            let rejecting = self.implied(node.condition(), false, &mut a);
            let accepting = self.implied(node.condition(), true, &mut b);
            rejecting.is_empty() && !accepting.is_empty()
        };
        let (truth, end) = if accepting_exit {
            (true, range_of(node.block()).1)
        } else if exits(node.block()) {
            (false, enclosing)
        } else if else_block.is_some_and(exits) {
            (true, enclosing)
        } else {
            let repaired = |b: &Block| {
                let mut a = AssignedNames::default();
                b.visit(&mut a);
                a.0.iter().any(|n| self.tracked(n))
            };
            if repaired(node.block()) || else_block.is_some_and(repaired) {
                return;
            }
            (true, range_of(node.block()).1)
        };
        self.register_guard(node.condition(), truth, end);
    }

    fn register_guard(&mut self, cond: &Expression, truth: bool, end: Pos) {
        let mut leaves = Vec::new();
        let allowed = std::rc::Rc::new(self.implied(cond, truth, &mut leaves));
        let (cs, ce) = range_of(cond);
        for (v, sig) in allowed.iter() {
            if *sig == Sig::Finite {
                self.finite_conds.push((v.clone(), cs, ce));
            }
        }
        if allowed.iter().any(|(_, s)| *s == Sig::Admin)
            && let Some(start) = leaves.iter().map(|l| l.0).min()
        {
            self.admin.add((start, end));
        }
        for (pos, truth, extra) in leaves {
            for at in std::iter::once(pos).chain(extra) {
                self.leaves.insert(
                    at,
                    LeafCtx {
                        allowed: allowed.clone(),
                        end,
                        truth,
                    },
                );
            }
        }
    }

    /// A comparison through `.Magnitude` (or `DistanceFromCharacter`) is a
    /// hit-range check of every client value it is computed from.
    fn distance_check(&mut self, side: &Expression, leaf: Pos) {
        let text = compact(side);
        let mut roots = HashSet::new();
        // A distance from a fixed world point (`workspace.Spawn.Position`)
        // says nothing about the sender's reach.
        let names = referenced_names(side);
        let sender_ref = self.sender.as_ref().is_some_and(|s| names.contains(s))
            || self.sender_locals.iter().any(|l| names.contains(l));
        if (text.contains("workspace.") || text.contains("game.")) && !sender_ref {
            return;
        }
        // `local dist = (target.Position - root.Position).Magnitude`, then
        // `if dist > 12 then return end`.
        for n in referenced_names(side) {
            if let Some(from) = self.dist_locals.get(&n) {
                roots.extend(from.iter().cloned());
            }
        }
        if text.contains(".Magnitude")
            || text.contains(".magnitude")
            || text.contains("DistanceFromCharacter")
        {
            for n in referenced_names(side) {
                self.loose_roots(&n, 0, &mut roots);
            }
        }
        if roots.is_empty() {
            return;
        }
        for p in roots {
            self.mark(&p, Chk::Distance, leaf);
        }
    }
}

impl Visitor for HandlerAnalysis<'_> {
    fn visit_block(&mut self, b: &Block) {
        self.scopes.push(Vec::new());
        let end = self.loop_end.take().unwrap_or(range_of(b).1);
        self.block_ends.push(end);
        self.blocks.push(range_of(b));
    }

    fn visit_block_end(&mut self, _: &Block) {
        self.block_ends.pop();
        // Locals of the block go out of scope: a later use of the name is
        // another variable (or a global).
        // Aliases are kept for reporting (sinks resolve them later); the name
        // itself stops being tracked unless it shadowed an outer alias.
        let Some(scope) = self.scopes.pop() else {
            return;
        };
        if self.scopes.is_empty() {
            return;
        }
        for sh in scope.into_iter().rev() {
            match sh.alias {
                Some(a) => {
                    self.aliases.insert(sh.name.clone(), a);
                    self.dead.remove(&sh.name);
                }
                None => {
                    if self.vararg_params.contains(&sh.name) {
                        // Back to the state before the block's declaration.
                        if sh.was_dead {
                            self.dead.insert(sh.name.clone());
                        } else {
                            self.dead.remove(&sh.name);
                        }
                    } else if self.is_param(&sh.name) {
                        // A client argument shadowed in this block is back.
                        if sh.was_dead {
                            self.dead.insert(sh.name.clone());
                        } else {
                            self.dead.remove(&sh.name);
                        }
                    } else {
                        self.dead.insert(sh.name.clone());
                    }
                }
            }
            if let Some(d) = sh.derived {
                self.derived.insert(sh.name.clone(), d);
            }
            if sh.via_field {
                self.alias_via_field.insert(sh.name);
            }
        }
    }

    fn visit_function_call(&mut self, fc: &FunctionCall) {
        let suffixes: Vec<&Suffix> = fc.suffixes().collect();
        // Uses rooted at a client value: `p:Method()`, `p.Child:Method()`.
        // A member of a client-chosen Instance (`local hum =
        // target:FindFirstChildOfClass("Humanoid")`) is that client value.
        let member_root = if let Prefix::Name(t) = fc.prefix()
            && let Some(n) = ident(t)
            && !self.tracked(n)
        {
            self.member_of.get(n).cloned()
        } else {
            None
        };
        if let Prefix::Name(t) = fc.prefix()
            && let Some(n) = member_root
                .as_deref()
                .or_else(|| ident(t).filter(|n| self.tracked(n)))
            && !suffixes.is_empty()
        {
            let n = n.to_string();
            self.rooted_use(&n, suffixes.first().copied(), pos_of(fc));
            for s in &suffixes {
                if let Suffix::Call(Call::MethodCall(mc)) = s {
                    let m = mc.name().token().to_string();
                    let pos = pos_of(*s);
                    if !pure_method(&m) {
                        self.escaped.insert(n.clone());
                    }
                    if matches!(m.as_str(), "TakeDamage" | "BreakJoints") {
                        let f = self.f(&n);
                        f.instance_evidence = true;
                        f.hostiles.push((pos, format!("`:{m}()`")));
                    } else if matches!(m.as_str(), "Kick" | "LoadCharacter") {
                        let f = self.f(&n);
                        f.instance_evidence = true;
                        if f.player_action.is_none() {
                            f.player_action = Some((pos, format!("`:{m}()`")));
                        }
                    } else if MUTATING_METHODS.contains(&m.as_str()) {
                        let f = self.f(&n);
                        // Only Instances have these methods.
                        f.instance_evidence = true;
                        f.mutations.push((pos, format!("`:{m}()`")));
                    }
                    if OWNERSHIP_METHODS.contains(&m.as_str())
                        && !within(pos_of(fc), &self.void_ranges)
                        && !(m == "IsDescendantOf" && mc_first_arg(s).is_some_and(world_root))
                    {
                        self.mark(&n, Chk::Owned, pos_of(fc));
                    }
                }
            }
        }
        // Lookups `Items[p]` inside a call chain.
        for (i, s) in suffixes.iter().enumerate() {
            if let Suffix::Index(Index::Brackets { expression, .. }) = s {
                // `obj[name](...)`: the client chooses which member is called.
                if let Some(p) = self.param_of(expression)
                    && matches!(
                        suffixes.get(i + 1),
                        Some(Suffix::Call(Call::AnonymousCall(_)))
                    )
                    && !within(pos_of(expression.as_ref()), &self.void_ranges)
                {
                    let obj = format!(
                        "{}{}",
                        compact(fc.prefix()),
                        suffixes[..i]
                            .iter()
                            .map(|s| compact(*s))
                            .collect::<String>()
                    );
                    let with_self = match suffixes.get(i + 1) {
                        Some(Suffix::Call(Call::AnonymousCall(args))) => {
                            arg_exprs(args).first().is_some_and(|a| compact(*a) == obj)
                        }
                        _ => false,
                    };
                    self.dispatch_sink(&p, pos_of(fc), with_self);
                    continue;
                }
                if let Some(p) = self.param_of(expression) {
                    let end = self.block_ends.last().copied().unwrap_or(ALL.1);
                    if !within(pos_of(expression.as_ref()), &self.void_ranges) {
                        self.lookups.push((p, pos_of(expression.as_ref()), end));
                    }
                } else {
                    // A key computed from a client value (`self["Get" ..
                    // action]`) picks any member: not a membership check.
                    self.escape(expression);
                }
            }
        }

        let mut getter_prev: Option<(String, (String, String))> = None;
        for call in call_chain(fc) {
            let last = last_segment(&call.callee).to_string();
            let args = arg_exprs(call.args);
            // A server object picked by a client value and changed with
            // client data (`Rounds[id]:Play(move)`, `getRound(id):Play(move)`).
            if call.method.is_none() {
                getter_prev = self
                    .getter_key(&call)
                    .map(|k| (format!("{}()", call.callee), k));
            } else if let (Some(m), Some((recv, _))) =
                (call.method.as_deref(), call.callee.rsplit_once(':'))
            {
                let src = self
                    .entity_locals
                    .get(recv)
                    .map(|s| (s.clone(), Some(recv.to_string())))
                    .or_else(|| {
                        getter_prev
                            .as_ref()
                            .filter(|(p, _)| p == recv)
                            .map(|(_, k)| (k.clone(), None))
                    })
                    .or_else(|| self.bracket_entity(recv).map(|k| (k, None)));
                if let Some((src, local)) = src
                    && !follow::builtin_method(m)
                {
                    let arg_names = referenced_names(call.args);
                    let payload = args
                        .iter()
                        .flat_map(|a| self.flows_of(a))
                        .any(|(n, _)| self.canon(&n) != self.canon(&src.0));
                    if payload && !self.names_sender(&arg_names) {
                        self.entity_use(src, local, call.pos, format!("`:{m}()` with client data"));
                    }
                }
                getter_prev = None;
            }
            // `player:SetAttribute("EquippedSkin", skin)`.
            if call.method.as_deref() == Some("SetAttribute")
                && call.root.as_ref().is_some_and(|r| {
                    self.sender.as_ref() == Some(r) || self.sender_locals.contains(r)
                })
                && let Some(name) = args.first().and_then(|a| string_literal(a))
                && EQUIP_WORDS
                    .iter()
                    .any(|w| name.to_ascii_lowercase().contains(w))
                && let Some(value) = args.get(1)
            {
                for (n, _) in self.flows_of(value) {
                    for (root, _) in self.roots(&n) {
                        self.entity_uses.push(EntityUse {
                            key: root,
                            local: None,
                            pos: call.pos,
                            what: format!("`:SetAttribute(\"{name}\", ...)` on the sender"),
                            equip: true,
                        });
                    }
                }
            }
            // Checks inside `print(...)`, an `assert` message or a broken
            // guard do not count.
            let void = within(call.pos, &self.void_ranges);
            match call.callee.as_str() {
                "print" | "warn" | "error" => self.void_ranges.push(range_of(call.args)),
                "assert" => {
                    for a in args.iter().skip(1) {
                        self.void_ranges.push(range_of(*a));
                    }
                }
                _ => {}
            }
            // A call that receives the sender together with the client's
            // object (`validateTag(player, humanoid, rayResult)`) is read as
            // an ownership check by the entity detection.
            if !void && args.len() >= 2 {
                self.cond_refs.push((call.pos, referenced_names(call.args)));
            }
            let arg_params = self.params_in(call.args);
            let direct_args: Vec<String> = args.iter().filter_map(|e| self.param_of(e)).collect();
            if call.callee == "assert"
                && let Some(first) = args.first()
            {
                self.cond_ranges.push(range_of(*first));
                self.cond_refs
                    .push((pos_of(*first), referenced_names(*first)));
                let end = self.block_ends.last().copied().unwrap_or(ALL.1);
                self.register_guard(first, true, end);
            }
            if !pure_call(&call.callee) && !call.callee.contains(['(', '[']) {
                self.plain_calls.push((call.callee.clone(), pos_of(fc)));
            }
            if call.method.is_none()
                && let Some((p, key, obj)) = self.dispatch_locals.get(&call.callee).cloned()
            {
                self.dispatch_keys.insert(key);
                let with_self = arg_exprs(call.args)
                    .first()
                    .is_some_and(|a| compact(*a) == obj);
                self.dispatch_sink(&p, pos_of(fc), with_self);
            }
            if (call.callee == "rawget"
                || (call.callee == "table.find"
                    && args.first().is_some_and(|l| self.params_in(*l).is_empty())))
                && let Some(key) = args.get(1)
                && let Some(p) = self.param_of(key)
            {
                let end = self.block_ends.last().copied().unwrap_or(ALL.1);
                self.lookups.push((p, pos_of(*key), end));
            }

            // Damage applied to the sender's own character is not an abuse vector.
            let hits_sender = last == "TakeDamage"
                && self.sender.as_ref().is_some_and(|s| {
                    call.receiver_names.contains(s) || referenced_names(call.args).contains(s)
                });
            if (COSTLY_CALLS.contains(&last.as_str()) && !hits_sender)
                || call.callee == "Instance.new"
            {
                let creation = call.callee == "Instance.new" || last == "Clone";
                self.mark_costly(&format!("{}()", call.callee), call.pos, creation);
            }
            // A time call only counts when it is not merely logged.
            if !void && self.cfg.is_rate_limiter(&call.callee) {
                self.rate_at.push(call.pos);
            } else if !void
                && (TIME_CALLS.contains(&call.callee.as_str()) || last == "GetServerTimeNow")
            {
                self.time_at.push(call.pos);
            }

            // Validation-like calls.
            let leaf = pos_of(fc);
            let is_t_lib = call.callee.starts_with("t.") && call.method.is_none();
            // A same-file function is judged by what its body checks, not by
            // its name (`isValid` that returns true checks nothing).
            let helper = if self.cfg.is_validator(&call.callee) {
                None
            } else {
                self.helper_checks(&call.callee)
            };
            let is_validator = helper.is_none()
                && (self.cfg.is_validator(&call.callee)
                    || self.checker_call(&call)
                    || (call.method.is_none() || !call.receiver_is_root)
                        && validator_by_name(&last)
                        && !is_t_lib);
            if !void {
                let first_arg = args.first().map(|a| self.params_in(*a)).unwrap_or_default();
                if let Some(h) = &helper {
                    for (i, a) in args.iter().enumerate() {
                        if let (Some(p), Some(checks)) = (self.projected(a), h.get(i)) {
                            for c in checks {
                                self.mark(&p, *c, leaf);
                            }
                        }
                    }
                }
                for p in &arg_params {
                    match call.callee.as_str() {
                        "typeof" | "type" => self.mark_typed(p, leaf),
                        "assert" if first_arg.contains(p) => self.mark_typed(p, leaf),
                        "tonumber" => {
                            self.mark_typed(p, leaf);
                            self.mark(p, Chk::NumberTyped, leaf);
                        }
                        "math.isfinite" => self.mark(p, Chk::Finite, leaf),
                        // `math.min(r, -q + r)` limits nothing: a bound needs
                        // an argument free of client values.
                        "math.min" | "math.max"
                            if args.iter().all(|a| !self.params_in(*a).is_empty()) => {}
                        "math.clamp" | "math.min" | "math.max" => {
                            let direct = direct_args.contains(p);
                            let lower = match call.callee.as_str() {
                                "math.clamp" => args
                                    .get(1)
                                    .and_then(|a| number_literal(a))
                                    .is_some_and(|l| l > 0.0),
                                "math.max" => args
                                    .iter()
                                    .filter_map(|a| number_literal(a))
                                    .any(|l| l > 0.0),
                                _ => false,
                            };
                            self.mark(p, Chk::Bounded, leaf);
                            if direct {
                                self.mark(p, Chk::ValueBounded, leaf);
                            }
                            if lower {
                                self.mark(p, Chk::Lower, leaf);
                            }
                        }
                        _ => {}
                    }
                    if is_t_lib || is_validator {
                        self.validate_as(p, is_validator || t_checks_number(&call.callee), leaf);
                        if is_validator || t_checks_lower(&call.callee) {
                            self.mark(p, Chk::Lower, leaf);
                        }
                    }
                    if OWNERSHIP_METHODS.contains(&last.as_str()) && !world_ownership(&call, &args)
                    {
                        self.mark(p, Chk::Owned, leaf);
                    }
                }
                // `check(...)`: the locals unpacked from `...` are validated.
                if (is_t_lib || is_validator) && args.iter().any(|a| is_varargs(a)) {
                    for p in self.vararg_params.clone() {
                        self.validate_as(&p, true, leaf);
                        self.mark(&p, Chk::Lower, leaf);
                    }
                }
            }
            if OWNERSHIP_METHODS.contains(&last.as_str()) && !void && !world_ownership(&call, &args)
            {
                for p in self.facts.keys().cloned().collect::<Vec<_>>() {
                    if call.receiver_names.contains(&p) {
                        self.mark(&p, Chk::Owned, leaf);
                    }
                }
            }
            for p in &direct_args {
                if call.callee.starts_with("math.") && call.callee != "math.isfinite" {
                    self.use_direct(p, call.pos, "passed to a math function");
                    self.use_numeric(p, call.pos);
                }
            }

            // Sinks: only values that flow (not lookups) count.
            let method = call.method.as_deref().unwrap_or("");
            let flows: Vec<(String, bool)> = {
                let mut v: Vec<(String, bool)> =
                    args.iter().flat_map(|e| self.flows_of(e)).collect();
                v.sort();
                v.dedup();
                v
            };
            if !pure_call(&call.callee) && !(call.method.is_some() && pure_method(method)) {
                // Sending a value back to clients (`:FireClient`) does not
                // keep it on the server.
                let to_clients = method.starts_with("Fire");
                let writer = state_writer_name(last_segment(&call.callee));
                for (n, _) in &flows {
                    self.escaped.insert(n.clone());
                    if !to_clients {
                        self.stored.insert(n.clone());
                        if writer {
                            self.kept.insert(n.clone());
                        }
                    }
                }
            }
            // A client-chosen class name or module path.
            let first_flows: Vec<(String, bool)> =
                args.first().map(|a| self.flows_of(a)).unwrap_or_default();
            if matches!(call.callee.as_str(), "Instance.new" | "require") {
                let what = if call.callee == "require" {
                    "`require()` as its module path"
                } else {
                    "`Instance.new()` as its class name"
                };
                for hit in first_flows {
                    self.sink(hit, what, call.pos, SinkCond::IfUnbounded, None);
                }
            }
            // Relaying client data to every player is amplification.
            if method == "FireAllClients" && !flows.is_empty() {
                self.mark_costly("relay to all clients", call.pos, false);
            }
            let custom = self.cfg.custom_sink(&call.callee);
            if custom.is_some() {
                self.mark_costly(&format!("{}()", call.callee), call.pos, false);
            }
            for hit in flows.iter().cloned() {
                if let Some(kind) = custom {
                    let (cond, level) = match kind {
                        SinkKind::Always => (SinkCond::Always, Some(Level::Error)),
                        SinkKind::Decrease => (SinkCond::IfNoLowerBound, None),
                        SinkKind::Bounded => (SinkCond::IfBounds, None),
                    };
                    self.sink(hit, &format!("`{}()`", call.callee), call.pos, cond, level);
                } else if method == "TakeDamage" {
                    self.sink(
                        hit,
                        "`:TakeDamage()`",
                        call.pos,
                        SinkCond::Always,
                        Some(Level::Error),
                    );
                } else if DATASTORE_WRITES.contains(&method) {
                    self.sink(
                        hit,
                        &format!("DataStore `:{method}()`"),
                        call.pos,
                        SinkCond::IfUnbounded,
                        None,
                    );
                } else if call.method.is_some()
                    && call
                        .receiver_names
                        .iter()
                        .any(|n| n.contains("Marketplace"))
                {
                    self.sink(
                        hit,
                        &format!("`MarketplaceService:{method}()`"),
                        call.pos,
                        SinkCond::IfUnbounded,
                        Some(Level::Note),
                    );
                } else if MOVEMENT_METHODS.contains(&method) {
                    self.sink(
                        hit,
                        &format!("`:{method}()`"),
                        call.pos,
                        SinkCond::IfUnbounded,
                        None,
                    );
                }
            }
            if method == "Destroy" && !call.receiver_is_root {
                for p in self.params.clone() {
                    if call.receiver_names.contains(&p) && call.root.as_deref() != Some(p.as_str())
                    {
                        self.sink(
                            (p, false),
                            "`:Destroy()` on an instance chosen by the client",
                            call.pos,
                            SinkCond::IfUnboundedAndUnowned,
                            None,
                        );
                    }
                }
            }
            // Actions on another player chosen by the client.
            let player_arg = match method {
                "BanAsync" => Some(None),
                m => teleport_player_arg(m).map(Some),
            };
            if let Some(at) = player_arg {
                let names: HashSet<String> = match at {
                    Some(i) => args
                        .get(i)
                        .map(|a| referenced_names(*a))
                        .unwrap_or_default(),
                    None => referenced_names(call.args),
                };
                for p in self.params.clone() {
                    if names.contains(&p) {
                        let f = self.f(&p);
                        if f.player_action.is_none() {
                            f.player_action = Some((call.pos, format!("`:{method}()`")));
                        }
                    }
                }
            }
            // Calls that may be helpers of this script or of a required
            // module (followed, see `follow`). A method called on an object
            // (`Rounds[id]:MakeMove(m)`) is looked up by its name.
            if !pure_call(&call.callee)
                && (!call.callee.contains(['(', '[']) || call.method.is_some())
            {
                let per_arg: Vec<Vec<(String, bool)>> =
                    args.iter().map(|a| self.flows_of(a)).collect();
                if per_arg.iter().any(|a| !a.is_empty()) {
                    self.helper_calls.push(HelperCall {
                        callee: call.callee.clone(),
                        pos: call.pos,
                        args: per_arg,
                    });
                }
            }
        }
    }

    fn visit_expression(&mut self, e: &Expression) {
        match e {
            Expression::BinaryOperator { lhs, binop, rhs } => {
                let op = binop.token().token().to_string();
                let pos = pos_of(binop.token());
                let sides = [(lhs.as_ref(), rhs.as_ref()), (rhs.as_ref(), lhs.as_ref())];
                let comparison = matches!(op.as_str(), "<" | ">" | "<=" | ">=" | "==" | "~=");
                let deep_operands = comparison
                    && (operator_depth_exceeds(lhs, COMPARISON_OPERAND_DEPTH)
                        || operator_depth_exceeds(rhs, COMPARISON_OPERAND_DEPTH));
                if comparison {
                    self.cmp_ranges.push(range_of(e));
                }
                // Checks only count where they are not void (logged).
                let check_pos = pos_of(e);
                let void = within(check_pos, &self.void_ranges);
                match op.as_str() {
                    "+" | "-" | "*" | "/" | "//" | "%" | "^" => {
                        for (side, _) in sides {
                            if let Some(p) = self.param_of(side) {
                                self.use_direct(&p, pos, "used in arithmetic");
                                self.use_numeric(&p, pos);
                            }
                        }
                    }
                    ".." => {
                        for (side, _) in sides {
                            if let Some(p) = self.param_of(side) {
                                self.use_direct(&p, pos, "concatenated");
                            }
                        }
                    }
                    "<" | ">" | "<=" | ">=" => {
                        // The form of the check that rejects: `if x < 1 then
                        // return end` rejects with `<`; when the guard is
                        // assumed true (`if x >= 1 then ... end`) the
                        // comparison is the accepting form.
                        let truth = self.leaves.get(&check_pos).map(|l| l.truth);
                        let reject_op = if truth == Some(true) {
                            negate_cmp(&op).to_string()
                        } else {
                            op.clone()
                        };
                        for (i, (side, other)) in sides.into_iter().enumerate() {
                            if !void {
                                self.distance_check(side, check_pos);
                            }
                            let direct = self.param_of(side);
                            let checked = if deep_operands || void {
                                Vec::new()
                            } else {
                                self.params_in(side)
                            };
                            for p in checked {
                                self.mark(&p, Chk::Bounded, check_pos);
                                if direct.as_deref() == Some(p.as_str()) {
                                    self.mark(&p, Chk::ValueBounded, check_pos);
                                    if let Some(l) = number_literal(other) {
                                        if lower_bound_check(&reject_op, l, i == 0) {
                                            self.mark(&p, Chk::Lower, check_pos);
                                        }
                                    } else if mirrored_lower(&reject_op, i == 0)
                                        && self.params_in(other).is_empty()
                                        && !self.sender_based(other)
                                        && pure_value_path(other)
                                    {
                                        // `if qty < MIN_QTY then return end`: a
                                        // configured minimum is taken to be positive.
                                        self.mark(&p, Chk::Lower, check_pos);
                                    }
                                }
                                if compact(other).contains("math.huge") {
                                    self.mark(&p, Chk::Finite, check_pos);
                                } else if let Some(Some(r)) =
                                    self.leaf_range(&p, Chk::Finite, check_pos)
                                {
                                    // The comparison, when true, is false for NaN.
                                    self.f(&p).c[Chk::Finite as usize].add(r);
                                }
                            }
                            if let Some(p) = self.param_of(side) {
                                self.use_direct(&p, pos, "compared");
                                self.use_numeric(&p, pos);
                            }
                        }
                    }
                    "==" | "~=" => {
                        if let (Some(a), Some(b)) = (self.param_of(lhs), self.param_of(rhs))
                            && a == b
                        {
                            self.mark(&a, Chk::Finite, check_pos);
                            return;
                        }
                        if deep_operands || void {
                            return;
                        }
                        // `x % 1 ~= 0` (integer check): NaN % 1 and inf % 1
                        // are NaN, so the comparison also rejects both.
                        for (side, other) in sides {
                            if number_literal(other) == Some(0.0)
                                && let Expression::BinaryOperator {
                                    lhs: m_lhs,
                                    binop: m_op,
                                    rhs: m_rhs,
                                } = strip(side)
                                && m_op.token().token().to_string() == "%"
                                && number_literal(m_rhs).is_some_and(|k| k != 0.0 && k.is_finite())
                                && let Some(p) = self.param_of(m_lhs)
                            {
                                self.mark(&p, Chk::Finite, check_pos);
                            }
                            // `x ~= math.floor(x)` / `x == math.floor(x)`
                            // (integer idiom): NaN is not equal to itself, so
                            // the comparison rejects NaN like `x ~= x`.
                            if let Some(a) = self.floor_idiom(side, other) {
                                self.mark(&a, Chk::Finite, check_pos);
                                self.idiom_ranges.push(range_of(e));
                            }
                            // `x - x ~= 0`: NaN and infinity make it NaN.
                            if number_literal(other) == Some(0.0)
                                && let Expression::BinaryOperator {
                                    lhs: s_lhs,
                                    binop: s_op,
                                    rhs: s_rhs,
                                } = strip(side)
                                && s_op.token().token().to_string() == "-"
                                && let (Some(a), Some(b)) =
                                    (self.param_of(s_lhs), self.param_of(s_rhs))
                                && a == b
                            {
                                self.mark(&a, Chk::Finite, check_pos);
                            }
                        }
                        // `not typeof(x) == "T"` is `(not typeof(x)) == "T"`:
                        // always false, it checks nothing.
                        for (side, other) in sides {
                            if let Some(inner) = negated(side)
                                && let Expression::FunctionCall(fc) = inner
                                && matches!(compact(fc.prefix()).as_str(), "typeof" | "type")
                                && string_literal(other).is_some()
                            {
                                self.void_ranges.push(range_of(side));
                                let text = e
                                    .to_string()
                                    .split_whitespace()
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                for p in self.params_in(inner) {
                                    let f = self.f(&p);
                                    if f.broken_guard.is_none() {
                                        f.broken_guard = Some((check_pos, text.clone()));
                                    }
                                }
                                return;
                            }
                        }
                        for (side, other) in sides {
                            let ps = self.params_in(side);
                            if ps.is_empty() {
                                continue;
                            }
                            let other_text = compact(other);
                            let side_is_type_call = matches!(strip(side), Expression::FunctionCall(fc)
                                if matches!(compact(fc.prefix()).as_str(), "typeof" | "type"));
                            let direct = self.param_of(side);
                            let other_client = !self.params_in(other).is_empty();
                            let other_sender = self.sender_based(other);
                            for p in ps {
                                let is_direct = direct.as_deref() == Some(p.as_str());
                                match literal(other) {
                                    Some(Literal::Nil) => {}
                                    Some(Literal::Str(s)) => {
                                        if side_is_type_call {
                                            self.mark_typed(&p, check_pos);
                                            if s == "number" {
                                                self.mark(&p, Chk::NumberTyped, check_pos);
                                                self.mark(&p, Chk::NumberChecked, check_pos);
                                            } else if s == "Instance" {
                                                self.f(&p).instance_evidence = true;
                                            }
                                        } else if is_direct {
                                            self.mark_typed(&p, check_pos);
                                            self.mark(&p, Chk::Bounded, check_pos);
                                            self.mark(&p, Chk::ValueBounded, check_pos);
                                            // `if p ~= 1 then return end`; `p == 0`
                                            // in a branch says nothing about the rest.
                                            if op == "~=" {
                                                self.mark(&p, Chk::Lower, check_pos);
                                            }
                                        }
                                    }
                                    Some(Literal::Other) => {
                                        if is_direct {
                                            self.mark_typed(&p, check_pos);
                                            self.mark(&p, Chk::Bounded, check_pos);
                                            self.mark(&p, Chk::ValueBounded, check_pos);
                                            // `if p ~= 1 then return end`; `p == 0`
                                            // in a branch says nothing about the rest.
                                            if op == "~=" {
                                                self.mark(&p, Chk::Lower, check_pos);
                                            }
                                        }
                                    }
                                    None => {
                                        if other_text.contains("math.huge") {
                                            self.mark(&p, Chk::Finite, check_pos);
                                        } else if side_is_type_call {
                                            self.mark_typed(&p, check_pos);
                                        } else if is_direct {
                                            // Equal to a server value (or the
                                            // sender's): limited to that value.
                                            self.mark(&p, Chk::Bounded, check_pos);
                                            self.mark(&p, Chk::ValueBounded, check_pos);
                                            if !other_client {
                                                self.mark(&p, Chk::Owned, check_pos);
                                            }
                                        } else if other_sender {
                                            // `part.Owner.Value == player`:
                                            // ownership needs a sender side.
                                            self.mark(&p, Chk::Owned, check_pos);
                                        } else if !other_client
                                            && compact(side) == format!("{p}.Parent")
                                        {
                                            // `target.Parent == script.Parent`: the
                                            // target is one of a fixed set, which
                                            // limits the reach but is not ownership.
                                            self.f(&p).anchored = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Expression::UnaryOperator { unop, expression } => {
                let op = unop.token().token().to_string();
                if let Some(p) = self.param_of(expression) {
                    let pos = pos_of(unop.token());
                    if op == "-" {
                        self.use_direct(&p, pos, "negated");
                        self.use_numeric(&p, pos);
                    } else if op == "#" {
                        self.use_direct(&p, pos, "length-taken");
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_var(&mut self, var: &Var) {
        if let Var::Expression(ve) = var {
            let suffixes: Vec<&Suffix> = ve.suffixes().collect();
            // `last[player]` read inside a condition: a check of per-player state.
            if !self.write_targets.contains(&pos_of(var))
                && let Some(Suffix::Index(Index::Brackets { expression, .. })) = suffixes.last()
                && self.sender_keyed(expression)
            {
                self.rate_reads.push(pos_of(var));
            }
            if let Prefix::Name(t) = ve.prefix()
                && let Some(n) = ident(t)
                && self.tracked(n)
                && !suffixes.is_empty()
            {
                let n = n.to_string();
                self.rooted_use(&n, suffixes.first().copied(), pos_of(var));
            }
            for s in &suffixes {
                if let Suffix::Index(Index::Brackets { expression, .. }) = s {
                    if let Some(p) = self.param_of(expression) {
                        let end = self.block_ends.last().copied().unwrap_or(ALL.1);
                        if !within(pos_of(expression.as_ref()), &self.void_ranges) {
                            self.lookups.push((p, pos_of(expression.as_ref()), end));
                        }
                    } else {
                        self.escape(expression);
                    }
                }
            }
        }
    }

    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        let exprs: Vec<&Expression> = la.expressions().iter().collect();
        let names: Vec<&TokenReference> = la.names().iter().collect();
        for (i, name) in names.iter().enumerate() {
            let Some(n) = ident(name) else { continue };
            self.locals.insert(n.to_string());
            let was_dead = self.dead.contains(n);
            if self.vararg_params.contains(n) {
                if self
                    .vararg_decls
                    .contains(&name.token().start_position().bytes())
                {
                    self.dead.remove(n);
                } else {
                    self.dead.insert(n.to_string());
                }
            }
            let shadowed = Shadowed {
                was_dead,
                name: n.to_string(),
                alias: self.aliases.get(n).cloned(),
                via_field: self.alias_via_field.contains(n),
                derived: self.derived.get(n).cloned(),
            };
            if let Some(scope) = self.scopes.last_mut() {
                scope.push(shadowed);
            }
            // `local a, b = f()`: only the first name gets the call's value.
            let e = exprs.get(i).copied();
            // `local method = obj[name]`: called later as `method(...)`.
            if let Some(Expression::Var(Var::Expression(ve))) = e.map(strip)
                && let Prefix::Name(_) = ve.prefix()
                && let suffixes = ve.suffixes().collect::<Vec<_>>()
                && suffixes.iter().all(|s| matches!(s, Suffix::Index(_)))
                && let Some(Suffix::Index(Index::Brackets { expression, .. })) = suffixes.last()
                && let Some(p) = self.param_of(expression)
                && !within(pos_of(expression.as_ref()), &self.void_ranges)
            {
                let obj = format!(
                    "{}{}",
                    compact(ve.prefix()),
                    suffixes[..suffixes.len() - 1]
                        .iter()
                        .map(|s| compact(*s))
                        .collect::<String>()
                );
                self.dispatch_locals
                    .insert(n.to_string(), (p, pos_of(expression.as_ref()), obj));
            }
            // `local Car = workspace:FindFirstChild(player.Name .. "Car")` in a
            // handler that takes `Car`: from here on the name is a server
            // value, not the client's argument (until the block ends).
            if self.is_param(n)
                && !self.vararg_params.contains(n)
                && !e.is_some_and(|x| !self.params_in(x).is_empty() || !self.flows_of(x).is_empty())
            {
                self.dead.insert(n.to_string());
            }
            if let Some(Expression::FunctionCall(fc)) = e.map(strip)
                && let [c] = call_chain(fc).as_slice()
                && c.callee == "Instance.new"
                && arg_exprs(c.args).len() == 1
            {
                self.created.push((n.to_string(), range_of(la)));
            }
            self.bind_local(n, e, false);
        }
    }

    fn visit_local_function(&mut self, lf: &LocalFunction) {
        if let Some(n) = ident(lf.name()) {
            self.locals.insert(n.to_string());
        }
    }

    fn visit_function_body(&mut self, _: &FunctionBody) {
        self.fn_depth += 1;
    }

    fn visit_function_body_end(&mut self, _: &FunctionBody) {
        self.fn_depth -= 1;
    }

    fn visit_return(&mut self, r: &full_moon::ast::Return) {
        if self.fn_depth == 1 {
            for e in r.returns() {
                let flows = self.flows_of(e);
                if !flows.is_empty() {
                    self.returns.push((pos_of(e), flows));
                }
            }
        }
        // A helper's `return v >= m` is a check that holds when true.
        if self.depth > 0 {
            for e in r.returns() {
                self.register_guard(e, true, ALL.1);
            }
        }
    }

    fn visit_if(&mut self, node: &If) {
        self.cond_ranges.push(range_of(node.condition()));
        self.cond_refs
            .push((pos_of(node.condition()), referenced_names(node.condition())));
        if let Some(ei) = node.else_if() {
            for e in ei {
                self.cond_ranges.push(range_of(e.condition()));
                self.cond_refs
                    .push((pos_of(e.condition()), referenced_names(e.condition())));
            }
        }
        self.guard_if(node);
        // `local stats = getComponent(instance, Stats)` then `if not stats
        // then return end`: the client value is one the server registered.
        if node.else_if().is_some()
            || node.else_token().is_some()
            || !matches!(node.block().last_stmt(), Some(LastStmt::Return(_)))
        {
            return;
        }
        let mut conds = Vec::new();
        split_op(node.condition(), "or", &mut conds);
        for c in conds {
            let tested = match negated(c) {
                Some(inner) => as_name(inner),
                None => match binop_text(c) {
                    Some((op, l, r)) if op == "==" && is_symbol(r, "nil") => as_name(l),
                    _ => None,
                },
            };
            if let Some(args) = tested.and_then(|n| self.call_derived.get(n)).cloned() {
                for p in args {
                    if self.tracked(&p) {
                        self.mark(&p, Chk::Owned, pos_of(node));
                    }
                }
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        let exprs: Vec<&Expression> = a.expressions().iter().collect();
        let vars: Vec<&Var> = a.variables().iter().collect();
        for v in &vars {
            self.write_targets.insert(pos_of(*v));
        }
        for var in &vars {
            // `Instance.new("Part").Parent = workspace`: the call is part of
            // the assignment target, not a separate FunctionCall node.
            if let Var::Expression(ve) = var {
                self.costly_target_calls(ve);
            }
        }
        for var in &vars {
            // `x.Parent = ...`: when a created Instance takes effect.
            if let Some((root, "Parent")) = compact(*var).split_once('.')
                && !root.contains(['.', ':', '['])
            {
                self.parented
                    .entry(root.to_string())
                    .or_insert_with(|| pos_of(*var));
            }
        }
        for (i, var) in vars.iter().enumerate() {
            // `seen[player] = true`: per-player state written by the handler is
            // treated as a debounce (precision over recall).
            if let Var::Expression(ve) = var
                && let Some(Suffix::Index(Index::Brackets { expression, .. })) =
                    ve.suffixes().last()
                && as_name(expression).is_some_and(|n| self.sender.as_deref() == Some(n))
            {
                self.rate_at.push(pos_of(var));
            }
            let rhs = exprs.get(i).copied().or_else(|| exprs.last().copied());
            if let Var::Name(t) = var
                && let Some(n) = ident(t)
            {
                let n = n.to_string();
                if self.is_param(&n) {
                    // `dir = Vector3.new(dir.X, 0, dir.Z).Unit`: a unit vector.
                    if let Some(Expression::Var(Var::Expression(ve))) = rhs.map(strip)
                        && matches!(ve.suffixes().last(),
                            Some(Suffix::Index(Index::Dot { name, .. })) if matches!(name.token().to_string().as_str(), "Unit" | "unit"))
                    {
                        let at = pos_of(*var);
                        self.mark(&n, Chk::Bounded, at);
                        self.mark(&n, Chk::ValueBounded, at);
                    }
                } else if self.locals.contains(&n) {
                    self.copy_of.remove(&n);
                    if let Some(r) = rhs
                        && !self.flows_of(r).is_empty()
                    {
                        // Re-assigned from a client value: extend the alias.
                        let mut parents = self.aliases.remove(&n).unwrap_or_default();
                        parents.extend(self.flows_of(r).into_iter().map(|(p, _)| p));
                        parents.retain(|p| *p != n);
                        parents.sort();
                        parents.dedup();
                        if !parents.is_empty() {
                            self.aliases.insert(n.clone(), parents);
                            self.facts.entry(n.clone()).or_default();
                        }
                    }
                } else if let Some(r) = rhs {
                    // A global or upvalue: the value is stored.
                    self.store(r);
                }
            } else if let Some(r) = rhs {
                // `Profiles[player].Cooldown = cooldown`: the raw client
                // value becomes server state (any type, any size).
                // Only table slots (`T[key].field = v`), not properties of
                // an Instance (`part.Name = name`).
                if let Some(p) = self.param_of(r)
                    && compact(*var).contains('[')
                {
                    self.use_direct(&p, pos_of(r), "stored in server state");
                }
                self.store(r);
            }
            self.assignment_target(var, rhs, None);
        }
    }

    fn visit_compound_assignment(&mut self, c: &full_moon::ast::CompoundAssignment) {
        self.write_targets.insert(pos_of(c.lhs()));
        let op = c.compound_operator().token().token().to_string();
        if let Some(p) = self.param_of(c.rhs()) {
            let pos = pos_of(c.rhs());
            if op == "..=" {
                self.use_direct(&p, pos, "concatenated");
            } else {
                self.use_direct(&p, pos, "used in arithmetic");
                self.use_numeric(&p, pos);
            }
        }
        let local =
            matches!(c.lhs(), Var::Name(t) if ident(t).is_some_and(|n| self.locals.contains(n)));
        if !local {
            self.store(c.rhs());
        }
        self.assignment_target(c.lhs(), Some(c.rhs()), Some(&op));
    }

    fn visit_numeric_for(&mut self, nf: &NumericFor) {
        if let Some(n) = ident(nf.index_variable()) {
            self.locals.insert(n.to_string());
        }
        for e in [Some(nf.start()), Some(nf.end()), nf.step()]
            .into_iter()
            .flatten()
        {
            if let Some(p) = self.param_of(e) {
                let pos = pos_of(e);
                self.use_direct(&p, pos, "used as a loop bound");
                self.use_numeric(&p, pos);
            }
            // `for i = -r, r do`: a client number sets the iteration count;
            // a huge value hangs the server unless it is range-checked.
            if let Some(p) = loop_bound_name(e).filter(|n| self.tracked(n)) {
                let via = self.alias_via_field.contains(&p);
                self.sink(
                    (p, via),
                    "a `for` loop bound (a huge value hangs the server)",
                    pos_of(e),
                    SinkCond::IfUnbounded,
                    None,
                );
            }
            self.store(e);
        }
    }

    fn visit_generic_for(&mut self, gf: &GenericFor) {
        let mut flows = Vec::new();
        for e in gf.expressions().iter() {
            let source = match strip(e) {
                Expression::FunctionCall(fc)
                    if matches!(compact(fc.prefix()).as_str(), "pairs" | "ipairs") =>
                {
                    call_chain(fc)
                        .first()
                        .and_then(|c| arg_exprs(c.args).first().copied())
                }
                other => Some(other),
            };
            // `data or {}` still iterates whatever the client sent.
            let source = source.map(or_default_operand);
            if let Some(src) = source {
                if let Some(p) = self.param_of(src) {
                    self.use_direct(&p, pos_of(e), "iterated");
                }
                flows.extend(self.flows_of(src));
            }
        }
        let mut list_members: Vec<String> = Vec::new();
        // `for _, n in { a, b } do if bad(n) then return end end`: the loop
        // visits every argument, so a guard that returns checks all of them.
        if let [only] = gf.expressions().iter().collect::<Vec<_>>().as_slice() {
            let list = match strip(only) {
                Expression::FunctionCall(fc)
                    if matches!(compact(fc.prefix()).as_str(), "pairs" | "ipairs") =>
                {
                    call_chain(fc)
                        .first()
                        .and_then(|c| arg_exprs(c.args).first().copied())
                }
                other => Some(other),
            };
            if let Some(Expression::TableConstructor(tc)) = list.map(strip)
                && !tc.fields().is_empty()
                && tc
                    .fields()
                    .iter()
                    .all(|f| matches!(f, Field::NoKey(v) if self.param_of(v).is_some()))
                && !gf
                    .block()
                    .to_string()
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|w| w == "break" || w == "continue")
            {
                self.loop_end = self.block_ends.last().copied();
                list_members = tc
                    .fields()
                    .iter()
                    .filter_map(|f| match f {
                        Field::NoKey(v) => self.param_of(v),
                        _ => None,
                    })
                    .collect();
            }
        }
        // Loop variables over a client table are client values.
        for name in gf.names().iter() {
            let Some(n) = ident(name) else { continue };
            self.locals.insert(n.to_string());
            self.list_vars.remove(n);
            if self.is_param(n) {
                continue;
            }
            if !list_members.is_empty() {
                self.list_vars.insert(n.to_string(), list_members.clone());
            }
            if flows.is_empty() {
                self.aliases.remove(n);
            } else {
                self.aliases.insert(
                    n.to_string(),
                    flows.iter().map(|(p, _)| p.clone()).collect(),
                );
                self.alias_via_field.insert(n.to_string());
                self.facts.entry(n.to_string()).or_default();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Longest run of operators in one expression that is analysed. Operator
/// chains parse into trees as deep as the chain is long, and every recursive
/// step (parser, visitors, drop) needs stack. Hand-written code stays far below
/// this; longer chains are reported as a failure instead of overflowing.
pub const MAX_EXPRESSION_OPERATORS: usize = 10_000;

/// Stack of the thread that parses and analyses one file. Enough for
/// [`MAX_EXPRESSION_OPERATORS`] in debug builds.
const ANALYSIS_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Name of the per-file analysis thread (the CLI uses it to keep panic
/// messages of that thread off stderr; they are reported per file instead).
pub const ANALYSIS_THREAD_NAME: &str = "remotelint-analysis";

const ISSUES_URL: &str = "https://github.com/Xeltic69/remotelint/issues";

/// Estimate of the deepest operator chain in `source`: the longest run of
/// operator tokens not interrupted by a token that ends or separates an
/// expression (`=`, `,`, `;`, a keyword, or a name directly after a token that
/// can end an expression, which starts a new statement). Comments and strings
/// are skipped. `None` if the source cannot be tokenized (the parser reports
/// that).
fn longest_operator_chain(source: &str) -> Option<usize> {
    use full_moon::tokenizer::{Lexer, LexerResult, Symbol};
    let tokens = match Lexer::new(source, LuaVersion::luau()).collect() {
        LexerResult::Ok(t) | LexerResult::Recovered(t, _) => t,
        LexerResult::Fatal(_) => return None,
    };
    let (mut longest, mut run) = (0usize, 0usize);
    // Whether the previous significant token can end an expression.
    let mut prev_closes = false;
    for token in &tokens {
        match token.token_type() {
            TokenType::Whitespace { .. }
            | TokenType::SingleLineComment { .. }
            | TokenType::MultiLineComment { .. }
            | TokenType::Shebang { .. }
            | TokenType::Eof => continue,
            TokenType::Identifier { .. } => {
                if prev_closes {
                    run = 0;
                }
                prev_closes = true;
            }
            TokenType::Symbol { symbol } => {
                prev_closes = false;
                match symbol {
                    Symbol::Plus
                    | Symbol::Minus
                    | Symbol::Star
                    | Symbol::Slash
                    | Symbol::DoubleSlash
                    | Symbol::Percent
                    | Symbol::Caret
                    | Symbol::TwoDots
                    | Symbol::TwoEqual
                    | Symbol::TildeEqual
                    | Symbol::LessThan
                    | Symbol::LessThanEqual
                    | Symbol::GreaterThan
                    | Symbol::GreaterThanEqual
                    | Symbol::And
                    | Symbol::Or
                    | Symbol::Not
                    | Symbol::Hash => {
                        run += 1;
                        longest = longest.max(run);
                    }
                    Symbol::RightParen
                    | Symbol::RightBracket
                    | Symbol::RightBrace
                    | Symbol::Nil
                    | Symbol::True
                    | Symbol::False
                    | Symbol::Ellipsis => prev_closes = true,
                    Symbol::LeftParen
                    | Symbol::LeftBracket
                    | Symbol::LeftBrace
                    | Symbol::Dot
                    | Symbol::Colon
                    | Symbol::TwoColons => {}
                    // `=`, `,`, `;`, compound assignments and keywords.
                    _ => run = 0,
                }
            }
            // Numbers, strings and interpolated string parts end an operand.
            _ => prev_closes = true,
        }
    }
    Some(longest)
}

pub(crate) fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "unknown panic".to_string())
}

/// Lint one Luau source file. `path` is only used in findings.
///
/// Never panics on any input: a source that cannot be parsed, is nested
/// deeper than [`MAX_EXPRESSION_OPERATORS`], or trips an internal error (in
/// remotelint or the parser) is returned as a [`ParseFailure`]. Parsing and
/// analysis run on a helper thread with a large stack, so the caller's stack
/// size does not matter. A leading UTF-8 byte order mark is ignored.
pub fn lint_source(source: &str, path: &str, cfg: &Config) -> Result<FileReport, ParseFailure> {
    lint_source_in(source, path, cfg, None)
}

/// Like [`lint_source`], with the project the file belongs to: `require`
/// calls to scripts in the index are followed (see [`crate::modules`]).
pub fn lint_source_in(
    source: &str,
    path: &str,
    cfg: &Config,
    mods: Option<&ModCtx<'_>>,
) -> Result<FileReport, ParseFailure> {
    let fail = |message: String| ParseFailure {
        path: path.to_string(),
        instance: None,
        message,
    };
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    // Every operator needs at least one more byte for its operand, so a
    // shorter file cannot exceed the limit and skips the extra lexing pass.
    if source.len() > 2 * MAX_EXPRESSION_OPERATORS
        && let Some(n) = longest_operator_chain(source)
        && n > MAX_EXPRESSION_OPERATORS
    {
        return Err(fail(format!(
            "expression nested too deeply: {n} operators in one expression (limit {MAX_EXPRESSION_OPERATORS}); the file was not analysed"
        )));
    }
    let joined = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name(ANALYSIS_THREAD_NAME.to_string())
            .stack_size(ANALYSIS_STACK_SIZE)
            .spawn_scoped(scope, || lint_parsed(source, path, cfg, mods))
            .map(|handle| handle.join())
    });
    match joined {
        Ok(Ok(result)) => result,
        Ok(Err(payload)) => Err(fail(format!(
            "internal error while parsing or analysing: {}; the file was not analysed (please report it at {ISSUES_URL})",
            panic_text(payload.as_ref())
        ))),
        // No thread available: analyse on the caller's stack.
        Err(_) => lint_parsed(source, path, cfg, mods),
    }
}

fn lint_parsed(
    source: &str,
    path: &str,
    cfg: &Config,
    mods: Option<&ModCtx<'_>>,
) -> Result<FileReport, ParseFailure> {
    let result = full_moon::parse_fallible(source, LuaVersion::luau());
    if let Some(err) = result.errors().first() {
        return Err(ParseFailure {
            path: path.to_string(),
            instance: None,
            message: err
                .to_string()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        });
    }
    let ast = result.ast();
    let mut bindings = Bindings::default();
    ast.nodes().visit(&mut bindings);
    let mut scan = WrapperScan::default();
    ast.nodes().visit(&mut scan);
    let wrappers = scan.found;
    let mut disc = Discovery {
        bindings,
        wrappers,
        listeners: cfg.listeners.clone(),
        ..Discovery::default()
    };
    ast.nodes().visit(&mut disc);
    // The wrapper's own `remote.OnServerEvent:Connect(fn)` is not a handler.
    if !disc.wrappers.is_empty() {
        let inner: Vec<(String, String)> = disc
            .wrappers
            .values()
            .map(|w| (w.remote_name.clone(), w.callback_name.clone()))
            .collect();
        disc.handlers.retain(|h| {
            !inner.iter().any(|(r, c)| {
                h.remote == *r && matches!(&h.target, HandlerTarget::Named(n) if n == c)
            })
        });
    }
    // `X.Client:Method` / `X.Client.Signal:Connect` only count as Knit handlers
    // in a file that uses Knit (a `Knit` name or a `CreateService` call).
    let uses_knit = ast
        .nodes()
        .tokens()
        .filter_map(ident)
        .any(|n| n.contains("Knit") || n == "CreateService");
    if !uses_knit {
        disc.handlers
            .retain(|h| !matches!(h.kind, HandlerKind::KnitMethod | HandlerKind::KnitSignal));
    }

    // Library calls that also register client-side listeners (`Net:Connect`,
    // ByteNet `listen`, Blink/Zap `On`, BridgeNet2 `ReferenceBridge`) only
    // count in a file without client evidence.
    let names: HashSet<&str> = ast.nodes().tokens().filter_map(ident).collect();
    let client_evidence = [
        "LocalPlayer",
        "FireServer",
        "InvokeServer",
        "OnClientEvent",
        "OnClientInvoke",
    ]
    .iter()
    .any(|n| names.contains(n));
    let report_mentions_remotes = [
        "RemoteEvent",
        "RemoteFunction",
        "UnreliableRemoteEvent",
        "OnServerEvent",
        "OnServerInvoke",
        "FireClient",
        "FireAllClients",
    ]
    .iter()
    .any(|n| names.contains(n))
        || names.iter().any(|n| {
            n.eq_ignore_ascii_case("onserverevent") || n.eq_ignore_ascii_case("onserverinvoke")
        });
    let uses_bytenet = names.iter().any(|n| n.contains("ByteNet"));
    disc.handlers
        .retain(|h| !(h.server_context_only && client_evidence));
    for h in &mut disc.handlers {
        if h.kind == HandlerKind::Library("ByteNet listen") && uses_bytenet {
            h.player_hint = None;
        }
    }

    let mut report = FileReport {
        mentions_remotes: report_mentions_remotes,
        ..FileReport::default()
    };
    let mut findings = Vec::new();
    let file_facts = FileFacts {
        resets: reset_names(ast.nodes()),
        time_roots: time_written_roots(ast.nodes()),
        studio_only: studio_only_ranges(ast.nodes()),
        checkers: checker_names(ast.nodes()),
    };

    let scope = Arc::new(ModuleInfo::new(
        std::mem::take(&mut disc.functions),
        follow::requires_of(&disc.bindings),
        mods.map(|m| m.script.clone()).unwrap_or_default(),
        path.to_string(),
    ));
    let env = Env::new(cfg, scope.clone(), mods.map(|m| m.index));
    for site in &disc.handlers {
        // A test remote registered only in Studio is not live.
        if within(site.pos, &file_facts.studio_only) {
            continue;
        }
        let mut wrap = Wrap::default();
        let Some(resolved) = resolve_target(&env, &site.target, site.pos.0, &mut wrap) else {
            if site.player_hint.is_none() {
                report.unresolved_handlers += 1;
            }
            continue;
        };
        let body = resolved.body();
        // `function(p, id) if RunService:IsStudio() and ... then ... end end`:
        // inert on a live server.
        if studio_gated(body, &file_facts.studio_only) {
            continue;
        }
        if let Some(i) = site.player_hint {
            let name = body
                .parameters()
                .iter()
                .nth(site.skip_params + i)
                .and_then(|p| match p {
                    Parameter::Name(t) => ident(t),
                    _ => None,
                });
            if !name.is_some_and(player_like) {
                continue;
            }
        }
        report.handlers += 1;
        // A handler defined in another module is analysed in that module's
        // scope; its findings are reported at the registration.
        let module_env;
        let (henv, foreign) = match &resolved {
            Resolved::There(f) if !Arc::ptr_eq(&f.owner, &scope) => {
                module_env = env.child(f.owner.clone());
                (&module_env, Some(f.owner.shown.clone()))
            }
            _ => (&env, None),
        };
        let before = findings.len();
        analyze_handler(
            site,
            body,
            wrap,
            cfg,
            path,
            &file_facts,
            henv,
            &mut findings,
        );
        if let Some(shown) = foreign {
            for f in &mut findings[before..] {
                if f.rule_id != "RL005" {
                    f.message.push_str(&format!(
                        " (the handler body is in {shown}, line {})",
                        f.line
                    ));
                }
                f.line = site.pos.0;
                f.column = site.pos.1;
            }
        }
    }

    let mut invoke_scan = InvokeScan::default();
    ast.nodes().visit(&mut invoke_scan);
    for (pos, path_text) in &disc.invoke_client {
        let receiver = path_text.trim_end_matches("()");
        let ctx = invoke_scan.found.get(pos).copied().unwrap_or_default();
        // A silent client stalls the calling thread. In a loop that thread
        // serves every player; in a spawned thread, a Promise, a generic
        // wrapper or a spec file only its own work is lost.
        let func = invoke_scan.funcs.get(pos).cloned().flatten();
        // A loop in a named function only blocks players when something
        // calls that function; an uncalled helper is not on any handler path.
        let uncalled = ctx.looped
            && func.as_ref().is_some_and(|n| {
                let in_file = ast.nodes().tokens().filter(|t| ident(t) == Some(n)).count();
                in_file < 2 && !mods.is_some_and(|m| m.index.word_used_elsewhere(n, &m.script))
            });
        let uncalled_why;
        let (confidence, why) = if uncalled {
            uncalled_why = format!(
                " (inside a loop in `{}`, which nothing in the scanned code calls: not reachable from a handler)",
                func.as_deref().unwrap_or_default()
            );
            (Confidence::Low, uncalled_why.as_str())
        } else if ctx.looped {
            (
                Confidence::High,
                " (inside a loop: one silent client blocks the rest)",
            )
        } else if ctx.isolated {
            (
                Confidence::Low,
                " (in a spawned thread, Promise or event callback: only that thread is lost)",
            )
        } else if ctx.wrapper {
            (
                Confidence::Low,
                " (returned to the caller: a generic wrapper)",
            )
        } else if ctx.guarded {
            (
                Confidence::Low,
                " (inside pcall: a throw or disconnect is caught, a silent client still holds this thread)",
            )
        } else {
            (Confidence::Medium, "")
        };
        let mut f = make_finding(
            "RL006",
            format!(
                "`{receiver}:InvokeClient()` on the server: a client can yield this thread forever, disconnect or throw; use a RemoteEvent instead{why}"
            ),
            path,
            *pos,
            None,
            Some(receiver.to_string()),
        );
        f.confidence = confidence;
        findings.push(f);
    }

    // Benchmark, test and example code is not the shipped game: its findings
    // stay visible as low-confidence notes.
    if non_shipping_path(mods.map_or(path, |m| m.rel.as_str())) {
        for f in &mut findings {
            if f.confidence > Confidence::Low {
                f.confidence = Confidence::Low;
                f.level = f.level.min(Level::Note);
                f.message.push_str(" (benchmark, test or example code)");
            }
        }
    }
    apply_config_and_suppressions(&mut findings, source, cfg);
    findings.sort_by(|a, b| (a.line, a.column, &a.rule_id).cmp(&(b.line, b.column, &b.rule_id)));
    findings.dedup();
    report.findings = findings;
    Ok(report)
}

/// Where an `InvokeClient` call sits: what a client that never answers can
/// stall.
#[derive(Default, Clone, Copy)]
struct InvokeCtx {
    /// Inside a loop of the same function: one silent client blocks every
    /// later iteration (all other players).
    looped: bool,
    /// Inside a spawned thread, a Promise or an event callback: only that
    /// thread is lost.
    isolated: bool,
    /// Inside `pcall`: a throw or disconnect is caught, a silent client still
    /// holds the thread.
    guarded: bool,
    /// `return remote:InvokeClient(...)`: a generic wrapper, the caller decides.
    wrapper: bool,
}

#[derive(Default)]
struct InvokeScan {
    /// Loop depth per function frame (a `pcall` body continues its parent's).
    loops: Vec<u32>,
    isolating: u32,
    guarding: u32,
    /// Frame count at each enclosing `pcall`-like call.
    sync_marks: Vec<usize>,
    found: HashMap<Pos, InvokeCtx>,
    /// Name of each enclosing function frame (`None`: an anonymous callback).
    fn_names: Vec<Option<String>>,
    /// Name of the function whose body is visited next.
    pending: Option<String>,
    /// The function a call sits in, per call position.
    funcs: HashMap<Pos, Option<String>>,
}

/// The last name of a function path: `M.f`, `Class:Method` or `f`.
fn last_name(text: &str) -> String {
    text.rsplit(['.', ':']).next().unwrap_or(text).to_string()
}

fn thread_callee(callee: &str) -> bool {
    let last = last_segment(callee);
    matches!(
        callee,
        "spawn"
            | "delay"
            | "task.spawn"
            | "task.defer"
            | "task.delay"
            | "coroutine.wrap"
            | "coroutine.create"
    ) || callee.starts_with("Promise.")
        || matches!(last, "andThen" | "catch" | "finally" | "ConnectParallel")
        || callee.ends_with(":Connect")
        || callee.ends_with(":Once")
}

fn sync_guard_callee(callee: &str) -> bool {
    matches!(callee, "pcall" | "xpcall")
}

fn invoke_client_sites(fc: &FunctionCall) -> Vec<Pos> {
    let mut out = Vec::new();
    for s in fc.suffixes() {
        if let Suffix::Call(Call::MethodCall(mc)) = s
            && mc.name().token().to_string() == "InvokeClient"
        {
            out.push(pos_of(s));
        }
    }
    out
}

impl InvokeScan {
    fn here(&self) -> InvokeCtx {
        InvokeCtx {
            looped: self.loops.last().is_some_and(|d| *d > 0),
            isolated: self.isolating > 0,
            guarded: self.guarding > 0,
            wrapper: false,
        }
    }

    fn enter_loop(&mut self) {
        match self.loops.last_mut() {
            Some(d) => *d += 1,
            None => self.loops.push(1),
        }
    }

    fn leave_loop(&mut self) {
        if let Some(d) = self.loops.last_mut() {
            *d = d.saturating_sub(1);
        }
    }
}

impl Visitor for InvokeScan {
    fn visit_local_function(&mut self, lf: &LocalFunction) {
        self.pending = ident(lf.name()).map(str::to_string);
    }
    fn visit_function_declaration(&mut self, fd: &FunctionDeclaration) {
        self.pending = Some(last_name(&compact(fd.name())));
    }
    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        let mut names = la.names().iter();
        let mut exprs = la.expressions().iter();
        if let (Some(n), None, Some(e), None) =
            (names.next(), names.next(), exprs.next(), exprs.next())
            && matches!(strip(e), Expression::Function(_))
        {
            self.pending = ident(n).map(str::to_string);
        }
    }
    fn visit_assignment(&mut self, a: &Assignment) {
        let mut vars = a.variables().iter();
        let mut exprs = a.expressions().iter();
        if let (Some(v), None, Some(e), None) =
            (vars.next(), vars.next(), exprs.next(), exprs.next())
            && matches!(strip(e), Expression::Function(_))
        {
            self.pending = Some(last_name(&compact(v)));
        }
    }
    fn visit_field(&mut self, f: &Field) {
        if let Field::NameKey { key, value, .. } = f
            && matches!(strip(value), Expression::Function(_))
        {
            self.pending = ident(key).map(str::to_string);
        }
    }
    fn visit_function_body(&mut self, _: &FunctionBody) {
        self.fn_names.push(self.pending.take());
        let inherit = self.sync_marks.last() == Some(&self.loops.len());
        let depth = if inherit {
            self.loops.last().copied().unwrap_or(0)
        } else {
            0
        };
        self.loops.push(depth);
    }
    fn visit_function_body_end(&mut self, _: &FunctionBody) {
        self.loops.pop();
        self.fn_names.pop();
    }
    fn visit_generic_for(&mut self, _: &GenericFor) {
        self.enter_loop();
    }
    fn visit_generic_for_end(&mut self, _: &GenericFor) {
        self.leave_loop();
    }
    fn visit_numeric_for(&mut self, _: &NumericFor) {
        self.enter_loop();
    }
    fn visit_numeric_for_end(&mut self, _: &NumericFor) {
        self.leave_loop();
    }
    fn visit_while(&mut self, _: &full_moon::ast::While) {
        self.enter_loop();
    }
    fn visit_while_end(&mut self, _: &full_moon::ast::While) {
        self.leave_loop();
    }
    fn visit_repeat(&mut self, _: &full_moon::ast::Repeat) {
        self.enter_loop();
    }
    fn visit_repeat_end(&mut self, _: &full_moon::ast::Repeat) {
        self.leave_loop();
    }
    fn visit_function_call(&mut self, fc: &FunctionCall) {
        let chain = call_chain(fc);
        if chain.iter().any(|c| thread_callee(&c.callee)) {
            self.isolating += 1;
        }
        if chain.iter().any(|c| sync_guard_callee(&c.callee)) {
            self.guarding += 1;
            self.sync_marks.push(self.loops.len());
        }
        for pos in invoke_client_sites(fc) {
            let ctx = self.here();
            self.found.entry(pos).or_insert(ctx);
            let func = self.fn_names.last().cloned().flatten();
            self.funcs.entry(pos).or_insert(func);
        }
    }
    fn visit_function_call_end(&mut self, fc: &FunctionCall) {
        let chain = call_chain(fc);
        if chain.iter().any(|c| thread_callee(&c.callee)) {
            self.isolating = self.isolating.saturating_sub(1);
        }
        if chain.iter().any(|c| sync_guard_callee(&c.callee)) {
            self.guarding = self.guarding.saturating_sub(1);
            self.sync_marks.pop();
        }
    }
    fn visit_return(&mut self, r: &full_moon::ast::Return) {
        let mut it = r.returns().iter();
        if let (Some(e), None) = (it.next(), it.next())
            && let Expression::FunctionCall(fc) = strip(e)
        {
            for pos in invoke_client_sites(fc) {
                let mut ctx = self.here();
                ctx.wrapper = true;
                self.found.insert(pos, ctx);
            }
        }
    }
}

/// Folder names of code that is not the shipped game: benchmarks, tests,
/// examples, demos, samples, vendored copies and reference material.
fn non_shipping_dir(seg: &str) -> bool {
    matches!(
        seg,
        "benchmark"
            | "benchmarks"
            | "bench"
            | "test"
            | "tests"
            | "testing"
            | "__tests__"
            | "spec"
            | "specs"
            | "fixture"
            | "fixtures"
            | "mock"
            | "mocks"
            | "example"
            | "examples"
            | "demo"
            | "demos"
            | "sample"
            | "samples"
            | "reference"
            | "references"
            | "vendor"
            | "vendored"
            | "third_party"
            | "thirdparty"
    ) || seg.starts_with("example")
        || [
            "demo-",
            "demo_",
            "test-",
            "test_",
            "tests-",
            "tests_",
            "reference-",
            "reference_",
        ]
        .iter()
        .any(|p| seg.starts_with(p))
}

/// A path with a benchmark, test, example, vendored or reference folder (or a
/// spec file) in it. The path is relative to the project root (see
/// `scan::project_rel`), so the answer does not depend on where the scan began
/// above the project.
fn non_shipping_path(path: &str) -> bool {
    let p = path.replace('\\', "/").to_ascii_lowercase();
    if p.contains(".spec.") || p.contains(".test.") {
        return true;
    }
    let mut segs: Vec<&str> = p.split('/').collect();
    segs.pop();
    segs.into_iter().any(non_shipping_dir)
}

fn make_finding(
    rule_id: &str,
    message: String,
    path: &str,
    pos: Pos,
    param: Option<String>,
    remote: Option<String>,
) -> Finding {
    let rule = find_rule(rule_id).expect("known rule");
    Finding {
        rule_id: rule.id.to_string(),
        rule_name: rule.name.to_string(),
        level: rule.default_level,
        confidence: Confidence::High,
        message,
        path: path.to_string(),
        line: pos.0,
        column: pos.1,
        param,
        remote,
        instance: None,
        script: None,
    }
}

/// What is known about wrapper calls around a handler.
#[derive(Clone, Copy, Default)]
struct Wrap {
    wrapped: bool,
    has_schema: bool,
}

/// A handler body, in this file or in a module it requires.
enum Resolved<'d> {
    Here(&'d FunctionBody),
    There(Found),
}

impl Resolved<'_> {
    fn body(&self) -> &FunctionBody {
        match self {
            Resolved::Here(b) => b,
            Resolved::There(f) => f.body(),
        }
    }
}

fn resolve_target<'d>(
    env: &'d Env,
    target: &'d HandlerTarget,
    line: usize,
    wrap: &mut Wrap,
) -> Option<Resolved<'d>> {
    match target {
        HandlerTarget::Body(b) => Some(Resolved::Here(b.as_ref())),
        HandlerTarget::Named(n) => env
            .scope
            .functions
            .get(n)
            .and_then(|cands| {
                cands
                    .iter()
                    .rev()
                    .find(|(l, _)| *l <= line)
                    .or_else(|| cands.first())
                    .map(|(_, b)| Resolved::Here(b))
            })
            // `Handlers.buy` of a required module.
            .or_else(|| env.resolve(n).map(Resolved::There)),
        HandlerTarget::Wrapped {
            candidates,
            has_schema,
        } => {
            let body = candidates
                .iter()
                .find_map(|c| resolve_target(env, c, line, wrap))?;
            wrap.wrapped = true;
            wrap.has_schema |= *has_schema;
            Some(body)
        }
        HandlerTarget::Unresolvable => None,
    }
}

/// Names bound from the vararg expression: `local a, b = ...` or
/// `local a, b = select(2, ...)`, each with its index into `...`, and
/// `local n = tonumber(x)` aliases. Nested function bodies have their own `...`
/// and are skipped.
#[derive(Default)]
struct VarargLocals {
    found: Vec<(String, usize)>,
    /// `local args = {...}`: a table of the varargs.
    tables: Vec<String>,
    /// Byte offsets of the declaring name tokens of `found` and `tables`: a
    /// `local` of the same name elsewhere is another variable.
    decls: HashSet<usize>,
    /// `local alias = tonumber(source)` (optionally followed by `or default`).
    tonumber_aliases: Vec<TonumberAlias>,
    depth: usize,
    /// Byte ranges of the blocks being visited (the handler body first).
    blocks: Vec<Option<(usize, usize)>>,
}

struct TonumberAlias {
    alias: String,
    source: String,
    /// `tonumber(s, base)` with a literal base other than 10 parses digits
    /// with `strtoull` (Luau `luaB_tonumber`), so it never returns NaN/inf.
    finite: bool,
    /// Byte range of the nested block (`if`/`do`/loop body) declaring the
    /// alias; `None` for the handler's top-level block.
    scope: Option<(usize, usize)>,
}

/// Whether `name` is referenced as a variable in `node` outside `[start, end)`.
fn name_used_outside(node: &impl Node, name: &str, (start, end): (usize, usize)) -> bool {
    let mut prev_is_access = false;
    for t in node.tokens() {
        let text = t.token().to_string();
        if !prev_is_access && ident(t) == Some(name) {
            let b = t.token().start_position().bytes();
            if b < start || b >= end {
                return true;
            }
        }
        prev_is_access = text == "." || text == ":";
    }
    false
}

/// Arguments of a single plain call `name(args)`.
fn plain_call_args<'a>(e: &'a Expression, name: &str) -> Option<Vec<&'a Expression>> {
    let Expression::FunctionCall(fc) = strip(e) else {
        return None;
    };
    let calls = call_chain(fc);
    let [only] = calls.as_slice() else {
        return None;
    };
    (only.callee == name && only.method.is_none()).then(|| arg_exprs(only.args))
}

fn is_varargs(e: &Expression) -> bool {
    matches!(strip(e), Expression::Symbol(t) if t.token().to_string() == "...")
}

/// Start index into `...` of `select(N, ...)` with a positive integer literal N.
fn select_varargs(e: &Expression) -> Option<usize> {
    let args = plain_call_args(e, "select")?;
    let [n, rest] = args.as_slice() else {
        return None;
    };
    if !is_varargs(rest) {
        return None;
    }
    let Expression::Number(t) = strip(n) else {
        return None;
    };
    t.token().to_string().parse::<usize>().ok()?.checked_sub(1)
}

/// `source` of `tonumber(source)`, `tonumber(source, base)` or
/// `tonumber(source) or default`, and whether the result is always finite
/// (a literal base other than 10).
fn tonumber_source(e: &Expression) -> Option<(String, bool)> {
    let e = match strip(e) {
        Expression::BinaryOperator { lhs, binop, .. } if compact(binop) == "or" => lhs.as_ref(),
        other => other,
    };
    let args = plain_call_args(e, "tonumber")?;
    let finite = args.get(1).is_some_and(|b| match strip(b) {
        Expression::Number(t) => t.token().to_string().parse::<f64>().ok() != Some(10.0),
        _ => false,
    });
    as_name(args.first()?).map(|n| (n.to_string(), finite))
}

impl Visitor for VarargLocals {
    fn visit_function_body(&mut self, _: &FunctionBody) {
        self.depth += 1;
    }

    fn visit_function_body_end(&mut self, _: &FunctionBody) {
        self.depth -= 1;
    }

    fn visit_block(&mut self, b: &Block) {
        let range = b.range().map(|(s, e)| (s.bytes(), e.bytes()));
        self.blocks.push(range);
    }

    fn visit_block_end(&mut self, _: &Block) {
        self.blocks.pop();
    }

    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        if self.depth > 0 {
            return;
        }
        let names: Vec<Option<&str>> = la.names().iter().map(ident).collect();
        // A re-declaration ends an earlier `tonumber` alias of the same name.
        self.tonumber_aliases
            .retain(|a| !names.contains(&Some(a.alias.as_str())));
        let n_exprs = la.expressions().len();
        let scope = if self.blocks.len() > 1 {
            self.blocks.last().copied().flatten()
        } else {
            None
        };
        for (i, e) in la.expressions().iter().enumerate() {
            if let (Some(Some(alias)), Some((source, finite))) = (names.get(i), tonumber_source(e))
            {
                self.tonumber_aliases.push(TonumberAlias {
                    alias: alias.to_string(),
                    source,
                    finite,
                    scope,
                });
                continue;
            }
            if let Expression::TableConstructor(tc) = strip(e)
                && let [Field::NoKey(v)] = tc.fields().iter().collect::<Vec<_>>().as_slice()
                && is_varargs(v)
                && let Some(Some(n)) = names.get(i)
            {
                self.tables.push(n.to_string());
                if let Some(t) = la.names().iter().nth(i) {
                    self.decls.insert(t.token().start_position().bytes());
                }
                continue;
            }
            let start = if is_varargs(e) {
                0
            } else if let Some(n) = select_varargs(e) {
                n
            } else {
                continue;
            };
            // A trailing `...` / `select(n, ...)` expands to all remaining names.
            let last = if i + 1 == n_exprs { names.len() } else { i + 1 };
            for (k, name) in names.iter().enumerate().take(last).skip(i) {
                if let Some(n) = name {
                    self.found.push((n.to_string(), start + k - i));
                    if let Some(t) = la.names().iter().nth(k) {
                        self.decls.insert(t.token().start_position().bytes());
                    }
                }
            }
        }
    }
}

/// Function declarations of a file by name: (line, body).
pub(crate) type Functions = HashMap<String, Vec<(usize, FunctionBody)>>;

/// A same-file function called as `callee`: `give(...)` -> `local function
/// give`, `Shop:Add(...)` -> `function Shop:Add`, and `self:Add(...)` /
/// `self.Server:Add(...)` (Knit client method delegating to its service)
/// -> the only `function X:Add` of the file outside `X.Client`.
fn resolve_helper<'f>(functions: &'f Functions, callee: &str) -> Option<&'f FunctionBody> {
    let pick = |c: &'f Vec<(usize, FunctionBody)>| c.first().map(|(_, b)| b);
    if let Some(c) = functions.get(callee) {
        return pick(c);
    }
    let (recv, m) = callee.rsplit_once(':')?;
    if recv != "self" && recv != "self.Server" {
        return None;
    }
    let suffix = format!(":{m}");
    let found: Vec<&Vec<(usize, FunctionBody)>> = functions
        .iter()
        .filter(|(k, _)| k.ends_with(&suffix) && !k.contains(".Client"))
        .map(|(_, v)| v)
        .collect();
    match found.as_slice() {
        [only] => pick(only),
        _ => None,
    }
}

/// The sink text of a call to a member chosen by the client.
const DISPATCH_TABLE_SINK: &str = "a call to a function picked by the client's name from a table (`handlers[name](...)`: fine for a table of handlers meant to be called, an exposure when it holds other functions)";

const DISPATCH_SINK: &str = "a call to a function chosen by the client's name (`obj[name](...)`: any member of `obj` can be called)";

/// Facts of the tracked names on a path (an argument and its aliases).
fn path_facts<'a>(
    ha: &'a HandlerAnalysis<'_>,
    path: &'a [String],
) -> impl Iterator<Item = &'a Facts> + Clone {
    path.iter().filter_map(|n| ha.facts.get(n))
}

/// Whether a sink fires: no check of the facts (each with the position the
/// check must dominate) covers it.
fn sink_fires<'a>(cond: SinkCond, facts: impl Iterator<Item = (&'a Facts, Pos)> + Clone) -> bool {
    match cond {
        SinkCond::Always => true,
        SinkCond::IfUnbounded => !facts.clone().any(|(f, at)| f.at(Chk::Bounded, at)),
        SinkCond::IfUnboundedAndUnowned => !facts
            .clone()
            .any(|(f, at)| f.at(Chk::Bounded, at) || f.at(Chk::Owned, at)),
        SinkCond::IfNoLowerBound => !facts.clone().any(|(f, at)| f.at(Chk::Lower, at)),
        SinkCond::IfTransfer | SinkCond::IfBounds => {
            !facts.clone().any(|(f, at)| f.at(Chk::Bounded, at))
                || !facts.clone().any(|(f, at)| f.at(Chk::Lower, at))
        }
    }
}

/// Confidence of an RL004 sink: a definite sink with no related check
/// anywhere is high; a related check that does not dominate, a field of the
/// value, or a helper in between make it medium; Marketplace calls are low.
fn sink_confidence<'a>(
    hit: &SinkHit,
    via_field: bool,
    helper: bool,
    facts: impl Iterator<Item = &'a Facts> + Clone,
) -> Confidence {
    if hit.sink.contains("MarketplaceService") {
        return Confidence::Low;
    }
    // Whether the members are dangerous depends on the object.
    if hit.sink == DISPATCH_SINK {
        return Confidence::Medium;
    }
    if hit.sink == DISPATCH_TABLE_SINK {
        return Confidence::Low;
    }
    // Damage, health and currency gains from a client value need no check to
    // be a bug: that is definite even through a helper or a field.
    if hit.cond == SinkCond::Always {
        return Confidence::High;
    }
    if helper || via_field {
        return Confidence::Medium;
    }
    let related = match hit.cond {
        SinkCond::Always => false,
        SinkCond::IfUnbounded => facts.clone().any(|f| f.has(Chk::Bounded)),
        SinkCond::IfUnboundedAndUnowned => facts
            .clone()
            .any(|f| f.has(Chk::Bounded) || f.has(Chk::Owned)),
        SinkCond::IfNoLowerBound => facts.clone().any(|f| f.has(Chk::Lower)),
        SinkCond::IfTransfer | SinkCond::IfBounds => facts
            .clone()
            .any(|f| f.has(Chk::Lower) || f.has(Chk::Bounded)),
    };
    if related {
        Confidence::Medium
    } else {
        Confidence::High
    }
}

fn sink_message(
    param: &str,
    via: &str,
    origin: &str,
    hit: &SinkHit,
    helper: Option<&str>,
) -> String {
    let through = if via.is_empty() || via == param {
        String::new()
    } else {
        format!(" (through `{via}`)")
    };
    let tail = match hit.cond {
        SinkCond::Always => "; the server should decide this value",
        SinkCond::IfNoLowerBound => {
            " without a check that rejects values <= 0 (a negative amount increases it, 0 makes it free)"
        }
        SinkCond::IfTransfer => {
            " without both a lower and an upper bound (a transfer of a client amount: a negative amount takes from the receiver)"
        }
        SinkCond::IfBounds => {
            " without both a lower and an upper bound or a lookup in a server table (a sink from `sinks` in remotelint.toml)"
        }
        _ => " without a bounds or membership check",
    };
    let place = helper
        .map(|h| {
            let comma = if tail.starts_with(';') { "" } else { "," };
            format!(" in `{h}`, called by the handler{comma}")
        })
        .unwrap_or_default();
    format!(
        "client-controlled argument `{param}`{origin}{through} reaches {}{place}{tail}",
        hit.sink
    )
}

/// Identifier fragments of an admin or permission check anywhere in a
/// handler (`isAdmin(player)`, `Admins[player.UserId]`, `game.CreatorId`,
/// `player:GetRankInGroup(id)`).
fn admin_evidence(block: &Block) -> bool {
    any_ident(block, admin_word)
}

#[allow(clippy::too_many_arguments)]
fn analyze_handler(
    site: &HandlerSite,
    body: &FunctionBody,
    wrap: Wrap,
    cfg: &Config,
    path: &str,
    file: &FileFacts,
    env: &Env,
    out: &mut Vec<Finding>,
) {
    let functions = &env.scope.functions;
    // The sending Player is injected by the engine or library: the first
    // parameter after `skip_params` (`self`), or the second for libraries that
    // pass `(data, player)` (ByteNet), whose only client value comes first.
    let sender_at = site.skip_params + usize::from(site.data_first);
    let client_at =
        |i: usize| i >= site.skip_params && i != sender_at && (!site.data_first || i < sender_at);
    let named_params: Vec<Option<String>> = body
        .parameters()
        .iter()
        .map(|p| match p {
            Parameter::Name(t) => ident(t).map(str::to_string),
            _ => None,
        })
        .collect();
    let sender = named_params.get(sender_at).cloned().flatten();
    let params: Vec<String> = named_params
        .iter()
        .enumerate()
        .filter(|(i, _)| client_at(*i))
        .filter_map(|(_, n)| n.clone())
        .filter(|n| !n.starts_with('_'))
        .collect();
    // `function(player, ...)` with `local a, b = ...` names the arguments.
    let mut params = params;
    let mut sender = sender;
    let mut varargs = VarargLocals::default();
    body.block().visit(&mut varargs);
    // A vararg's position in the full parameter list: named parameters come
    // first. Positions before `skip_params` are `self` (Knit dot form); without
    // a named sender the vararg at `sender_at` is the sending Player.
    let no_named_sender = sender.is_none();
    let named = body
        .parameters()
        .iter()
        .take_while(|p| matches!(p, Parameter::Name(_)))
        .count();
    let mut vararg_params = HashSet::new();
    for (n, idx) in varargs.found {
        let at = named + idx;
        if no_named_sender && at == sender_at {
            sender = Some(n);
        } else if client_at(at)
            && !n.starts_with('_')
            && !params.contains(&n)
            && sender.as_deref() != Some(&n)
        {
            vararg_params.insert(n.clone());
            params.push(n);
        }
    }
    // `local args = {...}` after a named sender: a table of client values.
    let mut vararg_tables = Vec::new();
    if client_at(named) && named > sender_at {
        for n in varargs.tables {
            if !n.starts_with('_') && !params.contains(&n) && sender.as_deref() != Some(&n) {
                vararg_params.insert(n.clone());
                vararg_tables.push(n.clone());
                params.push(n);
            }
        }
    }

    // `local n = tonumber(amount)`: `n` is a client-derived number. tonumber
    // checks the type but not NaN/infinity (`tonumber("nan")` is NaN).
    // An alias declared in a nested block whose name is also used outside
    // that block is ambiguous (the outside uses are another variable or a
    // global); it is dropped rather than misattributed.
    let mut aliases: Vec<TonumberAlias> = Vec::new();
    for a in varargs.tonumber_aliases {
        if params.contains(&a.source)
            && !a.alias.starts_with('_')
            && !params.contains(&a.alias)
            && sender.as_deref() != Some(a.alias.as_str())
            && !a
                .scope
                .is_some_and(|r| name_used_outside(body.block(), &a.alias, r))
        {
            params.push(a.alias.clone());
            aliases.push(a);
        }
    }

    let mut ha = HandlerAnalysis::new(cfg, sender, params);
    ha.functions = Some(functions);
    ha.checkers = Some(&file.checkers);
    ha.env = Some(env);
    // Vararg arguments come into scope at their `local x = ...` declaration.
    ha.dead.extend(vararg_params.iter().cloned());
    ha.vararg_params = vararg_params;
    ha.vararg_decls = varargs.decls;
    for a in &aliases {
        ha.mark_all(&a.alias, Chk::Typed);
        ha.mark_all(&a.alias, Chk::NumberTyped);
        if a.finite {
            ha.mark_all(&a.alias, Chk::Finite);
        }
    }
    for t in &vararg_tables {
        // Built by the handler itself: always a table.
        ha.mark_typed(t, (0, 0));
    }
    body.visit(&mut ha);
    // A membership loop over a server list validates the key it matches.
    let mut loops = MembershipLoops {
        ha: &ha,
        found: Vec::new(),
    };
    body.block().visit(&mut loops);
    let membership = std::mem::take(&mut loops.found);
    for (p, range) in membership {
        let p = ha.canon(&p);
        for c in [Chk::Typed, Chk::Bounded, Chk::ValueBounded, Chk::Owned] {
            ha.f(&p).c[c as usize].add(range);
        }
    }
    let origin = |p: &str| -> String {
        aliases
            .iter()
            .find(|a| a.alias == p)
            .map(|a| format!(" (`tonumber({})`)", a.source))
            .unwrap_or_default()
    };
    if wrap.wrapped || site.rate_limited {
        // A wrapper (rate limiter, schema validator) may guard the handler;
        // BridgeNet2 `bridge:RateLimit(n)` limits it.
        ha.rate_evidence = true;
    }
    if site.typed {
        // The library's deserializer enforced the declared types; ranges,
        // NaN/infinity and Instance ownership are not assumed (docs/libraries.md).
        let names: Vec<String> = ha.params.clone();
        for p in names {
            ha.mark_typed(&p, (0, 0));
        }
    }
    if wrap.has_schema {
        let names: Vec<String> = ha.params.clone();
        for p in names {
            ha.validate_fully(&p);
        }
    }

    // Rate-limit evidence from identifier names.
    // A name alone proves nothing (`lastCall[player]` that is only read
    // limits nothing): it counts when it is called or used as an object
    // (`Cooldown.active(player)`, `limiter:Check()`), or written.
    let tokens: Vec<&TokenReference> = body.block().tokens().collect();
    let text_at = |i: usize| {
        tokens
            .get(i)
            .map(|t| t.token().to_string())
            .unwrap_or_default()
    };
    let mut prev_is_access = false;
    for (i, t) in tokens.iter().enumerate() {
        if let Some(name) = ident(t)
            && !prev_is_access
        {
            let l = name.to_ascii_lowercase();
            if RATE_WORDS.iter().any(|w| l.contains(w)) {
                let next = text_at(i + 1);
                let mut after = i + 1;
                if next == "[" {
                    let mut depth = 0usize;
                    while after < tokens.len() {
                        match text_at(after).as_str() {
                            "[" => depth += 1,
                            "]" => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        after += 1;
                    }
                    after += 1;
                }
                let following = text_at(after);
                let used = matches!(next.as_str(), "(" | ":" | ".");
                let written = matches!(following.as_str(), "=" | "+=" | "-=" | "..=");
                if used || written {
                    ha.rate_at.push(pos_of(*t));
                }
            }
        }
        let text = t.token().to_string();
        prev_is_access = text == "." || text == ":";
    }
    // A time read is a rate limit only if a timestamp is stored somewhere
    // in the file under a name this handler reads (`last[player] = now`).
    // A timestamp table that is compared but never written limits nothing.
    if !ha.time_at.is_empty()
        && (file.time_roots.contains("*")
            || referenced_names(body.block())
                .iter()
                .any(|n| file.time_roots.contains(n)))
    {
        let t = std::mem::take(&mut ha.time_at);
        ha.rate_at.extend(t);
    }
    // Lookups `T[p]` (reads only) count as membership validation.
    ha.finish_lookups();
    // A bound on the source value makes the alias bounded too (comparing a
    // string with a number throws); a length check (`#amount > 5`) or a
    // non-number validator (`t.string`) does not: "-9999" is five characters.
    // A finite check on the source only carries over when the source is known
    // to be a number: `amount ~= amount` passes for the strings "nan" or
    // "1e999", which `tonumber` (strtod) turns into NaN or infinity.
    for a in &aliases {
        let s = &ha.facts[&a.source];
        let (finite, bounded, lower) = (
            s.has(Chk::Finite) && s.has(Chk::NumberChecked),
            s.has(Chk::ValueBounded),
            s.has(Chk::ValueBounded) && s.has(Chk::Lower),
        );
        for (on, c) in [
            (finite, Chk::Finite),
            (bounded, Chk::Bounded),
            (lower, Chk::Lower),
        ] {
            if on {
                ha.mark_all(&a.alias, c);
            }
        }
    }
    // Client arguments whose value leaves the handler.
    let escaped: HashSet<String> = ha
        .escaped
        .iter()
        .flat_map(|n| ha.roots(n).into_iter().map(|(p, _)| p))
        .collect();
    let kept: HashSet<String> = ha
        .kept
        .iter()
        .flat_map(|n| ha.roots(n).into_iter().map(|(p, _)| p))
        .collect();
    let stored: HashSet<String> = ha
        .stored
        .iter()
        .flat_map(|n| ha.roots(n).into_iter().map(|(p, _)| p))
        .collect();

    let remote = Some(site.remote.clone());
    let label = site.kind.label();
    let mut found: Vec<Finding> = Vec::new();
    let mut rl003_params = HashSet::new();
    let mut plain_uses: HashSet<(Option<String>, usize)> = HashSet::new();
    let mut reported_sinks = HashSet::new();

    let mut report_sink =
        |found: &mut Vec<Finding>, param: &str, hit: &SinkHit, msg: String, conf: Confidence| {
            // One report per argument and movement property: a client CFrame
            // written to every limb is one problem.
            let prop = last_segment(hit.sink.trim_matches('`')).to_string();
            let key = if MOVEMENT_PROPS.contains(&prop.as_str()) {
                prop
            } else {
                hit.sink.clone()
            };
            if !reported_sinks.insert((param.to_string(), key)) {
                return;
            }
            let mut fd = make_finding(
                "RL004",
                msg,
                path,
                hit.pos,
                Some(param.to_string()),
                remote.clone(),
            );
            if let Some(l) = hit.level {
                fd.level = l;
            }
            fd.confidence = conf;
            found.push(fd);
        };

    for hit in &ha.sinks {
        for (p, names) in ha.roots(&hit.name) {
            let facts = path_facts(&ha, &names);
            // A property of a client-chosen Instance is a server value.
            let via_field = hit.via_field || names.iter().any(|n| ha.alias_via_field.contains(n));
            if via_field && facts.clone().any(|f| f.instance_evidence) {
                continue;
            }
            if !sink_fires(hit.cond, facts.map(|f| (f, hit.pos))) {
                continue;
            }
            let msg = sink_message(&p, &hit.name, &origin(&p), hit, None);
            let conf = sink_confidence(hit, via_field, false, path_facts(&ha, &names));
            report_sink(&mut found, &p, hit, msg, conf);
        }
    }

    // Calls to helpers (of this script or of required modules) that receive
    // client values: what the helper does with them, minus what the checks
    // before the call cover.
    ha.admin_words(body.block());
    let applied = env.compose(&ha);
    for ap in &applied {
        let EffectKind::Sink { sink, cond, level } = &ap.effect.kind else {
            continue;
        };
        let hit = SinkHit {
            name: String::new(),
            via_field: ap.via_field,
            sink: sink.clone(),
            pos: ap.report_at(env),
            cond: *cond,
            level: *level,
        };
        let msg = sink_message(
            &ap.root,
            "",
            &origin(&ap.root),
            &hit,
            Some(&ap.effect.chain),
        );
        let conf = sink_confidence(&hit, ap.via_field, true, std::iter::empty::<&Facts>());
        report_sink(&mut found, &ap.root, &hit, msg, conf);
    }

    let admin_anywhere = admin_evidence(body.block());
    let single_sender = ha
        .sender
        .as_deref()
        .is_some_and(|s| single_sender_gate(body, s, &ha.params));
    for p in &ha.params {
        let f = &ha.facts[p];
        let hostile = f
            .hostiles
            .iter()
            .find(|(at, _)| !(f.at(Chk::Distance, *at) || f.at(Chk::Validated, *at)));
        let mutation = f
            .mutations
            .iter()
            .find(|(at, _)| !(f.at(Chk::Owned, *at) || f.at(Chk::Distance, *at)));
        let finding = if let Some((pos, what)) = &f.player_action
            && !ha.admin.covers(*pos)
        {
            Some((
                *pos,
                format!(
                    "client-chosen Player `{p}` is the target of {what} without an admin or permission check: any player can do this to any other player"
                ),
                if admin_anywhere {
                    Confidence::Medium
                } else {
                    Confidence::High
                },
            ))
        } else if let Some((pos, what)) = hostile {
            Some((
                *pos,
                format!(
                    "client-chosen target `{p}` is damaged ({what}) without a distance or hit check: an exploiter can hit any target anywhere (a team or self check is not a hit check)"
                ),
                if f.has(Chk::Distance) || f.has(Chk::Validated) {
                    Confidence::Medium
                } else {
                    Confidence::High
                },
            ))
        } else if f.instance_evidence
            && let Some((pos, what)) = mutation
        {
            Some((
                *pos,
                format!(
                    "client-supplied Instance `{p}` is modified ({what}) without an ownership check (IsDescendantOf, GetPlayerFromCharacter, owner comparison with the sender)"
                ),
                if f.has(Chk::Owned) || f.has(Chk::Distance) || f.anchored {
                    Confidence::Medium
                } else {
                    Confidence::High
                },
            ))
        } else {
            None
        };
        if let Some((pos, msg, conf)) = finding {
            rl003_params.insert(p.clone());
            let mut fd = make_finding("RL003", msg, path, pos, Some(p.clone()), remote.clone());
            fd.confidence = conf;
            found.push(fd);
        }
    }
    for p in &ha.params {
        let f = &ha.facts[p];
        let escapes = escaped.contains(p);
        if !rl003_params.contains(p) {
            if let Some((pos, text)) = &f.broken_guard
                && !f.has(Chk::Typed)
            {
                found.push(make_finding(
                    "RL001",
                    format!("`{text}` is always false (`not` applies before `==`), so argument `{p}` of the {label} handler for `{}` is never type-checked; write `typeof({p}) ~= ...`", site.remote),
                    path,
                    *pos,
                    Some(p.clone()),
                    remote.clone(),
                ));
            } else if let Some((pos, kind)) = f
                .direct_uses
                .iter()
                .find(|(at, _)| !(f.at(Chk::Typed, *at) || f.at(Chk::Owned, *at)))
                .copied()
            {
                let misplaced = f.has(Chk::Typed);
                let check = if misplaced {
                    "before its type check (move the check before the first use)"
                } else {
                    "without a type check (typeof/type/tonumber/assert/t/validator)"
                };
                let mut fd = make_finding(
                    "RL001",
                    format!(
                        "argument `{p}` of the {label} handler for `{}` is {kind} {check}",
                        site.remote
                    ),
                    path,
                    pos,
                    Some(p.clone()),
                    remote.clone(),
                );
                // A wrong type that only reaches arithmetic, a comparison or
                // a string operation makes the handler throw; it is "high"
                // only when the value is kept (stored, a key, a loop bound).
                let persists = kept.contains(p)
                    || matches!(
                        kind,
                        "used as a table key in a write"
                            | "used as a loop bound"
                            | "stored in server state"
                    );
                fd.confidence = if misplaced || !persists {
                    Confidence::Medium
                } else {
                    Confidence::High
                };
                if !kept.contains(p)
                    && !matches!(
                        kind,
                        "used as a table key in a write"
                            | "used as a loop bound"
                            | "stored in server state"
                    )
                {
                    plain_uses.insert((Some(p.clone()), pos.0));
                }
                let length_only = kind == "length-taken";
                if single_sender && kind != "used as a loop bound" {
                    fd.level = Level::Note;
                    fd.confidence = Confidence::Low;
                    fd.message.push_str("; only one fixed player passes the sender check, so a wrong type only breaks their own call (low impact)");
                } else if (!escapes || length_only)
                    && !matches!(
                        kind,
                        "used as a table key in a write"
                            | "used as a loop bound"
                            | "stored in server state"
                    )
                {
                    fd.level = Level::Note;
                    fd.confidence = Confidence::Low;
                    fd.message.push_str(if length_only {
                        "; `#` of a wrong type only makes the handler throw (low impact)"
                    } else {
                        "; the value does not leave the handler, so a wrong type only makes it throw (low impact)"
                    });
                }
                found.push(fd);
            }
        }
        if let Some((pos, _)) = f
            .numeric_uses
            .iter()
            .find(|(at, outside)| {
                (*outside || stored.contains(p))
                    && !f.at(Chk::Finite, *at)
                    && (f.at(Chk::NumberTyped, *at) || f.at(Chk::NumberChecked, *at))
            })
            .copied()
        {
            let mut fd = make_finding(
                "RL002",
                format!(
                    "number argument `{p}`{} is used without a NaN/infinity check (`{p} ~= {p}` or math.isfinite); NaN passes every range check",
                    origin(p)
                ),
                path,
                pos,
                Some(p.clone()),
                remote.clone(),
            );
            // NaN corrupts only the state it is written to, which is often the
            // sender's own: never more than medium (checked on labelled
            // samples, where every high RL002 was low impact).
            fd.confidence = if single_sender {
                Confidence::Low
            } else {
                Confidence::Medium
            };
            found.push(fd);
        }
    }
    // A server object picked by a client id and changed with client data,
    // or a client value stored as the equipped item, with no ownership,
    // turn or membership check against the sender.
    if !admin_anywhere {
        let mut seen = HashSet::new();
        for u in &ha.entity_uses {
            if rl003_params.contains(&u.key)
                || !seen.insert(u.key.clone())
                || ha.ownership_evidence(&u.key, u.local.as_deref(), u.pos)
            {
                continue;
            }
            let (msg, conf) = if u.equip {
                (
                    format!(
                        "client-chosen `{}` is stored as the sender's equipped item ({}) without an ownership or unlock check: any item can be equipped",
                        u.key, u.what
                    ),
                    Confidence::Low,
                )
            } else {
                (
                    format!(
                        "client-chosen `{}` picks a server object that is changed with client data ({}) without an ownership, turn or membership check against the sender: any player can act on any entry",
                        u.key, u.what
                    ),
                    Confidence::Medium,
                )
            };
            let mut fd = make_finding(
                "RL003",
                msg,
                path,
                u.pos,
                Some(u.key.clone()),
                remote.clone(),
            );
            fd.confidence = conf;
            found.push(fd);
        }
    }
    // An equip remote whose client-chosen item is only looked up in a global
    // table: nothing says the sender owns or unlocked it.
    if !admin_anywhere
        && let Some(sender) = ha.sender.as_deref()
        && let Some(p) = ha.params.first()
        && !rl003_params.contains(p)
        && !escaped.contains(p)
        && ["equip", "wear"]
            .iter()
            .any(|w| site.remote.to_ascii_lowercase().contains(w))
        && !["unequip", "unwear", "remove"]
            .iter()
            .any(|w| site.remote.to_ascii_lowercase().contains(w))
        && !ha.entity_uses.iter().any(|u| u.equip)
        && !any_ident(body.block(), |n| {
            let l = n.to_ascii_lowercase();
            [
                "own",
                "inventory",
                "unlock",
                "purchase",
                "bought",
                "backpack",
                "hasitem",
                "hastool",
                "collection",
                "profile",
                "data",
                "stats",
                "save",
                "has",
            ]
            .iter()
            .any(|w| l.contains(w))
        })
        && !ha.facts[p].has(Chk::Owned)
        && !ha.facts[p].has(Chk::Validated)
        && referenced_names(body.block()).contains(sender)
        && ha.facts[p].has(Chk::Bounded)
    {
        let mut fd = make_finding(
            "RL003",
            format!(
                "client-chosen `{p}` picks the item equipped by `{}` and nothing in the handler checks that the sender owns or unlocked it (a lookup in a global table only checks that the item exists): any item can be equipped",
                site.remote
            ),
            path,
            site.pos,
            Some(p.clone()),
            remote.clone(),
        );
        fd.confidence = Confidence::Low;
        found.push(fd);
    }
    // `if not owned(title) then player:Kick() end` without a `return`: the
    // handler goes on and writes the rejected value.
    if let Some(sender) = ha.sender.as_deref() {
        let mut ks = KickScan {
            sender,
            params: &ha.params,
            found: Vec::new(),
        };
        body.block().visit(&mut ks);
        for (kick, param, write) in ks.found {
            let mut fd = make_finding(
                "RL003",
                format!(
                    "`{sender}:Kick()` does not stop the handler: after the rejected `{param}` the code goes on and writes it (line {}); add `return` after the kick",
                    write.0
                ),
                path,
                kick,
                Some(param),
                remote.clone(),
            );
            fd.confidence = Confidence::Medium;
            fd.level = Level::Note;
            found.push(fd);
        }
    }
    // Effects of called helpers on client Instances, Players and uses that
    // need a type check (RL004 sinks were reported above).
    for ap in &applied {
        let p = &ap.root;
        let at = format!("`{}`, called by the handler,", ap.effect.chain);
        let (rule, msg) = match &ap.effect.kind {
            EffectKind::Mutation(what) => (
                "RL003",
                format!(
                    "client-supplied Instance `{p}` is modified ({what}) in {at} without an ownership check (IsDescendantOf, GetPlayerFromCharacter, owner comparison with the sender)"
                ),
            ),
            EffectKind::Hostile(what) => (
                "RL003",
                format!(
                    "client-chosen target `{p}` is damaged ({what}) in {at} without a distance or hit check: an exploiter can hit any target anywhere"
                ),
            ),
            EffectKind::PlayerAction(what) => (
                "RL003",
                format!(
                    "client-chosen Player `{p}` is the target of {what} in {at} without an admin or permission check: any player can do this to any other player"
                ),
            ),
            EffectKind::Use(kind) => (
                "RL001",
                format!(
                    "argument `{p}` of the {label} handler for `{}` is {kind} in {at} without a type check (typeof/type/tonumber/assert/t/validator)",
                    site.remote
                ),
            ),
            EffectKind::Sink { .. } => continue,
        };
        let duplicate = if rule == "RL003" {
            rl003_params.contains(p)
        } else {
            rl003_params.contains(p)
                || found
                    .iter()
                    .any(|f| f.rule_id == rule && f.param.as_deref() == Some(p.as_str()))
        };
        if duplicate {
            continue;
        }
        if rule == "RL003" {
            rl003_params.insert(p.clone());
        }
        let mut fd = make_finding(
            rule,
            msg,
            path,
            ap.report_at(env),
            Some(p.clone()),
            remote.clone(),
        );
        fd.confidence = Confidence::Medium;
        found.push(fd);
    }
    // A handler that cannot know who fired it but changes shared state: any
    // player (or exploiter) can trigger it.
    if matches!(site.kind, HandlerKind::Event | HandlerKind::Invoke)
        && !site.typed
        && body.parameters().iter().count() <= site.skip_params
        && ha.sender.is_none()
        && ha.params.is_empty()
        && !admin_anywhere
        && let Some((pos, target)) = world_write(body)
    {
        let mut fd = make_finding(
            "RL003",
            format!(
                "{label} handler for `{}` takes no player argument but changes shared state (assignment to `{target}`): any player can trigger it; check who fired it",
                site.remote
            ),
            path,
            pos,
            None,
            remote.clone(),
        );
        fd.confidence = Confidence::Low;
        found.push(fd);
    }
    let found_others: HashSet<Option<String>> = found
        .iter()
        .filter(|f| f.rule_id != "RL001")
        .map(|f| f.param.clone())
        .collect();
    // RL004 already reports the argument on that line.
    let rl004: HashSet<(Option<String>, usize)> = found
        .iter()
        .filter(|f| f.rule_id == "RL004")
        .map(|f| (f.param.clone(), f.line))
        .collect();
    found.retain(|f| f.rule_id != "RL001" || !rl004.contains(&(f.param.clone(), f.line)));
    // RL001 on a value that only gets indexed, iterated or computed with and
    // never reaches a state change, sink or target of this handler: a wrong
    // type makes the handler throw. That is a remark, not a definite exploit.
    for f in &mut found {
        if f.rule_id == "RL001"
            && f.confidence == Confidence::High
            && plain_uses.contains(&(f.param.clone(), f.line))
            && !found_others.contains(&f.param)
        {
            f.confidence = Confidence::Medium;
            f.message.push_str(
                "; no state change or sink of this handler uses the value, so a wrong type most likely only makes it throw",
            );
        }
    }
    // Only owners, admins or listed users get past the sender check: the
    // finding is not open to every player.
    for f in &mut found {
        if f.confidence > Confidence::Low && ha.admin.covers((f.line, f.column)) {
            demote_admin_gated(f);
        }
    }
    out.extend(found);

    // Costly work in a same-file helper the handler calls counts at the call
    // (a helper with a limiter or timestamp of its own is left alone).
    for (callee, at) in std::mem::take(&mut ha.plain_calls) {
        // Knit client methods that forward to `self.Server:X` are thin
        // delegates, not the place a limiter belongs.
        if callee.contains(':') {
            continue;
        }
        let Some(hb) = resolve_helper(functions, &callee) else {
            continue;
        };
        // A helper that reads the clock and stores a timestamp it later
        // compares (`if now - stamps[p] < gap then return false end`,
        // `stamps[p] = now`) is a limiter whatever its name.
        if hb.start_position() != body.start_position()
            && reads_time(hb.block())
            && (file.time_roots.contains("*")
                || referenced_names(hb.block())
                    .iter()
                    .any(|n| file.time_roots.contains(n)))
        {
            ha.rate_at.push(at);
            continue;
        }
        if hb.start_position() == body.start_position()
            || reads_time(hb.block())
            || flag_guarded(hb.block())
        {
            continue;
        }
        // A wrapper that calls into a limiter (`Cooldown.active(p)`) is one.
        if any_ident(hb.block(), |n| {
            let l = n.to_ascii_lowercase();
            RATE_WORDS.iter().any(|w| l.contains(w))
        }) {
            ha.rate_at.push(at);
            continue;
        }
        let mut h = HandlerAnalysis::new(cfg, None, Vec::new());
        h.depth = 1;
        hb.visit(&mut h);
        let helper_guards = cost_guards(hb.block(), None, &[], &[], &file.resets);
        let nested = nested_function_ranges(hb.block());
        for (what, cpos, creation) in h.costly {
            // Work inside a callback the helper connects (`Touched`) runs per
            // event, not per call.
            if within(cpos, &nested) {
                continue;
            }
            // The helper's own guards (one-shot or state flags, admin gates)
            // bound its work.
            if helper_guards
                .iter()
                .any(|g| (g.all_work || creation) && g.from <= cpos && cpos <= g.to)
            {
                continue;
            }
            ha.costly.push((
                format!("{what} in `{}()`", last_segment(&callee)),
                at,
                creation,
            ));
        }
    }
    // An Instance created into a local takes effect when it is parented: an
    // unparented one is garbage. Its cost counts at the `x.Parent =` line.
    for (n, range) in &ha.created {
        if let Some(at) = ha.parented.get(n) {
            for c in ha.costly.iter_mut() {
                if c.2 && within(c.1, std::slice::from_ref(range)) {
                    c.1 = c.1.max(*at);
                }
            }
        }
    }
    // Arguments limited to known values (`Stats[name]` lookups, range
    // checks) cannot create an unbounded number of keys or names.
    let free: Vec<String> = ha
        .params
        .iter()
        .filter(|p| !ha.facts[*p].has(Chk::ValueBounded))
        .cloned()
        .collect();
    let guards = cost_guards(
        body.block(),
        ha.sender.as_deref(),
        &free,
        &ha.params,
        &file.resets,
    );
    let branches = if_branches(body.block());
    let unguarded = ha.costly.iter().find(|(_, pos, creation)| {
        !guards
            .iter()
            .any(|g| (g.all_work || *creation) && g.from <= *pos && *pos <= g.to)
            && !ha.rate_evidence
            && !ha.rate_limited_at(*pos, &branches)
    });
    if let Some((what, _, _)) = unguarded {
        let mut fd = make_finding(
            "RL005",
            format!(
                "{label} handler for `{}` does costly or state-changing work ({what}) with no visible rate limit or debounce",
                site.remote
            ),
            path,
            site.pos,
            None,
            remote,
        );
        let strong = [
            "SetAsync",
            "UpdateAsync",
            "IncrementAsync",
            "RemoveAsync",
            "PostAsync",
            "RequestAsync",
            "value change",
            "TakeDamage",
            "Health change",
            "Instance.new",
            "Clone",
        ];
        fd.confidence = if !what.contains(" in `") && strong.iter().any(|w| what.contains(w)) {
            Confidence::Medium
        } else {
            Confidence::Low
        };
        let at = unguarded.map(|u| u.1).unwrap_or(site.pos);
        if fd.confidence > Confidence::Low && ha.admin.covers(at) {
            demote_admin_gated(&mut fd);
        }
        out.push(fd);
    }
}

/// A finding in code that only owners, admins or listed users reach.
fn demote_admin_gated(f: &mut Finding) {
    f.confidence = Confidence::Low;
    f.level = f.level.min(Level::Note);
    f.message
        .push_str("; only owners, admins or listed users pass the sender check (low impact)");
}

/// File-wide facts the per-handler analysis depends on.
struct FileFacts {
    /// Names reset to `false`/`nil` anywhere in the file ([`reset_names`]).
    resets: HashSet<String>,
    /// Root names of variables a timestamp is written to (`last` for
    /// `last[player] = tick()`); `"*"` for writes that cannot be traced
    /// (`x:SetAttribute("Last", now)`).
    time_roots: HashSet<String>,
    /// Then-blocks of `if RunService:IsStudio() then`: code that never runs
    /// on a live server.
    studio_only: Vec<(Pos, Pos)>,
    /// Names of checker objects built by a type-checking library
    /// ([`checker_names`]).
    checkers: HashSet<String>,
}

/// Whether an expression reads the clock (`tick()`, `os.clock()`, ...).
fn reads_time(node: &impl Visit) -> bool {
    struct T(bool);
    impl Visitor for T {
        fn visit_function_call(&mut self, fc: &FunctionCall) {
            if call_chain(fc).iter().any(|c| {
                TIME_CALLS.contains(&c.callee.as_str())
                    || last_segment(&c.callee) == "GetServerTimeNow"
            }) {
                self.0 = true;
            }
        }
    }
    let mut t = T(false);
    node.visit(&mut t);
    t.0
}

/// Source ranges of function literals inside a block.
fn nested_function_ranges(block: &Block) -> Vec<(Pos, Pos)> {
    struct N(Vec<(Pos, Pos)>);
    impl Visitor for N {
        fn visit_expression(&mut self, e: &Expression) {
            if let Expression::Function(f) = e {
                self.0.push(range_of(f.body()));
            }
        }
    }
    let mut n = N(Vec::new());
    block.visit(&mut n);
    n.0
}

/// A helper that tests a flag in an `if` and writes the same flag
/// (`if not Tool.Enabled then return end ... Tool.Enabled = false`, or a
/// plain `if not jumpEnabled ... jumpEnabled = false`): its own debounce,
/// whatever the flag is called.
fn flag_guarded(block: &Block) -> bool {
    #[derive(Default)]
    struct F {
        conds: Vec<String>,
        writes: HashSet<String>,
    }
    impl Visitor for F {
        fn visit_if(&mut self, node: &If) {
            let text: Vec<String> = node
                .condition()
                .tokens()
                .map(|t| t.token().to_string())
                .collect();
            self.conds.push(text.join(" ").replace(" . ", "."));
        }
        fn visit_assignment(&mut self, a: &Assignment) {
            for v in a.variables() {
                let t = compact(v);
                if !t.contains(['(', '[']) {
                    self.writes.insert(t);
                }
            }
        }
    }
    let mut f = F::default();
    block.visit(&mut f);
    // The written name must stand alone in the condition (`Enabled` in
    // `Tool.Enabled` counts, `Jump` inside `JumpEnabled` does not).
    let standalone = |c: &str, w: &str| {
        c.match_indices(w).any(|(i, _)| {
            let before = c[..i].chars().next_back();
            let after = c[i + w.len()..].chars().next();
            let word = |ch: Option<char>| ch.is_some_and(|x| x.is_alphanumeric() || x == '_');
            !word(before) && !word(after)
        })
    };
    f.writes
        .iter()
        .any(|w| f.conds.iter().any(|c| standalone(c, w)))
}

/// Source ranges of `if RunService:IsStudio() then ... end` blocks (a plain
/// positive condition, optionally `and`-ed with more).
/// `if player ~= Owner then return end` at the top of the handler: only one
/// fixed player (the owner of a tool, the current turn) gets past it, so what
/// the client sends can only hurt that player's own call.
/// A rejection that does not stop the handler: `if bad then player:Kick() end`
/// followed by code that writes the rejected value (see [`kick_without_exit`]).
struct KickScan<'a> {
    sender: &'a str,
    params: &'a [String],
    found: Vec<(Pos, String, Pos)>,
}

impl KickScan<'_> {
    /// The position of a `sender:Kick()` / `sender:Destroy()` statement of `b`.
    fn kick_in(&self, b: &Block) -> Option<Pos> {
        b.stmts().find_map(|st| {
            let Stmt::FunctionCall(fc) = st else {
                return None;
            };
            call_chain(fc)
                .iter()
                .any(|c| {
                    c.receiver_is_root
                        && c.root.as_deref() == Some(self.sender)
                        && matches!(c.method.as_deref(), Some("Kick" | "Destroy"))
                })
                .then(|| pos_of(fc))
        })
    }

    /// A statement that writes state with a client value.
    fn writes_client_value(&self, st: &Stmt) -> bool {
        let uses = referenced_names(st);
        if !self.params.iter().any(|p| uses.contains(p)) {
            return false;
        }
        match st {
            Stmt::Assignment(a) => a
                .variables()
                .iter()
                .any(|v| matches!(v, Var::Expression(_))),
            Stmt::CompoundAssignment(_) => true,
            Stmt::FunctionCall(fc) => call_chain(fc).iter().any(|c| {
                c.method.as_deref() == Some("SetAttribute")
                    || state_writer_name(last_segment(&c.callee))
            }),
            _ => false,
        }
    }
}

impl Visitor for KickScan<'_> {
    fn visit_block(&mut self, b: &Block) {
        let stmts: Vec<&Stmt> = b.stmts().collect();
        for (i, st) in stmts.iter().enumerate() {
            let Stmt::If(node) = st else { continue };
            if exits(node.block()) {
                continue;
            }
            let cond = referenced_names(node.condition());
            let Some(param) = self.params.iter().find(|p| cond.contains(*p)) else {
                continue;
            };
            let Some(kick) = self.kick_in(node.block()) else {
                continue;
            };
            let write = stmts[i + 1..]
                .iter()
                .find(|s| self.writes_client_value(s))
                .map(|s| pos_of(*s));
            if let Some(write) = write {
                self.found.push((kick, param.clone(), write));
            }
        }
    }
}

/// Loops that look a client value up in a server-side list: `for _, v in
/// pairs(list) do if v.id == key then found = true end end` followed by
/// `if not found then return end`. The value is checked against the list
/// from that guard to the end of its block.
struct MembershipLoops<'a, 'c> {
    ha: &'a HandlerAnalysis<'c>,
    found: Vec<(String, Range)>,
}

impl MembershipLoops<'_, '_> {
    /// The list a `for` loop walks, without `pairs(...)`/`ipairs(...)`.
    fn walked(gf: &GenericFor) -> Option<&Expression> {
        let e = gf.expressions().iter().next()?;
        if let Expression::FunctionCall(fc) = strip(e)
            && matches!(compact(fc.prefix()).as_str(), "pairs" | "ipairs" | "next")
            && let [call] = call_chain(fc).as_slice()
        {
            return arg_exprs(call.args).first().copied();
        }
        Some(e)
    }

    /// `v.id == key` in an `if` of the loop: the client value and the flag the
    /// then-block sets to `true`.
    fn matched(&self, gf: &GenericFor) -> Vec<(String, String)> {
        let loop_vars: HashSet<String> = gf
            .names()
            .iter()
            .filter_map(|n| ident(n).map(str::to_string))
            .collect();
        let mut out = Vec::new();
        let mut stack: Vec<&Stmt> = gf.block().stmts().collect();
        while let Some(st) = stack.pop() {
            let Stmt::If(node) = st else { continue };
            stack.extend(node.block().stmts());
            let Expression::BinaryOperator { lhs, binop, rhs } = strip(node.condition()) else {
                continue;
            };
            if binop.token().token().to_string() != "==" {
                continue;
            }
            for (key_side, elem_side) in
                [(lhs.as_ref(), rhs.as_ref()), (rhs.as_ref(), lhs.as_ref())]
            {
                let Some(p) = self.ha.param_of(key_side) else {
                    continue;
                };
                if !referenced_names(elem_side)
                    .iter()
                    .any(|n| loop_vars.contains(n))
                {
                    continue;
                }
                for st in node.block().stmts() {
                    if let Stmt::Assignment(a) = st
                        && let (Some(Var::Name(v)), Some(e)) =
                            (a.variables().iter().next(), a.expressions().iter().next())
                        && compact(e) == "true"
                        && let Some(flag) = ident(v)
                    {
                        out.push((p.clone(), flag.to_string()));
                    }
                }
            }
        }
        out
    }

    /// `if not flag then return end` / `if flag == false then return end`.
    fn rejects_unmatched(node: &If, flag: &str) -> bool {
        if !exits(node.block()) || node.else_block().is_some() || node.else_if().is_some() {
            return false;
        }
        let c = compact(node.condition());
        c == format!("not{flag}")
            || c == format!("{flag}==false")
            || c == format!("{flag}~=true")
            || c == format!("not({flag})")
    }
}

impl Visitor for MembershipLoops<'_, '_> {
    fn visit_block(&mut self, b: &Block) {
        let stmts: Vec<&Stmt> = b.stmts().collect();
        for (i, st) in stmts.iter().enumerate() {
            let Stmt::GenericFor(gf) = st else { continue };
            // A list that is not made of client values.
            if !MembershipLoops::walked(gf).is_some_and(|e| self.ha.flows_of(e).is_empty()) {
                continue;
            }
            for (p, flag) in self.matched(gf) {
                let guard = stmts[i + 1..].iter().find_map(|s| match s {
                    Stmt::If(n) if MembershipLoops::rejects_unmatched(n, &flag) => Some(n),
                    _ => None,
                });
                if let Some(n) = guard {
                    self.found.push((p, (range_of(n).1, range_of(b).1)));
                }
            }
        }
    }
}

fn single_sender_gate(body: &FunctionBody, sender: &str, params: &[String]) -> bool {
    for s in body.block().stmts() {
        let Stmt::If(node) = s else { continue };
        if node.else_if().is_some() || node.else_token().is_some() || !exits(node.block()) {
            continue;
        }
        let mut conds = Vec::new();
        split_op(node.condition(), "or", &mut conds);
        for c in conds {
            let Some((op, l, r)) = binop_text(c) else {
                continue;
            };
            if op != "~=" {
                continue;
            }
            for (a, b) in [(l, r), (r, l)] {
                if as_name(a) == Some(sender) {
                    let names = referenced_names(b);
                    let plain = !names.is_empty()
                        && !names.contains(sender)
                        && !names.iter().any(|n| params.contains(n))
                        && !matches!(b, Expression::FunctionCall(_));
                    let b_text = compact(b);
                    // A path or name, not a number, string or call.
                    if plain && !b_text.contains('(') {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// The first assignment in a handler to a property or entry of something it
/// did not declare itself (`workspace.Gate.Value = true`, `State.open = 1`):
/// position and target text.
fn world_write(body: &FunctionBody) -> Option<(Pos, String)> {
    #[derive(Default)]
    struct W {
        locals: HashSet<String>,
        first: Option<(Pos, String)>,
    }
    impl W {
        fn target(&mut self, v: &Var) {
            if self.first.is_some() {
                return;
            }
            if let Var::Expression(ve) = v
                && matches!(ve.suffixes().last(), Some(Suffix::Index(_)))
                && let Prefix::Name(t) = ve.prefix()
                && let Some(root) = ident(t)
                && !self.locals.contains(root)
            {
                self.first = Some((pos_of(v), compact(v)));
            }
        }
    }
    impl Visitor for W {
        fn visit_local_assignment(&mut self, la: &LocalAssignment) {
            for n in la.names() {
                if let Some(n) = ident(n) {
                    self.locals.insert(n.to_string());
                }
            }
        }
        fn visit_local_function(&mut self, lf: &LocalFunction) {
            if let Some(n) = ident(lf.name()) {
                self.locals.insert(n.to_string());
            }
        }
        fn visit_generic_for(&mut self, gf: &GenericFor) {
            for n in gf.names() {
                if let Some(n) = ident(n) {
                    self.locals.insert(n.to_string());
                }
            }
        }
        fn visit_numeric_for(&mut self, nf: &NumericFor) {
            if let Some(n) = ident(nf.index_variable()) {
                self.locals.insert(n.to_string());
            }
        }
        fn visit_assignment(&mut self, a: &Assignment) {
            for v in a.variables() {
                self.target(v);
            }
        }
        fn visit_compound_assignment(&mut self, c: &full_moon::ast::CompoundAssignment) {
            self.target(c.lhs());
        }
    }
    let mut w = W::default();
    for p in body.parameters() {
        if let Parameter::Name(t) = p
            && let Some(n) = ident(t)
        {
            w.locals.insert(n.to_string());
        }
    }
    body.block().visit(&mut w);
    w.first
}

/// A handler whose whole body is one `if` that needs `IsStudio()` to be true.
fn studio_gated(body: &FunctionBody, studio_only: &[(Pos, Pos)]) -> bool {
    let mut stmts = body.block().stmts();
    match (stmts.next(), stmts.next(), body.block().last_stmt()) {
        (Some(Stmt::If(n)), None, None) => {
            let then = pos_of(n.then_token());
            studio_only.iter().any(|(s, _)| *s == then)
        }
        _ => false,
    }
}

fn studio_only_ranges(node: &impl Visit) -> Vec<(Pos, Pos)> {
    struct S(Vec<(Pos, Pos)>);
    impl Visitor for S {
        fn visit_if(&mut self, node: &If) {
            let cond: String = node
                .condition()
                .tokens()
                .map(|t| t.token().to_string())
                .collect::<Vec<_>>()
                .join(" ");
            let positive =
                cond.contains("IsStudio ( )") && !cond.split(' ').any(|w| w == "not" || w == "or");
            if positive {
                let mut end = pos_of(node.end_token());
                if let Some(ei) = node.else_if()
                    && let Some(first) = ei.first()
                {
                    end = pos_of(first.else_if_token());
                } else if let Some(e) = node.else_token() {
                    end = pos_of(e);
                }
                self.0.push((pos_of(node.then_token()), end));
            }
        }
    }
    let mut v = S(Vec::new());
    node.visit(&mut v);
    v.0
}

/// Root names of variables that a timestamp is written to anywhere in the
/// file (see [`FileFacts::time_roots`]).
fn time_written_roots(node: &impl Visit) -> HashSet<String> {
    #[derive(Default)]
    struct W {
        /// Locals holding a time value (`local now = tick()`).
        time_locals: HashSet<String>,
        roots: HashSet<String>,
    }
    impl W {
        fn timed(&self, e: &Expression) -> bool {
            reads_time(e)
                || referenced_names(e)
                    .iter()
                    .any(|n| self.time_locals.contains(n))
        }
    }
    impl Visitor for W {
        fn visit_local_assignment(&mut self, la: &LocalAssignment) {
            let exprs: Vec<&Expression> = la.expressions().iter().collect();
            for (i, n) in la.names().iter().enumerate() {
                if let (Some(n), Some(e)) = (ident(n), exprs.get(i))
                    && self.timed(e)
                {
                    self.time_locals.insert(n.to_string());
                }
            }
        }
        fn visit_assignment(&mut self, a: &Assignment) {
            let exprs: Vec<&Expression> = a.expressions().iter().collect();
            for (i, var) in a.variables().iter().enumerate() {
                let Some(e) = exprs.get(i).or(exprs.last()) else {
                    continue;
                };
                if !self.timed(e) {
                    continue;
                }
                if let Some(root) = var.tokens().find_map(ident) {
                    self.roots.insert(root.to_string());
                    if matches!(var, Var::Name(_)) {
                        self.time_locals.insert(root.to_string());
                    }
                }
            }
        }
        fn visit_function_call(&mut self, fc: &FunctionCall) {
            for c in call_chain(fc) {
                let stores = matches!(
                    c.method.as_deref(),
                    Some("SetAttribute" | "Set" | "set" | "SetAsync" | "UpdateAsync")
                ) || matches!(c.callee.as_str(), "table.insert" | "rawset");
                if stores && arg_exprs(c.args).iter().any(|a| self.timed(a)) {
                    self.roots.insert("*".to_string());
                }
            }
        }
    }
    let mut w = W::default();
    node.visit(&mut w);
    w.roots
}

/// For every `if` statement in a handler, the source range of each branch:
/// the `then` block, each `elseif` (condition included) and the `else` block.
fn if_branches(block: &Block) -> Vec<Vec<(Pos, Pos)>> {
    struct B(Vec<Vec<(Pos, Pos)>>);
    impl Visitor for B {
        fn visit_if(&mut self, node: &If) {
            let mut starts = vec![pos_of(node.then_token())];
            if let Some(ei) = node.else_if() {
                starts.extend(ei.iter().map(|e| pos_of(e.else_if_token())));
            }
            if let Some(e) = node.else_token() {
                starts.push(pos_of(e));
            }
            starts.push(pos_of(node.end_token()));
            let ranges = starts.windows(2).map(|w| (w[0], w[1])).collect();
            self.0.push(ranges);
        }
    }
    let mut b = B(Vec::new());
    block.visit(&mut b);
    b.0
}

/// `a` and `b` lie in different branches of the same `if` statement.
fn in_sibling_branches(branches: &[Vec<(Pos, Pos)>], a: Pos, b: Pos) -> bool {
    branches.iter().any(|rs| {
        let find = |p: Pos| rs.iter().position(|(s, e)| s <= &p && p < *e);
        matches!((find(a), find(b)), (Some(x), Some(y)) if x != y)
    })
}

/// A source range in which costly work is bounded by a visible guard (RL005).
#[derive(Debug)]
struct CostGuard {
    from: Pos,
    to: Pos,
    /// The guard bounds every kind of work (one-shot flag, admin gate); the
    /// others (idempotent `FindFirstChild` creation, per-player cap) only
    /// bound Instance creation.
    all_work: bool,
    /// One-shot flag: the guard is dropped if the handler resets the flag or
    /// declares it as a local.
    flag: Option<String>,
}

/// Name fragments of an admin/developer check (`isAdmin(player)`).
/// `owner` is not included: `isOwner(player, plot)` usually checks the
/// ownership of an object, not of the game.
const ADMIN_CHECKS: &[&str] = &[
    "isadmin",
    "is_admin",
    "isdeveloper",
    "is_developer",
    "isdev",
    "is_dev",
    "iscreator",
    "is_creator",
    "ismod",
    "is_mod",
    "ismoderator",
    "is_moderator",
    "isstaff",
    "is_staff",
];

fn binop_text(e: &Expression) -> Option<(String, &Expression, &Expression)> {
    match strip(e) {
        Expression::BinaryOperator { lhs, binop, rhs } => {
            Some((binop.token().token().to_string(), lhs, rhs))
        }
        _ => None,
    }
}

/// Operands of a chain of `op` (`a and b and c` -> `[a, b, c]`).
fn split_op<'e>(e: &'e Expression, op: &str, out: &mut Vec<&'e Expression>) {
    match binop_text(e) {
        Some((o, lhs, rhs)) if o == op => {
            split_op(lhs, op, out);
            split_op(rhs, op, out);
        }
        _ => out.push(strip(e)),
    }
}

fn negated(e: &Expression) -> Option<&Expression> {
    match strip(e) {
        Expression::UnaryOperator {
            unop: UnOp::Not(_),
            expression,
        } => Some(strip(expression)),
        _ => None,
    }
}

fn is_symbol(e: &Expression, sym: &str) -> bool {
    matches!(strip(e), Expression::Symbol(t) if t.token().to_string() == sym)
}

/// All identifier tokens, field names included (`stats.MaxCount`).
fn any_ident(node: &impl Node, pred: impl Fn(&str) -> bool) -> bool {
    node.tokens().any(|t| ident(t).is_some_and(&pred))
}

struct GuardCollector<'a> {
    sender: Option<&'a str>,
    /// Client arguments that are not limited to known values.
    params: &'a [String],
    /// All client arguments.
    all_params: &'a [String],
    /// Locals whose value comes from the sender
    /// (`local n = player:GetAttribute("Placed")`).
    sender_locals: HashSet<String>,
    locals: HashSet<String>,
    /// Names assigned `false` or `nil` somewhere in the handler.
    reset: HashSet<String>,
    writes: Writes,
    /// The handler calls `LoadCharacter`.
    loads_character: bool,
    guards: Vec<CostGuard>,
}

impl GuardCollector<'_> {
    fn has_client_value(&self, node: &impl Node) -> bool {
        let names = referenced_names(node);
        self.params.iter().any(|p| names.contains(p))
    }

    /// Derived from the sender and free of client arguments.
    fn sender_based(&self, e: &Expression) -> bool {
        let names = referenced_names(e);
        let from_sender = self.sender.is_some_and(|s| names.contains(s))
            || self.sender_locals.iter().any(|l| names.contains(l));
        from_sender && !self.has_client_value(e)
    }

    /// A limit: a name or field/index chain (`MAX_PARTS`, `stats.Max`) with a
    /// `max`/`limit`/`capacity` name. Calls (`math.max(1, 0)`) and arithmetic
    /// do not count.
    fn limit_like(&self, e: &Expression) -> bool {
        let e = strip(e);
        let Expression::Var(v) = e else {
            return false;
        };
        if let Var::Expression(ve) = v
            && ve
                .suffixes()
                .any(|s| matches!(s, Suffix::Call(_)) || has_call(s))
        {
            return false;
        }
        any_ident(e, |n| {
            let l = n.to_ascii_lowercase();
            l.contains("max") || l.contains("limit") || l.contains("capacity")
        }) && !self.has_client_value(e)
    }

    /// `x:FindFirstChild("Name")` (or `OfClass`, `WhichIsA`) without client
    /// values, where an Instance with that name (or class) is parented to
    /// `x` between `from` and `to`. Otherwise the condition stays true and
    /// the creation is not idempotent (`if not workspace:FindFirstChild("A")
    /// then Instance.new("Part").Parent = workspace end`).
    fn find_first_child(&self, e: &Expression, from: Pos, to: Pos) -> bool {
        let Expression::FunctionCall(fc) = strip(e) else {
            return false;
        };
        if self.has_client_value(fc) {
            return false;
        }
        let chain = call_chain(fc);
        let Some(c) = chain.last() else {
            return false;
        };
        let Some(method) = c.method.as_deref() else {
            return false;
        };
        if !method.starts_with("FindFirstChild") {
            return false;
        }
        let Some(receiver) = c.callee.rsplit_once(':').map(|(r, _)| r) else {
            return false;
        };
        let Some(key) = arg_exprs(c.args).first().and_then(|a| string_literal(a)) else {
            return false;
        };
        let w = &self.writes;
        if method != "FindFirstChild"
            && w.new_in
                .iter()
                .any(|(c, p, pos)| *c == key && p == receiver && from <= *pos && *pos <= to)
        {
            return true;
        }
        w.created.iter().any(|(var, class)| {
            let matches = if method == "FindFirstChild" {
                w.names.get(var) == Some(&key)
            } else {
                class.as_ref() == Some(&key)
            };
            matches
                && w.parents
                    .iter()
                    .any(|(v, p, pos)| v == var && p == receiver && from <= *pos && *pos <= to)
        })
    }

    /// The per-player count of a cap changes in the handler: an attribute
    /// written back with `SetAttribute`, a table that grows
    /// (`table.insert(t, ..)`, `t[k] = ..`), children parented to the counted
    /// Instance, or a slot incremented (`counts[player] += 1`). A count that
    /// never changes (`player:GetAttribute("Placed")` without a write) does
    /// not bound anything.
    fn count_changes(&self, e: &Expression, depth: u8) -> bool {
        if depth > 4 {
            return false;
        }
        let e = strip(e);
        let w = &self.writes;
        if let Some((op, lhs, _)) = binop_text(e)
            && op == "or"
        {
            return self.count_changes(lhs, depth + 1);
        }
        if let Some(n) = as_name(e) {
            return w.incremented.contains(n)
                || w.local_inits
                    .get(n)
                    .is_some_and(|init| self.count_changes(init, depth + 1));
        }
        match e {
            Expression::UnaryOperator {
                unop: UnOp::Hash(_),
                expression,
            } => {
                let t = strip(expression);
                if let Expression::FunctionCall(fc) = t
                    && let Some(c) = call_chain(fc).last()
                    && matches!(c.method.as_deref(), Some("GetChildren" | "GetDescendants"))
                {
                    let receiver = c.callee.rsplit_once(':').map_or("", |(r, _)| r);
                    return w.parents.iter().any(|(_, p, _)| p == receiver);
                }
                let t = compact(t);
                w.inserted.contains(&t) || w.indexed.contains(&t)
            }
            Expression::FunctionCall(fc) => call_chain(fc).last().is_some_and(|c| {
                c.method.as_deref() == Some("GetAttribute")
                    && arg_exprs(c.args)
                        .first()
                        .is_some_and(|k| w.set_attrs.contains(&compact(*k)))
            }),
            Expression::Var(_) => w.incremented.contains(&compact(e)),
            _ => false,
        }
    }

    /// `isAdmin(player)` or `player.UserId == game.CreatorId` (`op` is the
    /// comparison operator that means "is an admin": `==` for a gate, `~=`
    /// for the "not an admin" condition of an early exit). A call such as
    /// `isAdmin(player)` only says "is an admin", so it never matches `~=`:
    /// `if isAdmin(player) then return end` lets every other player through.
    fn admin_check(&self, e: &Expression, op: &str) -> bool {
        let Some(sender) = self.sender else {
            return false;
        };
        if let Some((o, lhs, rhs)) = binop_text(e) {
            let user_id = format!("{sender}.UserId");
            let (l, r) = (compact(lhs), compact(rhs));
            return o == op
                && ((l == user_id && r == "game.CreatorId")
                    || (r == user_id && l == "game.CreatorId"));
        }
        if op != "==" {
            return false;
        }
        let Expression::FunctionCall(fc) = strip(e) else {
            return false;
        };
        call_chain(fc).last().is_some_and(|c| {
            ADMIN_CHECKS.contains(&last_segment(&c.callee).to_ascii_lowercase().as_str())
                && referenced_names(c.args).contains(sender)
        })
    }

    /// `player.Character` of the sender, in a handler that calls
    /// `LoadCharacter`: "the player has no character" bounds the respawns.
    fn sender_character(&self, e: &Expression) -> bool {
        self.loads_character
            && self
                .sender
                .is_some_and(|s| compact(strip(e)) == format!("{s}.Character"))
    }

    /// A server-side stock (`item.Ammo`, `(item.Ammo or 0)`) that the handler
    /// spends (`item.Ammo = 0`, `item.Ammo -= n`): work that requires a
    /// minimum stock runs a bounded number of times.
    fn spent_stock(&self, e: &Expression) -> bool {
        let e = match strip(e) {
            Expression::BinaryOperator { lhs, binop, .. } if compact(binop) == "or" => strip(lhs),
            other => other,
        };
        if !matches!(e, Expression::Var(Var::Expression(_))) || self.has_client_value(e) {
            return false;
        }
        let text = compact(e);
        self.normalize(&text).is_some() && self.writes.spent.contains(&text)
    }

    /// `stock >= need` (the branch runs while a spent stock suffices).
    fn stock_suffices(&self, op: &str, lhs: &Expression, rhs: &Expression) -> bool {
        match op {
            ">=" | ">" => self.spent_stock(lhs) && !self.has_client_value(rhs),
            "<=" | "<" => self.spent_stock(rhs) && !self.has_client_value(lhs),
            _ => false,
        }
    }

    /// `count < max` (the branch runs while the per-player count is below a limit).
    fn below_cap(&self, op: &str, lhs: &Expression, rhs: &Expression) -> bool {
        let (count, limit) = match op {
            "<" | "<=" => (lhs, rhs),
            ">" | ">=" => (rhs, lhs),
            _ => return false,
        };
        self.sender_based(count) && self.limit_like(limit) && self.count_changes(count, 0)
    }

    /// The text of a path with leading locals replaced by their initial
    /// values (`item.Collected.Value` with `local item =
    /// workspace.Collect:FindFirstChild(name)`). `None` when the root is a
    /// client argument or a table/Instance the handler creates itself: a
    /// flag on it is fresh on every call.
    fn normalize(&self, text: &str) -> Option<String> {
        let mut text = text.to_string();
        for _ in 0..4 {
            let root_len = text
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(text.len());
            let root = &text[..root_len];
            if self.all_params.iter().any(|p| p == root) {
                return None;
            }
            let Some(init) = self.writes.local_inits.get(root) else {
                break;
            };
            let fresh = match strip(init) {
                Expression::TableConstructor(_) => true,
                Expression::FunctionCall(fc) => call_chain(fc).last().is_some_and(|c| {
                    c.callee == "Instance.new" || c.method.as_deref() == Some("Clone")
                }),
                _ => false,
            };
            if fresh {
                return None;
            }
            text = format!("{}{}", compact(strip(init)), &text[root_len..]);
        }
        Some(text)
    }

    /// The flag an early-exit or `if not` condition operand tests, if any.
    fn flag_of(&self, e: &Expression, depth: u8) -> Option<Flag> {
        let e = strip(e);
        match e {
            Expression::Var(Var::Name(t)) => {
                let n = ident(t)?;
                if self.sender == Some(n) || self.params.iter().any(|p| p == n) {
                    return None;
                }
                // `local collected = item.Collected.Value`: a copy of a flag.
                if depth < 3
                    && let Some(init) = self.writes.local_inits.get(n)
                    && let Some(f) = self.flag_of(init, depth + 1)
                    && !matches!(f, Flag::Name(_) | Flag::Member)
                {
                    return Some(f);
                }
                Some(Flag::Name(n.to_string()))
            }
            Expression::Var(Var::Expression(ve)) => {
                if !matches!(ve.suffixes().last(), Some(Suffix::Index(_))) {
                    return None;
                }
                self.normalize(&compact(e)).map(Flag::Path)
            }
            Expression::FunctionCall(fc) => {
                let chain = call_chain(fc);
                let c = chain.last()?;
                let args = arg_exprs(c.args);
                let last = last_segment(&c.callee);
                if last.eq_ignore_ascii_case("GetAttribute") {
                    let (target, key) = match c.method {
                        Some(_) => (c.callee.rsplit_once(':')?.0.to_string(), args.first()?),
                        None => (compact(*args.first()?), args.get(1)?),
                    };
                    return Some(Flag::Attr(self.normalize(&target)?, string_literal(key)?));
                }
                if matches!(
                    c.method.as_deref(),
                    Some("get" | "Get" | "getValue" | "GetValue")
                ) && args.is_empty()
                {
                    let recv = c.callee.rsplit_once(':')?.0;
                    return self.normalize(recv).map(Flag::State);
                }
                // `getPlayerLobby(player)`, `table.find(list, player)`.
                let sender = self.sender?;
                (referenced_names(c.args).contains(sender) && !self.has_client_value(c.args))
                    .then_some(Flag::Member)
            }
            _ => None,
        }
    }

    /// `s` (a top-level statement) sets `flag`: `done = true`, `item.Flag.Value
    /// = true`, `x:SetAttribute("K", v)`, `state:set(true)` or
    /// `table.insert(list, player)` for a membership check.
    fn sets_flag(&self, s: &Stmt, flag: &Flag) -> bool {
        let truthy = |e: &Expression| {
            !is_symbol(e, "false") && !is_symbol(e, "nil") && !compact(e).ends_with(".Nil")
        };
        match flag {
            Flag::Name(n) => assigns_true(s, n),
            Flag::Path(p) => {
                let Stmt::Assignment(a) = s else {
                    return false;
                };
                let vars: Vec<&Var> = a.variables().iter().collect();
                let exprs: Vec<&Expression> = a.expressions().iter().collect();
                matches!((vars.as_slice(), exprs.as_slice()), ([v], [e])
                    if self.normalize(&compact(*v)).as_ref() == Some(p) && truthy(e))
            }
            Flag::Attr(..) | Flag::State(_) | Flag::Member => {
                let Stmt::FunctionCall(fc) = s else {
                    return false;
                };
                let chain = call_chain(fc);
                let Some(c) = chain.last() else {
                    return false;
                };
                let args = arg_exprs(c.args);
                let recv = c.callee.rsplit_once(':').map(|(r, _)| r);
                match flag {
                    Flag::Attr(target, key) => {
                        if !last_segment(&c.callee).eq_ignore_ascii_case("SetAttribute") {
                            return false;
                        }
                        let (t, rest) = match (c.method.as_ref(), recv) {
                            (Some(_), Some(r)) => (r.to_string(), &args[..]),
                            _ => match args.split_first() {
                                Some((t, rest)) => (compact(*t), rest),
                                None => return false,
                            },
                        };
                        self.normalize(&t).as_ref() == Some(target)
                            && rest.first().and_then(|k| string_literal(k)).as_ref() == Some(key)
                            && rest.get(1).is_some_and(|v| truthy(v))
                    }
                    Flag::State(r) => {
                        matches!(
                            c.method.as_deref(),
                            Some("set" | "Set" | "setValue" | "SetValue")
                        ) && recv.and_then(|x| self.normalize(x)).as_ref() == Some(r)
                            && args.first().is_some_and(|v| truthy(v))
                    }
                    _ => {
                        // `table.insert(list, player)` or a record of the
                        // sender (`local lobby = { Players = { player } }`).
                        c.callee == "table.insert"
                            && args.last().and_then(|a| as_name(a)).is_some_and(|n| {
                                self.sender == Some(n)
                                    || self.writes.local_inits.get(n).is_some_and(|init| {
                                        matches!(strip(init), Expression::TableConstructor(_))
                                            && self
                                                .sender
                                                .is_some_and(|s| referenced_names(init).contains(s))
                                    })
                            })
                    }
                }
            }
        }
    }

    /// `flag` is set by a top-level statement of `stmts` before any call
    /// that may yield: the position of that statement.
    fn set_before_yield(&self, stmts: &[&Stmt], flag: &Flag) -> Option<Pos> {
        for s in stmts {
            if self.sets_flag(s, flag) {
                return Some(pos_of(*s));
            }
            if may_yield(*s) {
                return None;
            }
        }
        None
    }

    /// A path, attribute or state flag is reset (`= false`, `nil`) in the
    /// handler after `set` without a wait in between: a re-entrancy toggle,
    /// not a limit. A reset after `task.wait(n)` / in `task.delay` is a
    /// cooldown and keeps the guard.
    fn reset_without_wait(&self, block: &Block, flag: &Flag, set: Pos) -> bool {
        struct Scan<'g, 'a> {
            gc: &'g GuardCollector<'a>,
            flag: &'g Flag,
            resets: Vec<Pos>,
            waits: Vec<Pos>,
        }
        impl Visitor for Scan<'_, '_> {
            fn visit_assignment(&mut self, a: &Assignment) {
                if let Flag::Path(p) = self.flag {
                    for (v, e) in a.variables().iter().zip(a.expressions().iter()) {
                        if (is_symbol(e, "false") || is_symbol(e, "nil"))
                            && self.gc.normalize(&compact(v)).as_ref() == Some(p)
                        {
                            self.resets.push(pos_of(v));
                        }
                    }
                }
            }
            fn visit_function_call(&mut self, fc: &FunctionCall) {
                for c in call_chain(fc) {
                    let last = last_segment(&c.callee).to_ascii_lowercase();
                    if matches!(last.as_str(), "wait" | "delay") {
                        self.waits.push(c.pos);
                    }
                    let args = arg_exprs(c.args);
                    let falsy = |e: Option<&&Expression>| {
                        e.is_some_and(|e| {
                            is_symbol(e, "false")
                                || is_symbol(e, "nil")
                                || compact(*e).ends_with(".Nil")
                        })
                    };
                    let reset = match self.flag {
                        Flag::Attr(..) if last == "setattribute" => {
                            let v = if c.method.is_some() {
                                args.get(1)
                            } else {
                                args.get(2)
                            };
                            falsy(v)
                        }
                        Flag::State(_) if last == "set" || last == "setvalue" => {
                            falsy(args.first())
                        }
                        _ => false,
                    };
                    if reset {
                        self.resets.push(c.pos);
                    }
                }
            }
        }
        let mut scan = Scan {
            gc: self,
            flag,
            resets: Vec::new(),
            waits: Vec::new(),
        };
        block.visit(&mut scan);
        scan.resets
            .iter()
            .any(|r| *r > set && !scan.waits.iter().any(|w| set < *w && w < r))
    }

    /// Guard for the `then` branch of an `if` with condition operand `c`:
    /// `Some((all_work, one-shot name flag))`.
    fn then_guard(
        &self,
        c: &Expression,
        node: &If,
        (from, to): (Pos, Pos),
    ) -> Option<(bool, Option<String>)> {
        let block = node.block();
        let flag_guard = |f: Flag| -> Option<(bool, Option<String>)> {
            let stmts: Vec<&Stmt> = block.stmts().collect();
            let set = self.set_before_yield(&stmts, &f)?;
            match f {
                Flag::Name(n) => Some((true, Some(n))),
                f => (!self.reset_without_wait(block, &f, set)).then_some((true, None)),
            }
        };
        if let Some(inner) = negated(c) {
            if self.find_first_child(inner, from, to) {
                return Some((false, None));
            }
            if self.sender_character(inner) {
                return Some((true, None));
            }
            return self.flag_of(inner, 0).and_then(flag_guard);
        }
        if self.admin_check(c, "==") {
            return Some((true, None));
        }
        let (op, lhs, rhs) = binop_text(c)?;
        if op == "==" {
            if (is_symbol(rhs, "nil") && self.find_first_child(lhs, from, to))
                || (is_symbol(lhs, "nil") && self.find_first_child(rhs, from, to))
            {
                return Some((false, None));
            }
            if (is_symbol(rhs, "false") || is_symbol(rhs, "nil"))
                && let Some(f) = self.flag_of(lhs, 0)
                && !matches!(f, Flag::Member)
            {
                return flag_guard(f);
            }
        }
        if op == "==" && is_symbol(rhs, "nil") && self.sender_character(lhs) {
            return Some((true, None));
        }
        if self.stock_suffices(&op, lhs, rhs) {
            return Some((true, None));
        }
        self.below_cap(&op, lhs, rhs).then_some((false, None))
    }

    /// Guard after `if c then return end` at the top level of the handler:
    /// `Some((all_work, flag that must be set later))`.
    fn exit_guard(&self, c: &Expression, from: Pos) -> Option<(bool, Option<Flag>)> {
        let to = (usize::MAX, usize::MAX);
        if let Some(inner) = negated(c) {
            return self.admin_check(inner, "==").then_some((true, None));
        }
        if self.admin_check(c, "~=") {
            return Some((true, None));
        }
        if self.find_first_child(c, from, to) {
            return Some((false, None));
        }
        if self.sender_character(c) {
            return Some((true, None));
        }
        if let Some(f) = self.flag_of(c, 0) {
            return Some((true, Some(f)));
        }
        let (op, lhs, rhs) = binop_text(c)?;
        if op == "~="
            && ((is_symbol(rhs, "nil") && self.find_first_child(lhs, from, to))
                || (is_symbol(lhs, "nil") && self.find_first_child(rhs, from, to)))
        {
            return Some((false, None));
        }
        if op == "~=" && is_symbol(rhs, "nil") && self.sender_character(lhs) {
            return Some((true, None));
        }
        if op == "==" && is_symbol(rhs, "true") {
            return self
                .flag_of(lhs, 0)
                .filter(|f| !matches!(f, Flag::Member))
                .map(|f| (true, Some(f)));
        }
        // `count >= max`: the opposite of `below_cap`.
        let flipped = match op.as_str() {
            ">=" => "<",
            ">" => "<=",
            "<=" => ">",
            "<" => ">=",
            _ => return None,
        };
        if self.stock_suffices(flipped, lhs, rhs) {
            return Some((true, None));
        }
        self.below_cap(flipped, lhs, rhs).then_some((false, None))
    }
}

/// A state flag tested by an RL005 guard.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Flag {
    /// `done`: a name that is not a handler argument.
    Name(String),
    /// `item.Collected.Value`, `fails.CreateLobby` (normalized text).
    Path(String),
    /// `x:GetAttribute("K")` or `Utils.GetAttribute(x, "K")`: target and key.
    Attr(String, String),
    /// `state:get()` (a state object, set with `:set(true)`).
    State(String),
    /// A membership test of the sender (`getPlayerLobby(player)`), set by
    /// `table.insert(list, player)`.
    Member,
}

/// True if the node contains a function call.
fn has_call(node: &impl Visit) -> bool {
    struct Calls(bool);
    impl Visitor for Calls {
        fn visit_function_call(&mut self, _: &FunctionCall) {
            self.0 = true;
        }
    }
    let mut c = Calls(false);
    node.visit(&mut c);
    c.0
}

/// True if the node contains a call that may yield (`task.wait`, `wait`,
/// `*Async`, `WaitForChild`, `InvokeClient`, promise `await`/`expect`):
/// events queued meanwhile still see a flag unset. Other calls do not yield.
fn may_yield(node: &impl Visit) -> bool {
    struct Calls(bool);
    impl Visitor for Calls {
        fn visit_function_call(&mut self, fc: &FunctionCall) {
            for c in call_chain(fc) {
                let last = last_segment(&c.callee).to_ascii_lowercase();
                if last.ends_with("async")
                    || matches!(
                        last.as_str(),
                        "wait"
                            | "waitforchild"
                            | "invokeclient"
                            | "invokeserver"
                            | "yield"
                            | "await"
                            | "expect"
                    )
                {
                    self.0 = true;
                }
            }
        }
    }
    let mut c = Calls(false);
    node.visit(&mut c);
    c.0
}

/// Writes in a handler that the RL005 guards depend on (collected before the
/// guards are checked).
#[derive(Default)]
struct Writes {
    /// Keys of `x:SetAttribute(key, value)` with a non-literal value.
    set_attrs: HashSet<String>,
    /// Targets of `x = x + n` / `x += n`.
    incremented: HashSet<String>,
    /// Targets of `x = 0`, `x = x - n` and `x -= n`.
    spent: HashSet<String>,
    /// First arguments of `table.insert(t, ..)`.
    inserted: HashSet<String>,
    /// Tables written with `t[k] = ..`.
    indexed: HashSet<String>,
    /// `(instance, parent, position)` of `v.Parent = p` and
    /// `Instance.new(class, p)` (instance `""` when not a local).
    parents: Vec<(String, String, Pos)>,
    /// `(class, parent, position)` of `Instance.new("Class", p)`.
    new_in: Vec<(String, String, Pos)>,
    /// Literal names: `v.Name = "Buff"`.
    names: HashMap<String, String>,
    /// Locals holding a new Instance: `Instance.new("Class")` (the class) or
    /// `x:Clone()` (`None`).
    created: HashMap<String, Option<String>>,
    /// Initial values of locals.
    local_inits: HashMap<String, Expression>,
}

impl Visitor for Writes {
    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        let exprs: Vec<&Expression> = la.expressions().iter().collect();
        for (i, name) in la.names().iter().filter_map(ident).enumerate() {
            let Some(e) = exprs.get(i) else { continue };
            self.local_inits.insert(name.to_string(), (*e).clone());
            let Expression::FunctionCall(fc) = strip(e) else {
                continue;
            };
            let chain = call_chain(fc);
            let Some(c) = chain.last() else { continue };
            let args = arg_exprs(c.args);
            if c.callee == "Instance.new" {
                self.created.insert(
                    name.to_string(),
                    args.first().and_then(|a| string_literal(a)),
                );
                if let Some(p) = args.get(1) {
                    self.parents
                        .push((name.to_string(), compact(*p), pos_of(la)));
                }
            } else if c.method.as_deref() == Some("Clone") {
                self.created.insert(name.to_string(), None);
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        let exprs: Vec<&Expression> = a.expressions().iter().collect();
        for (i, var) in a.variables().iter().enumerate() {
            let Some(rhs) = exprs.get(i) else { continue };
            let target = compact(var);
            if let Some(base) = target.strip_suffix(".Parent") {
                self.parents
                    .push((base.to_string(), compact(*rhs), pos_of(var)));
            } else if let Some(base) = target.strip_suffix(".Name")
                && let Some(lit) = string_literal(rhs)
            {
                self.names.insert(base.to_string(), lit);
            } else if target.ends_with(']')
                && let Some(open) = target.rfind('[')
            {
                self.indexed.insert(target[..open].to_string());
            }
            if number_literal(rhs) == Some(0.0) {
                self.spent.insert(target.clone());
            }
            if let Some((op, l, _)) = binop_text(rhs)
                && op == "-"
                && compact(l) == target
            {
                self.spent.insert(target.clone());
            }
            if let Some((op, _, _)) = binop_text(rhs)
                && op == "+"
                && compact(*rhs).contains(&target)
            {
                self.incremented.insert(target);
            }
        }
    }

    fn visit_compound_assignment(&mut self, c: &full_moon::ast::CompoundAssignment) {
        match c.compound_operator().token().token().to_string().as_str() {
            "+=" => {
                self.incremented.insert(compact(c.lhs()));
            }
            "-=" => {
                self.spent.insert(compact(c.lhs()));
            }
            _ => {}
        }
    }

    fn visit_function_call(&mut self, fc: &FunctionCall) {
        for c in call_chain(fc) {
            let args = arg_exprs(c.args);
            if c.callee == "Instance.new"
                && let Some(p) = args.get(1)
            {
                self.parents.push((String::new(), compact(*p), c.pos));
                if let Some(class) = args.first().and_then(|a| string_literal(a)) {
                    self.new_in.push((class, compact(*p), c.pos));
                }
            } else if c.callee == "table.insert"
                && let Some(t) = args.first()
            {
                self.inserted.insert(compact(*t));
            } else if c.method.as_deref() == Some("SetAttribute")
                && let (Some(k), Some(v)) = (args.first(), args.get(1))
                && literal(v).is_none()
            {
                self.set_attrs.insert(compact(*k));
            }
        }
    }
}

/// Names assigned `false` or `nil` anywhere in a file (a one-shot flag reset
/// by another handler, `Stop.OnServerEvent:Connect(function() running =
/// false end)`, is no limit).
pub(crate) fn reset_names(node: &impl Visit) -> HashSet<String> {
    struct Resets(HashSet<String>);
    impl Visitor for Resets {
        fn visit_assignment(&mut self, a: &Assignment) {
            let exprs: Vec<&Expression> = a.expressions().iter().collect();
            for (i, var) in a.variables().iter().enumerate() {
                if let Var::Name(t) = var
                    && let Some(n) = ident(t)
                    && exprs
                        .get(i)
                        .is_some_and(|e| is_symbol(e, "false") || is_symbol(e, "nil"))
                {
                    self.0.insert(n.to_string());
                }
            }
        }
    }
    let mut r = Resets(HashSet::new());
    node.visit(&mut r);
    r.0
}

fn assigns_true(s: &Stmt, flag: &str) -> bool {
    let Stmt::Assignment(a) = s else {
        return false;
    };
    let vars: Vec<&Var> = a.variables().iter().collect();
    let exprs: Vec<&Expression> = a.expressions().iter().collect();
    vars.len() == 1
        && exprs.len() == 1
        && matches!(vars[0], Var::Name(t) if ident(t) == Some(flag))
        && is_symbol(exprs[0], "true")
}

impl Visitor for GuardCollector<'_> {
    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        let from_sender = la.expressions().iter().any(|e| {
            let names = referenced_names(e);
            self.sender.is_some_and(|s| names.contains(s))
                || self.sender_locals.iter().any(|l| names.contains(l))
        });
        for n in la.names().iter().filter_map(ident) {
            self.locals.insert(n.to_string());
            if from_sender && !self.has_client_value(la) {
                self.sender_locals.insert(n.to_string());
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        let exprs: Vec<&Expression> = a.expressions().iter().collect();
        for (i, var) in a.variables().iter().enumerate() {
            if let Var::Name(t) = var
                && let Some(n) = ident(t)
                && exprs
                    .get(i)
                    .is_some_and(|e| is_symbol(e, "false") || is_symbol(e, "nil"))
            {
                self.reset.insert(n.to_string());
            }
        }
    }

    fn visit_generic_for(&mut self, gf: &GenericFor) {
        if consumes_loop_items(gf) {
            self.guards.push(CostGuard {
                from: pos_of(gf.do_token()),
                to: pos_of(gf.end_token()),
                all_work: true,
                flag: None,
            });
        }
    }

    fn visit_if(&mut self, node: &If) {
        let from = pos_of(node.then_token());
        let to = node
            .else_if()
            .and_then(|v| v.first())
            .map(|e| pos_of(e.else_if_token()))
            .or_else(|| node.else_token().map(pos_of))
            .unwrap_or_else(|| pos_of(node.end_token()));
        let mut conds = Vec::new();
        split_op(node.condition(), "and", &mut conds);
        for c in conds {
            if let Some((all_work, flag)) = self.then_guard(c, node, (from, to)) {
                self.guards.push(CostGuard {
                    from,
                    to,
                    all_work,
                    flag,
                });
            }
        }
    }
}

/// A loop that consumes the items it iterates: its body destroys or
/// re-parents the loop variable (or a part of it, `local h =
/// item:FindFirstChild("Handle")`). The work per item runs once, a later call
/// finds the items gone (`for _, hat in humanoid:GetAccessories() do ...
/// hat:Destroy() end`). Copies (`item:Clone()`) are not the item.
fn consumes_loop_items(gf: &GenericFor) -> bool {
    let mut items: HashSet<String> = gf
        .names()
        .iter()
        .filter_map(ident)
        .map(str::to_string)
        .collect();
    for st in gf.block().stmts() {
        let Stmt::LocalAssignment(la) = st else {
            continue;
        };
        for (n, e) in la.names().iter().zip(la.expressions().iter()) {
            let copy = matches!(strip(e), Expression::FunctionCall(fc)
            if call_chain(fc).last().is_some_and(|c| {
                c.callee == "Instance.new" || c.method.as_deref() == Some("Clone")
            }));
            if let Some(n) = ident(n)
                && !copy
                && referenced_names(e).iter().any(|r| items.contains(r))
            {
                items.insert(n.to_string());
            }
        }
    }
    struct C<'a> {
        items: &'a HashSet<String>,
        found: bool,
    }
    impl Visitor for C<'_> {
        fn visit_function_call(&mut self, fc: &FunctionCall) {
            for c in call_chain(fc) {
                if matches!(c.method.as_deref(), Some("Destroy" | "Remove"))
                    && c.receiver_is_root
                    && c.root.as_ref().is_some_and(|r| self.items.contains(r))
                {
                    self.found = true;
                }
            }
        }
        fn visit_assignment(&mut self, a: &Assignment) {
            for v in a.variables().iter() {
                if let Var::Expression(ve) = v
                    && let Prefix::Name(t) = ve.prefix()
                    && ident(t).is_some_and(|r| self.items.contains(r))
                    && ve.suffixes().count() == 1
                    && compact(v).ends_with(".Parent")
                {
                    self.found = true;
                }
            }
        }
    }
    let mut c = C {
        items: &items,
        found: false,
    };
    gf.block().visit(&mut c);
    c.found
}

/// Guards that bound how often the handler's costly work can run (RL005,
/// see docs/rules/RL005.md): an idempotent `if not x:FindFirstChild(..)`
/// creation, a one-shot flag (`if not done then done = true ...`, never
/// reset in the handler), a per-player cap (`if count < max then`, the count
/// derived from the sender), and an admin/developer gate. Early-exit forms
/// (`if count >= max then return end`) count from the end of the `if` when
/// they are top-level statements of the handler. `file_resets`: names reset
/// to `false`/`nil` anywhere in the file (see [`reset_names`]).
fn cost_guards(
    block: &Block,
    sender: Option<&str>,
    params: &[String],
    all_params: &[String],
    file_resets: &HashSet<String>,
) -> Vec<CostGuard> {
    let mut writes = Writes::default();
    block.visit(&mut writes);
    let mut gc = GuardCollector {
        sender,
        params,
        all_params,
        sender_locals: HashSet::new(),
        locals: HashSet::new(),
        reset: HashSet::new(),
        writes,
        loads_character: block.tokens().any(|t| ident(t) == Some("LoadCharacter")),
        guards: Vec::new(),
    };
    block.visit(&mut gc);
    let stmts: Vec<&Stmt> = block.stmts().collect();
    for (i, s) in stmts.iter().enumerate() {
        let Stmt::If(node) = s else { continue };
        if node.else_if().is_some()
            || node.else_token().is_some()
            || !matches!(node.block().last_stmt(), Some(LastStmt::Return(_)))
        {
            continue;
        }
        let mut conds = Vec::new();
        split_op(node.condition(), "or", &mut conds);
        for c in conds {
            let end = pos_of(node.end_token());
            let Some((all_work, flag)) = gc.exit_guard(c, end) else {
                continue;
            };
            // `if done then return end` only guards from a later `done = true`
            // (or another way of setting the flag), set before any call that
            // could yield.
            // Nothing between the check and the set can yield, so the work
            // from the check on runs once per flag.
            let set = match &flag {
                Some(f) => match gc.set_before_yield(&stmts[i + 1..], f) {
                    Some(p) => p,
                    None => continue,
                },
                None => end,
            };
            let from = end;
            let name_flag = match flag {
                Some(Flag::Name(n)) => Some(n),
                Some(f) => {
                    if gc.reset_without_wait(block, &f, set) {
                        continue;
                    }
                    None
                }
                None => None,
            };
            gc.guards.push(CostGuard {
                from,
                to: (usize::MAX, usize::MAX),
                all_work,
                flag: name_flag,
            });
        }
    }
    let GuardCollector {
        guards,
        reset,
        locals,
        ..
    } = gc;
    guards
        .into_iter()
        .filter(|g| {
            g.flag.as_ref().is_none_or(|f| {
                !reset.contains(f) && !locals.contains(f) && !file_resets.contains(f)
            })
        })
        .collect()
}

fn apply_config_and_suppressions(findings: &mut Vec<Finding>, source: &str, cfg: &Config) {
    let sup = crate::suppress::Suppressions::parse(source);
    let min_confidence = cfg.min_confidence();
    findings.retain_mut(|f| {
        // Errors are for high confidence only, uncertain shapes are notes.
        f.level = f.confidence.cap_level(f.level);
        if f.confidence < min_confidence {
            return false;
        }
        match cfg.rule_setting(&f.rule_id) {
            RuleSetting::Off => return false,
            RuleSetting::Level(l) => {
                // A config override replaces per-sink defaults too.
                if cfg
                    .rules
                    .keys()
                    .any(|k| find_rule(k).map(|r| r.id) == Some(f.rule_id.as_str()))
                {
                    f.level = l;
                }
            }
        }
        !sup.is_suppressed(&f.rule_id, f.line)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules_of(src: &str) -> Vec<(String, usize)> {
        lint_source(src, "t.server.luau", &Config::default())
            .unwrap()
            .findings
            .into_iter()
            .map(|f| (f.rule_id, f.line))
            .collect()
    }

    #[test]
    fn aliased_leaderstat_plain_assignment_is_a_currency_write() {
        let src = "R.OnServerEvent:Connect(function(player, reps)
	if type(reps) ~= \"number\" then return end
	local stat = player.leaderstats.Coins
	stat.Value = stat.Value + reps
end)";
        let r = rules_of(src);
        assert!(r.iter().any(|(r, _)| r == "RL004"), "{r:?}");
        assert!(r.iter().any(|(r, _)| r == "RL005"), "{r:?}");
        // A local that is not a leaderstat stays quiet.
        let other = src.replace("player.leaderstats.Coins", "workspace.Counter");
        assert!(!rules_of(&other).iter().any(|(r, _)| r == "RL004"));
        // A re-declaration ends the alias.
        let redecl = src.replace(
            "stat.Value = stat.Value + reps",
            "local stat = {}\n\tstat.Value = stat.Value + reps",
        );
        assert!(!rules_of(&redecl).iter().any(|(r, _)| r == "RL004"));
    }

    #[test]
    fn self_equality_on_tonumber_source_is_not_a_finite_check() {
        // "nan" / "1e999" pass `amount ~= amount` and become NaN / inf.
        let src = "R.OnServerEvent:Connect(function(player, amount)
	if amount ~= amount then return end
	local n = tonumber(amount)
	if not n or n <= 0 then return end
	player.leaderstats.Coins.Value -= n
end)";
        assert!(rules_of(src).iter().any(|(r, _)| r == "RL002"));
        // Known to be a number: the check carries over.
        let typed = src.replace(
            "if amount ~= amount",
            "if typeof(amount) ~= \"number\" or amount ~= amount",
        );
        assert!(!rules_of(&typed).iter().any(|(r, _)| r == "RL002"));
    }

    #[test]
    fn knit_shapes_need_knit_evidence() {
        let api = "local Api = { Client = {} }
function Api.Client:Get(url, retries)
	return url.Host .. retries
end";
        assert!(rules_of(api).is_empty());
        let knit = format!(
            "local Knit = require(game.ReplicatedStorage.Packages.Knit)
{api}"
        );
        assert!(!rules_of(&knit).is_empty());
    }

    #[test]
    fn knit_dot_form_varargs_skip_self() {
        let src = "local S = Knit.CreateService({ Name = \"S\", Client = {} })
function S.Client.Buy(...)
	local self, player, id = ...
	if typeof(id) ~= \"string\" then return end
	return player.Name .. self.Prices[id]
end";
        let r = rules_of(src);
        assert!(!r.iter().any(|(r, _)| r == "RL001"), "{r:?}");
        // `function S.Client.Buy(self, ...)`: the first vararg is the sender.
        let named = src
            .replace("Buy(...)", "Buy(self, ...)")
            .replace("local self, player", "local player");
        assert!(!rules_of(&named).iter().any(|(r, _)| r == "RL001"));
    }

    fn alias_rules(src: &str) -> Vec<String> {
        lint_source(src, "t.server.luau", &Config::default())
            .unwrap()
            .findings
            .into_iter()
            .filter(|f| f.param.as_deref() == Some("n"))
            .map(|f| f.rule_id)
            .collect()
    }

    const ALIAS_SINK: &str = "R.OnServerEvent:Connect(function(player, amount)
	CHECK
	local n = tonumber(amount)
	if not n then return end
	player.leaderstats.Coins.Value -= n
end)";

    #[test]
    fn length_check_on_source_does_not_bound_alias() {
        // "-9999" is five characters: `-= n` then adds 9999 coins.
        for check in [
            "if typeof(amount) ~= \"string\" or #amount > 5 then return end",
            "if typeof(amount) ~= \"string\" or string.len(amount) > 5 then return end",
            "if typeof(amount) ~= \"string\" or amount:len() > 5 then return end",
        ] {
            let r = alias_rules(&ALIAS_SINK.replace("CHECK", check));
            assert!(r.contains(&"RL004".to_string()), "{check}: {r:?}");
        }
        // A bound on the value itself still carries over.
        let r = alias_rules(&ALIAS_SINK.replace(
            "CHECK",
            "if typeof(amount) ~= \"number\" or amount ~= amount or amount < 1 or amount > 5 then return end",
        ));
        assert!(r.is_empty(), "{r:?}");
    }

    #[test]
    fn non_number_validator_on_source_does_not_carry_over() {
        // "nan", "1e999" and "-1e9" all pass t.string.
        let r =
            alias_rules(&ALIAS_SINK.replace("CHECK", "if not t.string(amount) then return end"));
        assert!(r.contains(&"RL002".to_string()), "{r:?}");
        assert!(r.contains(&"RL004".to_string()), "{r:?}");
        // A number validator does carry over (a decrease still needs a
        // lower bound: `t.number` passes -1e9).
        let r =
            alias_rules(&ALIAS_SINK.replace("CHECK", "if not t.number(amount) then return end"));
        assert_eq!(r, vec!["RL004".to_string()]);
        let r = alias_rules(
            &ALIAS_SINK.replace("CHECK", "if not t.numberPositive(amount) then return end"),
        );
        assert!(r.is_empty(), "{r:?}");
    }

    #[test]
    fn out_of_scope_alias_is_not_tracked() {
        let src = "R.OnServerEvent:Connect(function(player, amount)
	if amount then local n = tonumber(amount) end
	player.leaderstats.Coins.Value -= n
end)";
        let r = alias_rules(src);
        assert!(r.is_empty(), "{r:?}");
        // Used inside its own block: still tracked.
        let inside = "R.OnServerEvent:Connect(function(player, amount)
	if amount then
		local n = tonumber(amount)
		if not n then return end
		player.leaderstats.Coins.Value -= n
	end
end)";
        let r = alias_rules(inside);
        assert!(r.contains(&"RL004".to_string()), "{r:?}");
    }

    #[test]
    fn tonumber_with_non_decimal_base_is_finite() {
        let hex = ALIAS_SINK
            .replace("CHECK", "")
            .replace("tonumber(amount)", "tonumber(amount, 16)");
        let r = alias_rules(&hex);
        assert!(!r.contains(&"RL002".to_string()), "{r:?}");
        assert!(r.contains(&"RL004".to_string()), "{r:?}");
        let dec = hex.replace("tonumber(amount, 16)", "tonumber(amount, 10)");
        assert!(alias_rules(&dec).contains(&"RL002".to_string()));
    }

    #[test]
    fn instance_named_client_is_not_a_knit_signal() {
        let src = "local Knit = require(game.ReplicatedStorage.Packages.Knit)
workspace.Client.Touched:Connect(function(hit)
	hit.Parent:Destroy()
end)
script.Parent.Client.Touched:Connect(function(hit)
	hit.Parent:Destroy()
end)";
        let r = lint_source(src, "t.server.luau", &Config::default()).unwrap();
        assert_eq!(r.handlers, 0, "{:?}", r.findings);
        assert!(knit_client_member("self.Client.Bought").is_some());
        assert!(knit_client_member("ShopService.Client:Buy").is_some());
        assert!(knit_client_member("self.MatchService.Client.MatchEnded").is_some());
        assert!(knit_client_member("workspace.Client.Touched").is_none());
        assert!(knit_client_member("game.Workspace.Client.Touched").is_none());
        assert!(knit_client_member("model.Parent.Client.Touched").is_none());
    }

    #[test]
    fn shadowed_tonumber_alias_is_dropped() {
        let src = "R.OnServerEvent:Connect(function(player, amount)
	if typeof(amount) ~= \"string\" then return end
	local n = tonumber(amount)
	local n = 5
	player.leaderstats.Coins.Value -= n
end)";
        // No RL004 (`n` is the literal 5). The unlimited `-=` is still a
        // state change for RL005 (since 0.6.2).
        let r = rules_of(src);
        assert_eq!(r, [("RL005".to_string(), 1)], "{r:?}");
    }

    #[test]
    fn require_tail_takes_last_path_segment() {
        assert_eq!(require_tail("replicatedstorage.packages.net"), "net");
        assert_eq!(
            require_tail("replicatedstorage:waitforchild(\"packets\")"),
            "packets"
        );
        assert_eq!(require_tail("\"@pkg/bytenet\""), "bytenet");
    }

    #[test]
    fn bytenet_sender_is_the_second_parameter() {
        // ByteNet calls `listener(value, player)` (src/process/read.luau).
        let src = "local ByteNet = require(game.ReplicatedStorage.ByteNet)
packets.drop.listen(function(tool, player)
	tool.Parent = player.Backpack
end)
packets.other.listen(function(player, tool)
	player.Parent = workspace
end)";
        let r = lint_source(src, "t.luau", &Config::default()).unwrap();
        assert_eq!(r.handlers, 2);
        let params: Vec<_> = r
            .findings
            .iter()
            .map(|f| (f.rule_id.as_str(), f.param.clone().unwrap_or_default()))
            .collect();
        // `tool` (first) is client data in the first listener; in the second,
        // the first parameter is client data whatever its name.
        assert!(
            params.contains(&("RL003", "tool".to_string())),
            "{params:?}"
        );
        assert!(
            params.contains(&("RL003", "player".to_string())),
            "{params:?}"
        );
        assert_eq!(params.len(), 2, "{params:?}");
    }

    #[test]
    fn library_kind_is_in_the_message() {
        let src = "local BridgeNet2 = require(game.ReplicatedStorage.BridgeNet2)
local b = BridgeNet2.ServerBridge(\"Buy\")
b:Connect(function(player, item) print(item.Name) end)";
        let r = lint_source(src, "t.luau", &Config::default()).unwrap();
        assert_eq!(r.findings.len(), 1);
        assert!(
            r.findings[0].message.contains("BridgeNet2 handler for `b`"),
            "{}",
            r.findings[0].message
        );
    }

    #[test]
    fn finds_unvalidated_arithmetic() {
        let src = "local r = game.ReplicatedStorage.Buy\nr.OnServerEvent:Connect(function(player, amount)\n\tlocal x = amount * 2\nend)\n";
        assert_eq!(rules_of(src), vec![("RL001".into(), 3)]);
    }

    #[test]
    fn typeof_check_silences_rl001_but_not_rl002() {
        let src = "r.OnServerEvent:Connect(function(player, n)\n\tif typeof(n) ~= \"number\" then return end\n\tif n > 10 then return end\n\tgive(player, n)\nend)\n";
        assert_eq!(rules_of(src), vec![("RL002".into(), 3)]);
        // Only compared, never passed on: NaN just makes the comparison false.
        let compared = src.replace("\tgive(player, n)\n", "");
        assert!(rules_of(&compared).is_empty());
    }

    #[test]
    fn nan_check_silences_rl002() {
        let src = "r.OnServerEvent:Connect(function(player, n)\n\tif typeof(n) ~= \"number\" or n ~= n then return end\n\tif n > 10 then return end\nend)\n";
        assert!(rules_of(src).is_empty());
    }

    #[test]
    fn positions_are_one_based() {
        let src = "r.OnServerEvent:Connect(function(p, a)\nprint(a.x)\nend)";
        let f = lint_source(src, "x", &Config::default()).unwrap().findings;
        assert_eq!((f[0].line, f[0].column), (2, 7));
    }

    #[test]
    fn named_handlers_are_resolved() {
        let src = "local function onBuy(player, item)\n\titem:Destroy()\nend\nremote.OnServerEvent:Connect(onBuy)\n";
        assert_eq!(rules_of(src), vec![("RL003".into(), 2)]);
    }

    #[test]
    fn invoke_handler_and_invoke_client() {
        let src = "rf.OnServerInvoke = function(player, slot)\n\treturn slot.Name\nend\nrf:InvokeClient(p)\n";
        assert_eq!(
            rules_of(src),
            vec![("RL001".into(), 2), ("RL006".into(), 4)]
        );
    }

    #[test]
    fn parse_error_is_reported() {
        assert!(lint_source("local = ", "x", &Config::default()).is_err());
    }

    #[test]
    fn validator_name_heuristic() {
        assert!(validator_by_name("isValidNumber"));
        assert!(validator_by_name("checkArgs"));
        assert!(!validator_by_name("IsA"));
        assert!(!validator_by_name("island"));
        assert!(!validator_by_name("print"));
    }

    fn rules_and_levels(src: &str) -> Vec<(String, usize, Level)> {
        lint_source(src, "t.server.luau", &Config::default())
            .unwrap()
            .findings
            .into_iter()
            .map(|f| (f.rule_id, f.line, f.level))
            .collect()
    }

    #[test]
    fn validator_names_match_whole_words() {
        assert!(validator_by_name("checkAmount"));
        assert!(validator_by_name("validate_input"));
        assert!(validator_by_name("Verify"));
        assert!(!validator_by_name("checkpointReached"));
        assert!(!validator_by_name("validity"));
        // A plain `assert(x)` only checks truthiness.
        assert!(!validator_by_name("assert"));
    }

    #[test]
    fn type_check_after_use_does_not_count() {
        let src = "r.OnServerEvent:Connect(function(player, item)\n\tlocal n = item.Name\n\tif typeof(item) ~= \"Instance\" then return end\n\tgive(player, n)\nend)\n";
        assert_eq!(rules_of(src), vec![("RL001".into(), 2)]);
        let before = "r.OnServerEvent:Connect(function(player, item)\n\tif typeof(item) ~= \"Instance\" then return end\n\tlocal n = item.Name\n\tgive(player, n)\nend)\n";
        assert!(rules_of(before).is_empty());
    }

    #[test]
    fn broken_not_typeof_guard_is_reported() {
        let src = "r.OnServerEvent:Connect(function(player, list)\n\tif not typeof(list) == \"table\" then return end\n\tgive(player, list[1])\nend)\n";
        assert_eq!(rules_of(src), vec![("RL001".into(), 2)]);
        let ok = src.replace("not typeof(list) == \"table\"", "typeof(list) ~= \"table\"");
        assert!(rules_of(&ok).is_empty());
    }

    #[test]
    fn logged_values_and_assert_messages_are_not_checks() {
        // `tostring` in a print checks nothing; the use stays unchecked.
        let src = "r.OnServerEvent:Connect(function(player, data)\n\tprint(tostring(data))\n\tgive(player, data.id)\nend)\n";
        assert_eq!(rules_of(src), vec![("RL001".into(), 3)]);
        let msg = "r.OnServerEvent:Connect(function(player, a, data)\n\tassert(a, typeof(data))\n\tgive(player, data.id)\nend)\n";
        assert!(
            rules_of(msg).contains(&("RL001".into(), 3)),
            "{:?}",
            rules_of(msg)
        );
    }

    #[test]
    fn throw_only_use_is_a_note() {
        let src = "r.OnServerEvent:Connect(function(player, msg)\n\tif msg:lower() == \"hi\" then end\nend)\n";
        assert_eq!(
            rules_and_levels(src),
            vec![("RL001".into(), 2, Level::Note)]
        );
        // Stored: the wrong type reaches server state.
        let stored = "r.OnServerEvent:Connect(function(player, msg)\n\tif msg:lower() == \"hi\" then end\n\tLast[player] = msg\nend)\n";
        assert_eq!(rules_and_levels(stored)[0].2, Level::Warning);
    }

    #[test]
    fn decrease_needs_a_lower_bound() {
        let base = "r.OnServerEvent:Connect(function(player, amount)\n\tif Cooldown.active(player) then return end\n\tif typeof(amount) ~= \"number\" or amount ~= amount or CHECK then return end\n\tplayer.leaderstats.Cash.Value -= amount\nend)\n";
        for weak in ["amount > 100", "amount < 0"] {
            let r = rules_of(&base.replace("CHECK", weak));
            assert_eq!(r, vec![("RL004".into(), 4)], "{weak}");
        }
        for strong in ["amount <= 0", "amount < 1"] {
            assert!(
                rules_of(&base.replace("CHECK", strong)).is_empty(),
                "{strong}"
            );
        }
    }

    #[test]
    fn client_value_through_locals_fields_and_loops() {
        let src = "r.OnServerEvent:Connect(function(player, data)\n\tif Cooldown.active(player) then return end\n\tfor _, v in data do\n\t\tlocal gain = v.amount * 2\n\t\tplayer.leaderstats.Cash.Value += gain\n\tend\nend)\n";
        assert!(
            rules_of(src).contains(&("RL004".into(), 5)),
            "{:?}",
            rules_of(src)
        );
        // A local of an inner block is out of scope afterwards.
        let scoped = "r.OnServerEvent:Connect(function(player, amount)\n\tif Cooldown.active(player) then return end\n\tdo local n = amount end\n\tplayer.leaderstats.Cash.Value += n\nend)\n";
        assert!(rules_of(scoped).is_empty(), "{:?}", rules_of(scoped));
    }

    #[test]
    fn same_file_helper_is_followed_one_level() {
        let src = "local function give(player, n)\n\tplayer.leaderstats.Cash.Value += n\nend\nr.OnServerEvent:Connect(function(player, amount)\n\tif Cooldown.active(player) then return end\n\tif typeof(amount) ~= \"number\" then return end\n\tgive(player, amount)\nend)\n";
        assert!(
            rules_of(src).contains(&("RL004".into(), 2)),
            "{:?}",
            rules_of(src)
        );
    }

    #[test]
    fn damage_needs_a_distance_check() {
        let base = "r.OnServerEvent:Connect(function(player, hum)\n\tif Cooldown.active(player) then return end\n\tif typeof(hum) ~= \"Instance\" or hum.Parent == player.Character then return end\n\tCHECK\n\thum:TakeDamage(10)\nend)\n";
        assert_eq!(
            rules_of(&base.replace("CHECK", "")),
            vec![("RL003".into(), 5)]
        );
        let ranged = base.replace(
            "CHECK",
            "if (hum.Parent:GetPivot().Position - player.Character:GetPivot().Position).Magnitude > 12 then return end",
        );
        assert!(rules_of(&ranged).is_empty(), "{:?}", rules_of(&ranged));
    }

    #[test]
    fn action_on_a_client_chosen_player_needs_an_admin_check() {
        let src = "r.OnServerEvent:Connect(function(player, target)\n\tif typeof(target) ~= \"Instance\" or not target:IsA(\"Player\") then return end\n\ttarget:Kick(\"bye\")\nend)\n";
        assert_eq!(rules_of(src), vec![("RL003".into(), 3)]);
        let admin = src.replace(
            "\ttarget:Kick",
            "\tif not isAdmin(player) then return end\n\ttarget:Kick",
        );
        assert!(rules_of(&admin).is_empty());
    }

    #[test]
    fn function_declaration_invoke_handler() {
        let src = "function getgun.OnServerInvoke(player, gun)\n\treturn Guns[gun]:Clone()\nend\n";
        assert_eq!(rules_of(src), vec![("RL005".into(), 1)]);
    }

    #[test]
    fn nan_only_compared_or_used_as_key_is_not_rl002() {
        let src = "r.OnServerEvent:Connect(function(player, id)\n\tif typeof(id) ~= \"number\" or Claimed[id] then return end\n\tif Rewards[id] and id * 60 <= os.time() then Claimed[id] = true end\nend)\n";
        assert!(
            !rules_of(src).iter().any(|(r, _)| r == "RL002"),
            "{:?}",
            rules_of(src)
        );
    }

    #[test]
    fn state_flags_bound_rl005() {
        let flagged = |guard: &str, set: &str| {
            format!(
                "r.OnServerEvent:Connect(function(player)\n\t{guard}\n\t{set}\n\tInstance.new(\"Part\").Parent = workspace\nend)\n"
            )
        };
        for (guard, set) in [
            (
                "if player:GetAttribute(\"Busy\") then return end",
                "player:SetAttribute(\"Busy\", true)",
            ),
            (
                "if Utils.GetAttribute(player, \"Busy\") then return end",
                "Utils.SetAttribute(player, \"Busy\", true)",
            ),
            (
                "if workspace.Gate.Open.Value then return end",
                "workspace.Gate.Open.Value = true",
            ),
            (
                "if isQueued(player) then return end",
                "table.insert(Queue, player)",
            ),
            (
                "if state.busy:get() then return end",
                "state.busy:set(true)",
            ),
        ] {
            assert!(rules_of(&flagged(guard, set)).is_empty(), "{guard}");
        }
        // Reset at once: no limit.
        let toggled = flagged(
            "if player:GetAttribute(\"Busy\") then return end",
            "player:SetAttribute(\"Busy\", true)",
        )
        .replace("end)\n", "\tplayer:SetAttribute(\"Busy\", false)\nend)\n");
        assert_eq!(rules_of(&toggled), vec![("RL005".into(), 1)]);
        // A logged time call is not a rate limit (M14).
        let logged = "r.OnServerEvent:Connect(function(player)\n\tprint(os.clock())\n\tInstance.new(\"Part\").Parent = workspace\nend)\n";
        assert_eq!(rules_of(logged), vec![("RL005".into(), 1)]);
    }
    fn confs_at(src: &str, path: &str) -> Vec<(String, usize, Confidence)> {
        lint_source(src, path, &Config::default())
            .unwrap()
            .findings
            .into_iter()
            .map(|f| (f.rule_id, f.line, f.confidence))
            .collect()
    }

    #[test]
    fn accepting_branch_that_returns_guards_its_own_block() {
        // `if x:IsDescendantOf(t) then ...; return true end; return false`
        // accepts inside the block; it is not a reject guard.
        let src = "r.OnInvoke = function() end\nrf.OnServerInvoke = function(player, v)\n\tlocal t = getTycoon(player)\n\tif v:IsDescendantOf(t) then\n\t\tv:Destroy()\n\t\treturn true\n\tend\n\treturn false\nend\n";
        let r = rules_of(src);
        assert!(r.iter().all(|(id, _)| id != "RL003"), "{r:?}");
        // The same call without the check is still reported.
        let bare = "rf.OnServerInvoke = function(player, v)\n\tv:Destroy()\n\treturn true\nend\n";
        assert!(rules_of(bare).iter().any(|(id, _)| id == "RL003"));
    }

    #[test]
    fn redeclared_argument_is_a_server_value() {
        let src = "r.OnServerEvent:Connect(function(player, car)\n\tlocal car = workspace:FindFirstChild(player.Name .. \"Car\")\n\tif car then car:Destroy() end\nend)\n";
        assert!(
            rules_of(src).iter().all(|(id, _)| id != "RL003"),
            "{:?}",
            rules_of(src)
        );
        // A redeclaration that still reads the argument keeps it tracked.
        let kept = "r.OnServerEvent:Connect(function(player, car)\n\tlocal car = car\n\tcar:Destroy()\nend)\n";
        assert!(rules_of(kept).iter().any(|(id, _)| id == "RL003"));
        // The shadow ends with its block.
        let scoped = "r.OnServerEvent:Connect(function(player, car)\n\tdo\n\t\tlocal car = workspace.Fixed\n\tend\n\tcar:Destroy()\nend)\n";
        assert!(rules_of(scoped).iter().any(|(id, _)| id == "RL003"));
    }

    #[test]
    fn distance_through_a_local_offset_reaches_a_helper() {
        let src = "local function hit(h, d) h:TakeDamage(d) end\nr.OnServerEvent:Connect(function(player, h)\n\tlocal offset = h.Position - player.Character.HumanoidRootPart.Position\n\tlocal dist = offset.Magnitude\n\tif dist < 20 then hit(h, 10) end\nend)\n";
        assert!(
            rules_of(src).iter().all(|(id, _)| id != "RL003"),
            "{:?}",
            rules_of(src)
        );
    }

    #[test]
    fn invoke_client_confidence_follows_what_a_silent_client_stalls() {
        let looped = "for _, p in game.Players:GetPlayers() do\n\tAsk:InvokeClient(p)\nend\n";
        assert_eq!(
            confs_at(looped, "t.server.luau"),
            vec![("RL006".into(), 2, Confidence::High)]
        );
        let plain = "local a = Ask:InvokeClient(p)\n";
        assert_eq!(
            confs_at(plain, "t.server.luau"),
            vec![("RL006".into(), 1, Confidence::Medium)]
        );
        let spawned = "task.spawn(function()\n\tAsk:InvokeClient(p)\nend)\n";
        assert_eq!(
            confs_at(spawned, "t.server.luau"),
            vec![("RL006".into(), 2, Confidence::Low)]
        );
        let wrapper = "local function ask(p)\n\treturn Ask:InvokeClient(p)\nend\n";
        assert_eq!(
            confs_at(wrapper, "t.server.luau"),
            vec![("RL006".into(), 2, Confidence::Low)]
        );
        let guarded = "pcall(function()\n\tAsk:InvokeClient(p)\nend)\n";
        assert_eq!(
            confs_at(guarded, "t.server.luau"),
            vec![("RL006".into(), 2, Confidence::Low)]
        );
        // pcall does not save the loop from a silent client.
        let both = "for _, p in game.Players:GetPlayers() do\n\tpcall(function() Ask:InvokeClient(p) end)\nend\n";
        assert_eq!(
            confs_at(both, "t.server.luau"),
            vec![("RL006".into(), 2, Confidence::High)]
        );
        // A spec file only exercises mocks.
        assert_eq!(
            confs_at(plain, "src/remotes.spec.luau"),
            vec![("RL006".into(), 1, Confidence::Low)]
        );
    }

    #[test]
    fn handler_without_a_player_that_changes_shared_state_is_a_note() {
        let src = "r.OnServerEvent:Connect(function()\n\tworkspace.Gate.Open.Value = true\nend)\n";
        assert_eq!(
            confs_at(src, "t.server.luau"),
            vec![("RL003".into(), 2, Confidence::Low)]
        );
        let named = "local function open()\n\tworkspace.Gate.Open.Value = true\nend\nr.OnServerEvent:Connect(open)\n";
        assert_eq!(
            confs_at(named, "t.server.luau"),
            vec![("RL003".into(), 2, Confidence::Low)]
        );
        // A handler that only changes its own locals, or that has a player, is quiet.
        let quiet = "r.OnServerEvent:Connect(function()\n\tlocal t = {}\n\tt.x = 1\nend)\n";
        assert!(rules_of(quiet).is_empty());
        let with_player = "r.OnServerEvent:Connect(function(player)\n\tif player ~= owner then return end\n\tworkspace.Gate.Open.Value = true\nend)\n";
        assert!(rules_of(with_player).iter().all(|(id, _)| id != "RL003"));
    }

    #[test]
    fn handler_gated_by_studio_is_not_live() {
        let src = "r.OnServerEvent:Connect(function(player, id)\n\tif RunService:IsStudio() and typeof(id) == \"string\" then\n\t\tInstance.new(\"Part\").Parent = workspace\n\tend\nend)\n";
        assert!(rules_of(src).is_empty(), "{:?}", rules_of(src));
    }

    #[test]
    fn length_of_an_argument_only_throws() {
        let src = "rf.OnServerInvoke = function(player, text)\n\tif #text > 100 then return end\n\treturn 1\nend\n";
        assert_eq!(
            confs_at(src, "t.server.luau"),
            vec![("RL001".into(), 2, Confidence::Low)]
        );
    }

    #[test]
    fn single_sender_gate_limits_type_confusion_to_one_player() {
        let src = "rf.OnServerInvoke = function(player, mode, value)\n\tif player ~= Owner then return end\n\tStore:Save(value.Key)\nend\n";
        assert_eq!(
            confs_at(src, "t.server.luau"),
            vec![("RL001".into(), 3, Confidence::Low)]
        );
        // Without the gate the same body is high.
        let open =
            "rf.OnServerInvoke = function(player, mode, value)\n\tStore:Save(value.Key)\nend\n";
        assert_eq!(
            confs_at(open, "t.server.luau"),
            vec![("RL001".into(), 2, Confidence::High)]
        );
    }

    #[test]
    fn nan_check_is_never_a_high_confidence_finding() {
        let src = "r.OnServerEvent:Connect(function(player, n)\n\tif typeof(n) ~= \"number\" or n < 1 or n > 9 then return end\n\tlocal t = {}\n\tt.x = n * 2\n\tState.n = n * 2\nend)\n";
        assert!(
            confs_at(src, "t.server.luau")
                .iter()
                .all(|(id, _, c)| id != "RL002" || *c < Confidence::High)
        );
    }

    #[test]
    fn benchmark_and_test_folders_cap_confidence() {
        let src = "rf.OnServerInvoke = function(player, value)\n\tStore:Save(value.Key)\nend\n";
        assert_eq!(confs_at(src, "bench/run.server.luau")[0].2, Confidence::Low);
        assert_eq!(
            confs_at(src, "benchmarks/src/server/run.luau")[0].2,
            Confidence::Low
        );
        assert_eq!(confs_at(src, "tests/a.luau")[0].2, Confidence::Low);
        assert_eq!(confs_at(src, "src/server/run.luau")[0].2, Confidence::High);
        // A file called test.luau is not in a test folder.
        assert_eq!(confs_at(src, "src/server/test.luau")[0].2, Confidence::High);
    }

    #[test]
    fn fixed_container_check_lowers_a_modification_to_medium() {
        let src = "r.OnServerEvent:Connect(function(player, part)\n\tif part.Parent == script.Parent then\n\t\tpart.Color = Color3.new(1, 0, 0)\n\tend\nend)\n";
        let got = confs_at(src, "t.server.luau");
        assert!(
            got.iter()
                .any(|(id, _, c)| id == "RL003" && *c == Confidence::Medium),
            "{got:?}"
        );
    }
    fn conf_of(src: &str, rule: &str) -> Option<Confidence> {
        confs_at(src, "t.server.luau")
            .into_iter()
            .find(|(id, _, _)| id == rule)
            .map(|(_, _, c)| c)
    }

    #[test]
    fn owner_list_gate_lowers_confidence() {
        let gated = "local Owners = { \"a\" }\nlocal function isOwner(plr)\n\treturn table.find(Owners, plr.Name) ~= nil\nend\nr.OnServerEvent:Connect(function(plr, v)\n\tif isOwner(plr) then\n\t\tplr.leaderstats.Coins.Value += v\n\tend\nend)\n";
        assert_eq!(conf_of(gated, "RL004"), Some(Confidence::Low));
        let inline = "r.OnServerEvent:Connect(function(plr, v)\n\tif table.find(Settings.GuiOwners, plr.Name) then\n\t\tplr.leaderstats.Coins.Value += v\n\tend\nend)\n";
        assert_eq!(conf_of(inline, "RL004"), Some(Confidence::Low));
        let open =
            "r.OnServerEvent:Connect(function(plr, v)\n\tplr.leaderstats.Coins.Value += v\nend)\n";
        assert_eq!(conf_of(open, "RL004"), Some(Confidence::High));
        // A deny list is not a rights check.
        let deny = "r.OnServerEvent:Connect(function(plr, v)\n\tif table.find(Banned, plr.Name) then return end\n\tplr.leaderstats.Coins.Value += v\nend)\n";
        assert_eq!(conf_of(deny, "RL004"), Some(Confidence::High));
    }

    #[test]
    fn invoke_client_loop_in_an_uncalled_helper_is_low() {
        let uncalled = "local function askAll(obj)\n\tfor _, p in game.Players:GetPlayers() do\n\t\tobj:InvokeClient(p)\n\tend\nend\n";
        assert_eq!(conf_of(uncalled, "RL006"), Some(Confidence::Low));
        let called = format!("{uncalled}askAll(Ask)\n");
        assert_eq!(conf_of(&called, "RL006"), Some(Confidence::High));
        let table = "local api = {\n\tinvokeAll = function(obj)\n\t\tfor _, p in game.Players:GetPlayers() do\n\t\t\tobj:InvokeClient(p)\n\t\tend\n\tend,\n}\n";
        assert_eq!(conf_of(table, "RL006"), Some(Confidence::Low));
    }

    #[test]
    fn rl001_without_a_consequence_is_medium() {
        let throws =
            "r.OnServerEvent:Connect(function(player, data)\n\tFolder:Process(data.Key)\nend)\n";
        assert_eq!(conf_of(throws, "RL001"), Some(Confidence::Medium));
        let stores =
            "r.OnServerEvent:Connect(function(player, data)\n\tSaved[player] = data\nend)\n";
        assert_eq!(conf_of(stores, "RL001"), Some(Confidence::High));
    }

    #[test]
    fn handlers_registered_by_a_string_are_found() {
        let src = "network:create(\"donate\", \"RemoteFunction\", \"OnServerInvoke\", function(player, amount)\n\tplayer.leaderstats.Coins.Value += amount\nend)\n";
        let r = rules_of(src);
        assert!(r.iter().any(|(id, _)| id == "RL004"), "{r:?}");
        let bindable = src.replace("RemoteFunction", "BindableFunction");
        assert!(rules_of(&bindable).is_empty());
    }

    #[test]
    fn decoded_values_stay_client_controlled() {
        let src = "r.OnServerEvent:Connect(function(player, blob)\n\tlocal d = msgpack.decode(blob)\n\tplayer.leaderstats.Coins.Value += d.amount\nend)\n";
        assert!(rules_of(src).iter().any(|(id, _)| id == "RL004"));
        let custom = src.replace("msgpack.decode", "Codec.readPacket");
        assert!(rules_of(&custom).iter().all(|(id, _)| id != "RL004"));
        let cfg = Config::from_toml_str("decoders = [\"Codec.read*\"]").unwrap();
        let got = lint_source(&custom, "t.server.luau", &cfg).unwrap();
        assert!(got.findings.iter().any(|f| f.rule_id == "RL004"));
    }

    #[test]
    fn kick_without_return_still_writes_the_value() {
        let src = "r.OnServerEvent:Connect(function(player, title)\n\tlocal data = Store[player]\n\tif not table.find(data.Owned, title) then\n\t\tplayer:Kick(\"no\")\n\tend\n\tdata.Tag = title\nend)\n";
        assert_eq!(conf_of(src, "RL003"), Some(Confidence::Medium));
        let fixed = src.replace("player:Kick(\"no\")", "player:Kick(\"no\")\n\t\treturn");
        assert_eq!(conf_of(&fixed, "RL003"), None);
    }

    #[test]
    fn client_chosen_member_is_called() {
        let method = "r.OnServerEvent:Connect(function(player, name, ...)\n\tService[name](Service, player, ...)\nend)\n";
        assert_eq!(conf_of(method, "RL004"), Some(Confidence::Medium));
        let local = "r.OnServerEvent:Connect(function(player, name, ...)\n\tlocal m = Service[name]\n\tif m then\n\t\tm(Service, player, ...)\n\tend\nend)\n";
        assert_eq!(conf_of(local, "RL004"), Some(Confidence::Medium));
        let table = "r.OnServerEvent:Connect(function(player, name, ...)\n\tlocal h = Handlers[name]\n\tif h then h(player, ...) end\nend)\n";
        assert_eq!(conf_of(table, "RL004"), Some(Confidence::Low));
        let allowed = "r.OnServerEvent:Connect(function(player, name, ...)\n\tif not Allowed[name] then return end\n\tService[name](Service, player, ...)\nend)\n";
        assert_eq!(conf_of(allowed, "RL004"), None);
        // A lookup that is only checked for nil is not a membership check of the name.
        let lookup = "r.OnServerEvent:Connect(function(player, id)\n\tlocal e = Entries[id]\n\tif not e then return end\n\tplayer.leaderstats.Coins.Value += e.price\nend)\n";
        assert!(rules_of(lookup).iter().all(|(id, _)| id != "RL004"));
    }

    #[test]
    fn checker_objects_validate_what_they_assert() {
        let src = "local CHECK = t.interface({ id = t.number })\nr.OnServerEvent:Connect(function(player, target)\n\tCHECK:assert(target)\n\tSaved[target.id] = player\nend)\n";
        assert!(
            rules_of(src).iter().all(|(id, _)| id != "RL001"),
            "{:?}",
            rules_of(src)
        );
        let bare =
            "r.OnServerEvent:Connect(function(player, target)\n\tSaved[target.id] = player\nend)\n";
        assert!(rules_of(bare).iter().any(|(id, _)| id == "RL001"));
        let other = "local CHECK = makeThing(1)\nr.OnServerEvent:Connect(function(player, target)\n\tCHECK:assert(target)\n\tSaved[target.id] = player\nend)\n";
        assert!(rules_of(other).iter().any(|(id, _)| id == "RL001"));
    }

    #[test]
    fn membership_loop_over_a_server_list_validates_the_key() {
        let src = "r.OnServerEvent:Connect(function(player, item)\n\tlocal found = false\n\tfor _, v in pairs(Recipes) do\n\t\tif v[1] == item then\n\t\t\tfound = true\n\t\tend\n\tend\n\tif found == false then\n\t\t\treturn\n\tend\n\tProgress[player][item] = 0\nend)\n";
        assert!(
            rules_of(src).iter().all(|(id, _)| id != "RL001"),
            "{:?}",
            rules_of(src)
        );
        // Without the exit the loop checks nothing.
        let no_exit = src.replace("\t\t\treturn\n", "\t\t\tprint(1)\n");
        assert!(rules_of(&no_exit).iter().any(|(id, _)| id == "RL001"));
        // A list the client controls is no reference.
        let client = src.replace("pairs(Recipes)", "pairs(item)");
        assert!(rules_of(&client).iter().any(|(id, _)| id == "RL001"));
    }

    #[test]
    fn equip_by_name_needs_an_ownership_check() {
        let src = "Infos = { Sword = 1 }\nTool.ToolEquip.OnServerInvoke = function(player, name)\n\tlocal i = Infos[name]\n\tif not i then return end\n\tEquipped[player] = i\nend\n";
        assert_eq!(conf_of(src, "RL003"), Some(Confidence::Low));
        let owned = src.replace(
            "local i = Infos[name]",
            "if not player.Inventory:FindFirstChild(name) then return end\n\tlocal i = Infos[name]",
        );
        assert_eq!(conf_of(&owned, "RL003"), None);
        let un = src.replace("ToolEquip", "ToolUnequip");
        assert_eq!(conf_of(&un, "RL003"), None);
    }

    #[test]
    fn reference_and_vendor_folders_cap_confidence() {
        let src = "rf.OnServerInvoke = function(player, value)\n\tStore:Save(value.Key)\nend\n";
        for p in [
            "reference/example-games/x/run.luau",
            "vendor/lib/run.luau",
            "src/third_party/run.luau",
            "samples/run.luau",
            "example-games/run.luau",
        ] {
            assert_eq!(confs_at(src, p)[0].2, Confidence::Low, "{p}");
        }
        assert_eq!(confs_at(src, "src/server/run.luau")[0].2, Confidence::High);
        assert_eq!(
            confs_at(src, "src/demolition/run.luau")[0].2,
            Confidence::High
        );
    }
}
