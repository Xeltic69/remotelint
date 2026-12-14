//! Command-line interface for remotelint.

use clap::{Parser, ValueEnum};
use remotelint::config::CONFIG_FILE_NAME;
use remotelint::subprocess::{DECODE_FAILED, decode_in_child};
use remotelint::{Config, Level, RULES, lint_roots_with_decoder, output};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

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

    /// Report only findings of at least this confidence (`low` shows
    /// everything, `high` only definite exploit shapes). Overrides
    /// `min_confidence` in remotelint.toml.
    #[arg(long, value_name = "LEVEL", value_parser = ["low", "medium", "high"])]
    min_confidence: Option<String>,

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

    /// Write a commented remotelint.toml with every option into the current
    /// folder (nothing is overwritten) and exit.
    #[arg(long)]
    init: bool,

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

fn decode_command(file: &Path) -> ExitCode {
    match remotelint::subprocess::decode_to_json(file) {
        Ok(json) => match write_stdout(&json) {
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

/// Commented starter config written by `--init`. Every option is commented
/// out, so the file changes nothing until an option is enabled.
const INIT_CONFIG: &str = r#"# remotelint.toml: settings for remotelint (https://github.com/Xeltic69/remotelint).
# remotelint reads this file from the folder you run it in (or --config <file>).
# Every option below is commented out; remove the leading `#` to use one.

# Your own check functions. A call to one of them counts as full validation of
# the client arguments passed to it (silences RL001/RL002/RL003 for them).
# Use the full name ("Guard.number") or a bare function name ("isValidItem").
# validators = ["Guard.number", "isValidItem"]

# Your own rate limiter or debounce functions. Any call inside a handler
# silences RL005 for that handler.
# rate_limiters = ["RateLimiter.consume", "checkCooldown"]

# Your own helpers that change money, health or other state. A client value
# that reaches one is reported (RL004) unless it is checked first. Add `=decrease`
# for a charge (needs a check that rejects values <= 0) or `=always` for damage
# or a grant (any client value is wrong). `*` matches any text.
# sinks = ["removeMoney=decrease", "addMoney", "*.damage=always"]

# Your own functions that register a server handler (a networking wrapper):
# `NetworkGuard.Listen(remote, function(player, ...) end)`.
# listeners = ["NetworkGuard.Listen"]

# Your own decoders (`Codec.read*`, `unpackPacket`): a value that passes through
# one stays client-controlled. `decode*`, `deserialize*`, `unpack`, `JSONDecode`
# and `buffer.read*` are always treated that way.
# decoders = ["Codec.read*", "unpackPacket"]

# Globs (relative to the scanned folder) to skip.
# exclude = ["**/Vendor/**", "**/*.spec.luau"]

# Extra folder names that only hold client code (skipped like LocalScripts).
# client_dirs = ["UI"]

# Also scan client folders and LocalScripts.
# include_client = false

# Report only findings of at least this confidence: "low" (default, everything),
# "medium" (drops notes about low-impact or indirect shapes) or "high" (only
# definite exploit shapes with no relevant check anywhere).
# min_confidence = "low"

# Rojo project file used to tell client from server folders (default:
# default.project.json in the scanned folder or its parents).
# rojo_project = "place.project.json"
# ignore_rojo_project = false

# Rule levels: off / note / warning / error (rule IDs or names).
# [rules]
# RL005 = "off"
# client-value-to-sink = "error"

# A single wrong finding is better hidden in the code, on the line above it:
#   -- remotelint-ignore: RL005 -- the remote is fired once per round
"#;

fn init_config() -> Result<(), String> {
    let path = Path::new(CONFIG_FILE_NAME);
    if path.exists() {
        return Err(format!(
            "{CONFIG_FILE_NAME} already exists here; it was not changed"
        ));
    }
    std::fs::write(path, INIT_CONFIG)
        .map_err(|e| format!("cannot write {CONFIG_FILE_NAME}: {e}"))?;
    println!(
        "Wrote {CONFIG_FILE_NAME} (every option is commented out). Edit it, then run remotelint again."
    );
    Ok(())
}

fn run(cli: Cli) -> Result<bool, String> {
    if cli.init {
        init_config()?;
        return Ok(false);
    }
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
        write_stdout(&rule.explain())?;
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
    if let Some(c) = &cli.min_confidence {
        cfg.min_confidence = Some(c.clone());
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
                && !remotelint::rojo::same_project_file(Path::new(other), p)
            {
                warnings.push(remotelint::rojo::own_project_warning(p, other));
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

/// `default.project.json`, `game.project.json`, `x.project.jsonc`.
fn is_rojo_project_file(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".project.json") || n.ends_with(".project.jsonc")
    })
}

/// True when this process owns its console window alone, i.e. it was started
/// by double-clicking the exe (or dropping a file on it) in Explorer rather
/// than from a terminal. Win32 `GetConsoleProcessList`
/// (https://learn.microsoft.com/en-us/windows/console/getconsoleprocesslist)
/// returns the number of processes attached to the console.
#[cfg(windows)]
fn own_console_window() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
    let mut ids = [0u32; 4];
    // SAFETY: the buffer is valid for `ids.len()` elements.
    let n = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
    n == 1
}

#[cfg(not(windows))]
fn own_console_window() -> bool {
    false
}

/// Keep a console window that closes with the process open until Enter.
fn wait_for_enter() {
    use std::io::{BufRead, Write};
    print!("\nPress Enter to close this window.");
    let _ = std::io::stdout().flush();
    let _ = std::io::stdin().lock().read_line(&mut String::new());
}

const DOUBLE_CLICK_HELP: &str = "\
remotelint is a command-line tool: it needs to know what to scan.

  * Drag a place file (.rbxl, saved in Studio with File > Save to File As...)
    onto remotelint.exe, or
  * open a terminal in your project folder and run `remotelint MyGame.rbxl`
    or `remotelint` (Rojo project), or
  * use the desktop app remotelint-gui.exe (windows and buttons).

`remotelint --help` lists every option.
";

fn main() -> ExitCode {
    // The decoder child (`--internal-decode-place`) never waits for Enter.
    let double_clicked =
        own_console_window() && !std::env::args_os().any(|a| a == "--internal-decode-place");
    if double_clicked && std::env::args_os().len() <= 1 {
        print!("{DOUBLE_CLICK_HELP}");
        wait_for_enter();
        return ExitCode::from(2);
    }
    let code = real_main();
    if double_clicked {
        wait_for_enter();
    }
    code
}

fn real_main() -> ExitCode {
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
