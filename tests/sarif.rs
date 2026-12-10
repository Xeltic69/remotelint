//! The SARIF output validates against the official OASIS SARIF 2.1.0 schema
//! (tests/data/sarif-schema-2.1.0.json, errata01).

use remotelint::{Config, lint_paths, output};
use std::path::Path;

#[test]
fn sarif_matches_official_schema() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("tests/data/sarif-schema-2.1.0.json")).unwrap(),
    )
    .unwrap();
    let report = lint_paths(&[root.join("tests/vectors")], &Config::default());
    assert!(!report.findings.is_empty());
    let sarif = output::to_sarif(&report);
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
    let errors: Vec<String> = validator
        .iter_errors(&sarif)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "SARIF schema errors: {errors:#?}");
    assert_eq!(sarif["version"], "2.1.0");
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), report.findings.len());
    for r in results {
        let uri = r["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
            .as_str()
            .unwrap();
        assert!(!uri.contains('\\'), "uri must use forward slashes: {uri}");
    }
}

#[test]
fn json_output_is_stable() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let report = lint_paths(
        &[root.join("tests/vectors/rl006_invoke_client.luau")],
        &Config::default(),
    );
    let v = output::to_json(&report);
    assert_eq!(v["stats"]["files_scanned"], 1);
    assert_eq!(v["findings"][0]["rule_id"], "RL006");
    assert_eq!(v["findings"][0]["path"], "rl006_invoke_client.luau");
}
