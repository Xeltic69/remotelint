//! Robustness: truncated and mutated sources must never panic; they either
//! lint or return a parse failure.

use remotelint::{Config, lint_source};

#[test]
fn truncated_vectors_never_panic() {
    let cfg = Config::default();
    let mut checked = 0;
    for entry in std::fs::read_dir("tests/vectors").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "luau") {
            continue;
        }
        let src = std::fs::read_to_string(&path).unwrap();
        let chars: Vec<char> = src.chars().collect();
        let step = (chars.len() / 40).max(1);
        for cut in (0..=chars.len()).step_by(step) {
            let part: String = chars[..cut].iter().collect();
            let _ = lint_source(&part, "t.luau", &cfg);
            checked += 1;
        }
    }
    assert!(checked > 100);
}

#[test]
fn odd_wrapper_shapes_never_panic() {
    let cfg = Config::default();
    for src in [
        "R.OnServerEvent:Connect(f())",
        "R.OnServerEvent:Connect(f()())",
        "R.OnServerEvent:Connect(f(g(h(function(p, ...) local a = ... end))))",
        "R.OnServerEvent:Connect(f(...))",
        "R.OnServerEvent:Connect(f{function(p) end})",
        "R.OnServerEvent:Connect(f\"x\")",
        "R.OnServerInvoke = f(f)",
        "R.OnServerEvent:Connect(function(p, ...) local a, b, c = ... , 1 end)",
        "local f = wrap(f); R.OnServerEvent:Connect(wrap(f))",
    ] {
        let _ = lint_source(src, "t.luau", &cfg);
    }
}

/// Rule ids and parameters reported for a source.
fn findings(src: &str) -> Vec<(String, String)> {
    let report = lint_source(src, "t.luau", &Config::default()).unwrap();
    report
        .findings
        .iter()
        .map(|f| (f.rule_id.to_string(), f.param.clone().unwrap_or_default()))
        .collect()
}

fn has(f: &[(String, String)], rule: &str, param: &str) -> bool {
    f.iter().any(|(r, p)| r == rule && p == param)
}

const BUY: &str =
    "local function onBuy(player, item, amount) player.leaderstats.Coins.Value -= amount end\n";

#[test]
fn wrapper_with_plain_name_argument_is_not_a_schema() {
    for call in [
        "guard(onBuy, cooldown)",
        "guard(onBuy, COOLDOWN)",
        "guard(onBuy, config.cooldown)",
        "guard(onBuy, 1)",
        "onBuy",
    ] {
        // Not a schema: the unvalidated amount still reaches the stat (RL001
        // on the same line is folded into RL004 since 0.7.0).
        let f = findings(&format!("{BUY}R.Buy.OnServerEvent:Connect({call})"));
        assert!(has(&f, "RL004", "amount"), "{call}: {f:?}");
    }
    let f = findings(
        "R.Buy.OnServerEvent:Connect(RateLimit.wrap(function(player, item, amount) player.leaderstats.Coins.Value -= amount end, cooldown))",
    );
    assert!(has(&f, "RL004", "amount"), "{f:?}");
}

#[test]
fn wrapper_with_schema_argument_validates() {
    for call in [
        "guard(onBuy, t.tuple(t.string, t.number))",
        "guard(onBuy, { item = t.string })",
        "guard(onBuy, buySchema)",
        "guard(onBuy, Schemas.buy)",
    ] {
        let f = findings(&format!("{BUY}R.Buy.OnServerEvent:Connect({call})"));
        assert!(f.is_empty(), "{call}: {f:?}");
    }
}

#[test]
fn vararg_only_handler_treats_first_vararg_as_sender() {
    let f = findings(
        "R.A.OnServerEvent:Connect(function(...) local player, x = ... player.Character.Humanoid.Health = 0 end)",
    );
    assert!(!f.iter().any(|(_, p)| p == "player"), "{f:?}");
    let f = findings(
        "R.A.OnServerEvent:Connect(function(...) local player, x = ... return x.Price end)",
    );
    assert!(has(&f, "RL001", "x"), "{f:?}");
}

#[test]
fn nested_closure_varargs_are_not_handler_arguments() {
    let f = findings(
        "R.A.OnServerEvent:Connect(function(player) task.spawn(function(...) local q = ... q.Parent = nil end) end)",
    );
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn varargs_are_matched_to_names_by_position() {
    let f = findings(
        "R.A.OnServerEvent:Connect(function(player, ...) local a, b = ..., 5 b.Parent = nil return a.Price end)",
    );
    assert!(has(&f, "RL001", "a"), "{f:?}");
    assert!(!f.iter().any(|(_, p)| p == "b"), "{f:?}");
    let f = findings(
        "R.A.OnServerEvent:Connect(function(player, ...) local five, c = 5, ... return c.Price end)",
    );
    assert!(has(&f, "RL001", "c"), "{f:?}");
    assert!(!f.iter().any(|(_, p)| p == "five"), "{f:?}");
}

/// Long operator chains parse into deep expression trees. Up to the limit
/// they are analysed even when the caller runs on a small (2 MiB) stack;
/// beyond it the file is a failure with a clear message, never a crash.
#[test]
fn long_operator_chains_are_analysed_or_rejected_without_overflow() {
    use remotelint::analyze::MAX_EXPRESSION_OPERATORS as MAX;
    let handler = |expr: String| {
        format!(
            "R.A.OnServerEvent:Connect(function(player, target, a) local y = {expr} target.Humanoid:TakeDamage(a) end)"
        )
    };
    let ok = [
        handler(format!("a{}", " + a".repeat(MAX))),
        handler(format!("a{}", " and a == a or a".repeat(MAX / 50))),
    ];
    let too_deep = [
        handler(format!("a{}", " + a".repeat(MAX + 1))),
        handler(format!("a{}", " - 1 + f(a)".repeat(MAX))),
        format!("print(a{})", " + a".repeat(MAX * 3)),
    ];
    let handle = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            for src in ok {
                let r = lint_source(&src, "t.luau", &Config::default()).expect("analysed");
                assert_eq!(r.handlers, 1);
                assert!(r.findings.iter().any(|f| f.rule_id == "RL004"));
            }
            for src in too_deep {
                let e = lint_source(&src, "t.luau", &Config::default()).unwrap_err();
                assert!(e.message.contains("nested too deeply"), "{}", e.message);
            }
        })
        .unwrap();
    handle.join().unwrap();
}

/// Unary, right-associative and bracket chains hit the parser's recursion
/// limit; that is a parse failure, not a crash.
#[test]
fn deep_unary_concat_and_bracket_chains_fail_cleanly() {
    for src in [
        format!("local y = {}a", "not ".repeat(20_000)),
        format!("local y = {}a", "- ".repeat(20_000)),
        format!("local y = a{}", " .. a".repeat(20_000)),
        format!("local y = {}1{}", "(".repeat(20_000), ")".repeat(20_000)),
        format!("local y = {}{}", "{".repeat(20_000), "}".repeat(20_000)),
        format!("local y = {}1", "if a then 1 else ".repeat(20_000)),
        format!("{}end", "do ".repeat(20_000)),
        format!("local f = {}nil", "function() return ".repeat(20_000)),
    ] {
        let _ = lint_source(&src, "t.luau", &Config::default());
    }
}

/// Inputs that crashed the parser (full_moon 3.1 hits `unreachable!` when a
/// type assertion is followed by a tokenizer error) are a failure for that
/// file, not a crash.
#[test]
fn parser_panics_become_failures() {
    for src in ["r=r::e\\", "local x = y :: T\\", "f(a :: b\\)"] {
        let e = lint_source(src, "t.luau", &Config::default()).unwrap_err();
        assert!(
            e.message.contains("parse") || e.message.contains("internal error"),
            "{src}: {}",
            e.message
        );
    }
}

#[test]
fn byte_order_mark_is_ignored() {
    let src = "\u{feff}R.A.OnServerEvent:Connect(function(p, a) return a.Price end)";
    let r = lint_source(src, "t.luau", &Config::default()).expect("parsed");
    let f = &r.findings[0];
    assert_eq!((f.rule_id.as_str(), f.line, f.column), ("RL001", 1, 49));
}
