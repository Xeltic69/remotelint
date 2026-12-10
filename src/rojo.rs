//! Client/server classification from a Rojo project file (`*.project.json`).
//!
//! Rojo project format (v7): <https://rojo.space/docs/v7/project-format/>.
//! The `tree` is an Instance Description; keys that do not start with `$` are
//! child instances, `$className` names the class and `$path` is a filesystem
//! path relative to the folder that contains the project file. `$path` may also
//! be an object `{ "optional": "<path>" }` (Rojo `PathNode::Optional`).
//!
//! Only place projects (root `$className` = `DataModel`) are classified. The
//! service under which a `$path` is mounted decides where its scripts run:
//! `StarterPlayer` (incl. `StarterPlayerScripts`, `StarterCharacterScripts`),
//! `StarterGui`, `StarterPack` and `ReplicatedFirst` are client-side;
//! `ServerScriptService` and `ServerStorage` are server-side; everything else
//! (`ReplicatedStorage`, `Workspace`, ...) is shared and falls back to the
//! folder-name heuristics.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Default project file name looked up by Rojo and by remotelint.
pub const DEFAULT_PROJECT_FILE: &str = "default.project.json";

/// Where the scripts mounted from a `$path` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    Client,
    Server,
    Shared,
}

/// Services whose descendants only run on the client.
const CLIENT_SERVICES: &[&str] = &[
    "StarterPlayer",
    "StarterGui",
    "StarterPack",
    "ReplicatedFirst",
];
/// Services whose descendants are never replicated to clients.
const SERVER_SERVICES: &[&str] = &["ServerScriptService", "ServerStorage"];

/// A loaded project: canonical `$path` locations with their context.
#[derive(Debug, Clone)]
pub struct RojoProject {
    /// The project file as given / found.
    pub file: PathBuf,
    /// `(canonical path, context)` for every `$path` that exists on disk.
    pub mappings: Vec<(PathBuf, Context)>,
}

impl RojoProject {
    /// Parse a project file. `$path` entries that do not exist are ignored.
    pub fn load(file: &Path) -> Result<RojoProject, String> {
        let text = std::fs::read_to_string(file)
            .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let base = file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        RojoProject::from_json_str(&text, base, file)
    }

    /// Parse project JSON whose `$path`s are relative to `base`.
    pub fn from_json_str(text: &str, base: &Path, file: &Path) -> Result<RojoProject, String> {
        let v: Value = serde_json::from_str(text)
            .map_err(|e| format!("{}: invalid Rojo project JSON: {e}", file.display()))?;
        let tree = v
            .get("tree")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("{}: Rojo project has no `tree` object", file.display()))?;
        let mut mappings = Vec::new();
        let is_place = tree.get("$className").and_then(Value::as_str) == Some("DataModel");
        if is_place {
            for (name, child) in tree {
                if name.starts_with('$') {
                    continue;
                }
                let class = class_of(name, child);
                let ctx = if CLIENT_SERVICES.contains(&class) {
                    Context::Client
                } else if SERVER_SERVICES.contains(&class) {
                    Context::Server
                } else {
                    Context::Shared
                };
                collect(child, ctx, base, &mut mappings);
            }
        }
        // Longest (most specific) mount first.
        mappings.sort_by_key(|(p, _)| std::cmp::Reverse(p.components().count()));
        Ok(RojoProject {
            file: file.to_path_buf(),
            mappings,
        })
    }

    /// Context of a canonical file path: the most specific `$path` that
    /// contains it, or `None` when the file is not mounted by the project.
    pub fn context_of(&self, canonical_file: &Path) -> Option<Context> {
        self.mappings
            .iter()
            .find(|(p, _)| canonical_file.starts_with(p))
            .map(|(_, c)| *c)
    }
}

fn class_of<'a>(name: &'a str, node: &'a Value) -> &'a str {
    node.get("$className")
        .and_then(Value::as_str)
        .unwrap_or(name)
}

fn path_of(node: &Value) -> Option<&str> {
    match node.get("$path")? {
        Value::String(s) => Some(s),
        Value::Object(o) => o.get("optional").and_then(Value::as_str),
        _ => None,
    }
}

fn collect(node: &Value, ctx: Context, base: &Path, out: &mut Vec<(PathBuf, Context)>) {
    let Some(obj) = node.as_object() else { return };
    if let Some(p) = path_of(node)
        // Nested project files are not followed.
        && !p.ends_with(".project.json")
        && let Ok(canon) = std::fs::canonicalize(base.join(p))
    {
        out.push((canon, ctx));
    }
    for (name, child) in obj {
        if !name.starts_with('$') {
            collect(child, ctx, base, out);
        }
    }
}

/// Look for `default.project.json` in `start` and its ancestors, stopping at
/// the first directory that contains `.git` (the repository root).
pub fn find_project(start: &Path) -> Option<PathBuf> {
    let start = std::fs::canonicalize(start).ok()?;
    let mut dir = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start
    };
    loop {
        let candidate = dir.join(DEFAULT_PROJECT_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
        if dir.join(".git").exists() {
            return None;
        }
        dir = dir.parent()?.to_path_buf();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_services() {
        let dir = std::env::temp_dir().join(format!("remotelint-rojo-{}", std::process::id()));
        for d in ["gui", "srv", "shared", "first", "opt"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let json = r#"{
          "name": "t",
          "tree": {
            "$className": "DataModel",
            "ReplicatedStorage": { "Shared": { "$path": "shared" } },
            "ServerScriptService": { "$path": "srv" },
            "StarterPlayer": { "StarterPlayerScripts": { "Gui": { "$path": "gui" } } },
            "First": { "$className": "ReplicatedFirst", "$path": "first" },
            "ServerStorage": { "Opt": { "$path": { "optional": "opt" } }, "Missing": { "$path": "nope" } }
          }
        }"#;
        let p = RojoProject::from_json_str(json, &dir, Path::new("t.project.json")).unwrap();
        let c = |d: &str| p.context_of(&std::fs::canonicalize(dir.join(d)).unwrap().join("x.lua"));
        assert_eq!(c("gui"), Some(Context::Client));
        assert_eq!(c("first"), Some(Context::Client));
        assert_eq!(c("srv"), Some(Context::Server));
        assert_eq!(c("opt"), Some(Context::Server));
        assert_eq!(c("shared"), Some(Context::Shared));
        assert_eq!(p.mappings.len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_place_projects_are_not_classified() {
        let json = r#"{ "name": "lib", "tree": { "$path": "src" } }"#;
        let p = RojoProject::from_json_str(json, Path::new("."), Path::new("x")).unwrap();
        assert!(p.mappings.is_empty());
        assert!(RojoProject::from_json_str("{}", Path::new("."), Path::new("x")).is_err());
    }
}
