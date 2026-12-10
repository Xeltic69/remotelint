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
