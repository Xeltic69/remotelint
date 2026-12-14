//! `remotelint.toml` configuration.

use crate::rules::{Confidence, Level, find_rule};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// Default config file name looked up in the current directory.
pub const CONFIG_FILE_NAME: &str = "remotelint.toml";

/// User configuration. Every field is optional.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Custom validator functions. A call to one of these (matched by full
    /// callee text such as `Guard.number`, or, for entries without `.`/`:`,
    /// by the last segment of the callee such as `isValidItem`) counts as complete validation of every client
    /// argument passed to it.
    pub validators: Vec<String>,
    /// Custom rate-limit / debounce functions. A call anywhere in a handler
    /// silences RL005 for that handler.
    pub rate_limiters: Vec<String>,
    /// Custom sinks: server helpers that change money, health or other
    /// state (`removeMoney`, `*.damage`, `Economy:add`). A client value that
    /// reaches one is reported as RL004 unless it is checked first. An entry
    /// may end in `=decrease` (only a lower bound is needed: a charge),
    /// `=always` (any client value is wrong: damage, a grant) or
    /// `=bounded` (default: a lower and an upper bound or a lookup).
    /// `*` matches any text; `.` and `:` are the same.
    pub sinks: Vec<String>,
    /// Functions that register a server handler, like a networking wrapper
    /// (`NetworkGuard.Listen`, `Net:on`). The call has the remote first and
    /// the handler function last (or the handler alone), and the handler
    /// receives the sending Player first.
    pub listeners: Vec<String>,
    /// Functions that turn a client value into data without making it
    /// trustworthy: a decoder such as `Codec.read*` or `unpackPacket`. A value
    /// that passes through one (`local d = msgpack.decode(x)`) stays
    /// client-controlled. `decode*`, `deserialize*`, `unpack`, `JSONDecode` and
    /// `buffer.read*` are always treated this way. Same patterns as `sinks`.
    pub decoders: Vec<String>,
    /// Extra glob patterns (relative to the scanned root) to skip.
    pub exclude: Vec<String>,
    /// Extra directory names treated as client-only (skipped).
    pub client_dirs: Vec<String>,
    /// Scan client-only folders and `*.client.lua(u)` files too.
    pub include_client: bool,
    /// Rojo project file used to classify client/server folders. Default:
    /// `default.project.json` in the scanned root or its ancestors (up to the
    /// repository root). In a config file a relative path is resolved against
    /// the config file's folder ([`Config::from_file`]).
    pub rojo_project: Option<String>,
    /// Do not read any Rojo project file; use folder-name heuristics only.
    pub ignore_rojo_project: bool,
    /// Report only findings of at least this confidence: `"low"` (default,
    /// everything), `"medium"` or `"high"`.
    pub min_confidence: Option<String>,
    /// Per-rule level override: `"off"`, `"note"`, `"warning"` or `"error"`.
    /// Keys are rule IDs or names.
    pub rules: BTreeMap<String, String>,
}

/// Effective setting of one rule after applying the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSetting {
    Off,
    Level(Level),
}

impl Config {
    pub fn from_toml_str(s: &str) -> Result<Config, String> {
        let cfg: Config = toml::from_str(s).map_err(|e| e.to_string())?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Read a config file. A relative `rojo_project` is resolved against the
    /// folder containing the config file, not the current directory.
    pub fn from_file(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mut cfg =
            Config::from_toml_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if let (Some(project), Some(dir)) = (&cfg.rojo_project, path.parent())
            && Path::new(project).is_relative()
            && !dir.as_os_str().is_empty()
        {
            cfg.rojo_project = Some(dir.join(project).to_string_lossy().into_owned());
        }
        Ok(cfg)
    }

    /// The lowest confidence that is reported.
    pub fn min_confidence(&self) -> Confidence {
        self.min_confidence
            .as_deref()
            .and_then(Confidence::parse)
            .unwrap_or(Confidence::Low)
    }

    fn validate(&self) -> Result<(), String> {
        if let Some(c) = &self.min_confidence
            && Confidence::parse(c).is_none()
        {
            return Err(format!(
                "invalid min_confidence `{c}` (expected low/medium/high)"
            ));
        }
        for (k, v) in &self.rules {
            if find_rule(k).is_none() {
                return Err(format!("unknown rule `{k}` in [rules]"));
            }
            if !v.eq_ignore_ascii_case("off") && Level::parse(v).is_none() {
                return Err(format!(
                    "invalid level `{v}` for rule `{k}` (expected off/note/warning/error)"
                ));
            }
        }
        for e in &self.sinks {
            if let Some((_, k)) = e.trim().rsplit_once('=')
                && !matches!(k.trim(), "decrease" | "always" | "bounded")
            {
                return Err(format!(
                    "invalid sinks entry `{e}` (expected `name`, `name=bounded`, `name=decrease` or `name=always`)"
                ));
            }
        }
        for g in &self.exclude {
            globset::Glob::new(g).map_err(|e| format!("invalid exclude glob `{g}`: {e}"))?;
        }
        Ok(())
    }

    /// Effective level of a rule (by ID).
    pub fn rule_setting(&self, id: &str) -> RuleSetting {
        let rule = find_rule(id).expect("known rule");
        for (k, v) in &self.rules {
            if find_rule(k).map(|r| r.id) == Some(rule.id) {
                if v.eq_ignore_ascii_case("off") {
                    return RuleSetting::Off;
                }
                if let Some(l) = Level::parse(v) {
                    return RuleSetting::Level(l);
                }
            }
        }
        RuleSetting::Level(rule.default_level)
    }

    /// The kind of a configured custom sink that `callee` matches.
    pub fn custom_sink(&self, callee: &str) -> Option<SinkKind> {
        self.sinks.iter().find_map(|entry| {
            let (name, kind) = split_sink_entry(entry);
            matches_pattern(name, callee).then_some(kind)
        })
    }

    /// True if `callee` registers a server handler (a configured `listeners` entry).
    pub fn is_listener(&self, callee: &str) -> bool {
        self.listeners
            .iter()
            .any(|n| matches_pattern(n.trim(), callee))
    }

    /// True if `callee` is a configured decoder (see [`Config::decoders`]).
    pub fn is_decoder(&self, callee: &str) -> bool {
        self.decoders
            .iter()
            .any(|n| matches_pattern(n.trim(), callee))
    }

    /// True if `callee` (e.g. `Guard.number`, `isValid`) matches a configured validator.
    pub fn is_validator(&self, callee: &str) -> bool {
        matches_name_list(&self.validators, callee)
    }

    pub fn is_rate_limiter(&self, callee: &str) -> bool {
        matches_name_list(&self.rate_limiters, callee)
    }
}

/// What a custom sink needs from a client value before it is safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkKind {
    /// A lower and an upper bound (or a lookup in a server table).
    Bounded,
    /// A check that rejects values <= 0 (a charge: a negative amount pays out).
    Decrease,
    /// Any client value is a bug (damage, a grant).
    Always,
}

/// `name=kind` -> (`name`, kind); an unknown kind counts as part of the name
/// (rejected when the config is validated).
fn split_sink_entry(entry: &str) -> (&str, SinkKind) {
    match entry.trim().rsplit_once('=') {
        Some((n, k)) => match k.trim() {
            "decrease" => (n.trim(), SinkKind::Decrease),
            "always" => (n.trim(), SinkKind::Always),
            _ => (n.trim(), SinkKind::Bounded),
        },
        None => (entry.trim(), SinkKind::Bounded),
    }
}

/// Matches a callee against a configured pattern: `.` and `:` are the same,
/// `*` matches any text, and a plain name (no `.`, `:` or `*`) matches the
/// callee's last segment.
pub(crate) fn matches_pattern(pattern: &str, callee: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    let callee = callee.replace(':', ".");
    let pattern = pattern.replace(':', ".");
    if !pattern.contains(['.', '*']) {
        return pattern == last_segment(&callee);
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut rest = callee.as_str();
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(part) {
                Some(r) => rest = r,
                None => return false,
            }
        } else if i == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
    }
    rest.is_empty()
}

/// A configured name matches when it equals the full callee text, or when it
/// has no `.`/`:` and equals the callee's last segment.
fn matches_name_list(list: &[String], callee: &str) -> bool {
    let last = last_segment(callee);
    list.iter().any(|n| {
        let n = n.trim();
        n == callee
            || (!n.contains(['.', ':']) && n == last)
            || n.replace(':', ".") == callee.replace(':', ".")
    })
}

/// Last `.`/`:`-separated segment of a callee path.
pub fn last_segment(callee: &str) -> &str {
    callee.rsplit(['.', ':']).next().unwrap_or(callee)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_config() {
        let cfg = Config::from_toml_str(
            r#"
validators = ["Guard.number", "isValidItem"]
rate_limiters = ["RateLimit:check"]
exclude = ["**/Vendor/**"]
include_client = false
[rules]
RL005 = "off"
unvalidated-argument = "error"
"#,
        )
        .unwrap();
        assert_eq!(cfg.rule_setting("RL005"), RuleSetting::Off);
        assert_eq!(cfg.rule_setting("RL001"), RuleSetting::Level(Level::Error));
        assert_eq!(
            cfg.rule_setting("RL002"),
            RuleSetting::Level(Level::Warning)
        );
        assert!(cfg.is_validator("Guard.number"));
        assert!(cfg.is_validator("Shared.isValidItem"));
        assert!(!cfg.is_validator("Other.number"));
        assert!(cfg.is_rate_limiter("RateLimit.check"));
    }

    #[test]
    fn rojo_project_is_relative_to_the_config_file() {
        let dir = std::env::temp_dir().join(format!("remotelint-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("remotelint.toml");
        std::fs::write(
            &file,
            "rojo_project = \"place.project.json\"
",
        )
        .unwrap();
        let cfg = Config::from_file(&file).unwrap();
        assert_eq!(
            cfg.rojo_project.as_deref().map(Path::new),
            Some(dir.join("place.project.json").as_path())
        );
        // Absolute paths are kept.
        let abs = dir.join("abs.project.json");
        let toml = format!(
            "rojo_project = {:?}
",
            abs.to_string_lossy()
        );
        std::fs::write(&file, toml).unwrap();
        let cfg = Config::from_file(&file).unwrap();
        assert_eq!(
            cfg.rojo_project.as_deref().map(Path::new),
            Some(abs.as_path())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sinks_and_listeners() {
        let cfg = Config::from_toml_str(
            r#"
sinks = ["removeMoney=decrease", "*.damage=always", "Economy:add", "Combat.hit*"]
listeners = ["NetworkGuard.Listen", "listen"]
"#,
        )
        .unwrap();
        assert_eq!(cfg.custom_sink("removeMoney"), Some(SinkKind::Decrease));
        assert_eq!(
            cfg.custom_sink("Shop.removeMoney"),
            Some(SinkKind::Decrease)
        );
        assert_eq!(cfg.custom_sink("combat:damage"), Some(SinkKind::Always));
        assert_eq!(cfg.custom_sink("damage"), None);
        assert_eq!(cfg.custom_sink("Economy.add"), Some(SinkKind::Bounded));
        assert_eq!(cfg.custom_sink("Other.add"), None);
        assert_eq!(cfg.custom_sink("Combat.hitPlayer"), Some(SinkKind::Bounded));
        assert!(cfg.is_listener("NetworkGuard.Listen"));
        assert!(cfg.is_listener("Net:listen"));
        assert!(!cfg.is_listener("NetworkGuard.Other"));
        let cfg = Config::from_toml_str("decoders = [\"Codec.read*\", \"unpackPacket\"]").unwrap();
        assert!(cfg.is_decoder("Codec.readPacket"));
        assert!(cfg.is_decoder("Net:unpackPacket"));
        assert!(!cfg.is_decoder("Codec.write"));
        assert!(Config::from_toml_str("sinks = [\"x=sometimes\"]").is_err());
    }

    #[test]
    fn rejects_bad_config() {
        assert!(Config::from_toml_str("[rules]\nRL999 = \"off\"").is_err());
        assert!(Config::from_toml_str("[rules]\nRL001 = \"loud\"").is_err());
        assert!(Config::from_toml_str("unknown_key = 1").is_err());
    }
}
