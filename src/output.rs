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
            located(&f.path, f.instance.as_deref()),
            f.line,
            f.column,
            f.level,
            f.rule_id,
            f.rule_name,
            f.message
        ));
    }
    for p in &report.parse_failures {
        s.push_str(&format!(
            "{}: parse error: {}\n",
            located(&p.path, p.instance.as_deref()),
            p.message
        ));
    }
    let files_with_findings = report
        .findings
        .iter()
        .map(|f| (f.path.as_str(), f.instance.as_deref()))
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
    if report.place_files > 0 || report.place_files_skipped > 0 {
        s.push_str(&format!(
            "{} place/model file(s) decoded; {} skipped in Rojo project folders (name a file to scan it)\n",
            report.place_files, report.place_files_skipped
        ));
    }
    if !report.rojo_projects.is_empty() {
        s.push_str(&format!(
            "client/server folders from Rojo project: {}
",
            report.rojo_projects.join(", ")
        ));
    }
    s
}

/// `MyGame.rbxl:ServerScriptService.Shop.Handler` for a script in a place or
/// model file, else the file path.
pub fn located(path: &str, instance: Option<&str>) -> String {
    match instance {
        Some(i) => format!("{path}:{i}"),
        None => path.to_string(),
    }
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
            "place_files": report.place_files,
            "place_files_skipped": report.place_files_skipped,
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
            let mut location = json!({
                "physicalLocation": {
                    "artifactLocation": { "uri": f.path, "uriBaseId": "%SRCROOT%" },
                    "region": { "startLine": f.line.max(1), "startColumn": f.column.max(1) },
                }
            });
            let mut text = f.message.clone();
            let mut result = json!({
                "ruleId": f.rule_id,
                "ruleIndex": rule_index(&f.rule_id).unwrap_or(0),
                "level": f.level.as_str(),
            });
            // A script inside a place/model file: the artifact is the place
            // file, the script is the logical location, and the region is the
            // line and column inside the script's Source.
            if let Some(instance) = &f.instance {
                let name = f.script.as_ref().map(|s| s.name.as_str());
                location["logicalLocations"] = json!([{
                    "fullyQualifiedName": instance,
                    "name": name.unwrap_or_else(|| instance.rsplit('.').next().unwrap_or(instance)),
                    "kind": "module",
                }]);
                text = format!(
                    "{text} (script {instance}, line {} column {})",
                    f.line, f.column
                );
                // GitHub code scanning identifies alerts by ruleId and
                // `primaryLocationLineHash` only, and github/codeql-action
                // computes that hash from the artifact's bytes at startLine
                // (src/fingerprints.ts), which would merge findings in
                // different scripts at the same line. Provide our own; the
                // upload keeps an existing value.
                if let Some(s) = &f.script {
                    result["partialFingerprints"] =
                        json!({ "primaryLocationLineHash": s.fingerprint });
                }
            }
            result["message"] = json!({ "text": text });
            result["locations"] = json!([location]);
            result
        })
        .collect();
    let notifications: Vec<Value> = report
        .parse_failures
        .iter()
        .map(|p| {
            json!({
                "level": "warning",
                "message": { "text": match &p.instance {
                    Some(i) => format!("parse error in script {i}: {}", p.message),
                    None => format!("parse error: {}", p.message),
                } },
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
