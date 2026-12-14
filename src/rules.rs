//! Rule catalogue: stable IDs, names, default levels and descriptions.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Severity of a finding. Maps 1:1 to SARIF `level` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Note,
    Warning,
    Error,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Note => "note",
            Level::Warning => "warning",
            Level::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Option<Level> {
        match s.to_ascii_lowercase().as_str() {
            "note" | "info" => Some(Level::Note),
            "warning" | "warn" => Some(Level::Warning),
            "error" => Some(Level::Error),
            _ => None,
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How sure remotelint is that a finding is a real, exploitable problem.
///
/// `High`: a definite exploit shape (no relevant check anywhere). `Medium`: a
/// check exists but does not protect the reported use (misplaced, one-sided,
/// only on some paths), or the value reaches the sink through a helper or a
/// field. `Low`: the impact is small or the match is indirect (a wrong type
/// only throws, costly work behind a helper).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    #[default]
    Low,
    Medium,
    High,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Confidence::Low => "low",
            Confidence::Medium => "medium",
            Confidence::High => "high",
        }
    }

    pub fn parse(s: &str) -> Option<Confidence> {
        match s.to_ascii_lowercase().as_str() {
            "low" => Some(Confidence::Low),
            "medium" | "med" => Some(Confidence::Medium),
            "high" => Some(Confidence::High),
            _ => None,
        }
    }

    /// SARIF `rank` (0-100): how much attention the result deserves.
    pub fn rank(self) -> f64 {
        match self {
            Confidence::Low => 25.0,
            Confidence::Medium => 60.0,
            Confidence::High => 90.0,
        }
    }

    /// The level a finding of this confidence may have: errors are only for
    /// high confidence, uncertain shapes are notes.
    pub fn cap_level(self, level: Level) -> Level {
        match self {
            Confidence::High => level,
            Confidence::Medium => level.min(Level::Warning),
            Confidence::Low => Level::Note,
        }
    }
}

impl fmt::Display for Confidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Static description of one rule.
#[derive(Debug, Clone, Copy)]
pub struct Rule {
    /// Stable identifier, e.g. `RL001`. Never reused.
    pub id: &'static str,
    /// Kebab-case name, accepted wherever an ID is accepted.
    pub name: &'static str,
    pub default_level: Level,
    pub short: &'static str,
    pub full: &'static str,
    /// GitHub code scanning `security-severity` (0.0 - 10.0).
    pub security_severity: &'static str,
    /// One-line fix hint for the text report.
    pub fix: &'static str,
    /// The rule's documentation page (`docs/rules/<id>.md`), printed by
    /// `--explain`.
    pub doc: &'static str,
}

impl Rule {
    pub fn help_uri(&self) -> String {
        format!(
            "https://github.com/Xeltic69/remotelint/blob/main/docs/rules/{}.md",
            self.id
        )
    }

    /// The text `remotelint --explain <RULE>` prints: the rule's page (what
    /// it reports, why, how to fix it) and its online address.
    pub fn explain(&self) -> String {
        format!("{}\nOnline: {}\n", self.doc.trim_end(), self.help_uri())
    }
}

pub const RULES: &[Rule] = &[
    Rule {
        id: "RL001",
        name: "unvalidated-argument",
        default_level: Level::Warning,
        short: "Client argument used without a type check",
        full: "A value received from the client in a RemoteEvent/RemoteFunction server handler is used directly (arithmetic, comparison, indexing, method call, iteration) before the handler checks its type with typeof/type/tonumber/assert, the t library, or a validator. `not typeof(x) == \"T\"` is reported as a broken guard. Reports where the value never leaves the handler (a wrong type only makes it throw) are notes.",
        security_severity: "5.0",
        fix: "check the type first, e.g. `if typeof(amount) ~= \"number\" then return end`",
        doc: include_str!("../docs/rules/RL001.md"),
    },
    Rule {
        id: "RL002",
        name: "number-not-finite",
        default_level: Level::Warning,
        short: "Client number used without a NaN/infinity check",
        full: "A client argument is type-checked as a number and then used in arithmetic or stored, but the handler never rejects NaN or infinity (x ~= x, math.isfinite, comparison with math.huge). NaN passes every range check because all comparisons with NaN are false. Numbers that are only compared or used as table keys are not reported.",
        security_severity: "6.0",
        fix: "reject NaN and infinity, e.g. `if not math.isfinite(amount) then return end`",
        doc: include_str!("../docs/rules/RL002.md"),
    },
    Rule {
        id: "RL003",
        name: "instance-without-ownership",
        default_level: Level::Warning,
        short: "Client-supplied Instance modified without an ownership check",
        full: "A client argument is used as an Instance and modified (Destroy, Clone, SetAttribute, property assignment, PivotTo ...) without an ownership or location check such as IsDescendantOf, IsAncestorOf, FindFirstAncestor*, GetPlayerFromCharacter or a comparison with a value derived from the sender. Damage to a client-chosen target needs a distance or hit check; Kick, LoadCharacter, Teleport or BanAsync on a client-chosen player needs an admin check.",
        security_severity: "7.0",
        fix: "check that the Instance belongs to the sender, e.g. `if not tool:IsDescendantOf(player.Character) then return end`",
        doc: include_str!("../docs/rules/RL003.md"),
    },
    Rule {
        id: "RL004",
        name: "client-value-to-sink",
        default_level: Level::Warning,
        short: "Client-controlled value reaches a sensitive sink",
        full: "A client argument flows directly into a sensitive operation: Humanoid:TakeDamage, Health/MaxHealth, leaderstats or incremented .Value objects, DataStore SetAsync/UpdateAsync/IncrementAsync/RemoveAsync, MarketplaceService calls, :Destroy on an instance looked up by a client value, or CFrame/Position/velocity/WalkSpeed sets. Damage, health and currency increments are always reported; decreases of player state need a check that rejects values <= 0; the others are reported when no bounds or membership check is visible. Values are followed through locals, fields of client tables, loop variables and one level of same-file helpers.",
        security_severity: "8.0",
        fix: "let the server decide the value, or clamp / look it up first (`math.clamp`, a table of allowed values)",
        doc: include_str!("../docs/rules/RL004.md"),
    },
    Rule {
        id: "RL005",
        name: "missing-rate-limit",
        default_level: Level::Note,
        short: "Costly or state-changing handler without a rate limit",
        full: "The handler performs costly or state-changing work (DataStore or HTTP calls, Instance.new, Clone, raycasts, pathfinding, damage, currency changes) but contains no visible rate limit or debounce (cooldown/debounce/throttle names, time calls such as os.clock or tick outside print/warn, state or membership flags set before any yield, or a configured rate-limiter function).",
        security_severity: "4.0",
        fix: "keep a per-player timestamp and return early when the last call was too recent (`os.clock()`)",
        doc: include_str!("../docs/rules/RL005.md"),
    },
    Rule {
        id: "RL006",
        name: "server-invoke-client",
        default_level: Level::Warning,
        short: "RemoteFunction:InvokeClient called on the server",
        full: "The server calls RemoteFunction:InvokeClient. A client can delay its answer indefinitely (yielding the server thread forever), disconnect, or throw an error that propagates to the server. Prefer RemoteEvents for server-to-client messages.",
        security_severity: "5.0",
        fix: "send server-to-client messages with a RemoteEvent (`FireClient`) instead of waiting on `InvokeClient`",
        doc: include_str!("../docs/rules/RL006.md"),
    },
];

/// Look up a rule by ID (`RL001`) or name (`unvalidated-argument`), case-insensitive.
pub fn find_rule(key: &str) -> Option<&'static Rule> {
    let key = key.trim();
    RULES
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(key) || r.name.eq_ignore_ascii_case(key))
}

/// Index of a rule in [`RULES`] (used for SARIF `ruleIndex`).
pub fn rule_index(id: &str) -> Option<usize> {
    RULES.iter().position(|r| r.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_lookup_works() {
        for (i, r) in RULES.iter().enumerate() {
            assert_eq!(rule_index(r.id), Some(i));
            assert_eq!(find_rule(r.name).unwrap().id, r.id);
            assert_eq!(find_rule(&r.id.to_lowercase()).unwrap().id, r.id);
        }
        assert!(find_rule("RL999").is_none());
    }

    #[test]
    fn level_parse() {
        assert_eq!(Level::parse("WARN"), Some(Level::Warning));
        assert_eq!(Level::parse("off"), None);
        assert!(Level::Error > Level::Note);
    }
}
