//! Inline suppression comments.
//!
//! * `-- remotelint-ignore: RL001, RL004` on the line of a finding or the line
//!   directly above it suppresses those rules there.
//! * `-- remotelint-ignore` without a rule list suppresses every rule there.
//! * `-- remotelint-ignore-file: RL005` anywhere suppresses a rule in the whole file.
//! * Text after the rule list is a free-form reason:
//!   `-- remotelint-ignore: RL005 -- the remote is fired once per round`.
//!
//! Rules may be given by ID or name. A comment that names a rule that does not
//! exist (`RL05`) or forgets the colon (`remotelint-ignore RL005`) is reported
//! as a [`SuppressionProblem`]: an unknown rule suppresses nothing, so a typo
//! never hides every rule on the line.

use crate::rules::find_rule;
use std::collections::{HashMap, HashSet};

const LINE_MARKER: &str = "remotelint-ignore";
const FILE_MARKER: &str = "remotelint-ignore-file";

/// `None` = all rules. `Some(empty)` = nothing (only unknown rules were named).
type RuleSet = Option<HashSet<String>>;

/// A suppression comment that was not understood as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppressionProblem {
    /// 1-based line of the comment.
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Suppressions {
    lines: HashMap<usize, RuleSet>,
    file: Vec<RuleSet>,
    problems: Vec<SuppressionProblem>,
}

/// True for tokens that are meant as a rule ID (`RL005`, `rl5`, `RL05`), so
/// that a typo is reported instead of being read as the start of a reason.
fn looks_like_rule_id(token: &str) -> bool {
    let t = token.as_bytes();
    t.len() > 2 && t[..2].eq_ignore_ascii_case(b"rl") && t[2..].iter().all(u8::is_ascii_digit)
}

/// Parses what follows a marker. Returns the rule set and, if the comment is
/// malformed, a problem message.
fn parse_rules(rest: &str, marker: &str) -> (RuleSet, Option<String>) {
    let rest = rest.trim_start();
    let (list, had_colon) = match rest.strip_prefix(':') {
        Some(list) => (list, true),
        None => {
            // No colon: a following rule ID or name is still meant as a list.
            let first = rest
                .split([',', ' ', '\t'])
                .find(|s| !s.is_empty())
                .unwrap_or("");
            if find_rule(first).is_some() || looks_like_rule_id(first) {
                (rest, false)
            } else {
                return (None, None);
            }
        }
    };
    let mut ids = HashSet::new();
    let mut unknown = Vec::new();
    for token in list.split([',', ' ', '\t']).filter(|s| !s.is_empty()) {
        if let Some(rule) = find_rule(token) {
            ids.insert(rule.id.to_string());
        } else if looks_like_rule_id(token) {
            unknown.push(token.to_string());
        } else {
            // Start of the reason text.
            break;
        }
    }
    let mut problems = Vec::new();
    if !unknown.is_empty() {
        problems.push(format!(
            "unknown rule {} (known: RL001-RL006, see --list-rules); it suppresses nothing",
            unknown
                .iter()
                .map(|u| format!("`{u}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    } else if ids.is_empty() {
        problems.push(format!(
            "no rule after `{marker}:`; write e.g. `-- {marker}: RL005`, or drop the colon to suppress every rule; it suppresses nothing"
        ));
    }
    if !had_colon && !ids.is_empty() {
        problems.push(format!(
            "missing colon: write `-- {marker}: {}` (read as that rule list)",
            {
                let mut v: Vec<&String> = ids.iter().collect();
                v.sort();
                v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            }
        ));
    }
    let problem = (!problems.is_empty()).then(|| problems.join("; "));
    (Some(ids), problem)
}

impl Suppressions {
    pub fn parse(source: &str) -> Suppressions {
        let mut s = Suppressions::default();
        for (i, line) in source.lines().enumerate() {
            let Some(c) = line.find("--") else { continue };
            let comment = &line[c..];
            let (set, problem) = if let Some(idx) = comment.find(FILE_MARKER) {
                let (set, problem) = parse_rules(&comment[idx + FILE_MARKER.len()..], FILE_MARKER);
                s.file.push(set);
                (None, problem)
            } else if let Some(idx) = comment.find(LINE_MARKER) {
                let (set, problem) = parse_rules(&comment[idx + LINE_MARKER.len()..], LINE_MARKER);
                (Some(set), problem)
            } else {
                continue;
            };
            if let Some(set) = set {
                s.lines.insert(i + 1, set);
            }
            if let Some(message) = problem {
                s.problems.push(SuppressionProblem {
                    line: i + 1,
                    message,
                });
            }
        }
        s
    }

    /// Malformed suppression comments, in line order.
    pub fn problems(&self) -> &[SuppressionProblem] {
        &self.problems
    }

    fn matches(set: &RuleSet, rule_id: &str) -> bool {
        match set {
            None => true,
            Some(ids) => ids.contains(rule_id),
        }
    }

    /// True if `rule_id` reported at 1-based `line` is suppressed.
    pub fn is_suppressed(&self, rule_id: &str, line: usize) -> bool {
        if self.file.iter().any(|s| Self::matches(s, rule_id)) {
            return true;
        }
        [line, line.saturating_sub(1)]
            .iter()
            .filter_map(|l| self.lines.get(l))
            .any(|s| Self::matches(s, rule_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_and_previous_line() {
        let s = Suppressions::parse(
            "a() -- remotelint-ignore: RL001\n-- remotelint-ignore: client-value-to-sink, RL005\nb()\nc() -- remotelint-ignore\n",
        );
        assert!(s.is_suppressed("RL001", 1));
        assert!(!s.is_suppressed("RL002", 1));
        assert!(s.is_suppressed("RL004", 3));
        assert!(s.is_suppressed("RL005", 3));
        assert!(!s.is_suppressed("RL001", 3));
        assert!(s.is_suppressed("RL006", 4));
    }

    #[test]
    fn file_level() {
        let s =
            Suppressions::parse("--!strict\n-- remotelint-ignore-file: RL005 because reasons\n");
        assert!(s.is_suppressed("RL005", 99));
        assert!(!s.is_suppressed("RL001", 99));
        assert!(s.problems().is_empty());
    }

    #[test]
    fn typo_and_missing_colon_do_not_hide_every_rule() {
        let s = Suppressions::parse(
            "-- remotelint-ignore RL005\na()\n-- remotelint-ignore: RL05\nb()\n-- remotelint-ignore: RL004 -- the server clamps it\nc()\n-- remotelint-ignore because trusted\nd()\n",
        );
        // Missing colon: read as the list, but reported.
        assert!(s.is_suppressed("RL005", 2));
        assert!(!s.is_suppressed("RL004", 2));
        // Typo: suppresses nothing.
        assert!(!s.is_suppressed("RL005", 4));
        assert!(!s.is_suppressed("RL004", 4));
        // Reason after `--`.
        assert!(s.is_suppressed("RL004", 6));
        assert!(!s.is_suppressed("RL005", 6));
        // No list, reason text only: every rule, as documented.
        assert!(s.is_suppressed("RL001", 8));
        let lines: Vec<usize> = s.problems().iter().map(|p| p.line).collect();
        assert_eq!(lines, vec![1, 3], "{:?}", s.problems());
        assert!(s.problems()[0].message.contains("missing colon"));
        assert!(s.problems()[1].message.contains("`RL05`"));
    }

    #[test]
    fn empty_list_after_colon_suppresses_nothing() {
        let s = Suppressions::parse("-- remotelint-ignore-file: because\n");
        assert!(!s.is_suppressed("RL005", 9));
        assert_eq!(s.problems().len(), 1);
    }
}
