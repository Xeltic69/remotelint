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
use std::io::Write;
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
        let _ = writeln!(
            std::io::stdout(),
            "remotelint-gui {}",
            env!("CARGO_PKG_VERSION")
        );
        return Some(ExitCode::SUCCESS);
    }
    let file = first
        .to_str()
        .and_then(|s| s.strip_prefix(DECODE_FLAG))
        .and_then(|s| s.strip_prefix('='));
    let file = match file {
        Some(f) => std::path::PathBuf::from(f),
        None if first.as_encoded_bytes().starts_with(DECODE_FLAG.as_bytes()) => {
            let _ = writeln!(std::io::stderr(), "error: the path is not valid Unicode");
            return Some(ExitCode::from(DECODE_FAILED));
        }
        None => return None,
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
    fn window_mode_without_arguments() {
        assert!(command_line(&[]).is_none());
        assert!(command_line(&["some/folder".into()]).is_none());
    }
}
