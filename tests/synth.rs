//! Synthetic accuracy benchmark with mutation testing. No human labels: the
//! truth of every generated file is known by construction.
//!
//! `tests/synth/*.synth` hold handler TEMPLATES (see `tests/synth/README.md`
//! for the format). Every template is a SAFE handler whose guards (type check,
//! finite check, bound, ownership, rate limit, ...) are tagged. From it the
//! harness generates
//!
//! * the safe variant (must be silent) and a vulnerable variant (the report
//!   named by the removed guard must appear),
//! * mutants that must report: one guard removed, one guard moved behind the
//!   use it protects, one guard applied to half of the senders only, one guard
//!   replaced by a broken one (inverted, wrong variable, always false, log
//!   only, ...),
//! * mutants that must stay silent: one guard replaced by a different real
//!   shape of the same check (assert, alias, helper function, ternary,
//!   clamp, early return, ...).
//!
//! The CLI is run once over all generated files. The result is compared with
//! `tests/synth/baseline.txt`: a failure that is not listed there fails the
//! test (the counts got worse); a listed failure that is gone is only
//! announced (run with `SYNTH_UPDATE=1` to rewrite the baseline).
//! `SYNTH_REPORT=<file>` writes the markdown report (numbers per rule and
//! failures grouped by cause); the numbers are always printed with
//! `--nocapture`.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

// ---------------------------------------------------------------- templates

#[derive(Clone, Debug)]
struct Shape {
    label: String,
    text: String,
    prelude: String,
}

#[derive(Debug, Default)]
struct Guard {
    id: String,
    kind: String,
    rules: Vec<String>,
    params: BTreeMap<String, String>,
    bad: Option<String>,
    weak: Vec<Shape>,
    alt: Vec<Shape>,
}

#[derive(Debug)]
struct Line {
    text: String,
    guard: Option<String>,
    is_use: bool,
}

#[derive(Debug, Default)]
struct Template {
    name: String,
    style: String,
    sender: String,
    vuln: Vec<String>,
    guards: Vec<Guard>,
    lines: Vec<Line>,
}

fn unescape(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\t", "\t")
}

/// `text ||| prelude` -> (text, prelude)
fn split_prelude(s: &str) -> (String, String) {
    match s.split_once(" ||| ") {
        Some((a, b)) => (unescape(a.trim()), unescape(b.trim())),
        None => (unescape(s.trim()), String::new()),
    }
}

fn parse_templates(src: &str, file: &str) -> Vec<Template> {
    let mut out: Vec<Template> = Vec::new();
    for (n, raw) in src.lines().enumerate() {
        let at = format!("{file}:{}", n + 1);
        if let Some(head) = raw.strip_prefix("--@@") {
            let mut it = head.split_whitespace();
            let mut t = Template {
                name: it
                    .next()
                    .unwrap_or_else(|| panic!("{at}: template name"))
                    .to_string(),
                sender: "player".to_string(),
                ..Template::default()
            };
            for kv in it {
                let (k, v) = kv
                    .split_once('=')
                    .unwrap_or_else(|| panic!("{at}: bad `{kv}`"));
                match k {
                    "style" => t.style = v.to_string(),
                    "sender" => t.sender = v.to_string(),
                    "vuln" => t.vuln = v.split(',').map(str::to_string).collect(),
                    _ => panic!("{at}: unknown header key `{k}`"),
                }
            }
            out.push(t);
            continue;
        }
        let Some(t) = out.last_mut() else {
            continue; // text before the first template is a file comment
        };
        let trimmed = raw.trim_start();
        if let Some(dir) = trimmed.strip_prefix("--#") {
            let dir = dir.trim();
            let (head, tail) = match dir.split_once(" :: ") {
                Some((h, tl)) => (h, Some(tl)),
                None => (dir, None),
            };
            let mut it = head.split_whitespace();
            match it.next() {
                Some("guard") => {
                    let id = it
                        .next()
                        .unwrap_or_else(|| panic!("{at}: guard id"))
                        .to_string();
                    let rules = it.next().unwrap_or_else(|| panic!("{at}: guard rules"));
                    let mut g = Guard {
                        kind: id.split('.').next().unwrap().to_string(),
                        id,
                        rules: rules.split(',').map(str::to_string).collect(),
                        ..Guard::default()
                    };
                    for kv in it {
                        let (k, v) = kv
                            .split_once('=')
                            .unwrap_or_else(|| panic!("{at}: bad `{kv}`"));
                        if k == "kind" {
                            g.kind = v.to_string();
                        } else {
                            g.params.insert(k.to_string(), v.to_string());
                        }
                    }
                    assert!(
                        t.guards.iter().all(|x| x.id != g.id),
                        "{at}: duplicate guard {}",
                        g.id
                    );
                    t.guards.push(g);
                }
                Some(which @ ("weak" | "alt" | "bad")) => {
                    let id = it.next().unwrap_or_else(|| panic!("{at}: guard id"));
                    let label = it.next().unwrap_or("").to_string();
                    let tail = tail.unwrap_or_else(|| panic!("{at}: missing `::`"));
                    let g = t
                        .guards
                        .iter_mut()
                        .find(|g| g.id == id)
                        .unwrap_or_else(|| panic!("{at}: unknown guard {id}"));
                    if which == "bad" {
                        g.bad = Some(unescape(tail.trim()));
                    } else {
                        let (text, prelude) = split_prelude(tail);
                        let s = Shape {
                            label,
                            text,
                            prelude,
                        };
                        if which == "weak" {
                            g.weak.push(s)
                        } else {
                            g.alt.push(s)
                        }
                    }
                }
                other => panic!("{at}: unknown directive {other:?}"),
            }
            continue;
        }
        // A code line, optionally tagged `--#g:<id>` and/or `--#u`.
        let (code, tags) = match raw.rfind("--#") {
            Some(i) => (raw[..i].trim_end(), raw[i + 3..].trim()),
            None => (raw.trim_end(), ""),
        };
        let mut line = Line {
            text: code.to_string(),
            guard: None,
            is_use: false,
        };
        for tok in tags.split_whitespace() {
            if tok == "u" {
                line.is_use = true;
            } else if let Some(id) = tok.strip_prefix("g:") {
                assert!(
                    t.guards.iter().any(|g| g.id == id),
                    "{at}: unknown guard {id}"
                );
                line.guard = Some(id.to_string());
            } else {
                panic!("{at}: unknown tag `{tok}`");
            }
        }
        t.lines.push(line);
    }
    for t in &out {
        assert!(!t.guards.is_empty(), "template {} has no guard", t.name);
        for g in &t.guards {
            assert!(
                t.lines.iter().any(|l| l.guard.as_deref() == Some(&g.id)),
                "template {}: guard {} has no tagged line",
                t.name,
                g.id
            );
        }
        for v in &t.vuln {
            assert!(
                t.guards.iter().any(|g| &g.id == v),
                "template {}: vuln {v}",
                t.name
            );
        }
    }
    out
}

// ------------------------------------------------------------------ shapes

type Row = (&'static str, &'static str, &'static str, &'static str);

// (label, text, prelude, condition). Placeholders: {var} {ty} {tname} {lo}
// {hi} {owner} {alt} {altty} {tbl} {sender} {target}.
#[rustfmt::skip]
const TYPE_ALT: &[Row] = &[
    ("assert", "assert(typeof({var}) == \"{ty}\")", "", ""),
    ("not-paren", "if not (typeof({var}) == \"{ty}\") then return end", "", ""),
    ("type-fn", "if type({var}) ~= \"{ty}\" then return end", "", "luat"),
    ("alias-kind", "local kindOf = typeof({var})\nif kindOf ~= \"{ty}\" then return end", "", ""),
    ("alias-copy", "local copy = {var}\nif typeof(copy) ~= \"{ty}\" then return end", "", ""),
    ("helper-named", "if not isKind({var}) then return end", "local function isKind(v)\n\treturn typeof(v) == \"{ty}\"\nend", ""),
    ("helper-plain", "if not hasKind({var}) then return end", "local function hasKind(v)\n\treturn typeof(v) == \"{ty}\"\nend", ""),
    ("ternary", "local ok = if typeof({var}) == \"{ty}\" then true else false\nif not ok then return end", "", ""),
    ("else-return", "if typeof({var}) == \"{ty}\" then else return end", "", ""),
    ("error-exit", "if typeof({var}) ~= \"{ty}\" then error(\"bad argument\") end", "", ""),
    ("return-value", "if typeof({var}) ~= \"{ty}\" then return false end", "", ""),
    ("t-library", "if not t.{tname}({var}) then return end", "local t = require(game.ReplicatedStorage.Packages.t)", "tlib"),
    ("nil-or", "if {var} == nil or typeof({var}) ~= \"{ty}\" then return end", "", ""),
];
#[rustfmt::skip]
const TYPE_WEAK: &[Row] = &[
    ("inverted", "if typeof({var}) == \"{ty}\" then return end", "", ""),
    ("not-precedence", "if not typeof({var}) == \"{ty}\" then return end", "", ""),
    ("nil-only", "if {var} == nil then return end", "", ""),
    ("truthy-only", "if not {var} then return end", "", ""),
    ("log-only", "print(\"argument\", typeof({var}))", "", ""),
    ("tostring-only", "if tostring({var}) == \"\" then return end", "", ""),
    ("wrong-var", "if typeof({alt}) ~= \"{altty}\" then return end", "", ""),
    ("fake-validator", "if not isValidValue({var}) then return end", "local function isValidValue(v)\n\treturn true\nend", ""),
];
#[rustfmt::skip]
const FINITE_ALT: &[Row] = &[
    ("assert", "assert(math.isfinite({var}))", "", ""),
    ("nan-inf", "if {var} ~= {var} or {var} == math.huge or {var} == -math.huge then return end", "", ""),
    ("abs-huge", "if {var} ~= {var} or math.abs({var}) == math.huge then return end", "", ""),
    ("alias-result", "local fin = math.isfinite({var})\nif not fin then return end", "", ""),
    ("alias-copy", "local copy = {var}\nif not math.isfinite(copy) then return end", "", ""),
    ("helper-named", "if not isFiniteNumber({var}) then return end", "local function isFiniteNumber(v)\n\treturn v == v and v ~= math.huge and v ~= -math.huge\nend", ""),
    ("helper-plain", "if not wellFormed({var}) then return end", "local function wellFormed(v)\n\treturn v == v and v ~= math.huge and v ~= -math.huge\nend", ""),
    ("self-sub", "if {var} - {var} ~= 0 then return end", "", ""),
    ("range-huge", "if not ({var} > -math.huge and {var} < math.huge) then return end", "", ""),
    ("ternary", "local fine = if math.isfinite({var}) then true else false\nif not fine then return end", "", ""),
    ("else-return", "if math.isfinite({var}) then else return end", "", ""),
    ("error-exit", "if not math.isfinite({var}) then error(\"bad number\") end", "", ""),
];
#[rustfmt::skip]
const FINITE_WEAK: &[Row] = &[
    ("inverted", "if math.isfinite({var}) then return end", "", ""),
    ("and-always-false", "if {var} ~= {var} and {var} == math.huge then return end", "", ""),
    ("nan-eq", "if {var} == 0/0 then return end", "", ""),
    ("wrong-var", "if not math.isfinite({alt}) then return end", "", ""),
    ("log-only", "print(\"finite\", math.isfinite({var}))", "", ""),
];
#[rustfmt::skip]
const BOUND_ALT: &[Row] = &[
    ("not-in-range", "if not ({var} >= {lo} and {var} <= {hi}) then return end", "", ""),
    ("clamp", "{var} = math.clamp({var}, {lo}, {hi})", "", ""),
    ("min-max", "{var} = math.min(math.max({var}, {lo}), {hi})", "", ""),
    ("assert", "assert({var} >= {lo} and {var} <= {hi})", "", ""),
    ("helper-named", "if not isInRange({var}, {lo}, {hi}) then return end", "local function isInRange(v, a, b)\n\treturn v >= a and v <= b\nend", ""),
    ("helper-plain", "if not within({var}, {lo}, {hi}) then return end", "local function within(v, a, b)\n\treturn v >= a and v <= b\nend", ""),
    ("ternary-clamp", "{var} = if {var} > {hi} then {hi} elseif {var} < {lo} then {lo} else {var}", "", ""),
    ("split-checks", "if {var} < {lo} then return end\nif {var} > {hi} then return end", "", ""),
    ("swapped-operands", "if {lo} > {var} or {hi} < {var} then return end", "", ""),
    ("alias-limit", "local limit = {hi}\nif {var} < {lo} or {var} > limit then return end", "", ""),
    ("alias-copy", "local copy = {var}\nif copy < {lo} or copy > {hi} then return end", "", ""),
    ("else-return", "if {var} >= {lo} and {var} <= {hi} then else return end", "", ""),
    ("error-exit", "if {var} < {lo} or {var} > {hi} then error(\"range\") end", "", ""),
];
#[rustfmt::skip]
const BOUND_WEAK: &[Row] = &[
    ("and-always-false", "if {var} < {lo} and {var} > {hi} then return end", "", ""),
    ("high-only", "if {var} > {hi} then return end", "", ""),
    ("low-only", "if {var} < {lo} then return end", "", ""),
    ("inverted", "if {var} >= {lo} and {var} <= {hi} then return end", "", ""),
    ("wrong-var", "if {alt} < {lo} or {alt} > {hi} then return end", "", ""),
    ("log-only", "print(\"range\", {var} >= {lo} and {var} <= {hi})", "", ""),
];
#[rustfmt::skip]
const LOW_ALT: &[Row] = &[
    ("le-zero", "if {var} <= 0 then return end", "", ""),
    ("not-gt-zero", "if not ({var} > 0) then return end", "", ""),
    ("max", "{var} = math.max({var}, {lo})", "", ""),
    ("clamp", "{var} = math.clamp({var}, {lo}, {hi})", "", ""),
    ("assert", "assert({var} >= {lo})", "", ""),
    ("both-sides", "if {var} < {lo} or {var} > {hi} then return end", "", ""),
    ("helper-named", "if not isPositive({var}) then return end", "local function isPositive(v)\n\treturn v > 0\nend", ""),
    ("helper-plain", "if not atLeast({var}, {lo}) then return end", "local function atLeast(v, m)\n\treturn v >= m\nend", ""),
    ("alias-copy", "local copy = {var}\nif copy < {lo} then return end", "", ""),
    ("else-return", "if {var} >= {lo} then else return end", "", ""),
    ("error-exit", "if {var} < {lo} then error(\"too small\") end", "", ""),
];
#[rustfmt::skip]
const LOW_WEAK: &[Row] = &[
    ("high-only", "if {var} > {hi} then return end", "", ""),
    ("inverted", "if {var} >= {lo} then return end", "", ""),
    ("negative-limit", "if {var} < -{hi} then return end", "", ""),
    ("log-only", "print(\"amount\", {var} >= {lo})", "", ""),
    ("wrong-var", "if {alt} < {lo} then return end", "", ""),
];
#[rustfmt::skip]
const OWN_ALT: &[Row] = &[
    ("assert", "assert({var}:IsDescendantOf({owner}))", "", ""),
    ("ancestor-of", "if not {owner}:IsAncestorOf({var}) then return end", "", ""),
    ("parent-eq", "if {var}.Parent ~= {owner} then return end", "", ""),
    ("nil-and", "if not {owner} or not {var}:IsDescendantOf({owner}) then return end", "", ""),
    ("alias-owner", "local holder = {owner}\nif not holder or not {var}:IsDescendantOf(holder) then return end", "", ""),
    ("alias-copy", "local copy = {var}\nif not copy:IsDescendantOf({owner}) then return end", "", ""),
    ("ancestor-class", "local model = {var}:FindFirstAncestorOfClass(\"Model\")\nif model ~= {owner} then return end", "", ""),
    ("backpack-or-char", "if not ({var}:IsDescendantOf({owner}) or {var}:IsDescendantOf({sender}.Backpack)) then return end", "", ""),
    ("helper-plain", "if not holds({sender}, {var}) then return end", "local function holds(p, inst)\n\treturn p.Character ~= nil and inst:IsDescendantOf(p.Character)\nend", "char"),
    ("get-player", "if Players:GetPlayerFromCharacter({var}.Parent) ~= {sender} then return end", "local Players = game:GetService(\"Players\")", "char"),
    ("error-exit", "if not {var}:IsDescendantOf({owner}) then error(\"not yours\") end", "", ""),
];
#[rustfmt::skip]
const OWN_WEAK: &[Row] = &[
    ("too-broad", "if not {var}:IsDescendantOf(workspace) then return end", "", ""),
    ("inverted", "if {var}:IsDescendantOf({owner}) then return end", "", ""),
    ("typeof-only", "if typeof({var}) ~= \"Instance\" then return end", "", ""),
    ("isa-only", "if not {var}:IsA(\"Instance\") then return end", "", ""),
    ("nil-only", "if not {var} then return end", "", ""),
    ("log-only", "print(\"owner\", {var}:IsDescendantOf({owner}))", "", ""),
];
#[rustfmt::skip]
const MEMBER_ALT: &[Row] = &[
    ("local-lookup", "local entry = {tbl}[{var}]\nif not entry then return end", "", ""),
    ("nil-eq", "if {tbl}[{var}] == nil then return end", "", ""),
    ("assert", "assert({tbl}[{var}] ~= nil)", "", ""),
    ("else-return", "if {tbl}[{var}] then else return end", "", ""),
    ("rawget", "if rawget({tbl}, {var}) == nil then return end", "", ""),
    ("helper-named", "if not isKnown({var}) then return end", "local function isKnown(k)\n\treturn {tbl}[k] ~= nil\nend", ""),
    ("multi-line", "if not {tbl}[{var}] then\n\treturn\nend", "", ""),
    ("error-exit", "if not {tbl}[{var}] then error(\"unknown key\") end", "", ""),
];
#[rustfmt::skip]
const MEMBER_WEAK: &[Row] = &[
    ("table-only", "if not {tbl} then return end", "", ""),
    ("inverted", "if {tbl}[{var}] then return end", "", ""),
    ("nil-var", "if {var} == nil then return end", "", ""),
    ("constant-key", "if not {tbl}[1] then return end", "", ""),
    ("log-only", "print(\"known\", {tbl}[{var}] ~= nil)", "", ""),
];
#[rustfmt::skip]
const ADMIN_ALT: &[Row] = &[
    ("id-map", "if not ADMINS[{sender}.UserId] then return end", "local ADMINS = { [1] = true }", ""),
    ("creator", "if {sender}.UserId ~= game.CreatorId then return end", "", ""),
    ("table-find", "if not table.find(ADMIN_IDS, {sender}.UserId) then return end", "local ADMIN_IDS = { 1, 2 }", ""),
    ("group-rank", "if {sender}:GetRankInGroup(1234) < 200 then return end", "", ""),
    ("assert", "assert(ADMINS[{sender}.UserId])", "local ADMINS = { [1] = true }", ""),
    ("helper-named", "if not isAdmin({sender}) then return end", "local function isAdmin(p)\n\treturn p.UserId == game.CreatorId\nend", ""),
    ("helper-plain", "if not canModerate({sender}) then return end", "local function canModerate(p)\n\treturn p.UserId == game.CreatorId\nend", ""),
    ("alias-uid", "local uid = {sender}.UserId\nif uid ~= game.CreatorId then return end", "", ""),
    ("error-exit", "if not ADMINS[{sender}.UserId] then error(\"denied\") end", "local ADMINS = { [1] = true }", ""),
];
#[rustfmt::skip]
const ADMIN_WEAK: &[Row] = &[
    ("inverted", "if ADMINS[{sender}.UserId] then return end", "local ADMINS = { [1] = true }", ""),
    ("wrong-user", "if not ADMINS[{var}.UserId] then return end", "local ADMINS = { [1] = true }", ""),
    ("nil-only", "if not {sender} then return end", "", ""),
    ("unrelated-check", "if #{sender}.Name == 0 then return end", "", ""),
    ("log-only", "print(\"requested by\", {sender}.Name)", "", ""),
    ("fake-validator", "if not isAdmin({sender}) then return end", "local function isAdmin(p)\n\treturn true\nend", ""),
];
#[rustfmt::skip]
const HIT_ALT: &[Row] = &[
    ("local-dist", "local dist = ({tpos} - {opos}).Magnitude\nif dist > {lim} then return end", "", ""),
    ("not-within", "if not (({tpos} - {opos}).Magnitude <= {lim}) then return end", "", ""),
    ("assert", "assert(({tpos} - {opos}).Magnitude <= {lim})", "", ""),
    ("distance-from-character", "if {sender}:DistanceFromCharacter({tpos}) > {lim} then return end", "", ""),
    ("swapped-operands", "if ({opos} - {tpos}).Magnitude > {lim} then return end", "", ""),
    ("helper-plain", "if not inReach({tpos}, {opos}) then return end", "local function inReach(a, b)\n\treturn (a - b).Magnitude <= {lim}\nend", ""),
    ("error-exit", "if ({tpos} - {opos}).Magnitude > {lim} then error(\"too far\") end", "", ""),
];
#[rustfmt::skip]
const HIT_WEAK: &[Row] = &[
    ("inverted", "if ({tpos} - {opos}).Magnitude < {lim} then return end", "", ""),
    ("wrong-origin", "if ({tpos} - workspace.Spawn.Position).Magnitude > {lim} then return end", "", ""),
    ("log-only", "print(({tpos} - {opos}).Magnitude)", "", ""),
    ("health-only", "if {target}.Health <= 0 then return end", "", ""),
    ("isa-only", "if not {target}:IsA(\"Humanoid\") then return end", "", ""),
];
#[rustfmt::skip]
const RATE_ALT: &[Row] = &[
    ("clock-table", "local now = os.clock()\nif lastCall[{sender}] and now - lastCall[{sender}] < 1 then return end\nlastCall[{sender}] = now", "local lastCall = {}", ""),
    ("tick-table", "local now = tick()\nif lastCall[{sender}] and now - lastCall[{sender}] < 1 then return end\nlastCall[{sender}] = now", "local lastCall = {}", ""),
    ("os-time", "local now = os.time()\nif lastCall[{sender}.UserId] == now then return end\nlastCall[{sender}.UserId] = now", "local lastCall = {}", ""),
    ("server-time", "local now = workspace:GetServerTimeNow()\nif lastCall[{sender}] and now - lastCall[{sender}] < 1 then return end\nlastCall[{sender}] = now", "local lastCall = {}", ""),
    ("record-table", "local now = os.clock()\nlocal entry = callState[{sender}]\nif entry and now - entry.at < 1 then return end\ncallState[{sender}] = { at = now }", "local callState = {}", ""),
    ("attribute-stamp", "local now = os.clock()\nif now - ({sender}:GetAttribute(\"LastFire\") or 0) < 1 then return end\n{sender}:SetAttribute(\"LastFire\", now)", "", ""),
    ("debounce-flag", "if debounceMap[{sender}] then return end\ndebounceMap[{sender}] = true\ntask.delay(1, function()\n\tdebounceMap[{sender}] = nil\nend)", "local debounceMap = {}", ""),
    ("attribute-flag", "if {sender}:GetAttribute(\"Busy\") then return end\n{sender}:SetAttribute(\"Busy\", true)\ntask.delay(1, function()\n\t{sender}:SetAttribute(\"Busy\", nil)\nend)", "", ""),
    ("helper-cooldown", "if onCooldown({sender}) then return end", "local stamps = {}\nlocal function onCooldown(p)\n\tlocal now = os.clock()\n\tif stamps[p] and now - stamps[p] < 1 then\n\t\treturn true\n\tend\n\tstamps[p] = now\n\treturn false\nend", ""),
    ("early-return-else", "local now = os.clock()\nif lastCall[{sender}] and now - lastCall[{sender}] < 1 then\n\treturn\nelse\n\tlastCall[{sender}] = now\nend", "local lastCall = {}", ""),
];
#[rustfmt::skip]
const RATE_WEAK: &[Row] = &[
    ("never-written", "local now = os.clock()\nif lastCall[{sender}] and now - lastCall[{sender}] < 1 then return end", "local lastCall = {}", ""),
    ("log-only", "print(\"fired at\", os.clock())", "", ""),
    ("time-no-state", "if os.clock() < 0 then return end", "", ""),
    ("flag-never-set", "if debounceMap[{sender}] then return end", "local debounceMap = {}", ""),
];

fn cond_ok(cond: &str, p: &BTreeMap<String, String>) -> bool {
    let ty = p.get("ty").map(String::as_str).unwrap_or("");
    match cond {
        "" => true,
        "luat" => ["number", "string", "boolean", "table"].contains(&ty),
        "tlib" => tname(ty).is_some(),
        "char" => p.get("owner").is_some_and(|o| o.ends_with(".Character")),
        _ => unreachable!(),
    }
}

fn tname(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "number" => "number",
        "string" => "string",
        "boolean" => "boolean",
        "table" => "table",
        "Instance" => "Instance",
        "Vector3" => "Vector3",
        "CFrame" => "CFrame",
        _ => return None,
    })
}

fn subst(s: &str, p: &BTreeMap<String, String>) -> String {
    let mut out = s.to_string();
    for (k, v) in p {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

fn rows(rows: &[Row], p: &BTreeMap<String, String>) -> Vec<Shape> {
    rows.iter()
        .filter(|r| cond_ok(r.3, p))
        .map(|r| Shape {
            label: r.0.to_string(),
            text: subst(r.1, p),
            prelude: subst(r.2, p),
        })
        .collect()
}

/// Guard parameters with defaults filled in.
fn params_of(t: &Template, g: &Guard) -> BTreeMap<String, String> {
    let mut p = g.params.clone();
    let d = |p: &mut BTreeMap<String, String>, k: &str, v: String| {
        p.entry(k.to_string()).or_insert(v);
    };
    d(&mut p, "sender", t.sender.clone());
    d(&mut p, "lo", "1".to_string());
    d(&mut p, "hi", "99".to_string());
    d(&mut p, "owner", format!("{}.Character", t.sender));
    d(&mut p, "alt", format!("#{}.Name", t.sender));
    d(&mut p, "altty", "number".to_string());
    if g.kind == "type" && !g.params.contains_key("alt") {
        p.insert("alt".to_string(), t.sender.clone());
        p.insert("altty".to_string(), "Instance".to_string());
    }
    d(&mut p, "ty", "number".to_string());
    let ty = p["ty"].clone();
    d(&mut p, "tname", tname(&ty).unwrap_or("any").to_string());
    d(&mut p, "tbl", "Items".to_string());
    d(&mut p, "var", "x".to_string());
    d(&mut p, "lim", "12".to_string());
    d(&mut p, "opos", "hrp.Position".to_string());
    d(&mut p, "target", "target".to_string());
    let tpos = format!("{}.Position", p["target"]);
    d(&mut p, "tpos", tpos);
    p
}

fn generic_shapes(t: &Template, g: &Guard) -> (Vec<Shape>, Vec<Shape>) {
    let p = params_of(t, g);
    let (weak, alt): (&[Row], &[Row]) = match g.kind.as_str() {
        "type" => (TYPE_WEAK, TYPE_ALT),
        "finite" => (FINITE_WEAK, FINITE_ALT),
        "bound" => (BOUND_WEAK, BOUND_ALT),
        "low" => (LOW_WEAK, LOW_ALT),
        "own" => (OWN_WEAK, OWN_ALT),
        "member" => (MEMBER_WEAK, MEMBER_ALT),
        "admin" => (ADMIN_WEAK, ADMIN_ALT),
        "rate" => (RATE_WEAK, RATE_ALT),
        "hit" => (HIT_WEAK, HIT_ALT),
        "custom" | "check" => (&[], &[]),
        k => panic!("template {}: unknown guard kind `{k}`", t.name),
    };
    (rows(weak, &p), rows(alt, &p))
}

// ---------------------------------------------------------------- rendering

enum Op {
    Remove,
    Text(Shape),
    Late,
    Branch,
}

fn indent_of(s: &str) -> String {
    s.chars().take_while(|c| *c == '\t' || *c == ' ').collect()
}

fn render(t: &Template, ops: &BTreeMap<String, Op>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut pre: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let last_of = |id: &str| t.lines.iter().rposition(|l| l.guard.as_deref() == Some(id));
    for (i, l) in t.lines.iter().enumerate() {
        match l.guard.as_deref() {
            Some(g) => match ops.get(g) {
                None => out.push(l.text.clone()),
                Some(Op::Remove | Op::Late) => {}
                Some(Op::Text(s)) => {
                    if seen.insert(g) {
                        let ind = indent_of(&l.text);
                        for seg in s.text.split('\n') {
                            out.push(format!("{ind}{seg}"));
                        }
                        for seg in s.prelude.split('\n').filter(|x| !x.is_empty()) {
                            pre.push(seg.to_string());
                        }
                    }
                }
                Some(Op::Branch) => {
                    if seen.insert(g) {
                        out.push(format!(
                            "{}if {}.UserId % 2 == 0 then",
                            indent_of(&l.text),
                            t.sender
                        ));
                    }
                    out.push(l.text.clone());
                    if last_of(g) == Some(i) {
                        out.push(format!("{}end", indent_of(&l.text)));
                    }
                }
            },
            None => {
                out.push(l.text.clone());
                if l.is_use {
                    for (g, op) in ops {
                        if matches!(op, Op::Late) {
                            for gl in t.lines.iter().filter(|x| x.guard.as_deref() == Some(g)) {
                                out.push(gl.text.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    let mut all = pre;
    all.extend(out);
    all.join("\n") + "\n"
}

// ----------------------------------------------------------------- variants

#[derive(Clone, Debug)]
enum Expect {
    Silent,
    /// Every inner list is a set of alternatives: one of the rules must be
    /// reported somewhere in the file.
    Report(Vec<Vec<String>>),
}

struct Variant {
    id: String,
    style: String,
    cause: String,
    guard_rule: String,
    expect: Expect,
    text: String,
}

fn single(g: &str, op: Op) -> BTreeMap<String, Op> {
    BTreeMap::from([(g.to_string(), op)])
}

fn bad_op(g: &Guard) -> Op {
    match &g.bad {
        None => Op::Remove,
        Some(text) => {
            let (text, prelude) = split_prelude(text);
            Op::Text(Shape {
                label: "bad".to_string(),
                text,
                prelude,
            })
        }
    }
}

fn variants(t: &Template) -> Vec<Variant> {
    let mut v = Vec::new();
    let name = &t.name;
    let first_rule = |g: &Guard| g.rules[0].clone();
    v.push(Variant {
        id: format!("{name}/safe"),
        style: t.style.clone(),
        cause: "safe".into(),
        guard_rule: "-".into(),
        expect: Expect::Silent,
        text: render(t, &BTreeMap::new()),
    });
    let vuln_ids: Vec<&String> = if t.vuln.is_empty() {
        vec![&t.guards[0].id]
    } else {
        t.vuln.iter().collect()
    };
    let mut ops = BTreeMap::new();
    let mut exp = Vec::new();
    for id in &vuln_ids {
        let g = t.guards.iter().find(|g| &g.id == *id).unwrap();
        ops.insert(g.id.clone(), bad_op(g));
        exp.push(g.rules.clone());
    }
    v.push(Variant {
        id: format!("{name}/vuln"),
        style: t.style.clone(),
        cause: "vulnerable".into(),
        guard_rule: t
            .guards
            .iter()
            .find(|g| &g.id == vuln_ids[0])
            .map(first_rule)
            .unwrap(),
        expect: Expect::Report(exp),
        text: render(t, &ops),
    });
    let use_idx = t.lines.iter().position(|l| l.is_use);
    for g in &t.guards {
        let report = Expect::Report(vec![g.rules.clone()]);
        let mut push = |id: String, cause: String, expect: Expect, ops: BTreeMap<String, Op>| {
            v.push(Variant {
                id: format!("{name}/{id}"),
                style: t.style.clone(),
                cause,
                guard_rule: first_rule(g),
                expect,
                text: render(t, &ops),
            });
        };
        let tag = if g.bad.is_some() { "bad" } else { "remove" };
        push(
            format!("{tag}:{}", g.id),
            format!("{tag}:{}", g.kind),
            report.clone(),
            single(&g.id, bad_op(g)),
        );
        if g.kind != "custom" && !g.params.contains_key("wrap") {
            let first = t
                .lines
                .iter()
                .position(|l| l.guard.as_deref() == Some(&g.id))
                .unwrap();
            // A guard can only be moved behind a use line that follows it and
            // is not a `return` statement (nothing may follow a return).
            if let Some(u) = use_idx
                && u > first
                && !t.lines[u].text.trim_start().starts_with("return")
            {
                push(
                    format!("late:{}", g.id),
                    format!("late:{}", g.kind),
                    report.clone(),
                    single(&g.id, Op::Late),
                );
            }
            push(
                format!("branch:{}", g.id),
                format!("one-branch:{}", g.kind),
                report.clone(),
                single(&g.id, Op::Branch),
            );
        }
        let (mut weak, mut alt) = generic_shapes(t, g);
        weak.extend(g.weak.iter().cloned());
        alt.extend(g.alt.iter().cloned());
        for s in weak {
            push(
                format!("weak:{}:{}", g.id, s.label),
                format!("weak:{}:{}", g.kind, s.label),
                report.clone(),
                single(&g.id, Op::Text(s)),
            );
        }
        for s in alt {
            push(
                format!("alt:{}:{}", g.id, s.label),
                format!("alt:{}:{}", g.kind, s.label),
                Expect::Silent,
                single(&g.id, Op::Text(s)),
            );
        }
    }
    v
}

// --------------------------------------------------------------- evaluation

/// Coarser grouping of a cause label for the report.
fn class_of(cause: &str) -> &'static str {
    let mut it = cause.split(':');
    let op = it.next().unwrap_or("");
    let _kind = it.next();
    let label = it.next().unwrap_or("");
    match (op, label) {
        ("remove" | "bad" | "vulnerable", _) => "guard removed",
        ("late", _) => "guard placed after the use it protects",
        ("one-branch", _) => "guard on only some paths",
        ("weak", "fake-validator") => "validator trusted by name only",
        ("weak", "high-only" | "low-only") => "bound on one side only",
        (
            "weak",
            "inverted" | "and-always-false" | "nan-eq" | "negative-limit" | "not-precedence",
        ) => "inverted or degenerate condition",
        (
            "weak",
            "wrong-var" | "wrong-user" | "wrong-origin" | "constant-key" | "table-only" | "nil-var",
        ) => "check of the wrong variable or reference",
        ("weak", _) => "check that does not guard (log only, nil/class check only, no state)",
        ("alt", l) if l.starts_with("alias") || l.starts_with("local-") => {
            "alias of the argument not followed"
        }
        ("alt", l) if l.starts_with("helper") => "helper function body not followed",
        ("alt", _) => "other equivalent guard shape not modelled",
        _ => "other",
    }
}

#[derive(Default, Clone, Copy)]
struct Tally {
    report: usize,
    reported: usize,
    silent: usize,
    fp: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Fail {
    Miss,
    Fp,
}

impl Fail {
    fn word(self) -> &'static str {
        match self {
            Fail::Miss => "known-miss",
            Fail::Fp => "known-fp",
        }
    }
}

fn synth_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/synth")
}

fn file_name(id: &str) -> String {
    format!("{}.server.luau", id.replace(['/', ':'], "__"))
}

#[derive(Default)]
struct Stats {
    // rule -> (must-report variants, reported)
    recall: BTreeMap<String, (usize, usize)>,
    // rule -> silent variants (by guard rule) and how many had a finding
    silent: BTreeMap<String, (usize, usize)>,
    // rule -> number of silent variants where this rule was reported
    fp_by_reported: BTreeMap<String, usize>,
}

fn load_baseline(path: &Path) -> BTreeSet<(Fail, String, String)> {
    let mut set = BTreeSet::new();
    let Ok(src) = std::fs::read_to_string(path) else {
        return set;
    };
    for (n, line) in src.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        assert!(parts.len() == 3, "baseline line {}: `{line}`", n + 1);
        let kind = match parts[0] {
            "known-miss" => Fail::Miss,
            "known-fp" => Fail::Fp,
            w => panic!("baseline line {}: unknown `{w}`", n + 1),
        };
        set.insert((kind, parts[1].to_string(), parts[2].to_string()));
    }
    set
}

fn pct(a: usize, b: usize) -> String {
    if b == 0 {
        "n/a".to_string()
    } else {
        format!("{:.1}%", 100.0 * a as f64 / b as f64)
    }
}

#[test]
fn synthetic_mutation_benchmark() {
    let dir = synth_dir();
    let mut templates = Vec::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "synth"))
        .collect();
    files.sort();
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        templates.extend(parse_templates(
            &src,
            &f.file_name().unwrap().to_string_lossy(),
        ));
    }
    let names: BTreeSet<&str> = templates.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names.len(), templates.len(), "duplicate template names");
    assert!(
        templates.len() >= 60,
        "the synthetic benchmark must keep at least 60 templates, found {}",
        templates.len()
    );

    let mut all: Vec<Variant> = templates.iter().flat_map(variants).collect();
    all.sort_by(|a, b| a.id.cmp(&b.id));
    let ids: BTreeSet<&str> = all.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids.len(), all.len(), "duplicate variant ids");

    let out_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("synth");
    let _ = std::fs::remove_dir_all(&out_dir);
    std::fs::create_dir_all(&out_dir).unwrap();
    for v in &all {
        std::fs::write(out_dir.join(file_name(&v.id)), &v.text).unwrap();
    }

    let out = Command::new(env!("CARGO_BIN_EXE_remotelint"))
        .args(["--format", "json", "--no-project", "--fail-on", "never"])
        .arg(&out_dir)
        .output()
        .expect("run remotelint");
    assert!(
        out.status.success(),
        "remotelint failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).expect("json report");
    let parse_failures = report["parse_failures"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        parse_failures.is_empty(),
        "generated files must parse (template bug): {:?}",
        &parse_failures[..parse_failures.len().min(5)]
    );
    let mut found: HashMap<String, Vec<(String, u64)>> = HashMap::new();
    for f in report["findings"].as_array().unwrap() {
        found
            .entry(f["path"].as_str().unwrap().replace('\\', "/"))
            .or_default()
            .push((
                f["rule_id"].as_str().unwrap().to_string(),
                f["line"].as_u64().unwrap(),
            ));
    }
    let scanned = report["stats"]["files_scanned"].as_u64().unwrap() as usize;
    assert_eq!(
        scanned,
        all.len(),
        "every generated file must be scanned as server code"
    );

    // failure -> cause
    let mut failures: BTreeMap<(Fail, String, String), String> = BTreeMap::new();
    let mut stats = Stats::default();
    let mut by_style: BTreeMap<String, Tally> = BTreeMap::new();
    // (rule, mutation group) -> (must report, reported)
    let mut by_op: BTreeMap<(String, &'static str), (usize, usize)> = BTreeMap::new();
    let mut counts = BTreeMap::<&str, usize>::new();
    for v in &all {
        let got: Vec<&(String, u64)> = found
            .get(&file_name(&v.id))
            .map(|x| x.iter().collect())
            .unwrap_or_default();
        let got_rules: BTreeSet<&str> = got.iter().map(|g| g.0.as_str()).collect();
        match &v.expect {
            Expect::Silent => {
                *counts.entry("silent").or_default() += 1;
                let ts = by_style.entry(v.style.clone()).or_default();
                ts.silent += 1;
                ts.fp += usize::from(!got_rules.is_empty());
                let e = stats.silent.entry(v.guard_rule.clone()).or_default();
                e.0 += 1;
                if !got_rules.is_empty() {
                    e.1 += 1;
                }
                for r in &got_rules {
                    *stats.fp_by_reported.entry((*r).to_string()).or_default() += 1;
                    failures.insert((Fail::Fp, v.id.clone(), (*r).to_string()), v.cause.clone());
                }
            }
            Expect::Report(groups) => {
                *counts.entry("report").or_default() += 1;
                let ts = by_style.entry(v.style.clone()).or_default();
                for alts in groups {
                    let hit = alts.iter().any(|r| got_rules.contains(r.as_str()));
                    ts.report += 1;
                    ts.reported += usize::from(hit);
                    let op = match v.cause.split(':').next().unwrap_or("") {
                        "remove" | "bad" | "vulnerable" => "guard removed",
                        "late" => "guard after use",
                        "one-branch" => "guard on some paths",
                        _ => "broken guard",
                    };
                    let e = by_op.entry((alts[0].clone(), op)).or_default();
                    e.0 += 1;
                    e.1 += usize::from(hit);
                    let e = stats.recall.entry(alts[0].clone()).or_default();
                    e.0 += 1;
                    if alts.iter().any(|r| got_rules.contains(r.as_str())) {
                        e.1 += 1;
                    } else {
                        failures
                            .insert((Fail::Miss, v.id.clone(), alts[0].clone()), v.cause.clone());
                    }
                }
            }
        }
    }

    // Report.
    let mut md = String::new();
    writeln!(md, "# Synthetic mutation benchmark\n").unwrap();
    writeln!(
        md,
        "{} templates, {} generated files ({} must report, {} must stay silent).\n",
        templates.len(),
        all.len(),
        counts["report"],
        counts["silent"]
    )
    .unwrap();
    writeln!(md, "## Recall on mutants that must report\n").unwrap();
    writeln!(
        md,
        "| rule | must report | reported | recall |\n|---|---:|---:|---:|"
    )
    .unwrap();
    let (mut ta, mut tb) = (0, 0);
    for (r, (n, k)) in &stats.recall {
        writeln!(md, "| {r} | {n} | {k} | {} |", pct(*k, *n)).unwrap();
        ta += n;
        tb += k;
    }
    writeln!(md, "| all | {ta} | {tb} | {} |\n", pct(tb, ta)).unwrap();
    let ops = [
        "guard removed",
        "guard after use",
        "guard on some paths",
        "broken guard",
    ];
    writeln!(md, "Recall by kind of mutation (reported / must report):\n").unwrap();
    writeln!(
        md,
        "| rule | {} |\n|---|{}",
        ops.join(" | "),
        "---:|".repeat(ops.len())
    )
    .unwrap();
    for r in stats.recall.keys() {
        let cells: Vec<String> = ops
            .iter()
            .map(|o| {
                let (n, k) = by_op.get(&(r.clone(), *o)).copied().unwrap_or((0, 0));
                format!("{k}/{n} ({})", pct(k, n))
            })
            .collect();
        writeln!(md, "| {r} | {} |", cells.join(" | ")).unwrap();
    }
    writeln!(md).unwrap();
    writeln!(md, "## False positives on variants that must stay silent\n").unwrap();
    writeln!(
        md,
        "Per guard rule: silent variants whose replaced/kept guard belongs to the rule, and how many drew any report. `-` is the untouched safe variants.\n"
    )
    .unwrap();
    writeln!(
        md,
        "| guard rule | silent variants | with a report | FP rate |\n|---|---:|---:|---:|"
    )
    .unwrap();
    let (mut sa, mut sb) = (0, 0);
    for (r, (n, k)) in &stats.silent {
        writeln!(md, "| {r} | {n} | {k} | {} |", pct(*k, *n)).unwrap();
        sa += n;
        sb += k;
    }
    writeln!(md, "| all | {sa} | {sb} | {} |\n", pct(sb, sa)).unwrap();
    writeln!(
        md,
        "Spurious reports by the rule that fired (a variant can count for several rules):\n"
    )
    .unwrap();
    writeln!(
        md,
        "| rule reported | silent variants hit | share of {sa} |\n|---|---:|---:|"
    )
    .unwrap();
    for (r, n) in &stats.fp_by_reported {
        writeln!(md, "| {r} | {n} | {} |", pct(*n, sa)).unwrap();
    }
    writeln!(md).unwrap();
    writeln!(md, "## By template style\n").unwrap();
    writeln!(md, "| style | must report | recall | must be silent | with a report |\n|---|---:|---:|---:|---:|").unwrap();
    for (st, t) in &by_style {
        writeln!(
            md,
            "| {st} | {} | {} | {} | {} |",
            t.report,
            pct(t.reported, t.report),
            t.silent,
            t.fp
        )
        .unwrap();
    }
    writeln!(md).unwrap();
    writeln!(md, "## Failures by class\n").unwrap();
    let mut by_class: BTreeMap<(Fail, &'static str), usize> = BTreeMap::new();
    for ((kind, _, _), cause) in &failures {
        *by_class.entry((*kind, class_of(cause))).or_default() += 1;
    }
    let mut classes: Vec<_> = by_class.into_iter().collect();
    classes.sort_by_key(|c| std::cmp::Reverse(c.1));
    writeln!(md, "| class | kind | failures |\n|---|---|---:|").unwrap();
    for ((kind, class), n) in &classes {
        let what = if *kind == Fail::Miss {
            "missed"
        } else {
            "false positive"
        };
        writeln!(md, "| {class} | {what} | {n} |").unwrap();
    }
    writeln!(md).unwrap();
    writeln!(md, "## Failures grouped by cause\n").unwrap();
    let mut by_cause: BTreeMap<(Fail, String), Vec<String>> = BTreeMap::new();
    for ((kind, id, rule), cause) in &failures {
        by_cause
            .entry((*kind, cause.clone()))
            .or_default()
            .push(format!("{id} ({rule})"));
    }
    let mut groups: Vec<_> = by_cause.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    for ((kind, cause), items) in &groups {
        let what = if *kind == Fail::Miss {
            "missed"
        } else {
            "false positive"
        };
        writeln!(
            md,
            "* **{cause}** ({what}): {} - {}",
            items.len(),
            items.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        )
        .unwrap();
    }
    println!("\n{md}");
    if let Ok(path) = std::env::var("SYNTH_REPORT") {
        std::fs::write(&path, &md).unwrap();
    }

    // Baseline comparison.
    let base_path = dir.join("baseline.txt");
    let known: BTreeSet<(Fail, String, String)> = load_baseline(&base_path);
    let current: BTreeSet<(Fail, String, String)> = failures.keys().cloned().collect();
    if std::env::var("SYNTH_UPDATE").is_ok() {
        let mut s = String::from(
            "# Accepted failures of the synthetic benchmark (tests/synth.rs).\n# `known-miss <variant> <rule>`: a mutant that must report but does not.\n# `known-fp <variant> <rule>`: a variant that must stay silent but is reported.\n# Fixing one is good: delete its line (`SYNTH_UPDATE=1 cargo test --test synth` rewrites this file).\n",
        );
        for (k, id, rule) in &current {
            writeln!(s, "{} {id} {rule}", k.word()).unwrap();
        }
        std::fs::write(&base_path, s).unwrap();
        return;
    }
    let new: Vec<String> = current
        .difference(&known)
        .map(|(k, id, r)| {
            format!(
                "{} {id} {r}  [{}]",
                k.word(),
                failures[&(*k, id.clone(), r.clone())]
            )
        })
        .collect();
    let fixed: Vec<String> = known
        .difference(&current)
        .map(|(k, id, r)| format!("{} {id} {r}", k.word()))
        .collect();
    if !fixed.is_empty() {
        println!(
            "{} baseline entries no longer fail (improvement); refresh with SYNTH_UPDATE=1:\n{}",
            fixed.len(),
            fixed
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    assert!(
        new.is_empty(),
        "{} new failures compared with tests/synth/baseline.txt (accuracy got worse, or a new template/shape needs triage):\n{}",
        new.len(),
        new.iter().take(60).cloned().collect::<Vec<_>>().join("\n")
    );
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn parses_and_renders() {
        let src = "--@@ demo style=plain\n--# guard type RL001 var=x ty=number\nlocal a = 1\n\tif typeof(x) ~= \"number\" then return end --#g:type\n\tuse(x) --#u\n";
        let t = &parse_templates(src, "t")[0];
        assert_eq!(
            render(t, &BTreeMap::new()),
            "local a = 1\n\tif typeof(x) ~= \"number\" then return end\n\tuse(x)\n"
        );
        assert_eq!(
            render(t, &single("type", Op::Remove)),
            "local a = 1\n\tuse(x)\n"
        );
        assert_eq!(
            render(t, &single("type", Op::Late)),
            "local a = 1\n\tuse(x)\n\tif typeof(x) ~= \"number\" then return end\n"
        );
        assert!(
            render(t, &single("type", Op::Branch))
                .contains("if player.UserId % 2 == 0 then\n\tif typeof(x)")
        );
        let v = variants(t);
        assert!(v.iter().any(|v| v.id == "demo/alt:type:assert"));
        assert!(v.iter().any(|v| v.id == "demo/weak:type:inverted"));
    }
}
