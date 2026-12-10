//! Inline suppression comments.
//!
//! * `-- remotelint-ignore: RL001, RL004` on the line of a finding or the line
//!   directly above it suppresses those rules there.
//! * `-- remotelint-ignore` without a rule list suppresses every rule there.
//! * `-- remotelint-ignore-file: RL005` anywhere suppresses a rule in the whole file.
//!
//! Rules may be given by ID or name.

use crate::rules::find_rule;
use std::collections::{HashMap, HashSet};

const LINE_MARKER: &str = "remotelint-ignore";
const FILE_MARKER: &str = "remotelint-ignore-file";

/// `None` = all rules.
type RuleSet = Option<HashSet<String>>;

#[derive(Debug, Default)]
pub struct Suppressions {
    lines: HashMap<usize, RuleSet>,
    file: Vec<RuleSet>,
}

fn parse_rules(rest: &str) -> RuleSet {
    let rest = rest.trim_start();
    let list = rest.strip_prefix(':')?;
    let ids: HashSet<String> = list
        .split([',', ' ', '\t'])
        .filter(|s| !s.is_empty())
        .take_while(|s| find_rule(s).is_some())
        .filter_map(|s| find_rule(s).map(|r| r.id.to_string()))
        .collect();
    if ids.is_empty() { None } else { Some(ids) }
}

impl Suppressions {
    pub fn parse(source: &str) -> Suppressions {
        let mut s = Suppressions::default();
        for (i, line) in source.lines().enumerate() {
            let Some(c) = line.find("--") else { continue };
            let comment = &line[c..];
            if let Some(idx) = comment.find(FILE_MARKER) {
                s.file
                    .push(parse_rules(&comment[idx + FILE_MARKER.len()..]));
            } else if let Some(idx) = comment.find(LINE_MARKER) {
                s.lines
                    .insert(i + 1, parse_rules(&comment[idx + LINE_MARKER.len()..]));
            }
        }
        s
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
    }
}
