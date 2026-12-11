//! The "How to fix" example of every rule page must itself be clean: a fix
//! that remotelint still reports would teach users to ignore the tool.

use remotelint::{Config, RULES, lint_source};

/// The first ```lua block after `## How to fix`.
fn fix_example(doc: &str) -> Option<&str> {
    let section = &doc[doc.find("## How to fix")?..];
    let start = section.find("```lua\n")? + "```lua\n".len();
    let len = section[start..].find("```")?;
    Some(&section[start..start + len])
}

#[test]
fn every_rule_page_has_a_clean_fix_example() {
    for rule in RULES {
        let example = fix_example(rule.doc)
            .unwrap_or_else(|| panic!("{}: no ```lua block under ## How to fix", rule.id));
        let report = lint_source(
            example,
            &format!("{}.server.luau", rule.id),
            &Config::default(),
        )
        .unwrap_or_else(|e| panic!("{}: example does not parse: {}", rule.id, e.message));
        assert!(
            report.handlers > 0,
            "{}: the example has no server handler",
            rule.id
        );
        assert!(
            report.findings.is_empty(),
            "{}: the fix example is reported: {:?}",
            rule.id,
            report.findings
        );
        assert!(!rule.fix.is_empty(), "{}: no one-line fix hint", rule.id);
    }
}
