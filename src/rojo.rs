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

/// Default project file names in lookup order, as in Rojo's
/// `DEFAULT_PROJECT_NAMES` (rojo `src/project.rs`).
pub const DEFAULT_PROJECT_NAMES: [&str; 2] = ["default.project.json", "default.project.jsonc"];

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
            .map_err(|e| format!("cannot read {}: {e}", plain_display(file)))?;
        let base = file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        RojoProject::from_json_str(&text, base, file)
    }

    /// Parse project JSON whose `$path`s are relative to `base`. Like Rojo,
    /// comments, trailing commas (JSONC) and a leading UTF-8 BOM are accepted.
    pub fn from_json_str(text: &str, base: &Path, file: &Path) -> Result<RojoProject, String> {
        let v: Value = serde_json::from_str(&jsonc_to_json(text))
            .map_err(|e| format!("{}: invalid Rojo project JSON: {e}", plain_display(file)))?;
        let tree = v
            .get("tree")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("{}: Rojo project has no `tree` object", plain_display(file)))?;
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
        && !p.ends_with(".project.jsonc")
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

std::thread_local! {
    /// Set by [`with_display_dir`] for the scan running on this thread.
    static DISPLAY_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `f` (a scan on this thread) with Rojo project paths in the report
/// (`rojo_projects`) and in warnings shown relative to `dir` instead of the
/// current directory. A program whose current directory is not the scanned
/// folder (the desktop app, started from a file manager) uses this to write
/// the same report as `cd <dir> && remotelint ...`, without absolute paths
/// that name the user's home folder.
pub fn with_display_dir<R>(dir: &Path, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let old = self.0.take();
            DISPLAY_DIR.with(|d| *d.borrow_mut() = old);
        }
    }
    let old = DISPLAY_DIR.with(|d| d.borrow_mut().replace(dir.to_path_buf()));
    let _restore = Restore(old);
    f()
}

/// Project file path for reports and messages: relative to the current
/// directory (or the [`with_display_dir`] folder) when possible,
/// `/`-separated, without the Windows verbatim prefix (`\\?\C:\...` as
/// returned by `canonicalize`).
pub(crate) fn plain_display(file: &Path) -> String {
    let dir = DISPLAY_DIR.with(|d| d.borrow().clone());
    let rel = dir
        .map_or_else(std::env::current_dir, Ok)
        .ok()
        .and_then(|d| std::fs::canonicalize(d).ok())
        .and_then(|d| {
            std::fs::canonicalize(file)
                .ok()?
                .strip_prefix(&d)
                .ok()
                .map(Path::to_path_buf)
        })
        .unwrap_or_else(|| file.to_path_buf());
    let s = rel.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").map(str::to_string).unwrap_or(s)
}

/// Rojo-style project lookup for a user-given path: a file is used as is, a
/// directory yields its first [`DEFAULT_PROJECT_NAMES`] file (Rojo
/// `Project::load_fuzzy`). `None` when nothing is found.
pub fn locate(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if !path.is_dir() {
        return None;
    }
    DEFAULT_PROJECT_NAMES
        .iter()
        .map(|n| path.join(n))
        .find(|c| c.is_file())
}

/// Strip a leading BOM, `//` and `/* */` comments and trailing commas outside
/// strings, so JSONC parses as JSON. Line numbers are preserved.
fn jsonc_to_json(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    let mut in_str = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 1;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match (c, chars.get(i + 1)) {
            ('"', _) => {
                in_str = true;
                out.push(c);
                i += 1;
            }
            ('/', Some('/')) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                i += 2;
                while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                    if chars[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                i += 2;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    // Trailing commas: `,` followed only by whitespace before `}` or `]`.
    let mut in_str = false;
    let mut escaped = false;
    for k in 0..out.len() {
        let c = out[k];
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
        } else if c == ','
            && matches!(
                out[k + 1..].iter().find(|ch| !ch.is_whitespace()),
                Some('}') | Some(']')
            )
        {
            out[k] = ' ';
        }
    }
    out.into_iter().collect()
}

/// Look for `default.project.json` / `default.project.jsonc` in `start` and
/// its ancestors, stopping at the first directory that contains `.git` (the
/// repository root).
/// Whether the configured project file (`--project` or `rojo_project`; a
/// directory means its default.project.json(c)) is the same file as `file`.
pub fn same_project_file(configured: &Path, file: &Path) -> bool {
    let a = locate(configured).unwrap_or_else(|| configured.to_path_buf());
    match (a.canonicalize(), file.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == file,
    }
}

/// The warning for a project file given as a scan path while another one is
/// configured: the CLI and the desktop app report the same text.
pub fn own_project_warning(file: &Path, configured: &str) -> String {
    format!(
        "{} is scanned with its own project file; the project from --project or rojo_project ({configured}) applies to the other paths only",
        file.display()
    )
}

pub fn find_project(start: &Path) -> Option<PathBuf> {
    let start = std::fs::canonicalize(start).ok()?;
    let mut dir = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start
    };
    loop {
        if let Some(candidate) = DEFAULT_PROJECT_NAMES
            .iter()
            .map(|n| dir.join(n))
            .find(|c| c.is_file())
        {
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
    fn display_dir_overrides_the_current_directory() {
        let game = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/rojo-game");
        let file = game.join(DEFAULT_PROJECT_NAMES[0]);
        assert_eq!(
            with_display_dir(&game, || plain_display(&file)),
            DEFAULT_PROJECT_NAMES[0]
        );
        // Nested calls restore the outer folder; afterwards the current
        // directory (the crate root under `cargo test`) is used again.
        let outer = with_display_dir(&game, || {
            with_display_dir(&game.join("src"), || ());
            plain_display(&file)
        });
        assert_eq!(outer, DEFAULT_PROJECT_NAMES[0]);
        assert_eq!(
            plain_display(&file),
            "examples/rojo-game/default.project.json"
        );
    }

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

    #[test]
    fn jsonc_comments_trailing_commas_and_bom() {
        // Rojo parses project files as JSONC (rojo src/json.rs, jsonc_parser).
        let text = "\u{feff}{\n  // comment\n  \"name\": \"a // not a comment\",\n  /* block\n */ \"tree\": { \"$className\": \"DataModel\", },\n}";
        let p = RojoProject::from_json_str(text, Path::new("."), Path::new("x.project.jsonc"));
        assert!(p.is_ok(), "{p:?}");
        let v: Value = serde_json::from_str(&jsonc_to_json(text)).unwrap();
        assert_eq!(v["name"], "a // not a comment");
        assert_eq!(jsonc_to_json("[\"a\\\",\" , ]"), "[\"a\\\",\"   ]");
    }

    #[test]
    fn locate_accepts_directories_and_jsonc() {
        let dir = std::env::temp_dir().join(format!("remotelint-locate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(locate(&dir), None);
        std::fs::write(dir.join("default.project.jsonc"), "{}").unwrap();
        assert_eq!(locate(&dir), Some(dir.join("default.project.jsonc")));
        std::fs::write(dir.join(".git"), "").unwrap();
        assert_eq!(
            find_project(&dir).map(|p| p.file_name().unwrap().to_owned()),
            Some("default.project.jsonc".into())
        );
        std::fs::write(dir.join("default.project.json"), "{}").unwrap();
        assert_eq!(locate(&dir), Some(dir.join("default.project.json")));
        assert_eq!(locate(&dir.join("missing.project.json")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn errors_show_plain_paths() {
        let e = RojoProject::from_json_str(
            "{",
            Path::new("."),
            Path::new(r"\\?\C:\p\default.project.json"),
        )
        .unwrap_err();
        assert!(e.starts_with("C:/p/default.project.json: invalid"), "{e}");
    }
}
