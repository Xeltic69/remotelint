//! Recursive file discovery for Rojo-style layouts and place/model files.

use crate::analyze::{Finding, ParseFailure, ScriptRef, lint_source_in};
use crate::config::Config;
use crate::modules::{ModCtx, ModuleIndex, script_path};
use crate::place::{self, PlaceScript, Role, is_place_file};
use crate::rojo::{Context, RojoProject, find_project, locate, plain_display};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Serialize;
use std::collections::HashMap;
use std::ops::ControlFlow;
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
    /// Test and spec scripts of vendored libraries (see [`is_vendored_test`]).
    pub files_skipped_vendored_tests: usize,
    pub handlers: usize,
    pub unresolved_handlers: usize,
    pub parse_failures: Vec<ParseFailure>,
    /// Rojo project files used for client/server classification.
    pub rojo_projects: Vec<String>,
    /// Problems with a Rojo project file (the scan falls back to heuristics).
    pub warnings: Vec<String>,
    /// Place/model files (`.rbxl`, `.rbxm`, `.rbxlx`, `.rbxmx`) decoded;
    /// their scripts count in `files_scanned` / `files_skipped_client`.
    pub place_files: usize,
    /// Place/model files found in a directory that uses a Rojo project and
    /// therefore not scanned (usually a `rojo build` output of the same code).
    pub place_files_skipped: usize,
    /// Scripts that mention remotes (`RemoteEvent`, `FireClient`, ...).
    pub files_mentioning_remotes: usize,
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
    project_for_root(root, None, cfg)
}

/// Like [`project_for`]; `named` is a project file given for this root only
/// (`remotelint game.project.json`), which wins over the config.
fn project_for_root(
    root: &Path,
    named: Option<&Path>,
    cfg: &Config,
) -> Result<Option<RojoProject>, String> {
    if cfg.ignore_rojo_project {
        return Ok(None);
    }
    let file = match (named, &cfg.rojo_project) {
        (Some(f), _) => Some(f.to_path_buf()),
        (None, Some(f)) => Some(locate(Path::new(f)).unwrap_or_else(|| PathBuf::from(f))),
        (None, None) => find_project(root),
    };
    file.map(|f| RojoProject::load(&f)).transpose()
}

fn is_vendor_dir(name: &str) -> bool {
    VENDOR_DIRS.contains(&name.to_ascii_lowercase().as_str())
}

/// Folder names of tests inside a library.
const TEST_DIRS: &[&str] = &["test", "tests", "spec", "specs", "__tests__"];

/// A folder below the scan root that holds a library of its own: it has a
/// `wally.toml` or `default.project.json`, or is a GitHub download named
/// `<repo>-main` / `<repo>-master` (e.g. `Knit-main` copied into a game).
fn is_library_root(dir: &Path, name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with("-main")
        || l.ends_with("-master")
        || dir.join("wally.toml").is_file()
        || dir.join("default.project.json").is_file()
}

/// `rel` (relative to `root`) is a test or spec script of a vendored library:
/// a `test`/`tests`/`spec` folder or a `*.spec.lua(u)` / `*.test.lua(u)` file
/// below a library root ([`is_library_root`]) that is not the scan root
/// itself. Such scripts are not game code (their handlers exercise the
/// library) and are skipped.
pub fn is_vendored_test(root: &Path, rel: &Path) -> bool {
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let Some((file, dirs)) = parts.split_last() else {
        return false;
    };
    let file = file.to_ascii_lowercase();
    let test_file = [".spec.lua", ".spec.luau", ".test.lua", ".test.luau"]
        .iter()
        .any(|s| file.ends_with(s));
    let mut dir = root.to_path_buf();
    for (i, name) in dirs.iter().enumerate() {
        dir.push(name);
        if is_library_root(&dir, name) {
            return test_file
                || dirs[i + 1..]
                    .iter()
                    .any(|d| TEST_DIRS.contains(&d.to_ascii_lowercase().as_str()));
        }
    }
    false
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

/// `file` relative to its project root, with `/` separators: the nearest
/// folder with a `.git` from the file up to `base` (the scan root), else
/// `base`. Findings are graded by the folders of this path (benchmark, test,
/// example, vendored or reference code), so the grade is the same whether the
/// scan starts at the project or at a folder above it that holds several.
fn project_rel(base: &Path, file: &Path, cache: &mut HashMap<PathBuf, PathBuf>) -> String {
    let start = file.parent().unwrap_or(base).to_path_buf();
    let mut visited = Vec::new();
    let mut dir = start.clone();
    let root = loop {
        if let Some(r) = cache.get(&dir) {
            break r.clone();
        }
        visited.push(dir.clone());
        if dir.join(".git").exists() {
            break dir.clone();
        }
        match dir.parent() {
            Some(p) if dir != base && dir.starts_with(base) => dir = p.to_path_buf(),
            _ => break base.to_path_buf(),
        }
    };
    for v in visited {
        cache.insert(v, root.clone());
    }
    file.strip_prefix(&root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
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

/// Files found under one scan root.
#[derive(Debug, Default)]
pub struct Collected {
    /// Luau and place/model files to lint, in walk order.
    pub files: Vec<PathBuf>,
    /// Luau files skipped as client code.
    pub skipped_client: usize,
    /// Test and spec scripts of vendored libraries.
    pub skipped_vendored_tests: usize,
    /// Place/model files skipped because the root uses a Rojo project.
    pub skipped_place: usize,
}

/// Collect the Luau and place/model files to lint under `root` (a file or a
/// directory). A Rojo project maps folders to client or server services (see
/// [`crate::rojo`]); with a project, place/model files inside the directory
/// are counted in `skipped_place` instead (name them explicitly to scan them).
pub fn collect(root: &Path, cfg: &Config, project: Option<&RojoProject>) -> Collected {
    if root.is_file() {
        return Collected {
            files: vec![root.to_path_buf()],
            ..Collected::default()
        };
    }
    let canon_root = project.and_then(|_| std::fs::canonicalize(root).ok());
    let excludes = build_excludes(cfg);
    let mut out = Collected::default();
    let walker = walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !(e.file_type().is_dir() && is_vendor_dir(&e.file_name().to_string_lossy()))
        });
    for entry in walker.filter_map(Result::ok) {
        let path = entry.path();
        let place = is_place_file(path);
        if !entry.file_type().is_file() || !(place || is_luau(path)) {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        if excludes.is_match(rel) {
            continue;
        }
        if place {
            if project.is_some() {
                out.skipped_place += 1;
            } else {
                out.files.push(path.to_path_buf());
            }
            continue;
        }
        let ctx = match (project, &canon_root) {
            (Some(p), Some(c)) => p.context_of(&c.join(rel)),
            _ => None,
        };
        if !cfg.include_client && is_client_file(rel, ctx, &cfg.client_dirs) {
            out.skipped_client += 1;
            continue;
        }
        if is_vendored_test(root, rel) {
            out.skipped_vendored_tests += 1;
            continue;
        }
        out.files.push(path.to_path_buf());
    }
    out
}

/// Read and decode a place/model file in this process (see
/// [`place::extract_scripts`]).
pub fn decode_place_file(path: &Path) -> Result<Vec<PlaceScript>, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("cannot read file: {e}"))?
        .len();
    if size > place::MAX_PLACE_FILE_BYTES {
        return Err(format!(
            "file is larger than {} MiB",
            place::MAX_PLACE_FILE_BYTES / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read file: {e}"))?;
    place::extract_scripts(&bytes)
}

fn lint_place(
    file: &Path,
    shown: &str,
    cfg: &Config,
    decode: &dyn Fn(&Path) -> Result<Vec<PlaceScript>, String>,
    project_path: &str,
    report: &mut Report,
) {
    let scripts = match decode(file) {
        Ok(s) => s,
        Err(message) => {
            report.parse_failures.push(ParseFailure {
                path: shown.to_string(),
                instance: None,
                message: format!("place/model file not analysed: {message}"),
            });
            return;
        }
    };
    report.place_files += 1;
    let excludes = build_excludes(cfg);
    // Modules a script can `require` live in the same file.
    let index = ModuleIndex::from_scripts(
        scripts
            .iter()
            .filter(|s| place::classify(s, cfg) != Role::Vendor)
            .map(|s| (s.names.clone(), s.source.clone())),
    );
    for script in scripts {
        let instance = script.instance_path();
        if excludes.is_match(script.exclude_path()) {
            continue;
        }
        match place::classify(&script, cfg) {
            Role::Vendor => continue,
            Role::Client if !cfg.include_client => {
                report.files_skipped_client += 1;
                continue;
            }
            _ => {}
        }
        report.files_scanned += 1;
        suppression_warnings(
            &script.source,
            &crate::output::located(shown, Some(&instance)),
            report,
        );
        let ctx = ModCtx {
            index: &index,
            script: script
                .names
                .iter()
                .map(|n| n.to_ascii_lowercase())
                .collect(),
            rel: project_path.to_string(),
        };
        match lint_source_in(&script.source, shown, cfg, Some(&ctx)) {
            Ok(r) => {
                report.handlers += r.handlers;
                report.unresolved_handlers += r.unresolved_handlers;
                report.files_mentioning_remotes += usize::from(r.mentions_remotes);
                let lines: Vec<&str> = script.source.lines().collect();
                let mut seen: std::collections::HashMap<(String, u64), usize> =
                    std::collections::HashMap::new();
                let name = script.script_name();
                report.findings.extend(r.findings.into_iter().map(|mut f| {
                    let text = lines.get(f.line.wrapping_sub(1)).copied().unwrap_or("");
                    let hash = fingerprint_hash(&script.names, &f.rule_id, text);
                    let n = seen.entry((f.rule_id.clone(), hash)).or_insert(0);
                    *n += 1;
                    f.instance = Some(instance.clone());
                    f.script = Some(ScriptRef {
                        name: name.clone(),
                        fingerprint: format!("{hash:016x}:{n}"),
                    });
                    f
                }));
            }
            Err(mut e) => {
                e.instance = Some(instance);
                report.parse_failures.push(e);
            }
        }
    }
}

/// Adds a warning for every malformed `remotelint-ignore` comment, so that a
/// typo in a rule ID is visible instead of silently suppressing nothing.
fn suppression_warnings(source: &str, shown: &str, report: &mut Report) {
    if !source.contains("remotelint-ignore") {
        return;
    }
    for p in crate::suppress::Suppressions::parse(source).problems() {
        report.warnings.push(format!(
            "{shown}:{}: suppression comment: {}",
            p.line, p.message
        ));
    }
}

/// FNV-1a (64 bit) over the script's instance names, the rule id and the
/// finding's source line without whitespace. Like GitHub's own
/// `primaryLocationLineHash` (github/codeql-action `src/fingerprints.ts`) it
/// survives edits to other lines; unlike it, it is computed from the script
/// instead of the bytes of the place file, so findings in different scripts
/// get different fingerprints.
fn fingerprint_hash(names: &[String], rule_id: &str, line: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        // Field separator, so that ("ab", "c") and ("a", "bc") differ.
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for n in names {
        eat(n.as_bytes());
    }
    eat(rule_id.as_bytes());
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    eat(compact.as_bytes());
    h
}

/// Lint every Luau and place/model file under the given roots. Place and
/// model files are decoded in this process ([`decode_place_file`]).
pub fn lint_paths(roots: &[PathBuf], cfg: &Config) -> Report {
    lint_paths_with_decoder(roots, cfg, &decode_place_file)
}

/// Like [`lint_paths`], with a custom place/model file decoder (the CLI
/// decodes each file in a child process so that a crafted file cannot abort
/// the scan).
pub fn lint_paths_with_decoder(
    roots: &[PathBuf],
    cfg: &Config,
    decode: &dyn Fn(&Path) -> Result<Vec<PlaceScript>, String>,
) -> Report {
    let roots: Vec<(PathBuf, Option<PathBuf>)> = roots.iter().map(|r| (r.clone(), None)).collect();
    lint_roots_with_decoder(&roots, cfg, decode)
}

/// Like [`lint_paths_with_decoder`], each root with an optional Rojo project
/// file of its own (`remotelint a/default.project.json b/game.project.json`
/// scans `a` with its project and `b` with its project). A root without one
/// uses `rojo_project` from the config or the project found next to it.
pub fn lint_roots_with_decoder(
    roots: &[(PathBuf, Option<PathBuf>)],
    cfg: &Config,
    decode: &dyn Fn(&Path) -> Result<Vec<PlaceScript>, String>,
) -> Report {
    lint_roots_with_progress(roots, cfg, decode, &mut |_| ControlFlow::Continue(()))
        .unwrap_or_default()
}

/// Progress of [`lint_roots_with_progress`], reported before each file.
#[derive(Debug, Clone, Copy)]
pub struct ScanProgress<'a> {
    /// Files finished so far.
    pub done: usize,
    /// Files to lint under all roots (place/model files count once).
    pub total: usize,
    /// The file about to be linted, as shown in the report.
    pub current: &'a str,
}

/// Like [`lint_roots_with_decoder`], calling `progress` before each file.
/// Returning [`ControlFlow::Break`] stops the scan; the result is then `None`.
/// The report is the same as [`lint_roots_with_decoder`]'s (the desktop app
/// uses this to show progress and to cancel).
pub fn lint_roots_with_progress(
    roots: &[(PathBuf, Option<PathBuf>)],
    cfg: &Config,
    decode: &dyn Fn(&Path) -> Result<Vec<PlaceScript>, String>,
    progress: &mut dyn FnMut(ScanProgress<'_>) -> ControlFlow<()>,
) -> Option<Report> {
    let mut report = Report::default();
    // First collect every root's files (so that the total is known), then
    // lint them in the same order.
    let mut planned: Vec<(PathBuf, Vec<PathBuf>)> = Vec::with_capacity(roots.len());
    for (root, named) in roots {
        let base = if root.is_file() {
            root.parent().unwrap_or(Path::new("")).to_path_buf()
        } else {
            root.clone()
        };
        // A place/model file named directly has no Rojo folders to classify.
        let project = match project_for_root(root, named.as_deref(), cfg) {
            _ if root.is_file() && is_place_file(root) => None,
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
        let found = collect(root, cfg, project.as_ref());
        report.files_skipped_client += found.skipped_client;
        report.files_skipped_vendored_tests += found.skipped_vendored_tests;
        report.place_files_skipped += found.skipped_place;
        planned.push((base, found.files));
    }
    let total = planned.iter().map(|(_, files)| files.len()).sum();
    let mut done = 0;
    for (base, files) in planned {
        // The scripts `require` can reach: the files of this root.
        let index = ModuleIndex::from_files(&base, &files);
        let mut roots_cache: HashMap<PathBuf, PathBuf> = HashMap::new();
        for file in files {
            let shown = display_path(&base, &file);
            let step = ScanProgress {
                done,
                total,
                current: &shown,
            };
            if progress(step).is_break() {
                return None;
            }
            done += 1;
            if is_place_file(&file) {
                let rel = project_rel(&base, &file, &mut roots_cache);
                lint_place(&file, &shown, cfg, decode, &rel, &mut report);
                continue;
            }
            let source = match std::fs::read(&file) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) => {
                    report.parse_failures.push(ParseFailure {
                        path: shown,
                        instance: None,
                        message: format!("cannot read file: {e}"),
                    });
                    continue;
                }
            };
            report.files_scanned += 1;
            suppression_warnings(&source, &shown, &mut report);
            let ctx = ModCtx {
                index: &index,
                script: script_path(&base, &file),
                rel: project_rel(&base, &file, &mut roots_cache),
            };
            match lint_source_in(&source, &shown, cfg, Some(&ctx)) {
                Ok(r) => {
                    report.files_mentioning_remotes += usize::from(r.mentions_remotes);
                    report.findings.extend(r.findings);
                    report.handlers += r.handlers;
                    report.unresolved_handlers += r.unresolved_handlers;
                }
                Err(e) => report.parse_failures.push(e),
            }
        }
    }
    Some(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_shipping_grade_does_not_depend_on_the_folder_the_scan_starts_at() {
        use crate::rules::Confidence;
        let base = std::env::temp_dir().join(format!("rl-projrel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // `samples/` holds a project (with a `.git`); the project has a
        // `reference/` folder of vendored games and its own game code.
        let proj = base.join("samples").join("proj");
        for d in [".git", "reference/g/src", "src"] {
            std::fs::create_dir_all(proj.join(d)).unwrap();
        }
        let code = "r.OnServerEvent:Connect(function(player, v)\n\tplayer.leaderstats.Coins.Value += v\nend)\n";
        std::fs::write(proj.join("reference/g/src/a.server.lua"), code).unwrap();
        std::fs::write(proj.join("src/b.server.lua"), code).unwrap();
        let grade = |root: &Path| -> Vec<(String, Confidence)> {
            let report = lint_paths(&[root.to_path_buf()], &Config::default());
            let mut out: Vec<(String, Confidence)> = report
                .findings
                .iter()
                .filter(|f| f.rule_id == "RL004")
                .map(|f| {
                    let name = f.path.rsplit('/').next().unwrap().to_string();
                    (name, f.confidence)
                })
                .collect();
            out.sort();
            out
        };
        let want = vec![
            ("a.server.lua".to_string(), Confidence::Low),
            ("b.server.lua".to_string(), Confidence::High),
        ];
        // From the project, from the folder above it (named `samples`) and
        // from the folder above that.
        assert_eq!(grade(&proj), want);
        assert_eq!(grade(&base.join("samples")), want);
        assert_eq!(grade(&base), want);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn vendored_library_tests() {
        let root = std::env::temp_dir().join(format!("rl-vendored-{}", std::process::id()));
        let lib = root.join("Vendor").join("Signal");
        std::fs::create_dir_all(lib.join("tests")).unwrap();
        std::fs::write(lib.join("wally.toml"), "[package]\n").unwrap();
        std::fs::create_dir_all(root.join("src").join("test")).unwrap();
        let rel = |p: &str| PathBuf::from(p);
        // `<repo>-main` download and a folder with its own wally.toml.
        assert!(is_vendored_test(
            &root,
            &rel("Vendor/Knit-main/test/server/T.server.luau")
        ));
        assert!(is_vendored_test(
            &root,
            &rel("Vendor/Signal/tests/R.server.luau")
        ));
        assert!(is_vendored_test(
            &root,
            &rel("Vendor/Signal/src/R.spec.luau")
        ));
        // The library's own code, and game code in a `test` folder, stay.
        assert!(!is_vendored_test(
            &root,
            &rel("Vendor/Signal/src/Signal.luau")
        ));
        assert!(!is_vendored_test(&root, &rel("src/test/Shop.server.luau")));
        assert!(!is_vendored_test(&root, &rel("src/Shop.spec.luau")));
        let _ = std::fs::remove_dir_all(&root);
    }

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

#[cfg(test)]
mod progress_tests {
    use super::*;

    fn example() -> Vec<(PathBuf, Option<PathBuf>)> {
        vec![(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/rojo-game"),
            None,
        )]
    }

    #[test]
    fn progress_counts_every_file_and_keeps_the_report() {
        let cfg = Config::default();
        let mut seen = Vec::new();
        let report = lint_roots_with_progress(&example(), &cfg, &decode_place_file, &mut |p| {
            seen.push((p.done, p.total, p.current.to_string()));
            ControlFlow::Continue(())
        })
        .unwrap();
        let plain = lint_roots_with_decoder(&example(), &cfg, &decode_place_file);
        assert_eq!(
            crate::output::to_json(&report),
            crate::output::to_json(&plain)
        );
        let total = seen[0].1;
        assert_eq!(seen.len(), total);
        assert_eq!(total, report.files_scanned + report.parse_failures.len());
        for (i, (done, t, current)) in seen.iter().enumerate() {
            assert_eq!((*done, *t), (i, total));
            assert!(current.ends_with(".luau") || current.ends_with(".lua"));
        }
    }

    #[test]
    fn break_cancels_the_scan() {
        let mut calls = 0;
        let report = lint_roots_with_progress(
            &example(),
            &Config::default(),
            &decode_place_file,
            &mut |_| {
                calls += 1;
                ControlFlow::Break(())
            },
        );
        assert!(report.is_none());
        assert_eq!(calls, 1);
    }
}
