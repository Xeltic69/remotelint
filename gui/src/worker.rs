//! Runs a scan on a background thread so that the window stays responsive.

use crate::state::{ScanSources, place_key, plan_scan};
use remotelint::place::PlaceScript;
use remotelint::{Report, lint_roots_with_progress};
use std::cell::RefCell;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How place/model files are decoded.
#[derive(Debug, Clone)]
pub enum Decoder {
    /// In a child process of this executable (started with
    /// `remotelint::subprocess::DECODE_FLAG`), like the CLI: a crafted file
    /// cannot crash the app.
    Child(PathBuf),
    /// In this process (tests).
    InProcess,
}

impl Decoder {
    /// The child-process decoder when the executable path is known.
    pub fn for_this_app() -> Decoder {
        std::env::current_exe().map_or(Decoder::InProcess, Decoder::Child)
    }
}

/// Progress shown while a scan runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

/// A finished scan.
#[derive(Debug)]
pub struct ScanResult {
    pub target: PathBuf,
    pub base: PathBuf,
    pub config_file: Option<PathBuf>,
    /// Client scripts were scanned too (the checkbox when the scan started).
    pub include_client: bool,
    pub report: Report,
    pub sources: ScanSources,
    pub elapsed: Duration,
}

#[derive(Debug)]
pub enum Outcome {
    Finished(Box<ScanResult>),
    Cancelled,
    Failed(String),
}

/// A scan running on its own thread.
pub struct ScanJob {
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Progress>>,
    rx: Receiver<Outcome>,
}

impl ScanJob {
    /// Start scanning `target`. `repaint` is called (from the scan thread)
    /// whenever there is something new to show.
    pub fn start(
        target: PathBuf,
        include_client: bool,
        decoder: Decoder,
        repaint: impl Fn() + Send + 'static,
    ) -> ScanJob {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(Progress::default()));
        let (tx, rx) = channel();
        let job = ScanJob {
            cancel: cancel.clone(),
            progress: progress.clone(),
            rx,
        };
        // full_moon parses recursively: the same large stack as the CLI.
        // If the thread cannot be started, `tx` is dropped and `poll` reports
        // the disconnected channel as a failure.
        let _ = std::thread::Builder::new()
            .name("remotelint-scan".to_string())
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_scan(&target, include_client, &decoder, &cancel, &progress, &repaint)
                }))
                .unwrap_or_else(|_| {
                    Outcome::Failed(
                        "internal error during the scan (please report it at https://github.com/Xeltic69/remotelint/issues)"
                            .to_string(),
                    )
                });
                let _ = tx.send(outcome);
                repaint();
            });
        job
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn progress(&self) -> Progress {
        self.progress.lock().map(|p| p.clone()).unwrap_or_default()
    }

    /// The outcome once the scan has ended.
    pub fn poll(&self) -> Option<Outcome> {
        match self.rx.try_recv() {
            Ok(o) => Some(o),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Outcome::Failed(
                "the scan thread could not be started".to_string(),
            )),
        }
    }

    /// Block until the scan ends.
    #[cfg(test)]
    pub fn wait(self) -> Outcome {
        self.rx
            .recv()
            .unwrap_or_else(|_| Outcome::Failed("the scan thread could not be started".to_string()))
    }
}

fn run_scan(
    target: &Path,
    include_client: bool,
    decoder: &Decoder,
    cancel: &AtomicBool,
    progress: &Mutex<Progress>,
    repaint: &dyn Fn(),
) -> Outcome {
    let start = Instant::now();
    let plan = match plan_scan(target, include_client) {
        Ok(p) => p,
        Err(e) => return Outcome::Failed(e),
    };
    // Keep the decoded scripts so that the detail pane can show their code.
    let sources = RefCell::new(ScanSources::new());
    let decode = |file: &Path| -> Result<Vec<PlaceScript>, String> {
        let scripts = match decoder {
            Decoder::Child(exe) => {
                remotelint::subprocess::decode_in_child_cancellable(exe, file, &|| {
                    cancel.load(Ordering::Relaxed)
                })
            }
            Decoder::InProcess => remotelint::scan::decode_place_file(file),
        }?;
        let mut map = sources.borrow_mut();
        for s in &scripts {
            map.insert(place_key(file, &s.instance_path()), s.source.clone());
        }
        Ok(scripts)
    };
    let mut on_progress = |p: remotelint::ScanProgress<'_>| {
        if let Ok(mut shown) = progress.lock() {
            shown.done = p.done;
            shown.total = p.total;
            shown.current = p.current.to_string();
        }
        repaint();
        if cancel.load(Ordering::Relaxed) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    // Rojo project paths relative to the scanned folder, as
    // `cd <base> && remotelint <target>` writes them: the app's current
    // directory is wherever it was started from (often the user's home or
    // the app's own folder), which must not end up in an exported report.
    let report = remotelint::rojo::with_display_dir(&plan.base, || {
        lint_roots_with_progress(&plan.roots, &plan.config, &decode, &mut on_progress)
    });
    match report {
        Some(mut report) if !cancel.load(Ordering::Relaxed) => {
            let mut warnings = plan.warnings;
            warnings.append(&mut report.warnings);
            report.warnings = warnings;
            Outcome::Finished(Box::new(ScanResult {
                target: target.to_path_buf(),
                base: plan.base,
                config_file: plan.config_file,
                include_client,
                report,
                sources: sources.into_inner(),
                elapsed: start.elapsed(),
            }))
        }
        _ => Outcome::Cancelled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ExportFormat, export, source_of};

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn scan(target: &Path) -> Box<ScanResult> {
        match ScanJob::start(target.to_path_buf(), false, Decoder::InProcess, || {}).wait() {
            Outcome::Finished(r) => r,
            other => panic!("scan did not finish: {other:?}"),
        }
    }

    #[test]
    fn same_report_as_the_library() {
        let target = repo().join("examples/rojo-game");
        let r = scan(&target);
        assert!(!r.report.findings.is_empty());
        let lib = remotelint::rojo::with_display_dir(&target, || {
            remotelint::lint_paths(
                std::slice::from_ref(&target),
                &remotelint::Config::default(),
            )
        });
        let json = export(&r.report, ExportFormat::Json).unwrap();
        assert_eq!(json, export(&lib, ExportFormat::Json).unwrap());
        // `cd examples/rojo-game && remotelint . --format json` writes
        // "rojo_projects": ["default.project.json"]. The test runs in gui/,
        // not in the scanned folder, like the app started from a file
        // manager: no absolute path may leak into the export.
        assert_eq!(r.report.rojo_projects, ["default.project.json"]);
        let abs = std::fs::canonicalize(&target).unwrap();
        let abs = abs.to_string_lossy().replace('\\', "/");
        let abs = abs.trim_start_matches("//?/");
        assert!(!json.replace("\\\\", "/").contains(abs), "{json}");
        // Every finding of a Luau file has its source on disk.
        for f in &r.report.findings {
            let src = source_of(f, &r.base, &r.sources).unwrap();
            assert!(src.lines().count() >= f.line);
        }
    }

    #[test]
    fn place_file_sources_are_kept() {
        let target = repo().join("tests/vectors/places/place_runcontext.rbxlx");
        let r = scan(&target);
        let f = r
            .report
            .findings
            .first()
            .expect("a finding in the place file");
        assert!(f.instance.is_some());
        let src = source_of(f, &r.base, &r.sources).unwrap();
        assert!(src.lines().count() >= f.line);
    }

    #[test]
    fn cancel_stops_the_scan() {
        let target = repo().join("tests/vectors");
        let job = ScanJob::start(target, false, Decoder::InProcess, || {});
        job.cancel();
        assert!(job.is_cancelling());
        assert!(matches!(job.wait(), Outcome::Cancelled));
    }

    #[test]
    fn bad_input_fails_without_panicking() {
        let dir = std::env::temp_dir().join(format!("rlgui-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let place = dir.join("broken.rbxl");
        std::fs::write(&place, b"<roblox!\x89\x00\x00 not a place").unwrap();
        let r = scan(&place);
        assert_eq!(r.report.parse_failures.len(), 1);
        assert!(r.report.parse_failures[0].message.contains("not analysed"));
        let lua = dir.join("broken.luau");
        std::fs::write(&lua, "local function (").unwrap();
        let r = scan(&lua);
        assert_eq!(r.report.parse_failures.len(), 1);
        assert!(matches!(
            ScanJob::start(dir.join("missing"), false, Decoder::InProcess, || {}).wait(),
            Outcome::Failed(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
