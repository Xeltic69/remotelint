//! Golden test vectors: every `tests/vectors/<name>.luau` is linted (with
//! `<name>.toml` as config when present) and compared against
//! `<name>.expected.json`. Set `REMOTELINT_BLESS=1` to rewrite expectations.

use remotelint::{Config, lint_source};
use serde_json::{Value, json};
use std::path::Path;

fn actual_for(luau: &Path) -> Value {
    let src = std::fs::read_to_string(luau).unwrap();
    let toml = luau.with_extension("toml");
    let cfg = if toml.exists() {
        Config::from_file(&toml).unwrap()
    } else {
        Config::default()
    };
    let name = luau.file_name().unwrap().to_string_lossy().to_string();
    let report = lint_source(&src, &name, &cfg).unwrap();
    let findings: Vec<Value> = report
        .findings
        .iter()
        .map(|f| {
            json!({
                "rule": f.rule_id,
                "line": f.line,
                "column": f.column,
                "level": f.level.as_str(),
                "param": f.param,
            })
        })
        .collect();
    json!({
        "handlers": report.handlers,
        "unresolved_handlers": report.unresolved_handlers,
        "findings": findings,
    })
}

#[test]
fn golden_vectors() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors");
    let bless = std::env::var_os("REMOTELINT_BLESS").is_some();
    let mut count = 0;
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "luau"))
        .collect();
    entries.sort();
    for luau in entries {
        let expected_path = luau.with_extension("expected.json");
        let actual = actual_for(&luau);
        if bless {
            std::fs::write(
                &expected_path,
                serde_json::to_string_pretty(&actual).unwrap() + "\n",
            )
            .unwrap();
        }
        let expected: Value = serde_json::from_str(
            &std::fs::read_to_string(&expected_path)
                .unwrap_or_else(|_| panic!("missing {}", expected_path.display())),
        )
        .unwrap();
        assert_eq!(actual, expected, "vector {}", luau.display());
        count += 1;
    }
    assert!(count >= 10, "expected at least 10 vectors, found {count}");
}
