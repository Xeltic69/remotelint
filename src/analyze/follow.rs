//! Following client values across functions and modules.
//!
//! A helper function is summarised once: what it does with each of its
//! parameters (sinks, changes of a client Instance, damage, actions on a
//! client Player, uses that need a type check) that its own checks do not
//! stop, and which parameters its return value is made of. A call in a
//! handler then applies the summary to the arguments: the effect fires only
//! when the checks the caller made before the call do not cover it either.
//! Summaries nest (a helper's helpers) up to [`MAX_FOLLOW_DEPTH`] levels, a
//! function that is already being summarised is not entered again, and
//! functions of other modules are found through the `require` calls of the
//! file ([`crate::modules`]).

use super::*;
use crate::modules::ModuleIndex;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// Levels of helpers followed below a handler.
pub(super) const MAX_FOLLOW_DEPTH: usize = 4;

/// Modules whose methods are searched for a method called on an object.
const MAX_METHOD_SEARCH_MODULES: usize = 12;

/// Function summaries by (function key, parameter shift).
type SummaryCache = HashMap<(String, usize), Option<Arc<Summary>>>;

/// Parameters a returned expression flows from (name, via a field) and the
/// checks that travel with it.
pub(super) type RetFlows = (Vec<(String, bool)>, Vec<Chk>);

/// Functions of one script (the linted file, or a module found through
/// `require`) and what is needed to look further.
pub(crate) struct ModuleInfo {
    /// Function declarations by name: (line, body).
    pub(super) functions: Functions,
    /// Local names bound to `require(...)`: name -> lower-cased argument text.
    pub(super) requires: HashMap<String, String>,
    /// Instance-like path of the script (see [`crate::modules::script_path`]).
    pub(super) script: Vec<String>,
    /// Display path.
    pub(super) shown: String,
    /// Summaries by function (key, index), shared by every file that follows
    /// into this module.
    summaries: Mutex<SummaryCache>,
}

type SummaryKey = (usize, String, usize);

impl ModuleInfo {
    pub(super) fn new(
        functions: Functions,
        requires: HashMap<String, String>,
        script: Vec<String>,
        shown: String,
    ) -> ModuleInfo {
        ModuleInfo {
            functions,
            requires,
            script,
            shown,
            summaries: Mutex::new(HashMap::new()),
        }
    }

    /// Parse a module found through `require` (functions and requires only).
    pub(crate) fn parse(
        source: &str,
        _id: usize,
        shown: &str,
        script: &[String],
    ) -> Option<ModuleInfo> {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        if source.len() > 2 * MAX_EXPRESSION_OPERATORS
            && longest_operator_chain(source).is_some_and(|n| n > MAX_EXPRESSION_OPERATORS)
        {
            return None;
        }
        let result = full_moon::parse_fallible(source, LuaVersion::luau());
        if !result.errors().is_empty() {
            return None;
        }
        let ast = result.ast();
        let mut b = Bindings::default();
        ast.nodes().visit(&mut b);
        let mut c = FnCollect::default();
        ast.nodes().visit(&mut c);
        Some(ModuleInfo::new(
            c.finish(),
            requires_of(&b),
            script.to_vec(),
            shown.to_string(),
        ))
    }
}

/// Names bound to `require(path)` in a file.
pub(super) fn requires_of(b: &Bindings) -> HashMap<String, String> {
    b.map
        .iter()
        .filter_map(|(k, v)| match v {
            Binding::Require(p) if !k.contains(['.', '[', '(']) => Some((k.clone(), p.clone())),
            _ => None,
        })
        .collect()
}

/// Collects the function declarations of a module like [`Discovery`] does,
/// plus the functions of a returned table constructor (`return { f = ... }`)
/// and a returned function (`return function(...) end`, key `<fn>`).
#[derive(Default)]
pub(super) struct FnCollect {
    functions: Functions,
    /// `return { name = localFunction }`: key `<ret>.name` -> local name.
    aliases: Vec<(String, String)>,
    depth: usize,
}

impl FnCollect {
    fn add(&mut self, name: String, line: usize, body: &FunctionBody) {
        self.functions
            .entry(name)
            .or_default()
            .push((line, body.clone()));
    }

    pub(super) fn finish(mut self) -> Functions {
        for (key, local) in std::mem::take(&mut self.aliases) {
            if let Some(f) = self.functions.get(&local).cloned() {
                self.functions.entry(key).or_insert(f);
            }
        }
        self.functions
    }
}

impl Visitor for FnCollect {
    fn visit_function_body(&mut self, _: &FunctionBody) {
        self.depth += 1;
    }

    fn visit_function_body_end(&mut self, _: &FunctionBody) {
        self.depth -= 1;
    }

    fn visit_local_function(&mut self, lf: &LocalFunction) {
        if let Some(n) = ident(lf.name()) {
            self.add(n.to_string(), pos_of(lf).0, lf.body());
        }
    }

    fn visit_function_declaration(&mut self, fd: &FunctionDeclaration) {
        self.add(compact(fd.name()), pos_of(fd).0, fd.body());
    }

    fn visit_local_assignment(&mut self, la: &LocalAssignment) {
        for (name, e) in la.names().iter().zip(la.expressions().iter()) {
            if let (Some(n), Expression::Function(f)) = (ident(name), strip(e)) {
                self.add(n.to_string(), pos_of(name).0, f.body());
            }
        }
    }

    fn visit_assignment(&mut self, a: &Assignment) {
        for (var, e) in a.variables().iter().zip(a.expressions().iter()) {
            match strip(e) {
                Expression::Function(f) => self.add(compact(var), pos_of(var).0, f.body()),
                // `M.buy = buy`
                Expression::Var(Var::Name(t)) => {
                    if let Some(local) = ident(t) {
                        self.aliases.push((compact(var), local.to_string()));
                    }
                }
                _ => {}
            }
        }
    }

    fn visit_return(&mut self, r: &full_moon::ast::Return) {
        // Only a module's own `return` (not one inside a function).
        if self.depth != 0 {
            return;
        }
        let Some(e) = r.returns().iter().next() else {
            return;
        };
        match strip(e) {
            Expression::Function(f) => self.add("<fn>".to_string(), pos_of(e).0, f.body()),
            Expression::TableConstructor(tc) => {
                for f in tc.fields() {
                    if let Field::NameKey { key, value, .. } = f
                        && let Some(k) = ident(key)
                    {
                        match strip(value) {
                            Expression::Function(func) => {
                                self.add(format!("<ret>.{k}"), pos_of(value).0, func.body())
                            }
                            Expression::Var(Var::Name(t)) => {
                                if let Some(local) = ident(t) {
                                    self.aliases.push((format!("<ret>.{k}"), local.to_string()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// A function found by name.
#[derive(Clone)]
pub(super) struct Found {
    pub(super) owner: Arc<ModuleInfo>,
    pub(super) key: String,
    pub(super) idx: usize,
}

impl Found {
    pub(super) fn body(&self) -> &FunctionBody {
        &self.owner.functions[&self.key][self.idx].1
    }

    /// Declared with `:` (an implicit `self` parameter).
    fn colon(&self) -> bool {
        self.key.contains(':')
    }

    pub(super) fn id(&self) -> SummaryKey {
        (
            Arc::as_ptr(&self.owner) as usize,
            self.key.clone(),
            self.idx,
        )
    }
}

/// Where the arguments of a call line up with the parameters of the
/// function: a call written with `:` passes the receiver as `self`.
pub(super) fn arg_shift(callee: &str, found: &Found) -> isize {
    isize::from(callee.contains(':')) - isize::from(found.colon())
}

/// What a helper's summary says about one parameter.
#[derive(Clone)]
pub(super) enum EffectKind {
    Sink {
        sink: String,
        cond: SinkCond,
        level: Option<Level>,
    },
    /// A client Instance is changed (needs an ownership or distance check).
    Mutation(String),
    /// A client-chosen target is damaged (needs a distance or hit check).
    Hostile(String),
    /// An action on a client-chosen Player (needs an admin check).
    PlayerAction(String),
    /// A use that needs a type check (RL001).
    Use(&'static str),
}

#[derive(Clone)]
pub(super) struct Effect {
    /// Index in the declared parameter list.
    pub(super) param: usize,
    pub(super) kind: EffectKind,
    pub(super) via_field: bool,
    /// `a() -> b()`: the helpers the value passes through.
    pub(super) chain: String,
    /// Where the effect happens, in the script `scope` (the address of its
    /// [`ModuleInfo`]).
    pub(super) pos: Pos,
    pub(super) scope: usize,
}

/// The return value of a helper.
#[derive(Clone, Default)]
pub(super) struct RetFlow {
    /// Parameters (declared index, through a field) the value is made of.
    pub(super) from: Vec<(usize, bool)>,
    /// Checks the helper applies to the value before returning it.
    pub(super) checks: Vec<Chk>,
}

#[derive(Default)]
pub(super) struct Summary {
    pub(super) effects: Vec<Effect>,
    pub(super) ret: Option<RetFlow>,
}

/// Checks a helper's return value can carry over to the caller's local.
const CARRIED: [Chk; 9] = [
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

/// The view of one script during an analysis: its functions, the project
/// index and the helpers in progress.
pub(super) struct Env<'a> {
    pub(super) cfg: &'a Config,
    pub(super) scope: Arc<ModuleInfo>,
    pub(super) mods: Option<&'a ModuleIndex>,
    stack: Rc<RefCell<Vec<SummaryKey>>>,
    /// A summary was cut short by [`MAX_FOLLOW_DEPTH`] (not cached).
    cut: Rc<Cell<bool>>,
    /// Calls already resolved in this script.
    resolved: RefCell<HashMap<String, Option<Found>>>,
    /// Modules bound by `require` in this script.
    modules: RefCell<HashMap<String, Option<Arc<ModuleInfo>>>>,
}

/// Names no project method is looked up for (Instance, service and signal
/// members).
pub(super) fn builtin_method(m: &str) -> bool {
    pure_method(m)
        || INSTANCE_MEMBERS.contains(&m)
        || MUTATING_METHODS.contains(&m)
        || COSTLY_CALLS.contains(&m)
        || matches!(
            m,
            "Connect"
                | "Once"
                | "Disconnect"
                | "Wait"
                | "Fire"
                | "FireClient"
                | "FireAllClients"
                | "FireServer"
                | "Invoke"
                | "InvokeClient"
                | "InvokeServer"
                | "GetService"
                | "new"
                | "Destroy"
                | "Kick"
                | "LoadCharacter"
                | "Add"
                | "Remove"
                | "Insert"
                | "Get"
                | "Set"
        )
        || m.starts_with("Get")
        || m.starts_with("Is")
        || m.starts_with("Fire")
}

impl<'a> Env<'a> {
    pub(super) fn new(
        cfg: &'a Config,
        scope: Arc<ModuleInfo>,
        mods: Option<&'a ModuleIndex>,
    ) -> Env<'a> {
        Env {
            cfg,
            scope,
            mods,
            stack: Rc::new(RefCell::new(Vec::new())),
            cut: Rc::new(Cell::new(false)),
            resolved: RefCell::new(HashMap::new()),
            modules: RefCell::new(HashMap::new()),
        }
    }

    pub(super) fn child(&self, scope: Arc<ModuleInfo>) -> Env<'a> {
        Env {
            cfg: self.cfg,
            scope,
            mods: self.mods,
            stack: self.stack.clone(),
            cut: self.cut.clone(),
            resolved: RefCell::new(HashMap::new()),
            modules: RefCell::new(HashMap::new()),
        }
    }

    /// A function of the current script: `give` -> `local function give`,
    /// `Shop:Add` -> `function Shop:Add`, and `self:Add(...)` /
    /// `self.Server:Add(...)` (a Knit client method delegating to its
    /// service) -> the only `function X:Add` of the script outside `X.Client`.
    fn resolve_local(&self, callee: &str) -> Option<Found> {
        let functions = &self.scope.functions;
        let found = |key: &str| Found {
            owner: self.scope.clone(),
            key: key.to_string(),
            idx: 0,
        };
        if functions.contains_key(callee) {
            return Some(found(callee));
        }
        let (recv, m) = callee.rsplit_once(':')?;
        if recv != "self" && recv != "self.Server" {
            return None;
        }
        let suffix = format!(":{m}");
        let mut keys = functions
            .keys()
            .filter(|k| k.ends_with(&suffix) && !k.contains(".Client"));
        let only = keys.next()?;
        keys.next().is_none().then(|| found(only))
    }

    /// The function `name` of a module: `function M.name`, `function M:name`,
    /// `local function name` exported with `M.name = name`, or a field of a
    /// returned table. The module's own returned table is preferred when
    /// several tables define the name; an ambiguous name resolves to nothing.
    fn find_in_module(info: &Arc<ModuleInfo>, name: &str) -> Option<Found> {
        let mut keys: Vec<&String> = info
            .functions
            .keys()
            .filter(|k| last_segment(k) == name && !k.contains(".Client"))
            .collect();
        if keys.len() > 1 {
            // Prefer `<ret>`, then methods/fields of one table over local functions.
            let pref: Vec<&String> = keys
                .iter()
                .copied()
                .filter(|k| k.starts_with("<ret>"))
                .collect();
            if pref.len() == 1 {
                keys = pref;
            }
        }
        if keys.len() != 1 {
            return None;
        }
        let key = keys[0];
        (info.functions[key].len() == 1).then(|| Found {
            owner: info.clone(),
            key: key.clone(),
            idx: 0,
        })
    }

    /// The module bound to `alias` through `require`.
    fn module_of(&self, alias: &str) -> Option<Arc<ModuleInfo>> {
        if let Some(hit) = self.modules.borrow().get(alias) {
            return hit.clone();
        }
        let found = (|| {
            let mods = self.mods?;
            let req = self.scope.requires.get(alias)?;
            let id = mods.resolve(&self.scope.script, req)?;
            mods.info(id)
        })();
        self.modules
            .borrow_mut()
            .insert(alias.to_string(), found.clone());
        found
    }

    /// The function a call refers to: this script's, or one of a module
    /// required by it (`Shop.give(...)`, `Shop:give(...)`), or the only
    /// method of that name in this script and its required modules when the
    /// receiver is an object (`Rounds[id]:MakeMove(...)`).
    pub(super) fn resolve(&self, callee: &str) -> Option<Found> {
        if let Some(hit) = self.resolved.borrow().get(callee) {
            return hit.clone();
        }
        let found = self.resolve_uncached(callee);
        self.resolved
            .borrow_mut()
            .insert(callee.to_string(), found.clone());
        found
    }

    fn resolve_uncached(&self, callee: &str) -> Option<Found> {
        if let Some(f) = self.resolve_local(callee) {
            return Some(f);
        }
        let (recv, name) = callee.rsplit_once([':', '.'])?;
        let sep_colon = callee[recv.len()..].starts_with(':');
        // `Alias.name` / `Alias:name` of a required module.
        if !recv.contains(['.', '[', '(', ':'])
            && let Some(info) = self.module_of(recv)
        {
            return Env::find_in_module(&info, name);
        }
        // A required module that returns a function: `local handle = require(...)`.
        if !callee.contains(['.', ':', '[', '('])
            && let Some(info) = self.module_of(callee)
            && info.functions.contains_key("<fn>")
        {
            return Some(Found {
                owner: info,
                key: "<fn>".to_string(),
                idx: 0,
            });
        }
        // A method of an object: found by its name when it is unique.
        if sep_colon
            && recv != "self"
            && !recv.starts_with("self.Server")
            && !builtin_method(name)
            && self.mods.is_some()
            && !(!recv.contains(['.', '[', '(']) && self.scope.requires.contains_key(recv))
        {
            return self.resolve_method(name);
        }
        None
    }

    fn resolve_method(&self, name: &str) -> Option<Found> {
        let suffix = format!(":{name}");
        let mut hits: Vec<Found> = Vec::new();
        scan_methods(&self.scope, &suffix, &mut hits);
        if hits.len() < 2 {
            let mut aliases: Vec<&String> = self.scope.requires.keys().collect();
            aliases.sort();
            for alias in aliases.into_iter().take(MAX_METHOD_SEARCH_MODULES) {
                if let Some(info) = self.module_of(alias) {
                    scan_methods(&info, &suffix, &mut hits);
                }
                if hits.len() > 1 {
                    break;
                }
            }
        }
        (hits.len() == 1).then(|| hits.remove(0))
    }

    /// The summary of a function (`None` when it is being summarised
    /// already or too deep).
    pub(super) fn summary(&self, f: &Found) -> Option<Arc<Summary>> {
        let cache_key = (f.key.clone(), f.idx);
        if let Ok(cache) = f.owner.summaries.lock()
            && let Some(hit) = cache.get(&cache_key)
        {
            return hit.clone();
        }
        let id = f.id();
        {
            let mut st = self.stack.borrow_mut();
            if st.contains(&id) {
                return None;
            }
            if st.len() >= MAX_FOLLOW_DEPTH {
                self.cut.set(true);
                return None;
            }
            st.push(id);
        }
        let was_cut = self.cut.replace(false);
        let built = self.build(f).map(Arc::new);
        let cut_here = self.cut.replace(was_cut);
        self.cut.set(was_cut || cut_here);
        self.stack.borrow_mut().pop();
        if !cut_here && let Ok(mut cache) = f.owner.summaries.lock() {
            cache.insert(cache_key, built.clone());
        }
        built
    }

    fn build(&self, f: &Found) -> Option<Summary> {
        let body = f.body();
        let declared: Vec<Option<String>> = body
            .parameters()
            .iter()
            .map(|p| match p {
                Parameter::Name(t) => ident(t).map(str::to_string),
                _ => None,
            })
            .collect();
        let params: Vec<String> = declared
            .iter()
            .flatten()
            .filter(|n| !n.starts_with('_'))
            .cloned()
            .collect();
        if params.is_empty() {
            return Some(Summary::default());
        }
        let index_of = |n: &str| declared.iter().position(|d| d.as_deref() == Some(n));
        let env = self.child(f.owner.clone());
        let mut h = HandlerAnalysis::new(self.cfg, None, params);
        h.functions = Some(&f.owner.functions);
        h.env = Some(&env);
        body.visit(&mut h);
        h.finish_lookups();
        h.admin_words(body.block());

        let scope = Arc::as_ptr(&f.owner) as usize;
        let mut effects = Vec::new();
        for hit in &h.sinks {
            for (p, names) in h.roots(&hit.name) {
                let Some(param) = index_of(&p) else { continue };
                let via_field =
                    hit.via_field || names.iter().any(|n| h.alias_via_field.contains(n));
                let facts: Vec<(&Facts, Pos)> =
                    path_facts(&h, &names).map(|f| (f, hit.pos)).collect();
                if !effect_fires(
                    &EffectKind::Sink {
                        sink: String::new(),
                        cond: hit.cond,
                        level: None,
                    },
                    via_field,
                    &facts,
                    &h.admin,
                    hit.pos,
                ) {
                    continue;
                }
                effects.push(Effect {
                    param,
                    kind: EffectKind::Sink {
                        sink: hit.sink.clone(),
                        cond: hit.cond,
                        level: hit.level,
                    },
                    via_field,
                    chain: String::new(),
                    pos: hit.pos,
                    scope,
                });
            }
        }
        for p in &h.params {
            let Some(param) = index_of(p) else { continue };
            let f = &h.facts[p];
            if let Some((pos, what)) = f
                .hostiles
                .iter()
                .find(|(at, _)| !(f.at(Chk::Distance, *at) || f.at(Chk::Validated, *at)))
            {
                effects.push(Effect {
                    param,
                    kind: EffectKind::Hostile(what.clone()),
                    via_field: false,
                    chain: String::new(),
                    pos: *pos,
                    scope,
                });
            }
            if f.instance_evidence
                && let Some((pos, what)) = f
                    .mutations
                    .iter()
                    .find(|(at, _)| !(f.at(Chk::Owned, *at) || f.at(Chk::Distance, *at)))
            {
                effects.push(Effect {
                    param,
                    kind: EffectKind::Mutation(what.clone()),
                    via_field: false,
                    chain: String::new(),
                    pos: *pos,
                    scope,
                });
            }
            if let Some((pos, what)) = &f.player_action
                && !h.admin.covers(*pos)
            {
                effects.push(Effect {
                    param,
                    kind: EffectKind::PlayerAction(what.clone()),
                    via_field: false,
                    chain: String::new(),
                    pos: *pos,
                    scope,
                });
            }
            if let Some((pos, kind)) = f
                .direct_uses
                .iter()
                .find(|(at, kind)| {
                    HIGH_IMPACT_USES.contains(kind)
                        && !(f.at(Chk::Typed, *at) || f.at(Chk::Owned, *at))
                })
                .copied()
            {
                effects.push(Effect {
                    param,
                    kind: EffectKind::Use(kind),
                    via_field: false,
                    chain: String::new(),
                    pos,
                    scope,
                });
            }
        }
        // Helpers of this helper: their effects fire here unless this
        // helper's own checks stop them, and then count for its parameters.
        let name = last_segment(&f.key).to_string();
        for ap in env.compose(&h) {
            if let Some(param) = index_of(&ap.root) {
                effects.push(Effect {
                    param,
                    via_field: ap.via_field,
                    chain: format!("{name}() -> {}", ap.effect.chain),
                    kind: ap.effect.kind,
                    pos: ap.effect.pos,
                    scope: ap.effect.scope,
                });
            }
        }
        // The returned value.
        let mut ret: Option<RetFlow> = None;
        for (pos, flows) in &h.returns {
            let mut from: Vec<(usize, bool)> = Vec::new();
            let mut checks: Vec<Chk> = CARRIED.to_vec();
            let mut any = false;
            for (n, field) in flows {
                for (p, names) in h.roots(n) {
                    let Some(i) = index_of(&p) else { continue };
                    any = true;
                    from.push((
                        i,
                        *field || names.iter().any(|x| h.alias_via_field.contains(x)),
                    ));
                    checks.retain(|c| path_facts(&h, &names).any(|f| f.at(*c, *pos)));
                }
            }
            if !any {
                continue;
            }
            match &mut ret {
                None => ret = Some(RetFlow { from, checks }),
                Some(r) => {
                    r.from.extend(from);
                    r.checks.retain(|c| checks.contains(c));
                }
            }
        }
        if let Some(r) = &mut ret {
            r.from.sort();
            r.from.dedup();
        }
        Some(Summary { effects, ret })
    }

    /// Effects of the functions `h` calls that its own checks do not stop:
    /// the client parameter of `h` they come from, the effect and whether the
    /// value went through a field.
    pub(super) fn compose(&self, h: &HandlerAnalysis) -> Vec<Applied> {
        let mut out = Vec::new();
        for call in &h.helper_calls {
            let Some(callee) = self.resolve(&call.callee) else {
                continue;
            };
            let Some(s) = self.summary(&callee) else {
                continue;
            };
            let shift = arg_shift(&call.callee, &callee);
            for e in &s.effects {
                let Some(ai) = e.param.checked_add_signed(-shift) else {
                    continue;
                };
                let Some(flows) = call.args.get(ai) else {
                    continue;
                };
                for (src, src_field) in flows {
                    for (p, names) in h.roots(src) {
                        let facts: Vec<(&Facts, Pos)> =
                            path_facts(h, &names).map(|f| (f, call.pos)).collect();
                        let via_field = e.via_field
                            || *src_field
                            || names.iter().any(|n| h.alias_via_field.contains(n));
                        if !effect_fires(&e.kind, via_field, &facts, &h.admin, call.pos) {
                            continue;
                        }
                        let mut e2 = e.clone();
                        e2.chain = if e.chain.is_empty() {
                            format!("{}()", last_segment(&call.callee))
                        } else {
                            e.chain.clone()
                        };
                        out.push(Applied {
                            root: p,
                            effect: e2,
                            via_field,
                            at: call.pos,
                        });
                    }
                }
            }
        }
        out
    }
}

/// An effect of a called helper that still fires at the call.
pub(super) struct Applied {
    /// The client parameter of the caller the value comes from.
    pub(super) root: String,
    pub(super) effect: Effect,
    pub(super) via_field: bool,
    /// Where the call stands.
    pub(super) at: Pos,
}

fn scan_methods(info: &Arc<ModuleInfo>, suffix: &str, hits: &mut Vec<Found>) {
    for (k, v) in &info.functions {
        if k.ends_with(suffix) && !k.contains(".Client") && v.len() == 1 {
            hits.push(Found {
                owner: info.clone(),
                key: k.clone(),
                idx: 0,
            });
        }
    }
}

impl Applied {
    /// Where to report: the line of the effect when the helper is in the
    /// handler's own script, else the call.
    pub(super) fn report_at(&self, env: &Env) -> Pos {
        if self.effect.scope == Arc::as_ptr(&env.scope) as usize {
            self.effect.pos
        } else {
            self.at
        }
    }
}

/// Uses of a client value in a helper that are reported without a type check.
const HIGH_IMPACT_USES: &[&str] = &[
    "used as a table key in a write",
    "used as a loop bound",
    "stored in server state",
];

/// Whether an effect still fires given the caller's facts at the call.
pub(super) fn effect_fires(
    kind: &EffectKind,
    via_field: bool,
    facts: &[(&Facts, Pos)],
    admin: &Cov,
    at: Pos,
) -> bool {
    match kind {
        EffectKind::Sink { cond, .. } => {
            if via_field && facts.iter().any(|(f, _)| f.instance_evidence) {
                return false;
            }
            sink_fires(*cond, facts.iter().copied())
        }
        EffectKind::Mutation(_) => !facts
            .iter()
            .any(|(f, p)| f.at(Chk::Owned, *p) || f.at(Chk::Distance, *p)),
        EffectKind::Hostile(_) => !facts
            .iter()
            .any(|(f, p)| f.at(Chk::Distance, *p) || f.at(Chk::Validated, *p)),
        EffectKind::PlayerAction(_) => !admin.covers(at),
        EffectKind::Use(_) => !facts
            .iter()
            .any(|(f, p)| f.at(Chk::Typed, *p) || f.at(Chk::Owned, *p)),
    }
}

impl HandlerAnalysis<'_> {
    /// The parameters (as flows) and carried checks of the value returned by
    /// the call `e`, when it is a call to a function that returns (part of)
    /// its argument.
    pub(super) fn ret_flows(&self, e: &Expression) -> Option<RetFlows> {
        let env = self.env?;
        let Expression::FunctionCall(fc) = strip(e) else {
            return None;
        };
        let chain = call_chain(fc);
        let [call] = chain.as_slice() else {
            return None;
        };
        if pure_call(&call.callee) || self.cfg.is_validator(&call.callee) {
            return None;
        }
        let found = env.resolve(&call.callee)?;
        let summary = env.summary(&found)?;
        let ret = summary.ret.as_ref()?;
        let shift = arg_shift(&call.callee, &found);
        let args = arg_exprs(call.args);
        let mut out = Vec::new();
        for (pi, via) in &ret.from {
            let Some(ai) = pi.checked_add_signed(-shift) else {
                continue;
            };
            if let Some(a) = args.get(ai) {
                for (n, f) in self.flows_of(a) {
                    out.push((n, f || *via));
                }
            }
        }
        out.sort();
        out.dedup();
        (!out.is_empty()).then(|| (out, ret.checks.clone()))
    }

    /// Admin or permission words outside conditions count from there on.
    pub(super) fn admin_words(&mut self, block: &Block) {
        let mut prev_is_access = false;
        let toks: Vec<&TokenReference> = block.tokens().collect();
        for t in toks {
            if let Some(n) = ident(t)
                && !prev_is_access
                && admin_word(n)
                && !within(pos_of(t), &self.cond_ranges)
            {
                self.admin.add((pos_of(t), ALL.1));
            }
            let text = t.token().to_string();
            prev_is_access = text == "." || text == ":";
        }
    }
}
