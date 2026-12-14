//! Report formatting: human text, JSON and SARIF 2.1.0.

use crate::rules::{Level, RULES, Rule, rule_index};
use crate::scan::Report;
use serde_json::{Value, json};

pub const TOOL_NAME: &str = "remotelint";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const INFORMATION_URI: &str = "https://github.com/Xeltic69/remotelint";

/// `1 finding`, `2 findings`.
fn count(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// ANSI styles for [`to_text_styled`]; empty strings when unstyled.
struct Styles {
    bold: &'static str,
    dim: &'static str,
    error: &'static str,
    warning: &'static str,
    note: &'static str,
    reset: &'static str,
}

const PLAIN: Styles = Styles {
    bold: "",
    dim: "",
    error: "",
    warning: "",
    note: "",
    reset: "",
};

const ANSI: Styles = Styles {
    bold: "\x1b[1m",
    dim: "\x1b[2m",
    error: "\x1b[1;31m",
    warning: "\x1b[1;33m",
    note: "\x1b[1;36m",
    reset: "\x1b[0m",
};

/// `path:line:col: level[RL001/name] message`, one per line, then a fix hint
/// per rule that fired and a summary.
pub fn to_text(report: &Report) -> String {
    text(report, &PLAIN)
}

/// [`to_text`] with ANSI colours (for a terminal; `anstream` strips them
/// where they are not supported).
pub fn to_text_styled(report: &Report) -> String {
    text(report, &ANSI)
}

fn text(report: &Report, st: &Styles) -> String {
    let mut s = String::new();
    for f in &report.findings {
        let colour = match f.level {
            Level::Error => st.error,
            Level::Warning => st.warning,
            Level::Note => st.note,
        };
        s.push_str(&format!(
            "{}{}:{}:{}{}: {colour}{}{}[{}/{}] {} {}({} confidence){}\n",
            st.bold,
            located(&f.path, f.instance.as_deref()),
            f.line,
            f.column,
            st.reset,
            f.level,
            st.reset,
            f.rule_id,
            f.rule_name,
            // Messages quote source text (remote names, parser messages that
            // echo the offending character): control characters such as NUL
            // or ESC are escaped so that the text report stays plain text.
            crate::place::display_name(&f.message),
            st.dim,
            f.confidence,
            st.reset
        ));
    }
    for p in &report.parse_failures {
        s.push_str(&format!(
            "{}{}{}: {}parse error{}: {}\n",
            st.bold,
            located(&p.path, p.instance.as_deref()),
            st.reset,
            st.error,
            st.reset,
            crate::place::display_name(&p.message)
        ));
    }
    // One fix hint per rule that fired, in catalogue order.
    let fired: Vec<&Rule> = RULES
        .iter()
        .filter(|r| report.findings.iter().any(|f| f.rule_id == r.id))
        .collect();
    if !fired.is_empty() {
        s.push_str(&format!("\n{}How to fix:{}\n", st.bold, st.reset));
        for r in &fired {
            s.push_str(&format!("  {} {:<28} {}\n", r.id, r.name, r.fix));
        }
        s.push_str(&format!(
            "  {}Examples: `remotelint --explain {}` or {}{}\n",
            st.dim,
            fired[0].id,
            fired[0].help_uri(),
            st.reset
        ));
        let own_helpers = match (
            fired
                .iter()
                .any(|r| matches!(r.id, "RL001" | "RL002" | "RL003")),
            fired.iter().any(|r| r.id == "RL005"),
        ) {
            (true, true) => Some("validators / rate_limiters"),
            (true, false) => Some("validators"),
            (false, true) => Some("rate_limiters"),
            (false, false) => None,
        };
        if let Some(keys) = own_helpers {
            s.push_str(&format!(
                "  {}Your own check or rate-limit function is not recognised? List it under `{keys}` in remotelint.toml (`remotelint --init` writes one).{}\n",
                st.dim, st.reset
            ));
        }
        s.push_str(&format!(
            "  {}A wrong finding? Put `-- remotelint-ignore: {}` (the rule ID) on the line above it.{}\n",
            st.dim, fired[0].id, st.reset
        ));
    }
    let files_with_findings = report
        .findings
        .iter()
        .map(|f| (f.path.as_str(), f.instance.as_deref()))
        .collect::<std::collections::HashSet<_>>()
        .len();
    if !s.is_empty() {
        s.push('\n');
    }
    if report.findings.is_empty() {
        s.push_str(&format!("{}No findings.{}\n", st.bold, st.reset));
    } else {
        let levels: Vec<String> = [Level::Error, Level::Warning, Level::Note]
            .into_iter()
            .map(|l| (l, report.findings.iter().filter(|f| f.level == l).count()))
            .filter(|(_, n)| *n > 0)
            .map(|(l, n)| count(n, l.as_str()))
            .collect();
        s.push_str(&format!(
            "{}{} in {}{} ({})\n",
            st.bold,
            count(report.findings.len(), "finding"),
            count(files_with_findings, "script"),
            st.reset,
            levels.join(", "),
        ));
    }
    let mut scanned = format!(
        "Scanned {}: {} analysed",
        count(report.files_scanned, "script"),
        count(report.handlers, "server handler"),
    );
    if report.unresolved_handlers > 0 {
        scanned.push_str(&format!(
            ", {} not analysed (the handler function is not visible, e.g. passed in from another module)",
            report.unresolved_handlers
        ));
    }
    if report.files_skipped_client > 0 {
        scanned.push_str(&format!(
            ", {} skipped",
            count(report.files_skipped_client, "client script")
        ));
    }
    if report.files_skipped_vendored_tests > 0 {
        scanned.push_str(&format!(
            ", {} skipped",
            count(
                report.files_skipped_vendored_tests,
                "vendored library test script"
            )
        ));
    }
    if !report.parse_failures.is_empty() {
        scanned.push_str(&format!(
            ", {} not analysed (see above)",
            count(report.parse_failures.len(), "script")
        ));
    }
    s.push_str(&scanned);
    s.push('\n');
    if report.place_files > 0 || report.place_files_skipped > 0 {
        s.push_str(&format!(
            "Place/model files: {} decoded",
            report.place_files
        ));
        if report.place_files_skipped > 0 {
            s.push_str(&format!(
                ", {} skipped because the folder is a Rojo project (name a file to scan it)",
                report.place_files_skipped
            ));
        }
        s.push('\n');
    }
    if !report.rojo_projects.is_empty() {
        s.push_str(&format!(
            "Client/server folders from Rojo project: {}\n",
            report.rojo_projects.join(", ")
        ));
    }
    if report.handlers == 0 && report.unresolved_handlers == 0 && report.parse_failures.is_empty() {
        s.push_str(&format!(
            "{}No OnServerEvent/OnServerInvoke handlers were found. Scan the folder or place file with your server scripts; client folders and LocalScripts are skipped (--include-client).{}\n",
            st.dim, st.reset
        ));
        if report.files_mentioning_remotes > 0 {
            s.push_str(&format!(
                "{}Hint: {} mention remotes, but no handler was recognised. If your game registers handlers through its own wrapper (for example `Net.listen(name, fn)`), list it under `listeners` in remotelint.toml (`remotelint --init` writes one).{}\n",
                st.dim,
                count(report.files_mentioning_remotes, "script"),
                st.reset
            ));
        }
    }
    // Many scripts mention remotes but few handlers were recognised: a wrapper
    // that registers handlers may be missing from `listeners`.
    if report.handlers > 0
        && report.files_mentioning_remotes >= 5
        && report.handlers * 2 < report.files_mentioning_remotes
    {
        s.push_str(&format!(
            "{}Hint: {} mention remotes but only {} recognised. If your game registers handlers through its own wrapper (for example `Net.listen(name, fn)` or `network:create(name, \"RemoteFunction\", \"OnServerInvoke\", fn)` in another shape), list it under `listeners` in remotelint.toml.{}\n",
            st.dim,
            count(report.files_mentioning_remotes, "script"),
            count(report.handlers, "handler"),
            st.reset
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
            "files_skipped_vendored_tests": report.files_skipped_vendored_tests,
            "handlers": report.handlers,
            "unresolved_handlers": report.unresolved_handlers,
            "place_files": report.place_files,
            "place_files_skipped": report.place_files_skipped,
            "files_mentioning_remotes": report.files_mentioning_remotes,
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
                "rank": f.confidence.rank(),
                "properties": { "confidence": f.confidence.as_str() },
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
