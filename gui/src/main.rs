//! remotelint desktop app: open a Roblox place/model file or a Rojo project,
//! scan it with the remotelint library and browse the findings.

// No console window on Windows (release builds; debug builds keep it for
// logs).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod state;
mod worker;

use eframe::egui;
use remotelint::subprocess::{DECODE_FAILED, DECODE_FLAG, decode_to_json};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = command_line(&args) {
        return code;
    }
    // `remotelint-gui MyGame.rbxl` ("Open with", or a file dropped on the
    // executable) scans that path right away.
    let initial = args.first().map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("remotelint")
            .with_app_id("remotelint")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([720.0, 420.0])
            .with_drag_and_drop(true)
            .with_icon(icon()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "remotelint",
        options,
        Box::new(move |cc| {
            let saved = cc
                .storage
                .and_then(|s| eframe::get_value::<state::Settings>(s, eframe::APP_KEY))
                .unwrap_or_default();
            let mut app = app::RemotelintApp::new(saved, worker::Decoder::for_this_app());
            if let Some(path) = initial {
                app.open(&cc.egui_ctx, path);
            }
            Ok(Box::new(app))
        }),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            show_startup_error(&e.to_string());
            ExitCode::from(2)
        }
    }
}

/// Non-window modes: `--version`, and the child-process place decoder used
/// by the scan (see `remotelint::subprocess`). `None` opens the window.
fn command_line(args: &[std::ffi::OsString]) -> Option<ExitCode> {
    let first = args.first()?;
    if first == "--version" || first == "-V" {
        attach_parent_console();
        let _ = writeln!(
            std::io::stdout(),
            "remotelint-gui {}",
            env!("CARGO_PKG_VERSION")
        );
        return Some(ExitCode::SUCCESS);
    }
    let file = match decode_arg(first)? {
        Ok(f) => f,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "error: {e}");
            return Some(ExitCode::from(2));
        }
    };
    // Decoder panics become one `error:` line, like the CLI.
    std::panic::set_hook(Box::new(|_| {}));
    let code = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || match decode_to_json(&file) {
            Ok(json) => {
                let mut out = std::io::stdout().lock();
                match out.write_all(json.as_bytes()).and_then(|()| out.flush()) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(_) => ExitCode::from(2),
                }
            }
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "error: {e}");
                ExitCode::from(DECODE_FAILED)
            }
        })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| {
            let _ = writeln!(
                std::io::stderr(),
                "error: internal error in the place file decoder"
            );
            ExitCode::from(DECODE_FAILED)
        });
    Some(code)
}

/// `--internal-decode-place=<file>` (as `remotelint::subprocess` passes it):
/// `Some(Ok(file))`, for any OS path, also one that is not valid Unicode
/// (the parent appends the raw OS string, like the CLI's clap `PathBuf`
/// accepts). The flag without `=<file>` or with other text after it is a
/// usage error; any other argument is `None`.
fn decode_arg(arg: &OsStr) -> Option<Result<PathBuf, String>> {
    let rest = strip_ascii_prefix(arg, DECODE_FLAG)?;
    Some(match strip_ascii_prefix(&rest, "=") {
        Some(file) if !file.is_empty() => Ok(PathBuf::from(file)),
        _ if rest.is_empty() || rest == "=" => Err(format!("{DECODE_FLAG} needs =<file>")),
        _ => Err(format!("unknown option: {}", arg.to_string_lossy())),
    })
}

/// `s` without the ASCII `prefix`, working on the OS string itself so that
/// the rest may be any path.
fn strip_ascii_prefix(s: &OsStr, prefix: &str) -> Option<OsString> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let wide: Vec<u16> = s.encode_wide().collect();
        let p: Vec<u16> = prefix.encode_utf16().collect();
        wide.strip_prefix(p.as_slice()).map(OsString::from_wide)
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        s.as_bytes()
            .strip_prefix(prefix.as_bytes())
            .map(|b| OsString::from_vec(b.to_vec()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        s.to_str()?.strip_prefix(prefix).map(OsString::from)
    }
}

/// The Windows release build is a GUI program (no console window), so
/// `remotelint-gui --version` typed in cmd or PowerShell had no stdout and
/// printed nothing. Without a redirected stdout, attach to the console of
/// the parent process so that the line appears there; a pipe or file is
/// used as before. Win32: `GetStdHandle`
/// (https://learn.microsoft.com/en-us/windows/console/getstdhandle, NULL
/// when the program has no standard handles) and `AttachConsole` with
/// `ATTACH_PARENT_PROCESS`
/// (https://learn.microsoft.com/en-us/windows/console/attachconsole).
#[cfg(all(windows, not(debug_assertions)))]
fn attach_parent_console() {
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(std_handle: u32) -> *mut std::ffi::c_void;
        fn AttachConsole(process_id: u32) -> i32;
    }
    // SAFETY: both functions take plain integers; the returned handle is
    // only compared, never dereferenced.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out as isize == -1 {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Console programs (debug builds, other systems) already have one.
#[cfg(not(all(windows, not(debug_assertions))))]
fn attach_parent_console() {}

/// The window could not be created (no graphics driver, no display): say so
/// where a user without a terminal sees it.
fn show_startup_error(message: &str) {
    let text = format!(
        "remotelint could not open its window:\n\n{message}\n\nThe command-line tool (remotelint) works without a graphics driver."
    );
    let _ = writeln!(std::io::stderr(), "{text}");
    let _ = rfd::MessageDialog::new()
        .set_title("remotelint")
        .set_description(text)
        .set_level(rfd::MessageLevel::Error)
        .show();
}

/// Window icon, drawn in code: a white shield on a red rounded square.
fn icon() -> egui::IconData {
    const N: u32 = 64;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = ((x as f32 + 0.5) / N as f32, (y as f32 + 0.5) / N as f32);
            // Rounded square with corner radius 0.18.
            let r = 0.18;
            let dx = (fx - 0.5).abs() - (0.5 - r);
            let dy = (fy - 0.5).abs() - (0.5 - r);
            let outside = dx > 0.0 && dy > 0.0 && dx * dx + dy * dy > r * r;
            // Shield: straight sides down to 55 %, then a point at 86 %.
            let half = if fy < 0.55 {
                0.28
            } else {
                0.28 * (0.86 - fy) / 0.31
            };
            let shield = (0.16..0.86).contains(&fy) && (fx - 0.5).abs() < half;
            let px = if outside {
                [0, 0, 0, 0]
            } else if shield {
                [255, 255, 255, 255]
            } else {
                [200, 40, 50, 255]
            };
            rgba.extend_from_slice(&px);
        }
    }
    egui::IconData {
        rgba,
        width: N,
        height: N,
    }
}

impl eframe::App for app::RemotelintApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_the_cli() {
        assert_eq!(env!("CARGO_PKG_VERSION"), remotelint::output::VERSION);
    }

    #[test]
    fn icon_is_square_rgba() {
        let i = icon();
        assert_eq!(i.rgba.len(), (i.width * i.height * 4) as usize);
    }

    #[test]
    fn decoder_flag_parsing() {
        assert_eq!(
            decode_arg(OsStr::new("--internal-decode-place=a b.rbxl")),
            Some(Ok(PathBuf::from("a b.rbxl")))
        );
        assert_eq!(
            decode_arg(OsStr::new("--internal-decode-place=-x.rbxl")),
            Some(Ok(PathBuf::from("-x.rbxl")))
        );
        for usage in ["--internal-decode-place", "--internal-decode-place="] {
            let e = decode_arg(OsStr::new(usage)).unwrap().unwrap_err();
            assert!(e.contains("needs =<file>"), "{usage}: {e}");
        }
        let e = decode_arg(OsStr::new("--internal-decode-placeX"))
            .unwrap()
            .unwrap_err();
        assert!(e.starts_with("unknown option"), "{e}");
        assert_eq!(decode_arg(OsStr::new("MyGame.rbxl")), None);
        assert_eq!(
            command_line(&["--internal-decode-place".into()]),
            Some(ExitCode::from(2))
        );
    }

    /// A place file whose path is not valid Unicode is decoded (the parent
    /// passes the raw OS string), not refused as before.
    #[test]
    fn decoder_flag_accepts_non_unicode_paths() {
        #[cfg(windows)]
        let file = {
            use std::os::windows::ffi::OsStringExt;
            // An unpaired surrogate: a valid Windows file name, not Unicode.
            OsString::from_wide(&[0x61, 0xD800, 0x2E, 0x72, 0x62, 0x78, 0x6C])
        };
        #[cfg(unix)]
        let file = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(b"a\xff.rbxl".to_vec())
        };
        assert!(file.to_str().is_none());
        let mut arg = OsString::from("--internal-decode-place=");
        arg.push(&file);
        assert_eq!(decode_arg(&arg), Some(Ok(PathBuf::from(file))));
    }

    #[test]
    fn window_mode_without_arguments() {
        assert!(command_line(&[]).is_none());
        assert!(command_line(&["some/folder".into()]).is_none());
    }
}
