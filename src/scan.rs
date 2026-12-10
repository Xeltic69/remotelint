//! Recursive file discovery for Rojo-style layouts.

use crate::analyze::{FileReport, Finding, ParseFailure, lint_source};
use crate::config::Config;
use crate::rojo::{Context, RojoProject, find_project, locate, plain_display};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Directory names (case-insensitive) that only contain client code in common
/// Rojo / Studio layouts. Files under them are skipped unless `include_client`.
pub const CLIENT_DIRS: &[&str] = &[
    "client",
    "clients",
    "starterplayer",
    "starterplayerscripts",
    "startercharacterscripts",
    "startergui",
    "starterpack",
    "replicatedfirst",
];

/// Third-party / generated directories that are always skipped.
pub const VENDOR_DIRS: &[&str] = &[
    "packages",
    "devpackages",
    "serverpackages",
    "_index",
    "node_modules",
    "roblox_packages",
    ".git",
    "target",
];

/// Aggregated result of a scan.
#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub files_scanned: usize,
    pub files_skipped_client: usize,
    pub handlers: usize,
    pub unresolved_handlers: usize,
    pub parse_failures: Vec<ParseFailure>,
    /// Rojo project files used for client/server classification.
    pub rojo_projects: Vec<String>,
    /// Problems with a Rojo project file (the scan falls back to heuristics).
    pub warnings: Vec<String>,
}

fn is_luau(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("lua") | Some("luau")
    )
}

/// True if a path (relative to the scan root) looks client-only.
pub fn is_client_path(rel: &Path, extra_dirs: &[String]) -> bool {
    let name = rel
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".client.lua") || name.ends_with(".client.luau") {
        return true;
    }
    // A Script (`*.server.lua(u)`) runs wherever it is mounted when its
    // RunContext is Server or Legacy in a server container, so a folder name
    // never makes it client code.
    if name.ends_with(".server.lua") || name.ends_with(".server.luau") {
        return false;
    }
    let comps: Vec<String> = rel
        .parent()
        .into_iter()
        .flat_map(|p| p.components())
        .filter_map(|c| c.as_os_str().to_str())
        .map(str::to_ascii_lowercase)
        .collect();
    comps.iter().any(|c| {
        CLIENT_DIRS.contains(&c.as_str()) || extra_dirs.iter().any(|d| d.eq_ignore_ascii_case(c))
    })
}

fn file_name_lower(rel: &Path) -> String {
    rel.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Client/server decision for one file. A Rojo project mapping wins over the
/// folder-name heuristics; `*.client.lua(u)` is always client and
/// `*.server.lua(u)` is never skipped (a Script can run where it is mounted
/// when its RunContext is Server).
fn is_client_file(rel: &Path, ctx: Option<Context>, extra_dirs: &[String]) -> bool {
    let name = file_name_lower(rel);
    let server_name = name.ends_with(".server.lua") || name.ends_with(".server.luau");
    match ctx {
        Some(Context::Client) => !server_name,
        Some(Context::Server) => name.ends_with(".client.lua") || name.ends_with(".client.luau"),
        _ => is_client_path(rel, extra_dirs),
    }
}

/// The Rojo project to use for `root`, honouring the config.
pub fn project_for(root: &Path, cfg: &Config) -> Result<Option<RojoProject>, String> {
    if cfg.ignore_rojo_project {
        return Ok(None);
    }
    let file = match &cfg.rojo_project {
        Some(f) => Some(locate(Path::new(f)).unwrap_or_else(|| PathBuf::from(f))),
        None => find_project(root),
    };
    file.map(|f| RojoProject::load(&f)).transpose()
}

fn is_vendor_dir(name: &str) -> bool {
    VENDOR_DIRS.contains(&name.to_ascii_lowercase().as_str())
}

fn build_excludes(cfg: &Config) -> GlobSet {
    let mut b = GlobSetBuilder::new();
    for g in &cfg.exclude {
        if let Ok(glob) = Glob::new(g) {
            b.add(glob);
        }
    }
    b.build().unwrap_or_else(|_| GlobSet::empty())
}

/// Path string used in reports: relative to `root`, with `/` separators.
fn display_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.is_empty() {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        s
    }
}

/// Collect the Luau files to lint under `root` (a file or a directory).
/// Returns `(files, skipped_client_count)`.
/// A Rojo project maps folders to client or server services (see [`crate::rojo`]).
pub fn collect_files(
    root: &Path,
    cfg: &Config,
    project: Option<&RojoProject>,
) -> (Vec<PathBuf>, usize) {
    if root.is_file() {
        return (vec![root.to_path_buf()], 0);
    }
    let canon_root = project.and_then(|_| std::fs::canonicalize(root).ok());
    let excludes = build_excludes(cfg);
    let mut files = Vec::new();
    let mut skipped = 0;
    let walker = walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !(e.file_type().is_dir() && is_vendor_dir(&e.file_name().to_string_lossy()))
        });
    for entry in walker.filter_map(Result::ok) {
        let path = entry.path();
        if !entry.file_type().is_file() || !is_luau(path) {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        if excludes.is_match(rel) {
            continue;
        }
        let ctx = match (project, &canon_root) {
            (Some(p), Some(c)) => p.context_of(&c.join(rel)),
            _ => None,
        };
        if !cfg.include_client && is_client_file(rel, ctx, &cfg.client_dirs) {
            skipped += 1;
            continue;
        }
        files.push(path.to_path_buf());
    }
    (files, skipped)
}

/// Lint every Luau file under the given roots.
pub fn lint_paths(roots: &[PathBuf], cfg: &Config) -> Report {
    let mut report = Report::default();
    for root in roots {
        let base = if root.is_file() {
            root.parent().unwrap_or(Path::new("")).to_path_buf()
        } else {
            root.clone()
        };
        let project = match project_for(root, cfg) {
            Ok(p) => p,
            Err(e) => {
                report.warnings.push(e);
                None
            }
        };
        if let Some(p) = &project {
            let shown = plain_display(&p.file);
            if !report.rojo_projects.contains(&shown) {
                report.rojo_projects.push(shown);
            }
        }
        let (files, skipped) = collect_files(root, cfg, project.as_ref());
        report.files_skipped_client += skipped;
        for file in files {
            let shown = display_path(&base, &file);
            let source = match std::fs::read(&file) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) => {
                    report.parse_failures.push(ParseFailure {
                        path: shown,
                        message: format!("cannot read file: {e}"),
                    });
                    continue;
                }
            };
            report.files_scanned += 1;
            match lint_source(&source, &shown, cfg) {
                Ok(FileReport {
                    findings,
                    handlers,
                    unresolved_handlers,
                }) => {
                    report.findings.extend(findings);
                    report.handlers += handlers;
                    report.unresolved_handlers += unresolved_handlers;
                }
                Err(e) => report.parse_failures.push(e),
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_paths() {
        let none: Vec<String> = vec![];
        assert!(is_client_path(Path::new("src/client/init.lua"), &none));
        assert!(is_client_path(
            Path::new("src/shared/Foo.client.luau"),
            &none
        ));
        assert!(is_client_path(
            Path::new("StarterPlayer/StarterPlayerScripts/x.lua"),
            &none
        ));
        assert!(!is_client_path(
            Path::new("src/server/init.server.lua"),
            &none
        ));
        // Server Scripts are never skipped by folder names (heuristic mode).
        assert!(!is_client_path(Path::new("src/client/X.server.lua"), &none));
        assert!(!is_client_path(
            Path::new("src/shared/client/E.server.luau"),
            &["shared".to_string()]
        ));
        assert!(!is_client_file(
            Path::new("src/client/X.server.lua"),
            Some(Context::Shared),
            &none
        ));
        assert!(!is_client_path(
            Path::new("src/shared/ClientUtil.lua"),
            &none
        ));
        assert!(is_client_path(
            Path::new("src/ui/x.lua"),
            &["UI".to_string()]
        ));
    }

    #[test]
    fn rojo_context_overrides_heuristics() {
        let none: Vec<String> = vec![];
        let gui = Path::new("src/gui/Menu.lua");
        assert!(!is_client_file(gui, None, &none));
        assert!(is_client_file(gui, Some(Context::Client), &none));
        assert!(!is_client_file(
            Path::new("src/gui/Hud.server.lua"),
            Some(Context::Client),
            &none
        ));
        let srv = Path::new("src/client/Remotes.lua");
        assert!(is_client_file(srv, None, &none));
        assert!(!is_client_file(srv, Some(Context::Server), &none));
        assert!(is_client_file(
            Path::new("src/server/x.client.lua"),
            Some(Context::Server),
            &none
        ));
        assert!(is_client_file(srv, Some(Context::Shared), &none));
    }
}
