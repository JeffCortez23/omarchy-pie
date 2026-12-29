mod actions;
mod context;
mod hooks;
mod notify;
pub mod secure_tmp;
mod share;

use percent_encoding::percent_decode_str;
use serde::Deserialize;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const CLIPBOARD_TYPES_MAX_BYTES: usize = 64 * 1024; // 64 KiB
const CLIPBOARD_TEXT_MAX_BYTES: usize = 512 * 1024; // 512 KiB
const CLIPBOARD_PNG_MAX_BYTES: usize = 25 * 1024 * 1024; // 25 MiB
const HYPRCTL_MAX_BYTES: usize = 256 * 1024; // 256 KiB
const CHOOSER_MAX_BYTES: usize = 512 * 1024; // 512 KiB
const MAX_CLIPBOARD_CANDIDATE_PATHS: usize = 512;
const MAX_CLIPBOARD_LINE_BYTES: usize = 4096;
const CLIPBOARD_TEXT_TIMEOUT: Duration = Duration::from_secs(2);
const CLIPBOARD_PNG_TIMEOUT: Duration = Duration::from_secs(5);
const HYPRCTL_TIMEOUT: Duration = Duration::from_secs(2);
const SUMMON_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
enum BoundedReadError {
    Spawn(String),
    TooLarge { limit: usize },
    TimedOut,
    NonZeroExit,
    InvalidFormat,
    Io(String),
}

/// Captures a child process's stdout with a hard byte ceiling and optional wall-clock deadline.
/// Stops reading immediately on overflow (dropping the pipe and killing the child process) so
/// oversized or stalled clipboard owners cannot exhaust memory or hang the worker.
fn read_command_stdout_bounded(
    cmd: &mut Command,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> Result<Vec<u8>, BoundedReadError> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| BoundedReadError::Spawn(e.to_string()))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| BoundedReadError::Io("Failed to capture stdout".to_string()))?;

    let overflowed = Arc::new(AtomicBool::new(false));
    let overflowed_bg = Arc::clone(&overflowed);

    let reader_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len().saturating_add(n) > max_bytes {
                        overflowed_bg.store(true, Ordering::SeqCst);
                        drop(stdout);
                        buf.clear();
                        buf.shrink_to_fit();
                        return Ok(buf);
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(buf)
    });

    let deadline = timeout.map(|t| Instant::now() + t);
    let status = loop {
        if overflowed.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader_handle.join();
            return Err(BoundedReadError::TooLarge { limit: max_bytes });
        }

        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if let Some(dl) = deadline {
                    if Instant::now() >= dl {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = reader_handle.join();
                        return Err(BoundedReadError::TimedOut);
                    }
                    let remaining = dl.saturating_duration_since(Instant::now());
                    thread::sleep(remaining.min(Duration::from_millis(15)));
                } else {
                    thread::sleep(Duration::from_millis(25));
                }
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader_handle.join();
                return Err(BoundedReadError::Io(e.to_string()));
            }
        }
    };

    let buf = reader_handle
        .join()
        .map_err(|_| BoundedReadError::Io("Reader thread panicked".to_string()))?
        .map_err(BoundedReadError::Io)?;

    if overflowed.load(Ordering::SeqCst) {
        return Err(BoundedReadError::TooLarge { limit: max_bytes });
    }
    if !status.success() {
        return Err(BoundedReadError::NonZeroExit);
    }

    Ok(buf)
}

#[derive(Deserialize)]
struct CursorPos {
    x: i32,
    y: i32,
}

#[derive(Deserialize)]
struct MonitorInfo {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f64,
    focused: bool,
}

#[derive(Deserialize)]
struct ActiveWindow {
    #[serde(default)]
    class: String,
    #[serde(default)]
    pid: u32,
}

fn get_cursor_and_monitor() -> (i32, i32, i32, i32) {
    let mut cursor_cmd = Command::new("hyprctl");
    cursor_cmd.args(["cursorpos", "-j"]);
    let cursor: CursorPos =
        read_command_stdout_bounded(&mut cursor_cmd, HYPRCTL_MAX_BYTES, Some(HYPRCTL_TIMEOUT))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(CursorPos { x: 960, y: 540 });

    let mut monitors_cmd = Command::new("hyprctl");
    monitors_cmd.args(["monitors", "-j"]);
    let monitors: Vec<MonitorInfo> =
        read_command_stdout_bounded(&mut monitors_cmd, HYPRCTL_MAX_BYTES, Some(HYPRCTL_TIMEOUT))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();

    if let Some(m) = monitors
        .iter()
        .find(|m| m.focused)
        .or_else(|| monitors.first())
    {
        let scale = if m.scale > 0.1 { m.scale } else { 1.0 };
        let logical_w = (m.width as f64 / scale).round() as i32;
        let logical_h = (m.height as f64 / scale).round() as i32;
        let local_x = (cursor.x - m.x).clamp(0, logical_w);
        let local_y = (cursor.y - m.y).clamp(0, logical_h);
        return (local_x, local_y, logical_w, logical_h);
    }

    (cursor.x, cursor.y, 1920, 1080)
}

fn get_active_window() -> Option<ActiveWindow> {
    let mut cmd = Command::new("hyprctl");
    cmd.args(["activewindow", "-j"]);
    let out = read_command_stdout_bounded(&mut cmd, HYPRCTL_MAX_BYTES, Some(HYPRCTL_TIMEOUT)).ok()?;
    serde_json::from_slice(&out).ok()
}

fn parse_single_line_path(line: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let trimmed = line.trim().trim_matches('\'').trim_matches('"');
    if trimmed.is_empty() || trimmed == "copy" || trimmed == "cut" || trimmed.starts_with('#') {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("file://") {
        let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode_str(path_part).decode_utf8_lossy().to_string();
        let p = PathBuf::from(decoded);
        if p.exists() {
            return Some(fs::canonicalize(&p).unwrap_or(p));
        }
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Ok(home) = env::var("HOME") {
            let p = PathBuf::from(home).join(rest);
            if p.exists() {
                return Some(fs::canonicalize(&p).unwrap_or(p));
            }
        }
        return None;
    }

    let p = PathBuf::from(trimmed);
    if p.is_absolute() && p.exists() {
        return Some(fs::canonicalize(&p).unwrap_or(p));
    }

    if let Some(base) = cwd {
        let joined = base.join(trimmed);
        if joined.exists() {
            return Some(fs::canonicalize(&joined).unwrap_or(joined));
        }
    }

    None
}

fn parse_candidate_paths_bounded(
    raw: &str,
    cwd: Option<&Path>,
    max_entries: usize,
) -> Result<Vec<PathBuf>, String> {
    // Reject oversized selections BEFORE touching the filesystem (exists/canonicalize)
    let mut non_empty_count = 0usize;
    for line in raw.lines() {
        if line.len() > MAX_CLIPBOARD_LINE_BYTES {
            return Err("Selection contains an oversized path entry".to_string());
        }
        if !line.trim().is_empty() {
            non_empty_count += 1;
            if non_empty_count > max_entries {
                return Err(format!(
                    "Selection exceeds maximum {} entries",
                    max_entries
                ));
            }
        }
    }

    let mut results = Vec::new();
    for line in raw.lines() {
        if let Some(p) = parse_single_line_path(line, cwd) {
            if !results.contains(&p) {
                results.push(p);
            }
        }
    }
    Ok(results)
}

fn has_clipboard_mime(types_listing: &str, mime: &str) -> bool {
    types_listing.lines().any(|l| l.trim() == mime)
}

fn read_clipboard_types() -> Option<String> {
    let mut cmd = Command::new("wl-paste");
    cmd.arg("--list-types");
    let bytes = read_command_stdout_bounded(
        &mut cmd,
        CLIPBOARD_TYPES_MAX_BYTES,
        Some(CLIPBOARD_TEXT_TIMEOUT),
    )
    .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_clipboard_paths_from_cmd(cmd: &mut Command, win_cwd: Option<&Path>) -> Vec<PathBuf> {
    let Ok(bytes) = read_command_stdout_bounded(
        cmd,
        CLIPBOARD_TEXT_MAX_BYTES,
        Some(CLIPBOARD_TEXT_TIMEOUT),
    ) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    parse_candidate_paths_bounded(&text, win_cwd, MAX_CLIPBOARD_CANDIDATE_PATHS).unwrap_or_default()
}

fn read_clipboard_uri_list(types_listing: &str, win_cwd: Option<&Path>) -> Vec<PathBuf> {
    if has_clipboard_mime(types_listing, "text/uri-list") {
        let mut cmd = Command::new("wl-paste");
        cmd.args(["--type", "text/uri-list"]);
        let paths = read_clipboard_paths_from_cmd(&mut cmd, win_cwd);
        if !paths.is_empty() {
            return paths;
        }
    }

    if has_clipboard_mime(types_listing, "x-special/gnome-copied-files") {
        let mut cmd = Command::new("wl-paste");
        cmd.args(["--type", "x-special/gnome-copied-files"]);
        let paths = read_clipboard_paths_from_cmd(&mut cmd, win_cwd);
        if !paths.is_empty() {
            return paths;
        }
    }

    Vec::new()
}

/// Captures a PNG image from a clipboard command within strict byte and time bounds.
/// Rejects oversized, stalled, empty, or non-PNG payloads BEFORE creating any temporary file.
fn capture_clipboard_png_bounded(
    cmd: &mut Command,
    runtime_dir: &Path,
    max_bytes: usize,
    timeout: Duration,
) -> Result<PathBuf, BoundedReadError> {
    let bytes = read_command_stdout_bounded(cmd, max_bytes, Some(timeout))?;
    if bytes.is_empty() || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(BoundedReadError::InvalidFormat);
    }
    secure_tmp::write_private_file(runtime_dir, "clipboard", "png", &bytes)
        .map_err(BoundedReadError::Io)
}

/// Launches Omarchy's native Folio file chooser (`omarchy-file-select --multiple`)
/// so users can summon Omarchy Pie anywhere even without pre-selecting a file.
fn pick_files_with_folio_chooser() -> Vec<PathBuf> {
    let chooser_bin = if Path::new("/usr/share/omarchy/bin/omarchy-file-select").is_file() {
        "/usr/share/omarchy/bin/omarchy-file-select"
    } else {
        "omarchy-file-select"
    };

    let mut cmd = Command::new(chooser_bin);
    cmd.args(["--title", "Omarchy Pie — Select files", "--multiple"]);
    let Ok(bytes) = read_command_stdout_bounded(&mut cmd, CHOOSER_MAX_BYTES, None) else {
        return Vec::new();
    };

    let text = String::from_utf8_lossy(&bytes);
    parse_candidate_paths_bounded(&text, None, MAX_CLIPBOARD_CANDIDATE_PATHS).unwrap_or_default()
}

fn resolve_target_files(explicit_args: &[String], allow_picker: bool) -> Vec<PathBuf> {
    // 1. Explicit CLI arguments (e.g. from Folio's native right-click plugin "$@")
    if !explicit_args.is_empty() {
        let cwd = env::current_dir().ok();
        let mut resolved = Vec::new();
        for arg in explicit_args {
            if let Some(p) = parse_single_line_path(arg, cwd.as_deref()) {
                if !resolved.contains(&p) {
                    resolved.push(p);
                }
            }
        }
        if !resolved.is_empty() {
            return resolved;
        }
    }

    let active_win = get_active_window();
    let win_cwd = active_win
        .as_ref()
        .filter(|w| w.pid > 0)
        .and_then(|w| fs::read_link(format!("/proc/{}/cwd", w.pid)).ok());

    let is_file_manager = active_win
        .as_ref()
        .map(|w| {
            let c = w.class.to_lowercase();
            c.contains("folio")
                || c.contains("nautilus")
                || c.contains("thunar")
                || c.contains("dolphin")
                || c.contains("nemo")
                || c.contains("pcmanfm")
                || c.contains("echofiles")
        })
        .unwrap_or(false);

    // 2. Clipboard URI list (Folio Ctrl+C puts both text/uri-list & x-special/gnome-copied-files)
    let clipboard_types = read_clipboard_types().unwrap_or_default();
    let uri_paths = read_clipboard_uri_list(&clipboard_types, win_cwd.as_deref());
    if !uri_paths.is_empty() {
        return uri_paths;
    }

    // 3. Primary selection (e.g. highlighted path in terminal when not inside a file manager)
    if !is_file_manager {
        let mut cmd = Command::new("wl-paste");
        cmd.args(["--primary", "--no-newline"]);
        let paths = read_clipboard_paths_from_cmd(&mut cmd, win_cwd.as_deref());
        if !paths.is_empty() {
            return paths;
        }
    }

    // 4. Plain text paths in clipboard (e.g. Folio Ctrl+Shift+C "yank")
    {
        let mut cmd = Command::new("wl-paste");
        cmd.arg("--no-newline");
        let paths = read_clipboard_paths_from_cmd(&mut cmd, win_cwd.as_deref());
        if !paths.is_empty() {
            return paths;
        }
    }

    // 5. Raw screenshot / image in Wayland clipboard (bounded & validated before writing temp PNG)
    if has_clipboard_mime(&clipboard_types, "image/png") {
        if let Ok(runtime_dir) = secure_tmp::get_secure_runtime_dir() {
            let mut cmd = Command::new("wl-paste");
            cmd.args(["--type", "image/png"]);
            if let Ok(img_path) = capture_clipboard_png_bounded(
                &mut cmd,
                &runtime_dir,
                CLIPBOARD_PNG_MAX_BYTES,
                CLIPBOARD_PNG_TIMEOUT,
            ) {
                return vec![img_path];
            }
        }
    }

    // 6. Interactive fallback: open native Folio chooser (`omarchy-file-select`)
    if allow_picker {
        return pick_files_with_folio_chooser();
    }

    Vec::new()
}

fn summon_pie(explicit_args: &[String], print_only: bool, allow_picker: bool) {
    let targets = resolve_target_files(explicit_args, allow_picker && !print_only);
    if targets.is_empty() {
        if !allow_picker || print_only {
            notify::info(
                "Omarchy Pie",
                "Select a file in Files (Folio) or copy a file/image to clipboard first.",
                "󰑮",
            );
        }
        return;
    }

    let (cx, cy, mw, mh) = get_cursor_and_monitor();
    let payload = context::build_payload(&targets, cx, cy, mw, mh);
    let json_str = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());

    if print_only {
        println!("{}", json_str);
        return;
    }

    let mut summoned = false;
    for id in ["io.github.jeffcortez23.omarchy-pie", "elyefris.pie"] {
        let mut cmd = Command::new("/usr/share/omarchy/bin/omarchy-shell");
        cmd.env("OMARCHY_PATH", "/usr/share/omarchy")
            .args(["shell", "summon", id, &json_str]);
        if let Ok(bytes) =
            read_command_stdout_bounded(&mut cmd, CLIPBOARD_TYPES_MAX_BYTES, Some(SUMMON_TIMEOUT))
        {
            let reply = String::from_utf8_lossy(&bytes);
            if reply.trim() == "ok" {
                summoned = true;
                break;
            }
        }
    }

    if !summoned {
        notify::error(
            "Omarchy Pie Error",
            "Could not summon io.github.jeffcortez23.omarchy-pie in omarchy-shell. Ensure the plugin is enabled.",
            None,
        );
    }
}

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();

    if raw_args.is_empty() {
        summon_pie(&[], false, true);
        return;
    }

    let mut allow_picker = true;
    let mut args = Vec::new();
    for a in raw_args {
        if a == "--no-picker" {
            allow_picker = false;
        } else {
            args.push(a);
        }
    }

    if args.is_empty() {
        summon_pie(&[], false, allow_picker);
        return;
    }

    match args[0].as_str() {
        "summon" | "open" => {
            summon_pie(&args[1..], false, allow_picker);
        }
        "pick" => {
            let picked = pick_files_with_folio_chooser();
            if !picked.is_empty() {
                let strs: Vec<String> = picked
                    .into_iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                summon_pie(&strs, false, false);
            }
        }
        "inspect" => {
            summon_pie(&args[1..], true, false);
        }
        "exec" => {
            if args.len() < 3 {
                eprintln!("Usage: omarchy-pie exec <action_id> <file1> [file2 ...]");
                std::process::exit(1);
            }
            let action_id = &args[1];
            let files: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();
            if let Err(e) = actions::execute_action(action_id, &files) {
                eprintln!("Error: {}", e);
                std::process::exit(1);
            }
        }
        "stop-share" => {
            let _ = share::stop_active_share();
        }
        "install-hooks" => {
            let dir = args.get(1).map(PathBuf::from);
            if let Err(e) = hooks::install_hooks(dir.as_deref()) {
                eprintln!("Failed to install hooks: {}", e);
                std::process::exit(1);
            }
        }
        "--help" | "-h" | "help" => {
            println!("omarchy-pie v2.0.0 — Context-aware radial action wheel for Omarchy & Folio");
            println!();
            println!("Usage:");
            println!("  omarchy-pie [files...]                Open radial wheel for selected/clipboard files");
            println!("  omarchy-pie summon [files...]         Summon radial wheel in omarchy-shell");
            println!("  omarchy-pie pick                      Pick files with Folio chooser and open wheel");
            println!("  omarchy-pie inspect [files...]        Print detected context JSON and slices");
            println!("  omarchy-pie exec <action> <files...>  Execute an action directly on file(s)");
            println!("  omarchy-pie stop-share                Stop any active local Wi-Fi QR server");
            println!("  omarchy-pie install-hooks [dir]       Install ~/.local/bin symlink & Folio plugin");
        }
        _ => {
            summon_pie(&args, false, allow_picker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::DirBuilder;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[test]
    fn test_bounded_command_read_stops_stalled_process() {
        let mut cmd = Command::new("sleep");
        cmd.arg("10");
        let start = Instant::now();
        let err = read_command_stdout_bounded(&mut cmd, 1024, Some(Duration::from_millis(120)))
            .expect_err("stalled command must time out");
        assert_eq!(err, BoundedReadError::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn test_bounded_command_read_rejects_and_kills_oversized_stream() {
        let mut cmd = Command::new("yes");
        let start = Instant::now();
        let err = read_command_stdout_bounded(&mut cmd, 1024, Some(Duration::from_secs(5)))
            .expect_err("oversized stream must be rejected");
        assert_eq!(err, BoundedReadError::TooLarge { limit: 1024 });
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn test_capture_clipboard_png_rejects_oversized_before_writing_temp_file() {
        let runtime_dir = secure_tmp::get_secure_runtime_dir().expect("runtime dir");
        let test_dir = runtime_dir.join(format!("png_test_{}", secure_tmp::random_hex(6)));
        let fixture_dir = runtime_dir.join(format!("png_fix_{}", secure_tmp::random_hex(6)));
        DirBuilder::new()
            .mode(0o700)
            .create(&test_dir)
            .expect("create test dir");
        DirBuilder::new()
            .mode(0o700)
            .create(&fixture_dir)
            .expect("create fixture dir");

        // Build a 2048-byte PNG-prefixed fixture and stream it via `cat` against a 1024-byte ceiling
        let mut oversized_bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        oversized_bytes.resize(2048, 0);
        let oversized_fixture = fixture_dir.join("big.png");
        fs::write(&oversized_fixture, &oversized_bytes).unwrap();

        let mut oversized_cmd = Command::new("cat");
        oversized_cmd.arg(&oversized_fixture);
        let err = capture_clipboard_png_bounded(
            &mut oversized_cmd,
            &test_dir,
            1024,
            Duration::from_secs(2),
        )
        .expect_err("oversized PNG must be rejected");
        assert_eq!(err, BoundedReadError::TooLarge { limit: 1024 });
        assert_eq!(
            fs::read_dir(&test_dir).unwrap().count(),
            0,
            "oversized clipboard image must not create any temporary file"
        );

        // Within ceiling + valid PNG header succeeds with mode 0600
        let mut valid_bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        valid_bytes.resize(72, 0);
        let valid_fixture = fixture_dir.join("ok.png");
        fs::write(&valid_fixture, &valid_bytes).unwrap();

        let mut valid_cmd = Command::new("cat");
        valid_cmd.arg(&valid_fixture);
        let png_path = capture_clipboard_png_bounded(
            &mut valid_cmd,
            &test_dir,
            1024,
            Duration::from_secs(2),
        )
        .expect("valid bounded PNG should succeed");
        let meta = fs::symlink_metadata(&png_path).expect("png meta");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(meta.len(), 72);

        let _ = fs::remove_dir_all(&test_dir);
        let _ = fs::remove_dir_all(&fixture_dir);
    }

    #[test]
    fn test_parse_candidate_paths_bounded_rejects_oversized_selection() {
        // Exceeds entry count limit
        let many_lines = vec!["/tmp"; 10].join("\n");
        assert!(parse_candidate_paths_bounded(&many_lines, None, 5).is_err());

        // Exceeds single-line length limit
        let huge_line = format!("/tmp\n{}", "a".repeat(MAX_CLIPBOARD_LINE_BYTES + 1));
        assert!(parse_candidate_paths_bounded(&huge_line, None, 50).is_err());

        // Valid selection within bounds succeeds
        let ok = parse_candidate_paths_bounded("/tmp\n", None, 10).expect("valid path");
        assert_eq!(ok.len(), 1);
    }
}
