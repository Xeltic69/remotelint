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
        let f = findings(&format!("{BUY}R.Buy.OnServerEvent:Connect({call})"));
        assert!(has(&f, "RL001", "amount"), "{call}: {f:?}");
        assert!(has(&f, "RL004", "amount"), "{call}: {f:?}");
    }
    let f = findings(
        "R.Buy.OnServerEvent:Connect(RateLimit.wrap(function(player, item, amount) player.leaderstats.Coins.Value -= amount end, cooldown))",
    );
    assert!(
        has(&f, "RL001", "amount") && has(&f, "RL004", "amount"),
        "{f:?}"
    );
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
