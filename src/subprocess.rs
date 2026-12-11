//! Decoding place/model files in a child process.
//!
//! A corrupt or crafted `.rbxl`/`.rbxm` file can make the decoder allocate
//! without bound or crash. The CLI and the desktop app therefore run the
//! decoder in a copy of their own executable (started with
//! [`DECODE_FLAG`]`=<file>`), which prints the scripts as JSON; a crash or
//! timeout only ends the child, and the file is reported as not analysed.

use crate::place::PlaceScript;
use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Hidden command-line flag that makes an executable decode one place/model
/// file and print its scripts as JSON (see [`decode_to_json`]).
pub const DECODE_FLAG: &str = "--internal-decode-place";

/// Exit code of the child decoder when the file is not a valid place/model.
pub const DECODE_FAILED: u8 = 3;

/// Default time limit for decoding one place/model file
/// (`REMOTELINT_DECODE_TIMEOUT`, in seconds, overrides it).
const DECODE_TIMEOUT_SECS: u64 = 300;

/// Upper bound for the JSON the child decoder may print (the scripts'
/// sources plus their instance paths, which `place::MAX_TOTAL_PATH_BYTES`
/// bounds); more makes the file "not analysed".
const MAX_DECODER_OUTPUT: u64 = 3 * 1024 * 1024 * 1024;

/// Only the start of the child's stderr is kept.
const MAX_DECODER_STDERR: u64 = 64 * 1024;

pub fn decode_timeout() -> Duration {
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
/// [`decode_timeout`]. `exe` must handle [`DECODE_FLAG`] (see
/// [`decode_to_json`]).
pub fn decode_in_child(exe: &Path, file: &Path) -> Result<Vec<PlaceScript>, String> {
    decode_in_child_cancellable(exe, file, &|| false)
}

/// Like [`decode_in_child`]; the child is also killed as soon as `cancelled`
/// returns true (checked every 10 ms), and the result is an error.
pub fn decode_in_child_cancellable(
    exe: &Path,
    file: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<PlaceScript>, String> {
    // `--flag=value`, so that a path starting with `-` is not read as a flag.
    let mut arg = OsString::from(format!("{DECODE_FLAG}="));
    arg.push(file.as_os_str());
    let mut child = Command::new(exe)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the decoder process: {e}"))?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("cannot read from the decoder process".to_string());
    };
    let out_reader = std::thread::spawn(move || read_limited(stdout, MAX_DECODER_OUTPUT));
    let err_reader = std::thread::spawn(move || read_limited(stderr, MAX_DECODER_STDERR));
    let timeout = decode_timeout();
    let start = Instant::now();
    let status = loop {
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("cancelled".to_string());
        }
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

/// The child side of [`decode_in_child`]: decode `file` in this process and
/// return the scripts as the JSON the parent expects on stdout. On `Err` the
/// child prints `error: <message>` to stderr and exits with
/// [`DECODE_FAILED`].
pub fn decode_to_json(file: &Path) -> Result<String, String> {
    let scripts = crate::scan::decode_place_file(file)?;
    serde_json::to_string(&scripts).map_err(|e| format!("cannot encode the scripts: {e}"))
}
