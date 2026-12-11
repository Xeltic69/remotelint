//! Detection benchmark: every `.luau` file under `tests/bench` is a minimal,
//! self-written reproduction of a real-world false positive, a missed bug or
//! a manual-audit probe. Lines carry annotations in trailing comments:
//!
//! * `--@expect RL004` (or `RL004:error` to also check the level): the line
//!   must be reported for that rule;
//! * `--@known-miss RL004`: a real problem on this line that is not detected
//!   yet (an accepted gap);
//! * `--@known-fp RL005`: a report on this line that is wrong but accepted
//!   for now.
//!
//! Several rules are separated by spaces or commas. Every other (file, line,
//! rule) must stay silent. The test runs the built CLI on the whole folder
//! (`--no-project`, so folder names decide client/server) and fails on any
//! unexpected or missing finding, and on a known miss or known false positive
//! that changed (update the annotation then). It prints a table per rule.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Expect,
    KnownMiss,
    KnownFp,
}

type Key = (String, usize, String);

fn luau_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            luau_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "luau" || e == "lua") {
            out.push(p);
        }
    }
}

/// Annotations of one file: (line, rule) -> (kind, optional level).
fn annotations(src: &str) -> Vec<(usize, String, Kind, Option<String>)> {
    let mut out = Vec::new();
    for (i, line) in src.lines().enumerate() {
        for (marker, kind) in [
            ("--@expect", Kind::Expect),
            ("--@known-miss", Kind::KnownMiss),
            ("--@known-fp", Kind::KnownFp),
        ] {
            let Some(at) = line.find(marker) else {
                continue;
            };
            let rest = &line[at + marker.len()..];
            // The list ends at the next annotation or a `--` comment.
            let rest = rest.split("--").next().unwrap_or("");
            for item in rest.split([' ', ',', '\t']).filter(|s| !s.is_empty()) {
                let (rule, level) = match item.split_once(':') {
                    Some((r, l)) => (r.to_string(), Some(l.to_string())),
                    None => (item.to_string(), None),
                };
                assert!(
                    rule.len() == 5 && rule.starts_with("RL"),
                    "bad annotation `{item}` on line {}",
                    i + 1
                );
                out.push((i + 1, rule, kind, level));
            }
        }
    }
    out
}

#[test]
fn detection_benchmark() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/bench");
    let mut files = Vec::new();
    luau_files(&root, &mut files);
    assert!(files.len() >= 5, "expected benchmark fixtures in {root:?}");

    let mut expected: BTreeMap<Key, (Kind, Option<String>)> = BTreeMap::new();
    for f in &files {
        let rel = f
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let src = std::fs::read_to_string(f).unwrap();
        for (line, rule, kind, level) in annotations(&src) {
            expected.insert((rel.clone(), line, rule), (kind, level));
        }
    }

    let out = Command::new(env!("CARGO_BIN_EXE_remotelint"))
        .args(["--format", "json", "--no-project", "--fail-on", "never"])
        .arg(&root)
        .output()
        .expect("run remotelint");
    assert!(
        out.status.success(),
        "remotelint failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).expect("json report");
    let mut actual: BTreeMap<Key, String> = BTreeMap::new();
    for f in report["findings"].as_array().unwrap() {
        let key = (
            f["path"].as_str().unwrap().replace('\\', "/"),
            f["line"].as_u64().unwrap() as usize,
            f["rule_id"].as_str().unwrap().to_string(),
        );
        actual.insert(key, f["level"].as_str().unwrap().to_string());
    }
    assert!(
        report["parse_failures"]
            .as_array()
            .is_none_or(|a| a.is_empty()),
        "benchmark fixtures must parse: {}",
        report["parse_failures"]
    );

    // Per rule: [correct, false positive, missed, known miss, known fp].
    let mut table: BTreeMap<String, [usize; 5]> = BTreeMap::new();
    let mut problems = Vec::new();
    let keys: BTreeSet<&Key> = expected.keys().chain(actual.keys()).collect();
    for key in keys {
        let (file, line, rule) = key;
        let row = table.entry(rule.clone()).or_default();
        let found = actual.get(key);
        match (expected.get(key), found) {
            (Some((Kind::Expect, level)), Some(got)) => {
                row[0] += 1;
                if let Some(l) = level
                    && l != got
                {
                    problems.push(format!("{file}:{line} {rule}: level {got}, expected {l}"));
                }
            }
            (Some((Kind::Expect, _)), None) => {
                row[2] += 1;
                problems.push(format!("{file}:{line} {rule}: missing (--@expect)"));
            }
            (Some((Kind::KnownMiss, _)), None) => row[3] += 1,
            (Some((Kind::KnownMiss, _)), Some(_)) => problems.push(format!(
                "{file}:{line} {rule}: now reported; change --@known-miss to --@expect"
            )),
            (Some((Kind::KnownFp, _)), Some(_)) => row[4] += 1,
            (Some((Kind::KnownFp, _)), None) => problems.push(format!(
                "{file}:{line} {rule}: no longer reported; remove --@known-fp"
            )),
            (None, Some(level)) => {
                row[1] += 1;
                problems.push(format!(
                    "{file}:{line} {rule}: unexpected finding ({level})"
                ));
            }
            (None, None) => unreachable!(),
        }
    }

    println!(
        "\n{:<6} {:>8} {:>8} {:>8} {:>11} {:>9}",
        "rule", "correct", "false+", "missed", "known-miss", "known-fp"
    );
    let mut total = [0usize; 5];
    for (rule, row) in &table {
        println!(
            "{rule:<6} {:>8} {:>8} {:>8} {:>11} {:>9}",
            row[0], row[1], row[2], row[3], row[4]
        );
        for (t, r) in total.iter_mut().zip(row) {
            *t += r;
        }
    }
    println!(
        "{:<6} {:>8} {:>8} {:>8} {:>11} {:>9}\n",
        "all", total[0], total[1], total[2], total[3], total[4]
    );
    assert!(
        problems.is_empty(),
        "benchmark differences:\n{}",
        problems.join("\n")
    );
}
