//! Command-line interface for remotelint.

use clap::{Parser, ValueEnum};
use remotelint::config::CONFIG_FILE_NAME;
use remotelint::{Config, Level, RULES, lint_paths, output};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Copy, Clone, Debug, ValueEnum)]
enum Format {
    Text,
    Json,
    Sarif,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum FailOn {
    Note,
    Warning,
    Error,
    Never,
}

/// Static exploit linter for Roblox RemoteEvent/RemoteFunction server handlers.
///
/// Scans .lua/.luau files (Rojo layouts), finds OnServerEvent / OnServerInvoke
/// handlers and reports unvalidated client arguments, missing NaN checks,
/// unowned Instances, client values reaching sensitive sinks, missing rate
/// limits and server-side InvokeClient calls.
///
/// Exit codes: 0 = no findings at or above --fail-on, 1 = findings or files
/// that could not be analysed (parse/read errors; see --allow-parse-errors),
/// 2 = usage, config or I/O error.
#[derive(Parser, Debug)]
#[command(name = "remotelint", version, about, long_about)]
struct Cli {
    /// Files or directories to scan.
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,

    /// Output format.
    #[arg(short, long, value_enum, default_value_t = Format::Text)]
    format: Format,

    /// Write the report to a file instead of stdout.
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Config file (default: ./remotelint.toml if it exists).
    #[arg(short, long)]
    config: Option<PathBuf>,

    /// Also scan client-only folders and *.client.lua(u) files.
    #[arg(long)]
    include_client: bool,

    /// Rojo project file used to classify client/server folders
    /// (default: default.project.json(c) in the scanned folder or its
    /// parents). A directory means its default.project.json(c).
    #[arg(long, value_name = "FILE|DIR")]
    project: Option<PathBuf>,

    /// Ignore Rojo project files; classify folders by name only.
    #[arg(long, conflicts_with = "project")]
    no_project: bool,

    /// Lowest level that makes the exit code 1. `never` also ignores files
    /// that could not be analysed.
    #[arg(long, value_enum, default_value_t = FailOn::Note)]
    fail_on: FailOn,

    /// Do not let files that could not be parsed or read make the exit code
    /// 1 (they are still reported).
    #[arg(long)]
    allow_parse_errors: bool,

    /// Print the rule catalogue and exit.
    #[arg(long)]
    list_rules: bool,
}

fn run(cli: Cli) -> Result<bool, String> {
    if cli.list_rules {
        for r in RULES {
            println!(
                "{}  {:<28} {:<8} {}",
                r.id, r.name, r.default_level, r.short
            );
        }
        return Ok(false);
    }
    let mut cfg = match &cli.config {
        Some(p) => Config::from_file(p)?,
        None => {
            let p = PathBuf::from(CONFIG_FILE_NAME);
            if p.is_file() {
                Config::from_file(&p)?
            } else {
                Config::default()
            }
        }
    };
    if cli.include_client {
        cfg.include_client = true;
    }
    if let Some(p) = &cli.project {
        // Like Rojo, a directory means its default.project.json(c).
        let Some(file) = remotelint::rojo::locate(p) else {
            return Err(format!("Rojo project not found: {}", p.display()));
        };
        cfg.rojo_project = Some(file.to_string_lossy().into_owned());
        cfg.ignore_rojo_project = false;
    }
    if cli.no_project {
        cfg.ignore_rojo_project = true;
    }
    // An explicitly named project file (`--project` or `rojo_project`) that is
    // missing or unusable is an error, not a silent fallback to the name
    // heuristics. An unusable auto-detected default project file only warns.
    if !cfg.ignore_rojo_project
        && let Some(f) = &cfg.rojo_project
    {
        let path = std::path::Path::new(f);
        let Some(file) = remotelint::rojo::locate(path) else {
            return Err(format!("Rojo project not found: {}", path.display()));
        };
        remotelint::rojo::RojoProject::load(&file)?;
    }
    for p in &cli.paths {
        if !p.exists() {
            return Err(format!("path not found: {}", p.display()));
        }
    }
    let report = lint_paths(&cli.paths, &cfg);
    let text = match cli.format {
        Format::Text => output::to_text(&report),
        Format::Json => serde_json::to_string_pretty(&output::to_json(&report)).unwrap() + "\n",
        Format::Sarif => serde_json::to_string_pretty(&output::to_sarif(&report)).unwrap() + "\n",
    };
    match &cli.output {
        Some(path) => std::fs::write(path, text)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?,
        None => write_stdout(&text)?,
    }
    for w in &report.warnings {
        eprintln!("warning: {w}");
    }
    for p in &report.parse_failures {
        if !matches!(cli.format, Format::Text) || cli.output.is_some() {
            eprintln!("warning: {}: parse error: {}", p.path, p.message);
        }
    }
    let threshold = match cli.fail_on {
        FailOn::Note => Some(Level::Note),
        FailOn::Warning => Some(Level::Warning),
        FailOn::Error => Some(Level::Error),
        FailOn::Never => None,
    };
    let failed_files = !report.parse_failures.is_empty() && !cli.allow_parse_errors;
    Ok(threshold.is_some_and(|t| failed_files || report.findings.iter().any(|f| f.level >= t)))
}

/// Write the report to stdout. A reader that closes the pipe early
/// (`remotelint | head`) is not an error.
fn write_stdout(text: &str) -> Result<(), String> {
    use std::io::{ErrorKind, Write};
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(format!("cannot write to stdout: {e}")),
        _ => Ok(()),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // A panic while analysing one file is reported as a failure for that file
    // (see `lint_source`); keep its raw panic message off stderr.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() != Some(remotelint::analyze::ANALYSIS_THREAD_NAME) {
            default_hook(info);
        }
    }));
    // full_moon parses recursively; give deeply nested files a large stack.
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || run(cli))
        .expect("spawn worker thread");
    match handle.join() {
        Ok(Ok(false)) => ExitCode::SUCCESS,
        Ok(Ok(true)) => ExitCode::from(1),
        Ok(Err(e)) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
        Err(_) => {
            eprintln!("error: internal panic");
            ExitCode::from(2)
        }
    }
}
