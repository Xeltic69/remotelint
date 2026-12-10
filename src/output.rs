//! Report formatting: human text, JSON and SARIF 2.1.0.

use crate::rules::{RULES, rule_index};
use crate::scan::Report;
use serde_json::{Value, json};

pub const TOOL_NAME: &str = "remotelint";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const INFORMATION_URI: &str = "https://github.com/Xeltic69/remotelint";

/// `path:line:col: level[RL001/name] message`, one per line, plus a summary.
pub fn to_text(report: &Report) -> String {
    let mut s = String::new();
    for f in &report.findings {
        s.push_str(&format!(
            "{}:{}:{}: {}[{}/{}] {}\n",
            f.path, f.line, f.column, f.level, f.rule_id, f.rule_name, f.message
        ));
    }
    for p in &report.parse_failures {
        s.push_str(&format!("{}: parse error: {}\n", p.path, p.message));
    }
    let files_with_findings = report
        .findings
        .iter()
        .map(|f| f.path.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    s.push_str(&format!(
        "{} finding(s) in {} file(s) ({} scanned); {} handler(s) analysed, {} unresolved; {} client file(s) skipped; {} parse error(s)\n",
        report.findings.len(),
        files_with_findings,
        report.files_scanned,
        report.handlers,
        report.unresolved_handlers,
        report.files_skipped_client,
        report.parse_failures.len()
    ));
    if !report.rojo_projects.is_empty() {
        s.push_str(&format!(
            "client/server folders from Rojo project: {}
",
            report.rojo_projects.join(", ")
        ));
    }
    s
}

/// Stable JSON document (see `docs/json-format.md`).
pub fn to_json(report: &Report) -> Value {
    json!({
        "tool": TOOL_NAME,
        "version": VERSION,
        "findings": report.findings,
        "stats": {
            "files_scanned": report.files_scanned,
            "files_skipped_client": report.files_skipped_client,
            "handlers": report.handlers,
            "unresolved_handlers": report.unresolved_handlers,
        },
        "rojo_projects": report.rojo_projects,
        "warnings": report.warnings,
        "parse_failures": report.parse_failures,
    })
}

/// SARIF 2.1.0 log (OASIS standard). Paths are relative to `%SRCROOT%`.
pub fn to_sarif(report: &Report) -> Value {
    let rules: Vec<Value> = RULES
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "shortDescription": { "text": r.short },
                "fullDescription": { "text": r.full },
                "helpUri": r.help_uri(),
                "help": { "text": format!("{} See {}", r.full, r.help_uri()) },
                "defaultConfiguration": { "level": r.default_level.as_str() },
                "properties": {
                    "tags": ["security", "roblox", "luau"],
                    "security-severity": r.security_severity,
                    "precision": "medium",
                },
            })
        })
        .collect();
    let results: Vec<Value> = report
        .findings
        .iter()
        .map(|f| {
            json!({
                "ruleId": f.rule_id,
                "ruleIndex": rule_index(&f.rule_id).unwrap_or(0),
                "level": f.level.as_str(),
                "message": { "text": f.message },
                "locations": [{
                    "physicalLocation": {
                        "artifactLocation": { "uri": f.path, "uriBaseId": "%SRCROOT%" },
                        "region": { "startLine": f.line.max(1), "startColumn": f.column.max(1) },
                    }
                }],
            })
        })
        .collect();
    let notifications: Vec<Value> = report
        .parse_failures
        .iter()
        .map(|p| {
            json!({
                "level": "warning",
                "message": { "text": format!("parse error: {}", p.message) },
                "locations": [{
                    "physicalLocation": { "artifactLocation": { "uri": p.path, "uriBaseId": "%SRCROOT%" } }
                }],
            })
        })
        .collect();
    json!({
        "$schema": "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": TOOL_NAME,
                    "version": VERSION,
                    "semanticVersion": VERSION,
                    "informationUri": INFORMATION_URI,
                    "rules": rules,
                }
            },
            "invocations": [{
                "executionSuccessful": true,
                "toolExecutionNotifications": notifications,
            }],
            "columnKind": "unicodeCodePoints",
            "results": results,
        }]
    })
}
