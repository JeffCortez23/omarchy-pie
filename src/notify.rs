use std::path::Path;
use std::process::{Command, Stdio};

fn has_omarchy_notify() -> bool {
    Path::new("/usr/share/omarchy/bin/omarchy-notification-send").is_file()
        || Command::new("which")
            .arg("omarchy-notification-send")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
}

fn omarchy_notify_bin() -> &'static str {
    if Path::new("/usr/share/omarchy/bin/omarchy-notification-send").is_file() {
        "/usr/share/omarchy/bin/omarchy-notification-send"
    } else {
        "omarchy-notification-send"
    }
}

/// Sends a clean Omarchy desktop notification (with glyph, optional replacement id,
/// optional image preview, and optional "Reveal in Files" action pointing to Folio).
/// Returns the notification ID when available so callers can update progress in place.
pub fn send(
    title: &str,
    body: &str,
    glyph: &str,
    replace_id: Option<u32>,
    image_path: Option<&Path>,
    reveal_dir: Option<&Path>,
    open_file: Option<&Path>,
) -> Option<u32> {
    if has_omarchy_notify() {
        let mut cmd = Command::new(omarchy_notify_bin());
        cmd.args(["--app-name", "Omarchy Pie", "-p"]);
        if !glyph.is_empty() {
            cmd.args(["-g", glyph]);
        }
        if let Some(id) = replace_id {
            if id > 0 {
                cmd.args(["-r", &id.to_string()]);
            }
        }
        if let Some(img) = image_path {
            if img.is_file() {
                cmd.args(["--image", img.to_string_lossy().as_ref()]);
            }
        }

        // Positional headline + description (omarchy-notification-send passes them
        // directly to D-Bus via busctl, immune to notify-send option injection).
        // Avoid leading dash in headline just in case option parser inspects it.
        let safe_title = if title.starts_with('-') {
            format!(" {}", title)
        } else {
            title.to_string()
        };
        let safe_body = if body.starts_with('-') {
            format!(" {}", body)
        } else {
            body.to_string()
        };
        cmd.arg(&safe_title);
        if !safe_body.is_empty() {
            cmd.arg(&safe_body);
        }

        if let Some(file) = open_file {
            if file.exists() {
                cmd.args([
                    "--action",
                    "Preview",
                    "folio",
                    "preview",
                    file.to_string_lossy().as_ref(),
                ]);
            }
        }
        if let Some(dir) = reveal_dir {
            if dir.is_dir() {
                cmd.args([
                    "--action",
                    "Open in Files",
                    "folio",
                    dir.to_string_lossy().as_ref(),
                ]);
            }
        }

        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return s.parse::<u32>().ok();
            }
        }
    }

    // Safe fallback using `--` separator so title/body cannot be parsed as options
    let _ = Command::new("notify-send")
        .args(["-a", "Omarchy Pie", "-i", "document-properties", "--", title, body])
        .spawn();
    None
}

pub fn info(title: &str, body: &str, glyph: &str) -> Option<u32> {
    send(title, body, glyph, None, None, None, None)
}

pub fn progress(title: &str, body: &str, glyph: &str) -> Option<u32> {
    send(title, body, glyph, None, None, None, None)
}

pub fn done_file(
    title: &str,
    body: &str,
    glyph: &str,
    replace_id: Option<u32>,
    output_file: &Path,
    is_image: bool,
) {
    let parent = output_file.parent();
    let img = if is_image { Some(output_file) } else { None };
    let _ = send(title, body, glyph, replace_id, img, parent, Some(output_file));
}

pub fn done_dir(
    title: &str,
    body: &str,
    glyph: &str,
    replace_id: Option<u32>,
    dir: &Path,
) {
    let _ = send(title, body, glyph, replace_id, None, Some(dir), None);
}

pub fn error(title: &str, body: &str, replace_id: Option<u32>) {
    let _ = send(title, body, "󰅚", replace_id, None, None, None);
}
