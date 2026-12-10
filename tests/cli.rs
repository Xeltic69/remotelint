//! End-to-end CLI tests (exit codes, formats, client-folder skipping).

use std::path::Path;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_remotelint"))
}

fn fixture(p: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(p)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn exit_codes() {
    let out = bin()
        .arg(fixture("tests/vectors/rl001_unvalidated.luau"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let out = bin()
        .arg(fixture("tests/vectors/rl001_validated.luau"))
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let out = bin()
        .args([
            "--fail-on",
            "error",
            &fixture("tests/vectors/rl001_unvalidated.luau"),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let out = bin().arg(fixture("does/not/exist")).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn sarif_and_json_formats() {
    for fmt in ["json", "sarif"] {
        let out = bin()
            .args(["-f", fmt, &fixture("tests/vectors/rl004_sinks.luau")])
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(v.is_object());
    }
}

#[test]
fn skips_client_folders() {
    let out = bin()
        .args(["-f", "json", &fixture("examples/rojo-game")])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    let out = bin()
        .args([
            "-f",
            "json",
            "--include-client",
            &fixture("examples/rojo-game"),
        ])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stats"]["files_skipped_client"], 0);
}

#[test]
fn list_rules() {
    let out = bin().arg("--list-rules").output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    for id in ["RL001", "RL002", "RL003", "RL004", "RL005", "RL006"] {
        assert!(s.contains(id));
    }
}

#[test]
fn summary_counts_files_with_findings() {
    // Regression (0.1.1): the summary used to print the number of scanned
    // files as "in N file(s)". The example project has 3 findings in 1 of 2
    // scanned files.
    let out = bin().arg(fixture("examples/rojo-game")).output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(
        s.contains("3 finding(s) in 1 file(s) (2 scanned);"),
        "unexpected summary: {s}"
    );
}

fn json_of(args: &[&str]) -> serde_json::Value {
    let out = bin().args(args).output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn rojo_project_classifies_folders() {
    let root = fixture("tests/data/rojo-place");
    // With default.project.json: src/player (StarterPlayerScripts) is skipped,
    // src/client (mounted in ServerScriptService) is scanned.
    let v = json_of(&["-f", "json", &root]);
    assert_eq!(v["stats"]["files_scanned"], 2);
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    assert_eq!(v["rojo_projects"].as_array().unwrap().len(), 1);
    let paths: Vec<&str> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"src/client/Remotes.lua"), "{paths:?}");

    // Scanning a sub-folder still finds the project in a parent directory.
    let v = json_of(&["-f", "json", &format!("{root}/src")]);
    assert_eq!(v["stats"]["files_scanned"], 2);

    // Name heuristics only: src/client is skipped, src/player is scanned.
    let v = json_of(&["-f", "json", "--no-project", &root]);
    assert_eq!(v["stats"]["files_scanned"], 2);
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    assert!(v["findings"].as_array().unwrap().is_empty());
    assert!(v["rojo_projects"].as_array().unwrap().is_empty());

    // Explicit project file.
    let v = json_of(&[
        "-f",
        "json",
        "--project",
        &format!("{root}/default.project.json"),
        &format!("{root}/src"),
    ]);
    assert_eq!(v["stats"]["files_skipped_client"], 1);
    assert_eq!(v["findings"].as_array().unwrap().len(), 3);
}

#[test]
fn missing_project_file_is_a_usage_error() {
    let out = bin()
        .args(["--project", "does-not-exist.project.json", "."])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
