//! Seeded fuzz tests: generated handler sources (valid and mutated) must never
//! panic in `lint_source`. No external fuzzing dependency; the generator is a
//! small grammar over the handler shapes, checks and sinks the analyser knows.
//!
//! The default run is short. For a long run set `REMOTELINT_FUZZ_ITERS`
//! (and optionally `REMOTELINT_FUZZ_SEED`):
//!
//! ```text
//! REMOTELINT_FUZZ_ITERS=200000 cargo test --release --test fuzz
//! ```

use remotelint::{Config, lint_source};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// xorshift64*: deterministic, dependency-free.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len())]
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

const NAMES: &[&str] = &[
    "a", "b", "c", "amount", "item", "target", "player", "self", "n", "x", "...",
];

const EXPRS: &[&str] = &[
    "$",
    "$.Value",
    "$.Parent",
    "$:FindFirstChild(\"Humanoid\")",
    "$[1]",
    "$[$]",
    "#$",
    "$ + 1",
    "-$",
    "$ * $",
    "$ .. \"x\"",
    "tonumber($)",
    "tonumber($, 16)",
    "tonumber($) or 0",
    "math.clamp($, 0, 10)",
    "math.floor($)",
    "select(2, ...)",
    "select(\"#\", ...)",
    "...",
    "($)",
    "$ == $",
    "$ ~= $",
    "not $",
    "typeof($) == \"number\"",
    "type($) == \"string\"",
    "t.number($)",
    "t.string($)",
    "t.tuple(t.string, t.number)",
    "{ $, $ }",
    "{ x = $ }",
    "function(...) return $ end",
    "if $ then $ else $",
    "$ :: number",
    "`{$}`",
    "Players:GetPlayerFromCharacter($)",
    "workspace.Client.$",
    "game",
    "nil",
    "0/0",
    "1e999",
    "\"nan\"",
];

const STMTS: &[&str] = &[
    "local $N = @",
    "local $N, $N = @, @",
    "local $N = ...",
    "local $N, $N = ...",
    "local $N = tonumber(@)",
    "local $N = tonumber(@) or 1",
    "local $N, $N = select(2, ...)",
    "$N = @",
    "$N += @",
    "$N ..= @",
    "&.Value = @",
    "&.Parent = @",
    "&.Parent = nil",
    "&:Destroy()",
    "&.Humanoid:TakeDamage(@)",
    "&.Humanoid.Health = @",
    "player.leaderstats.Coins.Value -= @",
    "Store:SetAsync(@, @)",
    "Store:UpdateAsync(@, function(old) return @ end)",
    "Instance.new(@, @)",
    "R.Other:FireAllClients(@)",
    "R.Other:InvokeClient(@, @)",
    "loadstring(@)()",
    "require(@)",
    "assert(@)",
    "assert(typeof(@) == \"number\", \"bad\")",
    "assert(@ == @ and @ < math.huge)",
    "if typeof(@) ~= \"number\" then return end",
    "if @ ~= @ then return end",
    "if not t.number(@) then return end",
    "if @ > 5 or @ < 0 then return end",
    "if #@ > 5 then return end",
    "if not isValid(@) then return end",
    "if @ then % elseif @ then % else % end",
    "while @ do % end",
    "repeat % until @",
    "for i = @, @ do % end",
    "for k, v in @ do % end",
    "for k, v in pairs(@) do % end",
    "do % end",
    "task.spawn(function(...) % end)",
    "local function inner($N, ...) % end",
    "return @",
    "return",
    "break",
    "continue",
    "if os.clock() - (last[player] or 0) < 1 then return end",
    "last[player] = os.clock()",
    "print(@)",
    "&(@)",
    "&:Method(@, @)",
    "-- remotelint: ignore RL001",
    "-- remotelint: ignore",
    "--[[ comment ]]",
];

const SHELLS: &[&str] = &[
    "Remotes.A.OnServerEvent:Connect(function(player, $P) % end)",
    "Remotes.A.OnServerEvent:Connect(function(...) % end)",
    "Remotes.A.OnServerEvent:Connect(function(player, $P, ...) % end)",
    "Remotes.A.OnServerEvent:Once(function(player, $P) % end)",
    "Remotes.A.OnServerInvoke = function(player, $P) % end",
    "local function onA(player, $P) % end\nRemotes.A.OnServerEvent:Connect(onA)",
    "local function onA(player, $P) % end\nRemotes.A.OnServerInvoke = onA",
    "local onA = function(player, $P) % end\nRemotes.A.OnServerEvent:Connect(guard(onA, $S))",
    "function M.onA(player, $P) % end\nRemotes.A.OnServerEvent:Connect(M.onA)",
    "Remotes.A.OnServerEvent:Connect(RateLimit.wrap(function(player, $P) % end, 1))",
    "Remotes.A.OnServerEvent:Connect(t.wrap(function(player, $P) % end, $S))",
    "local Knit = require(Knit)\nlocal S = Knit.CreateService { Name = \"S\", Client = {} }\nfunction S.Client:Buy(player, $P) % end",
    "local Knit = require(Knit)\nlocal S = Knit.CreateService { Name = \"S\", Client = { Sig = Knit.CreateSignal() } }\nfunction S:KnitStart() self.Client.Sig:Connect(function(player, $P) % end) end",
    "local Knit = require(Knit)\nlocal S = Knit.CreateService { Name = \"S\" }\nfunction S.Client.Buy(self, player, $P) % end",
    "Remotes.A.OnServerEvent:Connect(onMissing)",
    "Remotes.A.OnServerEvent:Connect(f(g(function(player, $P) % end)))",
];

const SCHEMAS: &[&str] = &[
    "t.tuple(t.string, t.number)",
    "{ item = t.string }",
    "schema",
    "Schemas.buy",
    "cooldown",
    "1",
    "nil",
];

/// Fill the placeholders of a template: `@` expression, `&` assignable or
/// callable prefix, `%` block, `$N` name,
/// `$P` parameter list, `$S` schema, `$` (inside expressions) name.
fn expand(rng: &mut Rng, template: &str, depth: usize) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '@' => out.push_str(&expr(rng, depth + 1)),
            '%' => out.push_str(&block(rng, depth + 1)),
            '&' => {
                let base = rng.pick(&["a", "b", "target", "player", "item"]);
                let field = rng.pick(&["", ".Value", ".Parent", "[1]", ".Character"]);
                out.push_str(base);
                out.push_str(field);
            }
            '$' => match chars.peek() {
                Some('N') => {
                    chars.next();
                    let n = rng.pick(NAMES);
                    out.push_str(if n == "..." { "v" } else { n });
                }
                Some('P') => {
                    chars.next();
                    let count = 1 + rng.below(3);
                    let params: Vec<&str> = (0..count)
                        .map(|_| rng.pick(&["a", "b", "c", "amount", "item", "target", "n"]))
                        .collect();
                    out.push_str(&params.join(", "));
                }
                Some('S') => {
                    chars.next();
                    out.push_str(rng.pick(SCHEMAS));
                }
                _ => out.push_str(rng.pick(NAMES)),
            },
            c => out.push(c),
        }
    }
    out
}

fn expr(rng: &mut Rng, depth: usize) -> String {
    if depth > 6 {
        return rng.pick(&["a", "b", "1", "\"s\""]).to_string();
    }
    let t = rng.pick(EXPRS);
    let mut s = String::new();
    for ch in t.chars() {
        if ch == '$' {
            if rng.chance(25) && !s.ends_with('.') {
                s.push_str(&expr(rng, depth + 1));
            } else {
                let n = rng.pick(NAMES);
                s.push_str(if n == "..." { "a" } else { n });
            }
        } else {
            s.push(ch);
        }
    }
    s
}

fn block(rng: &mut Rng, depth: usize) -> String {
    if depth > 6 {
        return String::new();
    }
    let count = rng.below(5);
    let mut lines = Vec::new();
    for _ in 0..count {
        let t = rng_stmt(rng);
        lines.push(expand(rng, t, depth));
        // `return`, `break` and `continue` must end a block.
        if ["return", "break", "continue"]
            .iter()
            .any(|k| t.starts_with(k))
        {
            break;
        }
    }
    format!(" {} ", lines.join("\n"))
}

fn rng_stmt(rng: &mut Rng) -> &'static str {
    STMTS[rng.below(STMTS.len())]
}

/// A whole generated source file: a few handlers and loose statements.
fn source(rng: &mut Rng) -> String {
    let mut parts = Vec::new();
    for _ in 0..1 + rng.below(3) {
        if rng.chance(20) {
            let t = rng_stmt(rng);
            if ["return", "break", "continue"]
                .iter()
                .any(|k| t.starts_with(k))
            {
                continue;
            }
            parts.push(expand(rng, t, 0));
        }
        let shell = rng.pick(SHELLS);
        parts.push(expand(rng, shell, 0));
    }
    parts.join("\n")
}

/// Byte-level mutation that keeps the text valid UTF-8 (whole chars only).
fn mutate(rng: &mut Rng, src: &str) -> String {
    let mut chars: Vec<char> = src.chars().collect();
    for _ in 0..1 + rng.below(4) {
        if chars.is_empty() {
            break;
        }
        let i = rng.below(chars.len());
        let end = (i + 1 + rng.below(8)).min(chars.len());
        match rng.below(5) {
            0 => {
                chars.drain(i..end);
            }
            1 => {
                let dup: Vec<char> = chars[i..end].to_vec();
                chars.splice(i..i, dup);
            }
            2 => {
                let tok = rng.pick(&[
                    "(", ")", "end", "function", "local", "...", ",", "=", "[", "]", "{", "}", ":",
                    ".", "\"", "--", "\n", "\u{feff}", "\u{0}", "é", "🙂", "\\",
                ]);
                chars.splice(i..i, tok.chars());
            }
            3 => {
                let j = rng.below(chars.len());
                chars.swap(i, j);
            }
            _ => chars.truncate(i),
        }
    }
    chars.into_iter().collect()
}

fn iterations() -> u64 {
    std::env::var("REMOTELINT_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000)
}

fn seed() -> u64 {
    std::env::var("REMOTELINT_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x5EED_2026_1210)
}

#[test]
fn generated_and_mutated_sources_never_panic() {
    let cfg = Config::default();
    let mut rng = Rng(seed() | 1);
    let mut parsed = 0u64;
    let mut handlers = 0usize;
    let n = iterations();
    // Silence the default hook while probing; failures are collected below.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut failures: Vec<(String, String)> = Vec::new();
    for i in 0..n {
        let base = source(&mut rng);
        let src = if i % 3 == 2 {
            mutate(&mut rng, &base)
        } else {
            base
        };
        match catch_unwind(AssertUnwindSafe(|| {
            lint_source(&src, "t.server.luau", &cfg)
        })) {
            Ok(Ok(r)) => {
                parsed += 1;
                handlers += r.handlers;
                for f in &r.findings {
                    assert!(f.line >= 1 && f.column >= 1, "position {f:?} in\n{src}");
                }
            }
            // `lint_source` turns panics into failures; any internal error
            // other than the known full_moon 3.1 type-assertion crash is a bug.
            Ok(Err(e))
                if e.message.contains("internal error")
                    && !(e.message.contains("entered unreachable code") && src.contains("::")) =>
            {
                failures.push((e.message, src));
                if failures.len() >= 5 {
                    break;
                }
            }
            Ok(Err(_)) => {}
            Err(e) => {
                let msg = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                failures.push((msg, src));
                if failures.len() >= 5 {
                    break;
                }
            }
        }
    }
    std::panic::set_hook(hook);
    if let Some((msg, src)) = failures.first() {
        panic!(
            "{} of {n} inputs panicked or hit an internal error; first: {msg}\n--- input ---\n{src}\n---",
            failures.len()
        );
    }
    // The generator must mostly produce parseable code, or it tests nothing.
    assert!(parsed * 2 > n, "only {parsed} of {n} inputs parsed");
    assert!(handlers as u64 > n / 2, "only {handlers} handlers analysed");
}
