//! Core analysis: find server handlers in one Luau file and apply the rules.
//!
//! The analysis is purely syntactic and flow-insensitive inside a handler:
//! a check anywhere in the handler counts, regardless of order. That keeps
//! false positives low at the cost of missing some real issues (see README).

use crate::config::{Config, RuleSetting, last_segment};
use crate::rules::{Level, find_rule};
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
use std::collections::{BTreeMap, HashMap, HashSet};

/// One reported problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule_id: String,
    pub rule_name: String,
    pub level: Level,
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

/// True if the value of `p` flows into `e` directly: as itself, through
/// arithmetic, a table constructor, or a value constructor/conversion such as
/// `CFrame.new(p)` or `tonumber(p)`. Lookups like `Players:GetPlayerByUserId(p)`
/// or `Items[p]` select a server-side value and do not count.
fn flows_directly(e: &Expression, p: &str) -> bool {
    match strip(e) {
        Expression::Var(Var::Name(t)) => ident(t) == Some(p),
        Expression::BinaryOperator { lhs, rhs, .. } => {
            flows_directly(lhs, p) || flows_directly(rhs, p)
        }
        Expression::UnaryOperator { expression, .. } => flows_directly(expression, p),
        Expression::TableConstructor(tc) => tc.fields().iter().any(|f| match f {
            Field::ExpressionKey { value, .. } | Field::NameKey { value, .. } => {
                flows_directly(value, p)
            }
            Field::NoKey(value) => flows_directly(value, p),
            _ => false,
        }),
        Expression::FunctionCall(fc) => {
            let chain = call_chain(fc);
            let [call] = chain.as_slice() else {
                return false;
            };
            let constructor = ["CFrame.", "Vector3.", "Vector2.", "math.", "string.format"]
                .iter()
                .any(|pre| call.callee.starts_with(pre))
                || matches!(call.callee.as_str(), "tonumber" | "tostring");
            constructor && arg_exprs(call.args).iter().any(|a| flows_directly(a, p))
        }
        _ => false,
    }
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

#[derive(Default)]
struct Discovery {
    handlers: Vec<HandlerSite>,
    /// Function declarations by name: (line, body).
    functions: HashMap<String, Vec<(usize, FunctionBody)>>,
    invoke_client: Vec<(Pos, String)>,
    bindings: Bindings,
    /// Display names of chained library objects, keyed like
    /// `Bindings::set_chained`: `Warp.Server()` → `Warp.Server("Buy")`.
    chained_names: HashMap<String, String>,
}

impl Discovery {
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
                    path.push(':');
                    path.push_str(&m);
                    path.push_str("()");
                    self.chain_call(&callee, &arg_exprs(mc.args()), path.clone());
                }
                Suffix::Call(Call::AnonymousCall(args)) => {
                    let args = arg_exprs(args);
                    let callee = path.clone();
                    self.library_call(&callee, &args, pos_of(fc));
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

#[derive(Default, Debug)]
struct Facts {
    typed: bool,
    number_typed: bool,
    /// Checked to be a number value (`typeof(p) == "number"` or a validator);
    /// unlike `number_typed`, `tonumber(p)` does not set it.
    number_checked: bool,
    finite: bool,
    bounded: bool,
    /// The value itself is range-limited (`p > 5`, `math.clamp(p, ..)`, a
    /// lookup, a number validator), not only its length (`#p > 5`) or a
    /// non-number validator (`t.string(p)`). Only this kind of bound carries
    /// over to `tonumber(p)`.
    value_bounded: bool,
    owned: bool,
    instance_evidence: bool,
    direct_use: Option<(Pos, &'static str)>,
    numeric_use: Option<Pos>,
    mutation: Option<(Pos, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SinkCond {
    Always,
    IfUnbounded,
    IfUnboundedAndUnowned,
}

struct SinkHit {
    param: String,
    sink: String,
    pos: Pos,
    cond: SinkCond,
    level: Option<Level>,
}

struct HandlerAnalysis<'c> {
    cfg: &'c Config,
    params: Vec<String>,
    facts: BTreeMap<String, Facts>,
    sinks: Vec<SinkHit>,
    /// Costly work: description, position, and whether it creates an
    /// Instance (`Instance.new`, `:Clone()`).
    costly: Vec<(String, Pos, bool)>,
    /// Name of the first parameter (the sending Player).
    sender: Option<String>,
    rate_evidence: bool,
    /// Positions of `T[p]` reads, and of `T[p] = v` writes (writes are not lookups).
    lookups: Vec<(String, Pos)>,
    key_writes: HashSet<Pos>,
}

/// `t` library checks that only pass numbers: `t.number`, `t.integer`,
/// `t.numberMin`, `t.numberConstrained`, ... Other `t` checks (`t.string`,
/// combinators such as `t.union`) say nothing about `tonumber(p)`.
fn t_checks_number(callee: &str) -> bool {
    callee
        .strip_prefix("t.")
        .is_some_and(|n| n.starts_with("number") || n.starts_with("integer"))
}

fn validator_by_name(last: &str) -> bool {
    let l = last.to_ascii_lowercase();
    if [
        "valid", "check", "verify", "sanit", "assert", "ensure", "guard",
    ]
    .iter()
    .any(|p| l.starts_with(p))
    {
        return true;
    }
    // `isValid`, `is_number`, `IsOwner`: "is" followed by an upper-case letter or `_`.
    let b = last.as_bytes();
    b.len() > 2
        && (b[0] == b'i' || b[0] == b'I')
        && b[1] == b's'
        && (b[2].is_ascii_uppercase() || b[2] == b'_')
        && !matches!(last, "IsA" | "IsDescendantOf" | "IsAncestorOf")
}

impl<'c> HandlerAnalysis<'c> {
    fn new(cfg: &'c Config, sender: Option<String>, params: Vec<String>) -> Self {
        let facts = params
            .iter()
            .map(|p| (p.clone(), Facts::default()))
            .collect();
        HandlerAnalysis {
            cfg,
            params,
            facts,
            sinks: Vec::new(),
            costly: Vec::new(),
            sender,
            rate_evidence: false,
            lookups: Vec::new(),
            key_writes: HashSet::new(),
        }
    }

    fn param_of(&self, e: &Expression) -> Option<String> {
        as_name(e)
            .filter(|n| self.facts.contains_key(*n))
            .map(str::to_string)
    }

    fn params_in(&self, node: &impl Node) -> Vec<String> {
        let names = referenced_names(node);
        self.params
            .iter()
            .filter(|p| names.contains(*p))
            .cloned()
            .collect()
    }

    fn f(&mut self, p: &str) -> &mut Facts {
        self.facts.get_mut(p).expect("param")
    }

    fn use_direct(&mut self, p: &str, pos: Pos, kind: &'static str) {
        let f = self.f(p);
        if f.direct_use.is_none() {
            f.direct_use = Some((pos, kind));
        }
    }

    fn use_numeric(&mut self, p: &str, pos: Pos) {
        let f = self.f(p);
        if f.numeric_use.is_none() {
            f.numeric_use = Some(pos);
        }
    }

    fn validate_fully(&mut self, p: &str) {
        self.validate_as(p, true);
    }

    /// A passing validator. `number` is false for validators known to check
    /// for a non-number type (`t.string`): the argument itself is then still
    /// considered validated, but nothing carries over to `tonumber(p)`.
    fn validate_as(&mut self, p: &str, number: bool) {
        let f = self.f(p);
        f.typed = true;
        f.finite = true;
        f.bounded = true;
        f.owned = true;
        if number {
            f.number_checked = true;
            f.value_bounded = true;
        }
    }

    fn sink(&mut self, param: &str, sink: &str, pos: Pos, cond: SinkCond, level: Option<Level>) {
        self.sinks.push(SinkHit {
            param: param.to_string(),
            sink: sink.to_string(),
            pos,
            cond,
            level,
        });
    }

    fn mark_costly(&mut self, what: &str, pos: Pos, creation: bool) {
        self.costly.push((what.to_string(), pos, creation));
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
                self.f(p).typed = true;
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
        if let Var::Expression(ve) = var {
            let suffixes: Vec<&Suffix> = ve.suffixes().collect();
            // `p.X = ...`: mutation of a client value.
            if let Prefix::Name(t) = ve.prefix()
                && let Some(n) = ident(t)
                && self.facts.contains_key(n)
            {
                let n = n.to_string();
                let prop = compact(ve.as_ref());
                let f = self.f(&n);
                if f.mutation.is_none() {
                    f.mutation = Some((pos, format!("assignment to `{prop}`")));
                }
            }
            // `T[p] = v`: client-chosen key write.
            if let Some(Suffix::Index(Index::Brackets { expression, .. })) = suffixes.last()
                && let Some(p) = self.param_of(expression)
            {
                self.key_writes.insert(pos_of(expression.as_ref()));
                self.use_direct(&p, pos, "used as a table key in a write");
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
        // costs (`-=`, `x.Value - p * price`) only without a bounds check.
        let is_gain = compound_op == Some("+=") || (compound_op.is_none() && rhs_op == "+");
        let is_change = compound_op.is_some() || rhs_op == "+" || rhs_op == "-";
        let rhs_params: Vec<String> = self
            .params
            .iter()
            .filter(|p| flows_directly(rhs, p))
            .cloned()
            .collect();
        if rhs_params.is_empty() {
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
        for p in rhs_params {
            match prop.as_str() {
                "Health" | "MaxHealth" => {
                    self.mark_costly(&format!("{prop} change"), pos, false);
                    self.sink(
                        &p,
                        &format!("`{target}`"),
                        pos,
                        SinkCond::Always,
                        Some(Level::Error),
                    );
                }
                "Value" => {
                    let leaderstats = target.to_ascii_lowercase().contains("leaderstats");
                    if is_gain && (compound_op.is_some() || leaderstats) {
                        self.mark_costly("value change", pos, false);
                        self.sink(
                            &p,
                            &format!("`{target}` (increment)"),
                            pos,
                            SinkCond::Always,
                            Some(Level::Error),
                        );
                    } else if is_change && (compound_op.is_some() || leaderstats) {
                        self.mark_costly("value change", pos, false);
                        self.sink(
                            &p,
                            &format!("`{target}` (change)"),
                            pos,
                            SinkCond::IfUnbounded,
                            None,
                        );
                    } else if leaderstats {
                        self.sink(&p, &format!("`{target}`"), pos, SinkCond::IfUnbounded, None);
                    }
                }
                _ if MOVEMENT_PROPS.contains(&prop.as_str()) => {
                    self.sink(&p, &format!("`{target}`"), pos, SinkCond::IfUnbounded, None);
                }
                _ => {}
            }
        }
    }
}

impl Visitor for HandlerAnalysis<'_> {
    fn visit_function_call(&mut self, fc: &FunctionCall) {
        let suffixes: Vec<&Suffix> = fc.suffixes().collect();
        // Uses rooted at a parameter: `p:Method()`, `p.Child:Method()`.
        if let Prefix::Name(t) = fc.prefix()
            && let Some(n) = ident(t)
            && self.facts.contains_key(n)
            && !suffixes.is_empty()
        {
            let n = n.to_string();
            self.rooted_use(&n, suffixes.first().copied(), pos_of(fc));
            for s in &suffixes {
                if let Suffix::Call(Call::MethodCall(mc)) = s {
                    let m = mc.name().token().to_string();
                    if MUTATING_METHODS.contains(&m.as_str()) {
                        let f = self.f(&n);
                        // Only Instances have these methods.
                        f.instance_evidence = true;
                        if f.mutation.is_none() {
                            f.mutation = Some((pos_of(*s), format!("`:{m}()`")));
                        }
                    }
                    if OWNERSHIP_METHODS.contains(&m.as_str()) {
                        self.f(&n).owned = true;
                    }
                }
            }
        }
        // Lookups `Items[p]` inside a call chain.
        for s in &suffixes {
            if let Suffix::Index(Index::Brackets { expression, .. }) = s
                && let Some(p) = self.param_of(expression)
            {
                self.lookups.push((p, pos_of(expression.as_ref())));
            }
        }

        for call in call_chain(fc) {
            let last = last_segment(&call.callee).to_string();
            let arg_params = self.params_in(call.args);
            let direct_args: Vec<String> = arg_exprs(call.args)
                .iter()
                .filter_map(|e| self.param_of(e))
                .collect();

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
            if TIME_CALLS.contains(&call.callee.as_str()) || self.cfg.is_rate_limiter(&call.callee)
            {
                self.rate_evidence = true;
            }
            if last == "GetServerTimeNow" {
                self.rate_evidence = true;
            }

            // Validation-like calls.
            let is_t_lib = call.callee.starts_with("t.") && call.method.is_none();
            let is_validator = self.cfg.is_validator(&call.callee)
                || (call.method.is_none() || !call.receiver_is_root)
                    && validator_by_name(&last)
                    && !is_t_lib;
            for p in &arg_params {
                match call.callee.as_str() {
                    "typeof" | "type" | "tostring" | "assert" => self.f(p).typed = true,
                    "tonumber" => {
                        let f = self.f(p);
                        f.typed = true;
                        f.number_typed = true;
                    }
                    "math.isfinite" => self.f(p).finite = true,
                    "math.clamp" | "math.min" | "math.max" => {
                        let direct = direct_args.contains(p);
                        let f = self.f(p);
                        f.bounded = true;
                        f.value_bounded |= direct;
                    }
                    _ => {}
                }
                if is_t_lib || is_validator {
                    self.validate_as(p, is_validator || t_checks_number(&call.callee));
                }
                if OWNERSHIP_METHODS.contains(&last.as_str()) {
                    self.f(p).owned = true;
                }
            }
            if OWNERSHIP_METHODS.contains(&last.as_str()) {
                for p in self.params.clone() {
                    if call.receiver_names.contains(&p) {
                        self.f(&p).owned = true;
                    }
                }
            }
            for p in &direct_args {
                if call.callee.starts_with("math.") && call.callee != "math.isfinite" {
                    self.use_direct(p, call.pos, "passed to a math function");
                    self.use_numeric(p, call.pos);
                }
            }

            // Sinks: only values that flow directly (not via lookups) count.
            let method = call.method.as_deref().unwrap_or("");
            let flow_params: Vec<String> = self
                .params
                .iter()
                .filter(|p| arg_exprs(call.args).iter().any(|e| flows_directly(e, p)))
                .cloned()
                .collect();
            for p in &flow_params {
                if method == "TakeDamage" {
                    self.sink(
                        p,
                        "`:TakeDamage()`",
                        call.pos,
                        SinkCond::Always,
                        Some(Level::Error),
                    );
                } else if DATASTORE_WRITES.contains(&method) {
                    self.sink(
                        p,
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
                        p,
                        &format!("`MarketplaceService:{method}()`"),
                        call.pos,
                        SinkCond::IfUnbounded,
                        Some(Level::Note),
                    );
                } else if MOVEMENT_METHODS.contains(&method) {
                    self.sink(
                        p,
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
                            &p,
                            "`:Destroy()` on an instance chosen by the client",
                            call.pos,
                            SinkCond::IfUnboundedAndUnowned,
                            None,
                        );
                    }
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
                let deep_operands = matches!(op.as_str(), "<" | ">" | "<=" | ">=" | "==" | "~=")
                    && (operator_depth_exceeds(lhs, COMPARISON_OPERAND_DEPTH)
                        || operator_depth_exceeds(rhs, COMPARISON_OPERAND_DEPTH));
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
                        for (side, other) in sides {
                            let direct = self.param_of(side);
                            let checked = if deep_operands {
                                Vec::new()
                            } else {
                                self.params_in(side)
                            };
                            for p in checked {
                                self.f(&p).bounded = true;
                                if direct.as_deref() == Some(p.as_str()) {
                                    self.f(&p).value_bounded = true;
                                }
                                if compact(other).contains("math.huge") {
                                    self.f(&p).finite = true;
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
                            self.f(&a).finite = true;
                            return;
                        }
                        if deep_operands {
                            return;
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
                            for p in ps {
                                let is_direct = direct.as_deref() == Some(p.as_str());
                                match literal(other) {
                                    Some(Literal::Nil) => {}
                                    Some(Literal::Str(s)) => {
                                        let f = self.f(&p);
                                        f.typed = true;
                                        if side_is_type_call {
                                            if s == "number" {
                                                f.number_typed = true;
                                                f.number_checked = true;
                                            } else if s == "Instance" {
                                                f.instance_evidence = true;
                                            }
                                        } else {
                                            f.bounded = true;
                                            f.value_bounded |= is_direct;
                                        }
                                    }
                                    Some(Literal::Other) => {
                                        let f = self.f(&p);
                                        f.typed = true;
                                        f.bounded = true;
                                        f.value_bounded |= is_direct;
                                    }
                                    None => {
                                        let f = self.f(&p);
                                        if other_text.contains("math.huge") {
                                            f.finite = true;
                                        } else if side_is_type_call {
                                            f.typed = true;
                                        } else {
                                            f.owned = true;
                                            f.bounded = true;
                                            f.value_bounded |= is_direct;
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
            if let Prefix::Name(t) = ve.prefix()
                && let Some(n) = ident(t)
                && self.facts.contains_key(n)
                && !suffixes.is_empty()
            {
                let n = n.to_string();
                self.rooted_use(&n, suffixes.first().copied(), pos_of(var));
            }
            for s in &suffixes {
                if let Suffix::Index(Index::Brackets { expression, .. }) = s
                    && let Some(p) = self.param_of(expression)
                {
                    self.lookups.push((p, pos_of(expression.as_ref())));
                }
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        let exprs: Vec<&Expression> = a.expressions().iter().collect();
        let vars: Vec<&Var> = a.variables().iter().collect();
        for var in &vars {
            // `Instance.new("Part").Parent = workspace`: the call is part of
            // the assignment target, not a separate FunctionCall node.
            if let Var::Expression(ve) = var {
                self.costly_target_calls(ve);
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
                self.rate_evidence = true;
            }
            let rhs = exprs.get(i).copied().or_else(|| exprs.last().copied());
            self.assignment_target(var, rhs, None);
        }
    }

    fn visit_compound_assignment(&mut self, c: &full_moon::ast::CompoundAssignment) {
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
        self.assignment_target(c.lhs(), Some(c.rhs()), Some(&op));
    }

    fn visit_numeric_for(&mut self, nf: &NumericFor) {
        for e in [Some(nf.start()), Some(nf.end()), nf.step()]
            .into_iter()
            .flatten()
        {
            if let Some(p) = self.param_of(e) {
                let pos = pos_of(e);
                self.use_direct(&p, pos, "used as a loop bound");
                self.use_numeric(&p, pos);
            }
        }
    }

    fn visit_generic_for(&mut self, gf: &GenericFor) {
        for e in gf.expressions().iter() {
            let target = match strip(e) {
                Expression::FunctionCall(fc)
                    if matches!(compact(fc.prefix()).as_str(), "pairs" | "ipairs") =>
                {
                    call_chain(fc)
                        .first()
                        .and_then(|c| arg_exprs(c.args).first().and_then(|a| self.param_of(a)))
                }
                other => self.param_of(other),
            };
            if let Some(p) = target {
                self.use_direct(&p, pos_of(e), "iterated");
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
            .spawn_scoped(scope, || lint_parsed(source, path, cfg))
            .map(|handle| handle.join())
    });
    match joined {
        Ok(Ok(result)) => result,
        Ok(Err(payload)) => Err(fail(format!(
            "internal error while parsing or analysing: {}; the file was not analysed (please report it at {ISSUES_URL})",
            panic_text(payload.as_ref())
        ))),
        // No thread available: analyse on the caller's stack.
        Err(_) => lint_parsed(source, path, cfg),
    }
}

fn lint_parsed(source: &str, path: &str, cfg: &Config) -> Result<FileReport, ParseFailure> {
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
    let mut disc = Discovery {
        bindings,
        ..Discovery::default()
    };
    ast.nodes().visit(&mut disc);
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
    let uses_bytenet = names.iter().any(|n| n.contains("ByteNet"));
    disc.handlers
        .retain(|h| !(h.server_context_only && client_evidence));
    for h in &mut disc.handlers {
        if h.kind == HandlerKind::Library("ByteNet listen") && uses_bytenet {
            h.player_hint = None;
        }
    }

    let mut report = FileReport::default();
    let mut findings = Vec::new();
    let file_resets = reset_names(ast.nodes());

    for site in &disc.handlers {
        let mut wrap = Wrap::default();
        let Some(body) = resolve_target(&disc, &site.target, site.pos.0, &mut wrap) else {
            if site.player_hint.is_none() {
                report.unresolved_handlers += 1;
            }
            continue;
        };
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
        analyze_handler(site, body, wrap, cfg, path, &file_resets, &mut findings);
    }

    for (pos, path_text) in &disc.invoke_client {
        let receiver = path_text.trim_end_matches("()");
        findings.push(make_finding(
            "RL006",
            format!("`{receiver}:InvokeClient()` on the server: a client can yield this thread forever, disconnect or throw; use a RemoteEvent instead"),
            path,
            *pos,
            None,
            Some(receiver.to_string()),
        ));
    }

    apply_config_and_suppressions(&mut findings, source, cfg);
    findings.sort_by(|a, b| (a.line, a.column, &a.rule_id).cmp(&(b.line, b.column, &b.rule_id)));
    findings.dedup();
    report.findings = findings;
    Ok(report)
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

fn resolve_target<'d>(
    disc: &'d Discovery,
    target: &'d HandlerTarget,
    line: usize,
    wrap: &mut Wrap,
) -> Option<&'d FunctionBody> {
    match target {
        HandlerTarget::Body(b) => Some(b.as_ref()),
        HandlerTarget::Named(n) => disc.functions.get(n).and_then(|cands| {
            cands
                .iter()
                .rev()
                .find(|(l, _)| *l <= line)
                .or_else(|| cands.first())
                .map(|(_, b)| b)
        }),
        HandlerTarget::Wrapped {
            candidates,
            has_schema,
        } => {
            let body = candidates
                .iter()
                .find_map(|c| resolve_target(disc, c, line, wrap))?;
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
                }
            }
        }
    }
}

fn analyze_handler(
    site: &HandlerSite,
    body: &FunctionBody,
    wrap: Wrap,
    cfg: &Config,
    path: &str,
    file_resets: &HashSet<String>,
    out: &mut Vec<Finding>,
) {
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
    for (n, idx) in varargs.found {
        let at = named + idx;
        if no_named_sender && at == sender_at {
            sender = Some(n);
        } else if client_at(at)
            && !n.starts_with('_')
            && !params.contains(&n)
            && sender.as_deref() != Some(&n)
        {
            params.push(n);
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
    for a in &aliases {
        let f = ha.f(&a.alias);
        f.typed = true;
        f.number_typed = true;
        f.finite |= a.finite;
    }
    body.visit(&mut ha);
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
            ha.f(&p).typed = true;
        }
    }
    if wrap.has_schema {
        let names: Vec<String> = ha.params.clone();
        for p in names {
            ha.validate_fully(&p);
        }
    }

    // Rate-limit evidence from identifier names.
    for name in referenced_names(body.block()) {
        let l = name.to_ascii_lowercase();
        if RATE_WORDS.iter().any(|w| l.contains(w)) {
            ha.rate_evidence = true;
        }
    }
    // Lookups `T[p]` (reads only) count as membership validation.
    for (p, pos) in std::mem::take(&mut ha.lookups) {
        if !ha.key_writes.contains(&pos) {
            let f = ha.f(&p);
            f.typed = true;
            f.bounded = true;
            f.value_bounded = true;
        }
    }
    // A bound on the source value makes the alias bounded too (comparing a
    // string with a number throws); a length check (`#amount > 5`) or a
    // non-number validator (`t.string`) does not: "-9999" is five characters.
    // A finite check on the source only carries over when the source is known
    // to be a number: `amount ~= amount` passes for the strings "nan" or
    // "1e999", which `tonumber` (strtod) turns into NaN or infinity.
    for a in &aliases {
        let s = &ha.facts[&a.source];
        let (finite, bounded) = (s.finite && s.number_checked, s.value_bounded);
        let f = ha.f(&a.alias);
        f.finite |= finite;
        f.bounded |= bounded;
    }

    let remote = Some(site.remote.clone());
    let label = site.kind.label();
    let mut rl003_params = HashSet::new();
    let mut reported_sinks = HashSet::new();

    for hit in &ha.sinks {
        let f = &ha.facts[&hit.param];
        let fire = match hit.cond {
            SinkCond::Always => true,
            SinkCond::IfUnbounded => !f.bounded,
            SinkCond::IfUnboundedAndUnowned => !f.bounded && !f.owned,
        };
        if !fire || !reported_sinks.insert((hit.param.clone(), hit.sink.clone())) {
            continue;
        }
        let mut fd = make_finding(
            "RL004",
            format!(
                "client-controlled argument `{}`{} reaches {}{}",
                hit.param,
                origin(&hit.param),
                hit.sink,
                if hit.cond == SinkCond::Always {
                    "; the server should decide this value"
                } else {
                    " without a bounds or membership check"
                }
            ),
            path,
            hit.pos,
            Some(hit.param.clone()),
            remote.clone(),
        );
        if let Some(l) = hit.level {
            fd.level = l;
        }
        out.push(fd);
    }

    for (p, f) in &ha.facts {
        if f.instance_evidence
            && !f.owned
            && let Some((pos, what)) = &f.mutation
        {
            rl003_params.insert(p.clone());
            out.push(make_finding(
                "RL003",
                format!("client-supplied Instance `{p}` is modified ({what}) without an ownership check (IsDescendantOf, GetPlayerFromCharacter, owner comparison)"),
                path,
                *pos,
                Some(p.clone()),
                remote.clone(),
            ));
        }
    }
    for (p, f) in &ha.facts {
        if let Some((pos, kind)) = f.direct_use
            && !f.typed
            && !f.owned
            && !rl003_params.contains(p)
        {
            out.push(make_finding(
                "RL001",
                format!("argument `{p}` of the {label} handler for `{}` is {kind} without a type check (typeof/type/tonumber/assert/t/validator)", site.remote),
                path,
                pos,
                Some(p.clone()),
                remote.clone(),
            ));
        }
        if f.number_typed
            && !f.finite
            && let Some(pos) = f.numeric_use
        {
            out.push(make_finding(
                "RL002",
                format!("number argument `{p}`{} is used without a NaN/infinity check (`{p} ~= {p}` or math.isfinite); NaN passes every range check", origin(p)),
                path,
                pos,
                Some(p.clone()),
                remote.clone(),
            ));
        }
    }
    // Arguments limited to known values (`Stats[name]` lookups, range
    // checks) cannot create an unbounded number of keys or names.
    let free: Vec<String> = ha
        .params
        .iter()
        .filter(|p| !ha.facts[*p].value_bounded)
        .cloned()
        .collect();
    let guards = cost_guards(body.block(), ha.sender.as_deref(), &free, file_resets);
    let unguarded = ha.costly.iter().find(|(_, pos, creation)| {
        !guards
            .iter()
            .any(|g| (g.all_work || *creation) && g.from <= *pos && *pos <= g.to)
    });
    if let Some((what, _, _)) = unguarded
        && !ha.rate_evidence
    {
        out.push(make_finding(
            "RL005",
            format!("{label} handler for `{}` does costly or state-changing work ({what}) with no visible rate limit or debounce", site.remote),
            path,
            site.pos,
            None,
            remote,
        ));
    }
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
    /// Locals whose value comes from the sender
    /// (`local n = player:GetAttribute("Placed")`).
    sender_locals: HashSet<String>,
    locals: HashSet<String>,
    /// Names assigned `false` or `nil` somewhere in the handler.
    reset: HashSet<String>,
    writes: Writes,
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

    /// `count < max` (the branch runs while the per-player count is below a limit).
    fn below_cap(&self, op: &str, lhs: &Expression, rhs: &Expression) -> bool {
        let (count, limit) = match op {
            "<" | "<=" => (lhs, rhs),
            ">" | ">=" => (rhs, lhs),
            _ => return false,
        };
        self.sender_based(count) && self.limit_like(limit) && self.count_changes(count, 0)
    }

    /// A flag name that is not a handler argument.
    fn flag_name<'e>(&self, e: &'e Expression) -> Option<&'e str> {
        as_name(e).filter(|n| self.sender != Some(*n) && !self.params.iter().any(|p| p == n))
    }

    /// Guard for the `then` branch of an `if` with condition operand `c`:
    /// `Some((all_work, one-shot flag))`.
    fn then_guard(
        &self,
        c: &Expression,
        block: &Block,
        (from, to): (Pos, Pos),
    ) -> Option<(bool, Option<String>)> {
        if let Some(inner) = negated(c) {
            if self.find_first_child(inner, from, to) {
                return Some((false, None));
            }
            if let Some(f) = self.flag_name(inner)
                && sets_true(block, f)
            {
                return Some((true, Some(f.to_string())));
            }
            return None;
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
                && let Some(f) = self.flag_name(lhs)
                && sets_true(block, f)
            {
                return Some((true, Some(f.to_string())));
            }
        }
        self.below_cap(&op, lhs, rhs).then_some((false, None))
    }

    /// Guard after `if c then return end` at the top level of the handler:
    /// `Some((all_work, flag that must be set later))`.
    fn exit_guard(&self, c: &Expression, from: Pos) -> Option<(bool, Option<String>)> {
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
        if let Some(f) = self.flag_name(c) {
            return Some((true, Some(f.to_string())));
        }
        let (op, lhs, rhs) = binop_text(c)?;
        if op == "~="
            && ((is_symbol(rhs, "nil") && self.find_first_child(lhs, from, to))
                || (is_symbol(lhs, "nil") && self.find_first_child(rhs, from, to)))
        {
            return Some((false, None));
        }
        if op == "==" && is_symbol(rhs, "true") {
            return self.flag_name(lhs).map(|f| (true, Some(f.to_string())));
        }
        // `count >= max`: the opposite of `below_cap`.
        let flipped = match op.as_str() {
            ">=" => "<",
            ">" => "<=",
            "<=" => ">",
            "<" => ">=",
            _ => return None,
        };
        self.below_cap(flipped, lhs, rhs).then_some((false, None))
    }
}

/// `flag = true` as a top-level statement of `block`, before any call. A
/// call before it can yield (`DataStore:SetAsync`, `task.wait`), and every
/// event queued meanwhile still sees the flag unset.
fn sets_true(block: &Block, flag: &str) -> bool {
    for s in block.stmts() {
        if assigns_true(s, flag) {
            return true;
        }
        if has_call(s) {
            return false;
        }
    }
    false
}

/// True if the node contains a function call (which may yield).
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

/// Writes in a handler that the RL005 guards depend on (collected before the
/// guards are checked).
#[derive(Default)]
struct Writes {
    /// Keys of `x:SetAttribute(key, value)` with a non-literal value.
    set_attrs: HashSet<String>,
    /// Targets of `x = x + n` / `x += n`.
    incremented: HashSet<String>,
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
            if let Some((op, _, _)) = binop_text(rhs)
                && op == "+"
                && compact(*rhs).contains(&target)
            {
                self.incremented.insert(target);
            }
        }
    }

    fn visit_compound_assignment(&mut self, c: &full_moon::ast::CompoundAssignment) {
        if c.compound_operator().token().token().to_string() == "+=" {
            self.incremented.insert(compact(c.lhs()));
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
            if let Some((all_work, flag)) = self.then_guard(c, node.block(), (from, to)) {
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
    file_resets: &HashSet<String>,
) -> Vec<CostGuard> {
    let mut writes = Writes::default();
    block.visit(&mut writes);
    let mut gc = GuardCollector {
        sender,
        params,
        sender_locals: HashSet::new(),
        locals: HashSet::new(),
        reset: HashSet::new(),
        writes,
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
            // `if done then return end` only guards from a later `done = true`,
            // set before any call that could yield.
            let from = match &flag {
                Some(f) => {
                    let mut set = None;
                    for s in &stmts[i + 1..] {
                        if assigns_true(s, f) {
                            set = Some(pos_of(*s));
                            break;
                        }
                        if has_call(*s) {
                            break;
                        }
                    }
                    match set {
                        Some(p) => p,
                        None => continue,
                    }
                }
                None => end,
            };
            gc.guards.push(CostGuard {
                from,
                to: (usize::MAX, usize::MAX),
                all_work,
                flag,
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
    findings.retain_mut(|f| {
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
        // A number validator does carry over.
        let r =
            alias_rules(&ALIAS_SINK.replace("CHECK", "if not t.number(amount) then return end"));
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
        let src = "r.OnServerEvent:Connect(function(player, n)\n\tif typeof(n) ~= \"number\" then return end\n\tif n > 10 then return end\nend)\n";
        assert_eq!(rules_of(src), vec![("RL002".into(), 3)]);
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
}
