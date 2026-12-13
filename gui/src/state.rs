//! UI-independent state of the desktop app: what to scan, filtering and
//! sorting the findings, the detail text and exports. Everything here is
//! unit-tested; the egui code in `app.rs` only displays it.

use remotelint::config::CONFIG_FILE_NAME;
use remotelint::rules::{Confidence, find_rule};
use remotelint::{Config, Finding, Level, Report, output};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// File extensions the app opens (Luau sources and Roblox place/model files).
pub const OPEN_EXTENSIONS: &[&str] = &["rbxl", "rbxlx", "rbxm", "rbxmx", "luau", "lua"];

/// How many recent paths are remembered.
pub const MAX_RECENT: usize = 8;

/// Larger source files are not shown in the detail pane.
pub const MAX_SNIPPET_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Settings kept between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Most recent first.
    pub recent: Vec<String>,
    /// Also scan client scripts (`--include-client`).
    pub include_client: bool,
}

impl Settings {
    /// Put `path` first in the recent list (no duplicates, at most
    /// [`MAX_RECENT`] entries).
    pub fn remember(&mut self, path: &Path) {
        let p = path.to_string_lossy().into_owned();
        self.recent.retain(|r| r != &p);
        self.recent.insert(0, p);
        self.recent.truncate(MAX_RECENT);
    }
}

/// `default.project.json`, `game.project.json`, `x.project.jsonc` (same test
/// as the CLI).
pub fn is_rojo_project_file(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".project.json") || n.ends_with(".project.jsonc")
    })
}

/// True for a file the app can scan (by extension) or a Rojo project file.
pub fn is_openable_file(p: &Path) -> bool {
    is_rojo_project_file(p)
        || p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| OPEN_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// What one scan of a chosen path does, worked out before the scan starts.
#[derive(Debug)]
pub struct ScanPlan {
    /// Roots for [`remotelint::lint_roots_with_progress`].
    pub roots: Vec<(PathBuf, Option<PathBuf>)>,
    pub config: Config,
    /// The `remotelint.toml` that was used, if any.
    pub config_file: Option<PathBuf>,
    /// Folder that report paths are relative to.
    pub base: PathBuf,
    /// Warnings the CLI adds before the scan's own (`report.warnings`).
    pub warnings: Vec<String>,
}

/// Plan a scan of `target` (a file or a folder) like
/// `cd <folder> && remotelint <target>` would: `remotelint.toml` in the
/// scanned folder (the file's folder for a file) is used if it exists, and a
/// Rojo project file as the target scans its folder with that project.
pub fn plan_scan(target: &Path, include_client: bool) -> Result<ScanPlan, String> {
    if !target.exists() {
        return Err(format!("not found: {}", target.display()));
    }
    let is_file = target.is_file();
    if is_file && !is_openable_file(target) {
        return Err(format!(
            "{} is not a file remotelint can scan (use .rbxl, .rbxlx, .rbxm, .rbxmx, .luau, .lua or a Rojo project file)",
            target.display()
        ));
    }
    let base = if is_file {
        target
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    } else {
        target.to_path_buf()
    };
    let config_path = base.join(CONFIG_FILE_NAME);
    let (mut config, config_file) = if config_path.is_file() {
        let cfg = Config::from_file(&config_path)
            .map_err(|e| format!("{}: {e}", config_path.display()))?;
        (cfg, Some(config_path))
    } else {
        (Config::default(), None)
    };
    if include_client {
        config.include_client = true;
    }
    // Like the CLI: a project file named in the config must exist and load.
    if !config.ignore_rojo_project
        && let Some(f) = &config.rojo_project
    {
        let path = Path::new(f);
        let Some(file) = remotelint::rojo::locate(path) else {
            return Err(format!(
                "Rojo project not found: {} (rojo_project in {CONFIG_FILE_NAME})",
                path.display()
            ));
        };
        remotelint::rojo::RojoProject::load(&file)?;
    }
    let mut warnings = Vec::new();
    let roots = if is_file && is_rojo_project_file(target) {
        if config.ignore_rojo_project {
            vec![(base.clone(), None)]
        } else {
            remotelint::rojo::RojoProject::load(target)?;
            // Like `cd <base> && remotelint <file>` with another project
            // named by `rojo_project`: the CLI warns (src/main.rs), so the
            // exported JSON must carry the same warning. Paths as the CLI
            // shows them there: relative to the scanned folder.
            if let Some(other) = &config.rojo_project
                && !remotelint::rojo::same_project_file(Path::new(other), target)
            {
                let file = target.file_name().map_or(target, Path::new);
                let shown = Path::new(other)
                    .strip_prefix(&base)
                    .map_or_else(|_| other.clone(), |p| p.to_string_lossy().into_owned());
                warnings.push(remotelint::rojo::own_project_warning(file, &shown));
            }
            vec![(base.clone(), Some(target.to_path_buf()))]
        }
    } else {
        vec![(target.to_path_buf(), None)]
    };
    Ok(ScanPlan {
        roots,
        config,
        config_file,
        base,
        warnings,
    })
}

/// Key of a script inside a place/model file in [`ScanSources`].
pub fn place_key(file: &Path, instance: &str) -> String {
    format!("{}\u{0}{instance}", normalize(file))
}

/// Path as a string with `/` separators and without `.` components, for
/// comparing paths built from walked directories (`MyGame.rbxlx`, opened by
/// a bare name) with paths built from report paths (`./MyGame.rbxlx`).
pub fn normalize(p: &Path) -> String {
    let p: PathBuf = p
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    p.to_string_lossy().replace('\\', "/")
}

/// The path to scan from files dropped on the window: the first one, and a
/// note for the status line when more were dropped (only one target is
/// scanned at a time).
pub fn dropped_target(paths: &[PathBuf]) -> Option<(PathBuf, Option<String>)> {
    let mut usable = paths.iter().filter(|p| !p.as_os_str().is_empty());
    let first = usable.next()?.clone();
    let rest = usable.count();
    let note = (rest > 0).then(|| {
        format!(
            "{} dropped: only {} is scanned (drop one file or folder at a time)",
            plural(rest + 1, "item"),
            first.display()
        )
    });
    Some((first, note))
}

/// Sources of the scripts decoded from place/model files during a scan,
/// keyed by [`place_key`] (Luau files are read from disk when shown).
pub type ScanSources = HashMap<String, String>;

/// Source text for the detail pane: the script inside a place/model file,
/// or the Luau file on disk.
pub fn source_of(f: &Finding, base: &Path, sources: &ScanSources) -> Result<String, String> {
    let file = base.join(&f.path);
    if let Some(instance) = &f.instance {
        return sources
            .get(&place_key(&file, instance))
            .cloned()
            .ok_or_else(|| "the script source is not available".to_string());
    }
    let size = std::fs::metadata(&file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?
        .len();
    if size > MAX_SNIPPET_FILE_BYTES {
        return Err("the file is too large to show".to_string());
    }
    std::fs::read(&file)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| format!("cannot read {}: {e}", file.display()))
}

/// The lines around `line` (1-based): `(line number, text)`, `context` lines
/// before and after. Empty if `line` is outside the source.
pub fn snippet(source: &str, line: usize, context: usize) -> Vec<(usize, String)> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let first = line.saturating_sub(context).max(1);
    let last = line.saturating_add(context);
    if line == 0 {
        return Vec::new();
    }
    let lines: Vec<(usize, String)> = source
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l))
        .skip(first - 1)
        .take_while(|(n, _)| *n <= last)
        .map(|(n, l)| (n, l.replace('\t', "    ")))
        .collect();
    if lines.iter().any(|(n, _)| *n == line) {
        lines
    } else {
        Vec::new()
    }
}

/// Column the findings table is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortColumn {
    Severity,
    Rule,
    Location,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub column: SortColumn,
    pub descending: bool,
}

impl Default for Sort {
    /// Most severe first.
    fn default() -> Self {
        Sort {
            column: SortColumn::Severity,
            descending: true,
        }
    }
}

impl Sort {
    /// A click on a column header: the same column flips the direction, a new
    /// column starts with severity descending and everything else ascending.
    pub fn click(&mut self, column: SortColumn) {
        if self.column == column {
            self.descending = !self.descending;
        } else {
            self.column = column;
            self.descending = column == SortColumn::Severity;
        }
    }
}

/// Which findings the table shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Rule IDs that are hidden.
    pub hidden_rules: BTreeSet<String>,
    /// Levels that are hidden.
    pub hidden_levels: BTreeSet<&'static str>,
    /// Case-insensitive text matched against message, location, rule,
    /// remote and argument.
    pub search: String,
    /// Findings below this confidence are hidden.
    pub min_confidence: Confidence,
}

impl Filter {
    pub fn is_active(&self) -> bool {
        !self.hidden_rules.is_empty()
            || !self.hidden_levels.is_empty()
            || !self.search.trim().is_empty()
            || self.min_confidence != Confidence::Low
    }

    pub fn rule_shown(&self, id: &str) -> bool {
        !self.hidden_rules.contains(id)
    }

    pub fn level_shown(&self, level: Level) -> bool {
        !self.hidden_levels.contains(level.as_str())
    }

    pub fn toggle_rule(&mut self, id: &str) {
        if !self.hidden_rules.remove(id) {
            self.hidden_rules.insert(id.to_string());
        }
    }

    pub fn toggle_level(&mut self, level: Level) {
        if !self.hidden_levels.remove(level.as_str()) {
            self.hidden_levels.insert(level.as_str());
        }
    }

    pub fn matches(&self, f: &Finding) -> bool {
        if !self.rule_shown(&f.rule_id)
            || !self.level_shown(f.level)
            || f.confidence < self.min_confidence
        {
            return false;
        }
        let needle = self.search.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        [
            Some(f.message.as_str()),
            Some(f.path.as_str()),
            f.instance.as_deref(),
            Some(f.rule_id.as_str()),
            Some(f.rule_name.as_str()),
            f.remote.as_deref(),
            f.param.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|s| s.to_lowercase().contains(&needle))
    }
}

/// `MyGame.rbxl:ServerScriptService.Shop.Handler` or the file path (as in
/// the CLI's text report).
pub fn location(f: &Finding) -> String {
    output::located(&f.path, f.instance.as_deref())
}

fn level_rank(l: Level) -> u8 {
    match l {
        Level::Note => 0,
        Level::Warning => 1,
        Level::Error => 2,
    }
}

fn compare(a: &Finding, b: &Finding, column: SortColumn) -> Ordering {
    let loc = || {
        location(a)
            .cmp(&location(b))
            .then(a.line.cmp(&b.line))
            .then(a.column.cmp(&b.column))
    };
    match column {
        SortColumn::Severity => level_rank(a.level)
            .cmp(&level_rank(b.level))
            .then_with(|| b.rule_id.cmp(&a.rule_id))
            .then_with(|| loc().reverse()),
        SortColumn::Rule => a.rule_id.cmp(&b.rule_id).then_with(loc),
        SortColumn::Location => loc(),
        SortColumn::Line => a
            .line
            .cmp(&b.line)
            .then(a.column.cmp(&b.column))
            .then_with(|| location(a).cmp(&location(b))),
    }
}

/// Indices into `findings` of the rows to show, filtered and sorted. Equal
/// rows keep the report order.
pub fn visible_rows(findings: &[Finding], filter: &Filter, sort: Sort) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..findings.len())
        .filter(|&i| filter.matches(&findings[i]))
        .collect();
    rows.sort_by(|&i, &j| {
        let o = compare(&findings[i], &findings[j], sort.column);
        if sort.descending { o.reverse() } else { o }
    });
    rows
}

/// Number of findings per rule ID.
pub fn rule_counts(findings: &[Finding]) -> HashMap<&str, usize> {
    let mut m = HashMap::new();
    for f in findings {
        *m.entry(f.rule_id.as_str()).or_insert(0) += 1;
    }
    m
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// One-line summary of a report.
pub fn summary(report: &Report) -> String {
    let mut parts = vec![
        plural(report.findings.len(), "finding"),
        format!(
            "{} scanned",
            if report.files_scanned == 1 {
                "1 script".to_string()
            } else {
                format!("{} scripts", report.files_scanned)
            }
        ),
        plural(report.handlers, "handler"),
    ];
    if report.place_files > 0 {
        parts.push(format!(
            "{} decoded",
            plural(report.place_files, "place/model file")
        ));
    }
    parts.push(format!(
        "{} not analysed",
        plural(report.parse_failures.len(), "file")
    ));
    if report.files_skipped_client > 0 {
        parts.push(format!(
            "{} skipped",
            plural(report.files_skipped_client, "client script")
        ));
    }
    if report.files_skipped_vendored_tests > 0 {
        parts.push(format!(
            "{} skipped",
            plural(
                report.files_skipped_vendored_tests,
                "vendored library test script"
            )
        ));
    }
    if report.unresolved_handlers > 0 {
        parts.push(format!(
            "{} not analysable",
            plural(report.unresolved_handlers, "handler")
        ));
    }
    parts.join(" · ")
}

/// Text copied by "Copy": the CLI's report line plus the fix hint.
pub fn finding_text(f: &Finding) -> String {
    let mut s = format!(
        "{}:{}:{}: {}[{}/{}] {} ({} confidence)",
        location(f),
        f.line,
        f.column,
        f.level.as_str(),
        f.rule_id,
        f.rule_name,
        f.message,
        f.confidence
    );
    if let Some(rule) = find_rule(&f.rule_id) {
        s.push_str(&format!("\nHow to fix: {}\n{}", rule.fix, rule.help_uri()));
    }
    s
}

/// The inline comment that suppresses this finding's rule. Paste it on the
/// line above the reported line (or at the end of that line).
pub fn ignore_comment(f: &Finding) -> String {
    format!(
        "-- remotelint-ignore: {} -- reason why this is safe",
        f.rule_id
    )
}

/// Where to paste [`ignore_comment`]: the script and the line.
pub fn ignore_hint(f: &Finding) -> String {
    let script = match &f.instance {
        Some(instance) => format!("script `{instance}` in Studio"),
        None => format!("`{}`", f.path),
    };
    format!(
        "Paste it on the line above line {} of {script}, then scan again.",
        f.line
    )
}

/// The Luau file on disk that a finding points at, for "Open file". `None`
/// for scripts inside a place or model file (they are edited in Studio).
pub fn openable_source(f: &Finding, base: &Path) -> Option<PathBuf> {
    if f.instance.is_some() {
        return None;
    }
    let file = base.join(&f.path);
    file.is_file().then_some(file)
}

/// Export formats; the text is byte-for-byte what
/// `remotelint --format json|sarif` writes for the same report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Json,
    Sarif,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Json => "json",
            ExportFormat::Sarif => "sarif",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Json => "JSON",
            ExportFormat::Sarif => "SARIF",
        }
    }
}

pub fn export(report: &Report, format: ExportFormat) -> Result<String, String> {
    let value = match format {
        ExportFormat::Json => output::to_json(report),
        ExportFormat::Sarif => output::to_sarif(report),
    };
    serde_json::to_string_pretty(&value)
        .map(|s| s + "\n")
        .map_err(|e| format!("cannot encode the report: {e}"))
}

/// Default file name for an export of a scan of `target`.
pub fn export_file_name(target: &Path, format: ExportFormat) -> String {
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && *s != ".")
        .unwrap_or("remotelint");
    format!("{stem}.remotelint.{}", format.extension())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignore_comment_is_understood_by_the_suppression_parser() {
        let mut f = finding("RL005", Level::Note, "src/Shop.server.luau", 8, "m");
        let comment = ignore_comment(&f);
        let src = format!("{comment}\nfoo()\n");
        let sup = remotelint::suppress::Suppressions::parse(&src);
        assert!(sup.is_suppressed("RL005", 2));
        assert!(!sup.is_suppressed("RL004", 2));
        assert!(sup.problems().is_empty(), "{:?}", sup.problems());
        assert!(ignore_hint(&f).contains("line 8 of `src/Shop.server.luau`"));
        f.instance = Some("ServerScriptService.Shop".into());
        assert!(ignore_hint(&f).contains("script `ServerScriptService.Shop` in Studio"));
        assert_eq!(openable_source(&f, Path::new(".")), None);
    }

    fn finding(rule: &str, level: Level, path: &str, line: usize, msg: &str) -> Finding {
        let r = find_rule(rule).unwrap();
        Finding {
            rule_id: r.id.to_string(),
            rule_name: r.name.to_string(),
            level,
            confidence: Confidence::High,
            message: msg.to_string(),
            path: path.to_string(),
            line,
            column: 1,
            param: None,
            remote: None,
            instance: None,
            script: None,
        }
    }

    fn sample() -> Vec<Finding> {
        vec![
            finding("RL001", Level::Warning, "b.luau", 10, "amount unchecked"),
            finding("RL005", Level::Note, "a.luau", 3, "no rate limit"),
            finding("RL004", Level::Error, "c.luau", 7, "damage from client"),
            finding("RL001", Level::Warning, "a.luau", 20, "slot unchecked"),
        ]
    }

    #[test]
    fn default_sort_is_most_severe_first() {
        let f = sample();
        let rows = visible_rows(&f, &Filter::default(), Sort::default());
        let levels: Vec<Level> = rows.iter().map(|&i| f[i].level).collect();
        assert_eq!(
            levels,
            [Level::Error, Level::Warning, Level::Warning, Level::Note]
        );
        // Within a level: by rule, then location ascending.
        assert_eq!(f[rows[1]].path, "a.luau");
        assert_eq!(f[rows[2]].path, "b.luau");
    }

    #[test]
    fn sort_by_each_column_and_flip() {
        let f = sample();
        let mut sort = Sort::default();
        sort.click(SortColumn::Location);
        assert!(!sort.descending);
        let rows = visible_rows(&f, &Filter::default(), sort);
        let locs: Vec<(&str, usize)> = rows
            .iter()
            .map(|&i| (f[i].path.as_str(), f[i].line))
            .collect();
        assert_eq!(
            locs,
            [("a.luau", 3), ("a.luau", 20), ("b.luau", 10), ("c.luau", 7)]
        );
        sort.click(SortColumn::Location);
        assert!(sort.descending);
        let rows = visible_rows(&f, &Filter::default(), sort);
        assert_eq!(f[rows[0]].path, "c.luau");

        sort.click(SortColumn::Line);
        let rows = visible_rows(&f, &Filter::default(), sort);
        let lines: Vec<usize> = rows.iter().map(|&i| f[i].line).collect();
        assert_eq!(lines, [3, 7, 10, 20]);

        sort.click(SortColumn::Rule);
        let rows = visible_rows(&f, &Filter::default(), sort);
        let ids: Vec<&str> = rows.iter().map(|&i| f[i].rule_id.as_str()).collect();
        assert_eq!(ids, ["RL001", "RL001", "RL004", "RL005"]);
    }

    #[test]
    fn filter_by_rule_level_and_search() {
        let f = sample();
        let mut filter = Filter::default();
        assert!(!filter.is_active());
        filter.toggle_rule("RL001");
        assert!(filter.is_active());
        assert_eq!(visible_rows(&f, &filter, Sort::default()).len(), 2);
        filter.toggle_rule("RL001");
        assert_eq!(visible_rows(&f, &filter, Sort::default()).len(), 4);

        filter.toggle_level(Level::Note);
        let rows = visible_rows(&f, &filter, Sort::default());
        assert!(rows.iter().all(|&i| f[i].level != Level::Note));
        filter.toggle_level(Level::Note);

        filter.search = "  SLOT ".to_string();
        let rows = visible_rows(&f, &filter, Sort::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(f[rows[0]].message, "slot unchecked");
        // Search also matches rule names and paths.
        filter.search = "missing-rate".to_string();
        assert_eq!(visible_rows(&f, &filter, Sort::default()).len(), 1);
        filter.search = "c.luau".to_string();
        assert_eq!(visible_rows(&f, &filter, Sort::default()).len(), 1);
    }

    #[test]
    fn copy_text_matches_the_cli_line() {
        let mut f = finding("RL004", Level::Warning, "Game.rbxl", 4, "msg");
        f.instance = Some("ServerScriptService.Shop".to_string());
        f.column = 9;
        let t = finding_text(&f);
        assert!(t.starts_with(
            "Game.rbxl:ServerScriptService.Shop:4:9: warning[RL004/client-value-to-sink] msg (high confidence)\nHow to fix: "
        ));
        assert!(t.ends_with("docs/rules/RL004.md"));
    }

    #[test]
    fn snippet_around_a_line() {
        let src = "\u{feff}a\nb\n\tc\nd\ne\n";
        let s = snippet(src, 3, 1);
        assert_eq!(
            s,
            [
                (2, "b".to_string()),
                (3, "    c".to_string()),
                (4, "d".to_string())
            ]
        );
        assert_eq!(snippet(src, 1, 2).first().map(|x| x.0), Some(1));
        assert!(snippet(src, 0, 2).is_empty());
        assert!(snippet(src, 99, 2).is_empty());
        assert!(snippet("", 1, 2).is_empty());
    }

    #[test]
    fn place_sources_of_a_file_opened_by_a_bare_name() {
        // `remotelint-gui MyGame.rbxlx` from the file's folder: the walk keys
        // the scripts by `MyGame.rbxlx`, the report base is `.`.
        let mut sources = ScanSources::new();
        sources.insert(
            place_key(Path::new("MyGame.rbxlx"), "ServerScriptService.Main"),
            "print(1)".to_string(),
        );
        let mut f = finding("RL001", Level::Error, "MyGame.rbxlx", 1, "m");
        f.instance = Some("ServerScriptService.Main".to_string());
        assert_eq!(
            source_of(&f, Path::new("."), &sources).as_deref(),
            Ok("print(1)")
        );
        assert_eq!(normalize(Path::new("./a/./b.rbxl")), "a/b.rbxl");
    }

    #[test]
    fn several_dropped_files_scan_the_first_and_say_so() {
        assert!(dropped_target(&[]).is_none());
        assert!(dropped_target(&[PathBuf::new()]).is_none());
        let one = dropped_target(&[PathBuf::from("a.rbxl")]).unwrap();
        assert_eq!(one, (PathBuf::from("a.rbxl"), None));
        let (first, note) =
            dropped_target(&[PathBuf::from("a.rbxl"), PathBuf::from("b.rbxl")]).unwrap();
        assert_eq!(first, PathBuf::from("a.rbxl"));
        assert!(note.unwrap().starts_with("2 items dropped: only a.rbxl"));
    }

    #[test]
    fn recent_paths_dedupe_and_cap() {
        let mut s = Settings::default();
        for i in 0..12 {
            s.remember(Path::new(&format!("p{i}")));
        }
        s.remember(Path::new("p5"));
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0], "p5");
        assert_eq!(s.recent.iter().filter(|r| *r == "p5").count(), 1);
    }

    #[test]
    fn summary_line() {
        let report = Report {
            findings: sample(),
            files_scanned: 1,
            handlers: 3,
            ..Report::default()
        };
        assert_eq!(
            summary(&report),
            "4 findings · 1 script scanned · 3 handlers · 0 files not analysed"
        );
    }

    #[test]
    fn export_is_the_cli_format() {
        let report = Report {
            findings: sample(),
            files_scanned: 3,
            ..Report::default()
        };
        let json = export(&report, ExportFormat::Json).unwrap();
        assert_eq!(
            json,
            serde_json::to_string_pretty(&output::to_json(&report)).unwrap() + "\n"
        );
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["findings"].as_array().unwrap().len(), 4);
        let sarif = export(&report, ExportFormat::Sarif).unwrap();
        let v: serde_json::Value = serde_json::from_str(&sarif).unwrap();
        assert_eq!(v["version"], "2.1.0");
        assert_eq!(v["runs"][0]["results"].as_array().unwrap().len(), 4);
        assert_eq!(
            export_file_name(Path::new("/x/MyGame.rbxl"), ExportFormat::Sarif),
            "MyGame.remotelint.sarif"
        );
    }

    #[test]
    fn openable_files() {
        for ok in ["a.rbxl", "a.RBXLX", "a.rbxm", "a.rbxmx", "a.luau", "a.lua"] {
            assert!(is_openable_file(Path::new(ok)), "{ok}");
        }
        assert!(is_openable_file(Path::new("default.project.json")));
        assert!(!is_openable_file(Path::new("notes.txt")));
        assert!(!is_openable_file(Path::new("package.json")));
    }

    #[test]
    fn plan_reads_the_config_in_the_scanned_folder() {
        let dir = std::env::temp_dir().join(format!("rlgui-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("x.luau"), "print(1)\n").unwrap();
        let plan = plan_scan(&dir, false).unwrap();
        assert!(plan.config_file.is_none());
        assert_eq!(plan.roots, [(dir.clone(), None)]);

        std::fs::write(
            dir.join(CONFIG_FILE_NAME),
            "validators = [\"Check\"]\ninclude_client = false\n",
        )
        .unwrap();
        let plan = plan_scan(&dir.join("x.luau"), true).unwrap();
        assert_eq!(plan.config_file, Some(dir.join(CONFIG_FILE_NAME)));
        assert!(plan.config.is_validator("Check"));
        assert!(plan.config.include_client, "the checkbox wins");
        assert_eq!(plan.base, dir);

        std::fs::write(dir.join(CONFIG_FILE_NAME), "this is not toml").unwrap();
        assert!(
            plan_scan(&dir, false)
                .unwrap_err()
                .contains(CONFIG_FILE_NAME)
        );
        std::fs::write(
            dir.join(CONFIG_FILE_NAME),
            "rojo_project = \"missing.project.json\"\n",
        )
        .unwrap();
        assert!(
            plan_scan(&dir, false)
                .unwrap_err()
                .contains("Rojo project not found")
        );
        std::fs::remove_file(dir.join(CONFIG_FILE_NAME)).unwrap();

        // Another project file configured than the one opened: the same
        // warning as `cd <dir> && remotelint b.project.json` (0.6.2; before,
        // the exported JSON had `warnings: []`).
        let project = r#"{"name":"x","tree":{"$className":"DataModel"}}"#;
        std::fs::write(dir.join("a.project.json"), project).unwrap();
        std::fs::write(dir.join("b.project.json"), project).unwrap();
        std::fs::write(
            dir.join(CONFIG_FILE_NAME),
            "rojo_project = \"a.project.json\"\n",
        )
        .unwrap();
        let plan = plan_scan(&dir.join("b.project.json"), false).unwrap();
        assert_eq!(
            plan.warnings,
            [remotelint::rojo::own_project_warning(
                Path::new("b.project.json"),
                "a.project.json"
            )]
        );
        let plan = plan_scan(&dir.join("a.project.json"), false).unwrap();
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        std::fs::remove_file(dir.join(CONFIG_FILE_NAME)).unwrap();

        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        assert!(plan_scan(&dir.join("notes.txt"), false).is_err());
        assert!(plan_scan(&dir.join("missing"), false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
