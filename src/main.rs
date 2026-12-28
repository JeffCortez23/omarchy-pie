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
use std::path::{Path, PathBuf};
use std::process::Command;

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
    let cursor: CursorPos = Command::new("hyprctl")
        .args(["cursorpos", "-j"])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(CursorPos { x: 960, y: 540 });

    let monitors: Vec<MonitorInfo> = Command::new("hyprctl")
        .args(["monitors", "-j"])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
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
    let out = Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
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

fn parse_candidate_paths(raw: &str, cwd: Option<&Path>) -> Vec<PathBuf> {
    let mut results = Vec::new();
    for line in raw.lines() {
        if let Some(p) = parse_single_line_path(line, cwd) {
            if !results.contains(&p) {
                results.push(p);
            }
        }
    }
    results
}

fn read_clipboard_uri_list(win_cwd: Option<&Path>) -> Vec<PathBuf> {
    let types_out = Command::new("wl-paste")
        .arg("--list-types")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    if types_out.contains("text/uri-list") {
        if let Ok(out) = Command::new("wl-paste")
            .args(["--type", "text/uri-list"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let paths = parse_candidate_paths(&text, win_cwd);
            if !paths.is_empty() {
                return paths;
            }
        }
    }

    if types_out.contains("x-special/gnome-copied-files") {
        if let Ok(out) = Command::new("wl-paste")
            .args(["--type", "x-special/gnome-copied-files"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let paths = parse_candidate_paths(&text, win_cwd);
            if !paths.is_empty() {
                return paths;
            }
        }
    }

    Vec::new()
}

/// Launches Omarchy's native Folio file chooser (`omarchy-file-select --multiple`)
/// so users can summon Omarchy Pie anywhere even without pre-selecting a file.
fn pick_files_with_folio_chooser() -> Vec<PathBuf> {
    let chooser_bin = if Path::new("/usr/share/omarchy/bin/omarchy-file-select").is_file() {
        "/usr/share/omarchy/bin/omarchy-file-select"
    } else {
        "omarchy-file-select"
    };

    let Ok(out) = Command::new(chooser_bin)
        .args(["--title", "Omarchy Pie — Select files", "--multiple"])
        .output()
    else {
        return Vec::new();
    };

    if !out.status.success() {
        return Vec::new();
    }

    let text = String::from_utf8_lossy(&out.stdout);
    parse_candidate_paths(&text, None)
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
    let uri_paths = read_clipboard_uri_list(win_cwd.as_deref());
    if !uri_paths.is_empty() {
        return uri_paths;
    }

    // 3. Primary selection (e.g. highlighted path in terminal when not inside a file manager)
    if !is_file_manager {
        if let Ok(out) = Command::new("wl-paste")
            .args(["--primary", "--no-newline"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let paths = parse_candidate_paths(&text, win_cwd.as_deref());
                if !paths.is_empty() {
                    return paths;
                }
            }
        }
    }

    // 4. Plain text paths in clipboard (e.g. Folio Ctrl+Shift+C "yank")
    if let Ok(out) = Command::new("wl-paste").arg("--no-newline").output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let paths = parse_candidate_paths(&text, win_cwd.as_deref());
            if !paths.is_empty() {
                return paths;
            }
        }
    }

    // 5. Raw screenshot / image in Wayland clipboard (saved privately in 0700 runtime dir)
    let types_out = Command::new("wl-paste")
        .arg("--list-types")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    if types_out.contains("image/png") {
        if let Ok(runtime_dir) = secure_tmp::get_secure_runtime_dir() {
            if let Ok(out) = Command::new("wl-paste")
                .args(["--type", "image/png"])
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    if let Ok(img_path) = secure_tmp::write_private_file(
                        &runtime_dir,
                        "clipboard",
                        "png",
                        &out.stdout,
                    ) {
                        return vec![img_path];
                    }
                }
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
        if let Ok(out) = Command::new("/usr/share/omarchy/bin/omarchy-shell")
            .env("OMARCHY_PATH", "/usr/share/omarchy")
            .args(["shell", "summon", id, &json_str])
            .output()
        {
            let reply = String::from_utf8_lossy(&out.stdout);
            if out.status.success() && reply.trim() == "ok" {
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
