//! Command-line interface for remotelint.

use clap::{Parser, ValueEnum};
use remotelint::config::CONFIG_FILE_NAME;
use remotelint::place::PlaceScript;
use remotelint::{Config, Level, RULES, lint_roots_with_decoder, output};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

#[derive(Copy, Clone, Debug, ValueEnum)]
enum Format {
    Text,
    Json,
    Sarif,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum ColorWhen {
    Auto,
    Always,
    Never,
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
/// Scans .lua/.luau files (Rojo layouts) and Roblox place/model files
/// (.rbxl, .rbxm, .rbxlx, .rbxmx), finds OnServerEvent / OnServerInvoke
/// handlers and reports unvalidated client arguments, missing NaN checks,
/// unowned Instances, client values reaching sensitive sinks, missing rate
/// limits and server-side InvokeClient calls.
///
/// Examples: `remotelint MyGame.rbxl` (a place file saved from Studio),
/// `remotelint` (a Rojo project, run next to default.project.json),
/// `remotelint --explain RL005` (what a rule means and how to fix it).
///
/// Exit codes: 0 = no findings at or above --fail-on, 1 = findings or files
/// that could not be analysed (parse/read errors; see --allow-parse-errors),
/// 2 = usage, config or I/O error.
#[derive(Parser, Debug)]
#[command(name = "remotelint", version, about, long_about)]
struct Cli {
    /// Files or directories to scan: .lua/.luau sources, Rojo folders, or
    /// place/model files (.rbxl, .rbxm, .rbxlx, .rbxmx).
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

    /// Explain a rule (ID such as RL005 or name such as missing-rate-limit):
    /// what it reports, why, and how to fix it with a Luau example.
    #[arg(long, value_name = "RULE")]
    explain: Option<String>,

    /// Colour the text report: auto (terminal only, honours NO_COLOR),
    /// always or never.
    #[arg(long, value_enum, default_value_t = ColorWhen::Auto)]
    color: ColorWhen,

    /// Internal: decode one place/model file and print its scripts as JSON.
    /// The scan runs this in a child process so that a corrupt or crafted
    /// file cannot abort it.
    #[arg(long, hide = true, value_name = "FILE")]
    internal_decode_place: Option<PathBuf>,
}

/// Exit code of the child decoder when the file is not a valid place/model.
const DECODE_FAILED: u8 = 3;

/// Default time limit for decoding one place/model file
/// (`REMOTELINT_DECODE_TIMEOUT`, in seconds, overrides it).
const DECODE_TIMEOUT_SECS: u64 = 300;

/// Upper bound for the JSON the child decoder may print (the scripts'
/// sources plus their instance paths, which `place::MAX_TOTAL_PATH_BYTES`
/// bounds); more makes the file "not analysed".
const MAX_DECODER_OUTPUT: u64 = 3 * 1024 * 1024 * 1024;

/// Only the start of the child's stderr is kept.
const MAX_DECODER_STDERR: u64 = 64 * 1024;

fn decode_timeout() -> Duration {
    let secs = std::env::var("REMOTELINT_DECODE_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DECODE_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

/// Read at most `limit + 1` bytes; the rest of the stream is drained so that
/// the child never blocks on a full pipe.
fn read_limited(mut r: impl Read, limit: u64) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = (&mut r).take(limit + 1).read_to_end(&mut buf);
    let _ = std::io::copy(&mut r, &mut std::io::sink());
    buf
}

/// Decode a place/model file in a child process (`--internal-decode-place`).
/// An allocation failure or crash in the decoder only ends the child; the
/// file is then reported as not analysed. The child is killed after
/// [`decode_timeout`].
fn decode_in_child(exe: &Path, file: &Path) -> Result<Vec<PlaceScript>, String> {
    // `--flag=value`, so that a path starting with `-` is not read as a flag.
    let mut arg = OsString::from("--internal-decode-place=");
    arg.push(file.as_os_str());
    let mut child = Command::new(exe)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the decoder process: {e}"))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out_reader = std::thread::spawn(move || read_limited(stdout, MAX_DECODER_OUTPUT));
    let err_reader = std::thread::spawn(move || read_limited(stderr, MAX_DECODER_STDERR));
    let timeout = decode_timeout();
    let start = Instant::now();
    let status = loop {
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "the decoder did not finish within {} s (REMOTELINT_DECODE_TIMEOUT)",
                timeout.as_secs()
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(format!("cannot wait for the decoder process: {e}")),
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    if stdout.len() as u64 > MAX_DECODER_OUTPUT {
        return Err(format!(
            "the decoder output is larger than {} MiB",
            MAX_DECODER_OUTPUT / (1024 * 1024)
        ));
    }
    if status.success() {
        return serde_json::from_slice(&stdout).map_err(|e| format!("invalid decoder output: {e}"));
    }
    let stderr = String::from_utf8_lossy(&stderr);
    if status.code() == Some(DECODE_FAILED.into()) {
        // The child printed exactly one `error: ...` message (maybe multi-line).
        let msg = stderr.trim().trim_start_matches("error: ");
        return Err(msg.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    let last = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with("note:"))
        .unwrap_or("")
        .trim_start_matches("error: ");
    Err(format!("the decoder crashed ({status}): {last}"))
}

fn decode_command(file: &Path) -> ExitCode {
    match remotelint::scan::decode_place_file(file) {
        Ok(scripts) => match write_stdout(&serde_json::to_string(&scripts).unwrap()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
        },
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(DECODE_FAILED)
        }
    }
}

fn run(cli: Cli) -> Result<bool, String> {
    if cli.list_rules {
        for r in RULES {
            println!(
                "{}  {:<28} {:<8} {}",
                r.id,
                r.name,
                r.default_level.as_str(),
                r.short
            );
        }
        println!("\nDetails and a Luau fix example: remotelint --explain <RULE>");
        return Ok(false);
    }
    if let Some(key) = &cli.explain {
        let Some(rule) = remotelint::rules::find_rule(key) else {
            let ids: Vec<&str> = RULES.iter().map(|r| r.id).collect();
            return Err(format!(
                "unknown rule `{key}` (known: {}; see --list-rules)",
                ids.join(", ")
            ));
        };
        write_stdout(&format!(
            "{}\nOnline: {}\n",
            rule.doc.trim_end(),
            rule.help_uri()
        ))?;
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
    let mut paths: Vec<(PathBuf, Option<PathBuf>)> = Vec::with_capacity(cli.paths.len());
    let mut warnings = Vec::new();
    for p in &cli.paths {
        if !p.exists() {
            return Err(format!("path not found: {}", p.display()));
        }
        // `remotelint default.project.json`: scan the project's folder with
        // that project file, like `rojo build <project>`. Each project file
        // named as a path applies to its own folder only.
        if p.is_file() && is_rojo_project_file(p) {
            let dir = p.parent().filter(|d| !d.as_os_str().is_empty());
            let dir = dir.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            if cfg.ignore_rojo_project {
                paths.push((dir, None));
                continue;
            }
            remotelint::rojo::RojoProject::load(p)?;
            if let Some(other) = &cfg.rojo_project
                && !same_file(Path::new(other), p)
            {
                warnings.push(format!(
                    "{} is scanned with its own project file; the project from --project or rojo_project ({other}) applies to the other paths only",
                    p.display()
                ));
            }
            paths.push((dir, Some(p.clone())));
            continue;
        }
        paths.push((p.clone(), None));
    }
    let mut report = match std::env::current_exe() {
        Ok(exe) => lint_roots_with_decoder(&paths, &cfg, &|f: &Path| decode_in_child(&exe, f)),
        Err(_) => lint_roots_with_decoder(&paths, &cfg, &remotelint::scan::decode_place_file),
    };
    warnings.append(&mut report.warnings);
    report.warnings = warnings;
    // Colours only for the text report on stdout. anstream honours NO_COLOR /
    // CLICOLOR, turns on ANSI support in Windows consoles, and falls back to
    // the console API (or plain text) where ANSI is not available.
    let choice = match cli.color {
        ColorWhen::Auto => anstream::AutoStream::choice(&std::io::stdout()),
        ColorWhen::Always => anstream::ColorChoice::Always,
        ColorWhen::Never => anstream::ColorChoice::Never,
    };
    let styled = cli.output.is_none()
        && matches!(cli.format, Format::Text)
        && choice != anstream::ColorChoice::Never;
    let text = match cli.format {
        Format::Text if styled => output::to_text_styled(&report),
        Format::Text => output::to_text(&report),
        Format::Json => serde_json::to_string_pretty(&output::to_json(&report)).unwrap() + "\n",
        Format::Sarif => serde_json::to_string_pretty(&output::to_sarif(&report)).unwrap() + "\n",
    };
    match &cli.output {
        Some(path) => std::fs::write(path, text)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?,
        None if styled => write_stdout_styled(&text, choice)?,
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

/// [`write_stdout`] for text with ANSI colours.
fn write_stdout_styled(text: &str, choice: anstream::ColorChoice) -> Result<(), String> {
    use std::io::{ErrorKind, Write};
    let mut out = anstream::AutoStream::new(std::io::stdout().lock(), choice);
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(format!("cannot write to stdout: {e}")),
        _ => Ok(()),
    }
}

/// True if both paths name the same file (`rojo_project` may be a directory,
/// which means its default.project.json(c)).
fn same_file(configured: &Path, file: &Path) -> bool {
    let a = remotelint::rojo::locate(configured).unwrap_or_else(|| configured.to_path_buf());
    match (a.canonicalize(), file.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == file,
    }
}

/// `default.project.json`, `game.project.json`, `x.project.jsonc`.
fn is_rojo_project_file(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".project.json") || n.ends_with(".project.jsonc")
    })
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(file) = cli.internal_decode_place.clone() {
        // Decoder panics are caught and printed as one `error:` line (see
        // `place::extract_scripts`); keep the raw panic message (thread id,
        // build-machine source path) out of the report.
        std::panic::set_hook(Box::new(|_| {}));
        return std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || decode_command(&file))
            .expect("spawn worker thread")
            .join()
            .unwrap_or_else(|_| {
                eprintln!("error: internal error in the place file decoder");
                ExitCode::from(DECODE_FAILED)
            });
    }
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
