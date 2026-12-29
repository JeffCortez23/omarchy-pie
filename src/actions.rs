use crate::notify;
use crate::secure_tmp;
use crate::share;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use image::imageops::FilterType;
use image::{GenericImageView, ImageFormat};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_DATA_URI_BYTES: u64 = 25 * 1024 * 1024;
const MAX_TEXT_READ_BYTES: u64 = 10 * 1024 * 1024;
const MAX_JSON_READ_BYTES: u64 = 25 * 1024 * 1024;
const MAX_IMAGE_CLIPBOARD_BYTES: u64 = 50 * 1024 * 1024;
const MAX_ARCHIVE_INPUT_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB compressed copy cap
const MAX_ARCHIVE_ENTRIES: usize = 5_000;
const MAX_ARCHIVE_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB
const MAX_ARCHIVE_INSPECT_SECS: u64 = 15;
const MAX_ARCHIVE_EXTRACT_SECS: u64 = 120;
const MAX_ARCHIVE_LIST_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Opens a regular file, verifies its size via file-descriptor metadata BEFORE allocating
/// or reading, and enforces a hard `take(max_bytes + 1)` cap against concurrent growth.
fn read_file_bounded(input: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let file = File::open(input).map_err(|e| format!("Could not open file: {}", e))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Could not read file metadata: {}", e))?;

    if !meta.is_file() {
        return Err("Target is not a regular file".to_string());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "File size ({}) exceeds the {} limit",
            crate::context::format_size(meta.len()),
            crate::context::format_size(max_bytes)
        ));
    }

    let mut buf = Vec::with_capacity((meta.len().min(max_bytes)) as usize);
    let mut limited = file.take(max_bytes + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| format!("Could not read file: {}", e))?;

    if buf.len() as u64 > max_bytes {
        return Err(format!(
            "File grew past the {} limit while reading",
            crate::context::format_size(max_bytes)
        ));
    }

    Ok(buf)
}

fn read_text_bounded(input: &Path, max_bytes: u64) -> Result<String, String> {
    let bytes = read_file_bounded(input, max_bytes)?;
    String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8 text".to_string())
}

fn read_command_output_bounded(
    cmd: &mut Command,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start command: {}", e))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture stdout".to_string())?;

    let reader_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut truncated = false;
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len() + n > max_bytes {
                        let remain = max_bytes.saturating_sub(buf.len());
                        buf.extend_from_slice(&chunk[..remain]);
                        truncated = true;
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(_) => break,
            }
        }
        (buf, truncated)
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader_handle.join();
                    return Err(format!(
                        "Archive inspection timed out after {} seconds",
                        timeout.as_secs()
                    ));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(remaining.min(Duration::from_millis(40)));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader_handle.join();
                return Err(e.to_string());
            }
        }
    };

    let (buf, truncated) = reader_handle
        .join()
        .map_err(|_| "Archive reader thread panicked".to_string())?;

    if truncated {
        return Err("Archive listing exceeds safety size limit".to_string());
    }
    if !status.success() {
        return Err("Archive inspection command failed".to_string());
    }
    Ok(buf)
}

pub fn wl_copy(text: &str) {
    if let Ok(mut child) = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

pub fn wl_copy_bytes(mime: &str, data: &[u8]) -> bool {
    if let Ok(mut child) = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(data);
        }
        return child.wait().map(|s| s.success()).unwrap_or(false);
    }
    false
}

fn has_cmd(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn unique_output_path(base_dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let candidate = base_dir.join(format!("{}.{}", stem, ext));
    if !candidate.exists() && fs::symlink_metadata(&candidate).is_err() {
        return candidate;
    }
    for i in 1..1000 {
        let numbered = base_dir.join(format!("{}_{}.{}", stem, i, ext));
        if !numbered.exists() && fs::symlink_metadata(&numbered).is_err() {
            return numbered;
        }
    }
    base_dir.join(format!("{}_{}.{}", stem, secure_tmp::random_hex(4), ext))
}

fn write_new_file(path: &Path, content: &[u8]) -> Result<(), String> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("Failed to create {:?}: {}", path, e))?;
    f.write_all(content)
        .map_err(|e| format!("Failed to write {:?}: {}", path, e))?;
    f.flush()
        .map_err(|e| format!("Failed to flush {:?}: {}", path, e))?;
    Ok(())
}

pub fn execute_action(action_id: &str, raw_inputs: &[PathBuf]) -> Result<(), String> {
    if raw_inputs.is_empty() {
        let msg = "No target files provided".to_string();
        notify::error("Omarchy Pie", &msg, None);
        return Err(msg);
    }

    let mut inputs = Vec::with_capacity(raw_inputs.len());
    for p in raw_inputs {
        if !p.exists() {
            let msg = format!("File does not exist: {}", p.display());
            notify::error("Omarchy Pie", &msg, None);
            return Err(msg);
        }
        // Canonicalize so every path is absolute (starts with `/`, never `-`)
        let canon = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        inputs.push(canon);
    }
    let inputs = inputs.as_slice();

    // Actions that natively accept the whole batch at once
    match action_id {
        "send_localsend" => return share::send_via_localsend(inputs),
        "share_qr" => return share::serve_file_qr(inputs),
        "upload_0x0" => return share::upload_to_0x0(inputs),
        "copy_path" => {
            let joined = inputs
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            wl_copy(&joined);
            let title = if inputs.len() == 1 {
                "Path copied"
            } else {
                "Paths copied"
            };
            let body = if inputs.len() == 1 {
                joined
            } else {
                format!("{} paths copied to clipboard", inputs.len())
            };
            notify::info(title, &body, "󰅍");
            return Ok(());
        }
        "archive_zip" if inputs.len() > 1 => return create_zip_batch(inputs),
        "archive_zst" if inputs.len() > 1 => return create_tar_zst_batch(inputs),
        "sha256_sum" if inputs.len() > 1 => return compute_sha256_batch(inputs),
        "reveal_folio" => return reveal_in_folio(&inputs[0]),
        "folio_preview" => return open_folio_preview(&inputs[0]),
        _ => {}
    }

    // Batch loop for per-file actions
    if inputs.len() > 1 {
        let total = inputs.len();
        let notif_id = notify::progress(
            &format!("Processing {} items…", total),
            &format!("Running {}", action_id),
            "󰑮",
        );

        let mut ok_count = 0usize;
        let mut last_err = String::new();
        for p in inputs {
            match execute_single(action_id, p, true) {
                Ok(_) => ok_count += 1,
                Err(e) => last_err = e,
            }
        }

        let parent = inputs[0].parent().unwrap_or_else(|| Path::new("."));
        if ok_count == total {
            notify::done_dir(
                &format!("Batch complete ({}/{})", ok_count, total),
                "All selected items processed",
                "󰄬",
                notif_id,
                parent,
            );
            Ok(())
        } else if ok_count > 0 {
            notify::done_dir(
                &format!("Completed {}/{} items", ok_count, total),
                &last_err,
                "󰀪",
                notif_id,
                parent,
            );
            Ok(())
        } else {
            notify::error("Batch failed", &last_err, notif_id);
            Err(last_err)
        }
    } else {
        execute_single(action_id, &inputs[0], false)
    }
}

fn execute_single(action_id: &str, file_path: &Path, quiet: bool) -> Result<(), String> {
    let fallback_dir = secure_tmp::get_secure_runtime_dir().unwrap_or_else(|_| PathBuf::from("."));
    let parent = file_path.parent().unwrap_or(&fallback_dir);
    let stem = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");

    match action_id {
        // Image format conversions
        "to_webp" => convert_image(file_path, parent, stem, "webp", quiet),
        "to_png" => convert_image(file_path, parent, stem, "png", quiet),
        "to_jpg" => convert_image(file_path, parent, stem, "jpg", quiet),
        "to_ico" => convert_to_ico(file_path, parent, stem, quiet),
        "to_avif" => convert_image_avif(file_path, parent, stem, quiet),

        // Image optimization & scaling
        "compress_img" => compress_image_weight(file_path, parent, stem, quiet),
        "resize_50" | "scale_50" => scale_image_percent(file_path, parent, stem, 50, quiet),
        "scale_75" => scale_image_percent(file_path, parent, stem, 75, quiet),
        "scale_25" => scale_image_percent(file_path, parent, stem, 25, quiet),
        "scale_1080" => scale_image_max_dim(file_path, parent, stem, 1920, "1080p", quiet),
        "scale_720" => scale_image_max_dim(file_path, parent, stem, 1280, "720p", quiet),
        "scale_square" => scale_image_square(file_path, parent, stem, 512, quiet),

        // Image transforms & tools
        "img_grayscale" => transform_image(file_path, parent, stem, "grayscale", quiet),
        "rot_90_cw" => transform_image(file_path, parent, stem, "rot90", quiet),
        "rot_90_ccw" => transform_image(file_path, parent, stem, "rot270", quiet),
        "rot_180" => transform_image(file_path, parent, stem, "rot180", quiet),
        "flip_h" => transform_image(file_path, parent, stem, "fliph", quiet),
        "extract_palette" => extract_dominant_palette(file_path),
        "strip_exif" => strip_exif_metadata(file_path, parent, stem, quiet),
        "copy_image" => copy_image_to_clipboard(file_path),
        "ocr_text" => run_ocr(file_path),

        // Filename normalization
        "slugify_name" | "norm_kebab" => normalize_filename(file_path, "kebab", quiet),
        "norm_snake" => normalize_filename(file_path, "snake", quiet),
        "norm_camel" => normalize_filename(file_path, "camel", quiet),
        "norm_date" => normalize_filename(file_path, "date", quiet),
        "norm_clean" => normalize_filename(file_path, "clean", quiet),
        "norm_lower" => normalize_filename(file_path, "lower", quiet),

        // Video & Audio
        "video_to_gif" => convert_video_to_gif(file_path, parent, stem, quiet),
        "extract_mp3" => convert_ffmpeg(
            file_path,
            parent,
            stem,
            "mp3",
            &["-vn", "-c:a", "libmp3lame", "-b:a", "192k"],
            quiet,
        ),
        "audio_to_wav" => convert_ffmpeg(file_path, parent, stem, "wav", &["-vn"], quiet),
        "audio_to_flac" => convert_ffmpeg(file_path, parent, stem, "flac", &["-vn", "-c:a", "flac"], quiet),
        "audio_to_opus" => convert_ffmpeg(
            file_path,
            parent,
            stem,
            "opus",
            &["-vn", "-c:a", "libopus", "-b:a", "96k"],
            quiet,
        ),
        "audio_normalize" => normalize_audio(file_path, parent, stem, quiet),
        "compress_discord" => compress_video(file_path, parent, stem, quiet),
        "mute_video" => mute_video(file_path, parent, stem, quiet),
        "video_thumbnail" => extract_video_frame(file_path, parent, stem, quiet),
        "video_to_mp4" => convert_ffmpeg(
            file_path,
            parent,
            stem,
            "mp4",
            &["-c:v", "libx264", "-preset", "fast", "-c:a", "aac"],
            quiet,
        ),
        "video_to_webm" => convert_ffmpeg(
            file_path,
            parent,
            stem,
            "webm",
            &["-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0", "-c:a", "libopus"],
            quiet,
        ),

        // Documents, Data, Configs & Code
        "pdf_to_png" => convert_pdf_to_png(file_path, parent, stem),
        "pdf_to_text" => extract_pdf_text(file_path),
        "csv_to_json" => convert_csv_to_json(file_path, parent, stem),
        "file_stats" => compute_file_stats(file_path),
        "json_pretty" => format_json_file(file_path, parent, stem, true),
        "json_minify" => format_json_file(file_path, parent, stem, false),
        "md_to_html" => convert_md_to_html(file_path, parent, stem),
        "copy_content" => copy_text_content(file_path),
        "chmod_x" => make_executable(file_path),
        "run_script" => run_script_in_terminal(file_path),
        "run_binary" => run_binary_direct(file_path),
        "open_blender" => open_in_blender(file_path),

        // Archives
        "archive_zip" => create_zip_single(file_path, parent, stem),
        "archive_zst" => create_tar_zst_single(file_path, parent, stem),
        "extract_archive" => extract_archive(file_path, parent, stem),
        "list_archive" => list_archive_contents(file_path),

        // Universal
        "copy_data_uri" => copy_as_data_uri(file_path),
        "sha256_sum" => compute_sha256_or_dir_size(file_path),
        "open_terminal" => open_in_terminal(file_path),
        "open_nvim" => open_in_nvim(file_path),

        other => {
            let msg = format!("Unknown action: {}", other);
            notify::error("Omarchy Pie", &msg, None);
            Err(msg)
        }
    }
}

fn reveal_in_folio(input: &Path) -> Result<(), String> {
    let dir = if input.is_dir() {
        input
    } else {
        input.parent().unwrap_or_else(|| Path::new("."))
    };
    let _ = Command::new("uwsm-app")
        .args(["--", "folio", dir.to_str().unwrap_or(".")])
        .spawn();
    Ok(())
}

fn open_folio_preview(input: &Path) -> Result<(), String> {
    let _ = Command::new("uwsm-app")
        .args(["--", "folio", "preview", input.to_str().unwrap_or("")])
        .spawn();
    Ok(())
}

fn copy_image_to_clipboard(input: &Path) -> Result<(), String> {
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    if ext == "png" {
        let data = read_file_bounded(input, MAX_IMAGE_CLIPBOARD_BYTES)?;
        if wl_copy_bytes("image/png", &data) {
            notify::info(
                "Image copied to clipboard",
                &input.file_name().unwrap_or_default().to_string_lossy(),
                "󰅍",
            );
            return Ok(());
        }
    }

    // Encode any image format to PNG bytes for Wayland clipboard compatibility
    let mut png_bytes = Vec::new();
    if let Ok(img) = image::open(input) {
        let mut cursor = std::io::Cursor::new(&mut png_bytes);
        img.write_to(&mut cursor, ImageFormat::Png)
            .map_err(|e| e.to_string())?;
    } else if has_cmd("magick") {
        let out = Command::new("magick")
            .args([input.to_str().unwrap_or(""), "png:-"])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err("Failed to render image to PNG for clipboard".to_string());
        }
        png_bytes = out.stdout;
    } else {
        return Err("Unsupported image format for clipboard copy".to_string());
    }

    if wl_copy_bytes("image/png", &png_bytes) {
        notify::info(
            "Image copied to clipboard",
            &input.file_name().unwrap_or_default().to_string_lossy(),
            "󰅍",
        );
        Ok(())
    } else {
        Err("wl-copy failed".to_string())
    }
}

fn convert_image(
    input: &Path,
    parent: &Path,
    stem: &str,
    target_ext: &str,
    quiet: bool,
) -> Result<(), String> {
    let output = unique_output_path(parent, stem, target_ext);
    let notif_id = if !quiet {
        notify::progress(
            "Converting image…",
            &format!(
                "{} ➔ {}",
                input.file_name().unwrap_or_default().to_string_lossy(),
                output.file_name().unwrap_or_default().to_string_lossy()
            ),
            "󰋩",
        )
    } else {
        None
    };

    let in_ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    // Prefer ImageMagick for formats the pure-Rust image crate doesn't decode (SVG, HEIC, JXL, AVIF)
    let needs_magick = matches!(in_ext.as_str(), "svg" | "heic" | "heif" | "jxl" | "avif");
    if needs_magick && has_cmd("magick") {
        let status = Command::new("magick")
            .args([
                input.to_str().unwrap_or(""),
                "-auto-orient",
                output.to_str().unwrap_or(""),
            ])
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() && output.is_file() {
            if !quiet {
                wl_copy(&output.to_string_lossy());
                notify::done_file(
                    "Conversion completed",
                    &format!(
                        "{} (path copied)",
                        output.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    "󰄬",
                    notif_id,
                    &output,
                    true,
                );
            }
            return Ok(());
        }
    }

    if in_ext != "svg" {
        if let Ok(img) = image::open(input) {
            let fmt = match target_ext {
                "png" => ImageFormat::Png,
                "jpg" | "jpeg" => ImageFormat::Jpeg,
                "webp" => ImageFormat::WebP,
                _ => ImageFormat::Png,
            };
            if img.save_with_format(&output, fmt).is_ok() {
                if !quiet {
                    wl_copy(&output.to_string_lossy());
                    notify::done_file(
                        "Conversion completed",
                        &format!(
                            "{} (path copied)",
                            output.file_name().unwrap_or_default().to_string_lossy()
                        ),
                        "󰄬",
                        notif_id,
                        &output,
                        true,
                    );
                }
                return Ok(());
            }
        }
    }

    convert_ffmpeg(input, parent, stem, target_ext, &[], quiet)
}

fn convert_image_avif(input: &Path, parent: &Path, stem: &str, quiet: bool) -> Result<(), String> {
    if has_cmd("magick") {
        let output = unique_output_path(parent, stem, "avif");
        let notif_id = if !quiet {
            notify::progress(
                "Converting to AVIF…",
                &output.file_name().unwrap_or_default().to_string_lossy(),
                "󰋩",
            )
        } else {
            None
        };
        if Command::new("magick")
            .args([
                input.to_str().unwrap_or(""),
                "-auto-orient",
                "-quality",
                "65",
                output.to_str().unwrap_or(""),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
            && output.is_file()
        {
            if !quiet {
                wl_copy(&output.to_string_lossy());
                notify::done_file(
                    "AVIF ready",
                    &output.file_name().unwrap_or_default().to_string_lossy(),
                    "󰄬",
                    notif_id,
                    &output,
                    false,
                );
            }
            return Ok(());
        }
    }

    convert_ffmpeg(
        input,
        parent,
        stem,
        "avif",
        &["-c:v", "libaom-av1", "-still-picture", "1", "-crf", "30"],
        quiet,
    )
}

fn convert_to_ico(input: &Path, parent: &Path, stem: &str, quiet: bool) -> Result<(), String> {
    let output = unique_output_path(parent, stem, "ico");
    let img = image::open(input).map_err(|e| format!("Could not open image: {}", e))?;
    let icon = img.resize_exact(64, 64, FilterType::Lanczos3);
    icon.save_with_format(&output, ImageFormat::Ico)
        .map_err(|e| format!("Error saving ICO: {}", e))?;
    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "Favicon .ICO created (64×64)",
            &output.file_name().unwrap_or_default().to_string_lossy(),
            "󰀻",
            None,
            &output,
            false,
        );
    }
    Ok(())
}

fn compress_image_weight(
    input: &Path,
    parent: &Path,
    stem: &str,
    quiet: bool,
) -> Result<(), String> {
    let orig_size = fs::metadata(input).map(|m| m.len()).unwrap_or(1);
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("jpg")
        .to_lowercase();

    let out_ext = if ext == "png" { "webp" } else { ext.as_str() };
    let output = unique_output_path(parent, &format!("{}_opt", stem), out_ext);

    let ok = if has_cmd("magick") {
        let mut cmd = Command::new("magick");
        cmd.args([input.to_str().unwrap_or(""), "-auto-orient", "-strip"]);
        match out_ext {
            "jpg" | "jpeg" => {
                cmd.args(["-quality", "80", "-sampling-factor", "4:2:0"]);
            }
            "webp" => {
                cmd.args(["-quality", "78"]);
            }
            _ => {}
        }
        cmd.arg(output.to_str().unwrap_or(""));
        cmd.output().map(|o| o.status.success()).unwrap_or(false)
    } else {
        let extra: Vec<&str> = match out_ext {
            "jpg" | "jpeg" => vec!["-q:v", "6"],
            "webp" => vec!["-quality", "78"],
            _ => vec![],
        };
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-y", "-i", input.to_str().unwrap_or("")]);
        cmd.args(&extra);
        cmd.arg(output.to_str().unwrap_or(""));
        cmd.output().map(|o| o.status.success()).unwrap_or(false)
    };

    if !ok {
        let img = image::open(input).map_err(|e| e.to_string())?;
        img.save(&output).map_err(|e| e.to_string())?;
    }

    let new_size = fs::metadata(&output).map(|m| m.len()).unwrap_or(orig_size);
    let saved_pct = if orig_size > new_size {
        ((orig_size - new_size) as f64 / orig_size as f64 * 100.0).round() as i32
    } else {
        0
    };

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "Image optimized",
            &format!(
                "{} ➔ {} (-{}%) • {}",
                crate::context::format_size(orig_size),
                crate::context::format_size(new_size),
                saved_pct,
                output.file_name().unwrap_or_default().to_string_lossy()
            ),
            "󰗄",
            None,
            &output,
            true,
        );
    }
    Ok(())
}

fn scale_image_percent(
    input: &Path,
    parent: &Path,
    stem: &str,
    pct: u32,
    quiet: bool,
) -> Result<(), String> {
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let output = unique_output_path(parent, &format!("{}_{}pct", stem, pct), &ext);

    let img = image::open(input).map_err(|e| format!("Could not open image: {}", e))?;
    let new_w = ((img.width() * pct) / 100).max(1);
    let new_h = ((img.height() * pct) / 100).max(1);
    let resized = img.resize_exact(new_w, new_h, FilterType::Lanczos3);
    resized
        .save(&output)
        .map_err(|e| format!("Error saving image: {}", e))?;

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            &format!("Scaled to {}%", pct),
            &format!(
                "{}×{} ➔ {}×{} • {}",
                img.width(),
                img.height(),
                new_w,
                new_h,
                output.file_name().unwrap_or_default().to_string_lossy()
            ),
            "󰩨",
            None,
            &output,
            true,
        );
    }
    Ok(())
}

fn scale_image_max_dim(
    input: &Path,
    parent: &Path,
    stem: &str,
    max_dim: u32,
    tag: &str,
    quiet: bool,
) -> Result<(), String> {
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let output = unique_output_path(parent, &format!("{}_{}", stem, tag), &ext);

    let img = image::open(input).map_err(|e| format!("Could not open image: {}", e))?;
    let resized = img.resize(max_dim, max_dim, FilterType::Lanczos3);
    resized
        .save(&output)
        .map_err(|e| format!("Error saving image: {}", e))?;

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            &format!("Fitted to {}", tag),
            &format!(
                "{}×{} • {}",
                resized.width(),
                resized.height(),
                output.file_name().unwrap_or_default().to_string_lossy()
            ),
            "󰍹",
            None,
            &output,
            true,
        );
    }
    Ok(())
}

fn scale_image_square(
    input: &Path,
    parent: &Path,
    stem: &str,
    side: u32,
    quiet: bool,
) -> Result<(), String> {
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let output = unique_output_path(parent, &format!("{}_{}x{}", stem, side, side), &ext);

    let mut img = image::open(input).map_err(|e| format!("Could not open image: {}", e))?;
    let (w, h) = img.dimensions();
    let min_side = w.min(h);
    let x = (w - min_side) / 2;
    let y = (h - min_side) / 2;
    let cropped = img.crop(x, y, min_side, min_side);
    let squared = cropped.resize_exact(side, side, FilterType::Lanczos3);
    squared
        .save(&output)
        .map_err(|e| format!("Error saving avatar: {}", e))?;

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            &format!("Avatar {}×{} created", side, side),
            &output.file_name().unwrap_or_default().to_string_lossy(),
            "󰆞",
            None,
            &output,
            true,
        );
    }
    Ok(())
}

fn transform_image(
    input: &Path,
    parent: &Path,
    stem: &str,
    op: &str,
    quiet: bool,
) -> Result<(), String> {
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let output = unique_output_path(parent, &format!("{}_{}", stem, op), &ext);

    let img = image::open(input).map_err(|e| format!("Error opening image: {}", e))?;
    let out_img = match op {
        "grayscale" => img.grayscale(),
        "rot90" => img.rotate90(),
        "rot270" => img.rotate270(),
        "rot180" => img.rotate180(),
        "fliph" => img.fliph(),
        _ => img,
    };

    out_img
        .save(&output)
        .map_err(|e| format!("Error saving image: {}", e))?;
    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "Transformation completed",
            &output.file_name().unwrap_or_default().to_string_lossy(),
            "󰑵",
            None,
            &output,
            true,
        );
    }
    Ok(())
}

fn extract_dominant_palette(input: &Path) -> Result<(), String> {
    let img = image::open(input).map_err(|e| format!("Could not open image: {}", e))?;
    let small = img.resize(64, 64, FilterType::Nearest).to_rgba8();
    let mut counts: HashMap<(u8, u8, u8), usize> = HashMap::new();

    for pixel in small.pixels() {
        if pixel[3] < 128 {
            continue;
        }
        let r = (pixel[0] / 24) * 24;
        let g = (pixel[1] / 24) * 24;
        let b = (pixel[2] / 24) * 24;
        *counts.entry((r, g, b)).or_insert(0) += 1;
    }

    let mut sorted: Vec<((u8, u8, u8), usize)> = counts.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1));

    let hex_colors: Vec<String> = sorted
        .into_iter()
        .take(5)
        .map(|((r, g, b), _)| format!("#{:02X}{:02X}{:02X}", r, g, b))
        .collect();

    let result = hex_colors.join("  ");
    wl_copy(&result);
    notify::info("HEX palette copied", &result, "󰏘");
    Ok(())
}

fn strip_exif_metadata(
    input: &Path,
    parent: &Path,
    stem: &str,
    quiet: bool,
) -> Result<(), String> {
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let output = unique_output_path(parent, &format!("{}_clean", stem), &ext);

    let stripped = if has_cmd("magick") {
        Command::new("magick")
            .args([
                input.to_str().unwrap_or(""),
                "-auto-orient",
                "-strip",
                output.to_str().unwrap_or(""),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        false
    };

    if !stripped {
        let img = image::open(input).map_err(|e| format!("Error reading image: {}", e))?;
        img.save(&output)
            .map_err(|e| format!("Error saving clean image: {}", e))?;
    }

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "EXIF metadata stripped",
            &format!(
                "Clean file: {}",
                output.file_name().unwrap_or_default().to_string_lossy()
            ),
            "󰒃",
            None,
            &output,
            true,
        );
    }
    Ok(())
}

fn run_ocr(input: &Path) -> Result<(), String> {
    let notif_id = notify::progress("Running OCR…", "Extracting text with Tesseract", "󰗊");
    let output = Command::new("tesseract")
        .args([input.to_str().unwrap_or(""), "stdout"])
        .output()
        .map_err(|e| format!("Error executing tesseract: {}", e))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        notify::error("OCR Error", &err, notif_id);
        return Err(err.to_string());
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        notify::send(
            "OCR: No text found",
            "No legible text was detected in the image.",
            "󰗊",
            notif_id,
            None,
            None,
            None,
        );
        return Ok(());
    }

    wl_copy(&text);
    let preview: String = text.chars().take(90).collect();
    notify::send(
        "Text extracted to clipboard",
        &format!("\"{}…\" ({} chars)", preview.replace('\n', " "), text.len()),
        "󰄬",
        notif_id,
        None,
        None,
        None,
    );
    Ok(())
}

fn extract_video_frame(
    input: &Path,
    parent: &Path,
    stem: &str,
    quiet: bool,
) -> Result<(), String> {
    let output = unique_output_path(parent, &format!("{}_frame", stem), "png");
    let res = Command::new("ffmpeg")
        .args([
            "-y",
            "-ss",
            "00:00:01",
            "-i",
            input.to_str().unwrap_or(""),
            "-frames:v",
            "1",
            output.to_str().unwrap_or(""),
        ])
        .output()
        .map_err(|e| e.to_string())?;

    if !res.status.success() {
        let _ = Command::new("ffmpeg")
            .args([
                "-y",
                "-i",
                input.to_str().unwrap_or(""),
                "-frames:v",
                "1",
                output.to_str().unwrap_or(""),
            ])
            .status();
    }

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "Frame captured",
            &output.file_name().unwrap_or_default().to_string_lossy(),
            "󰄀",
            None,
            &output,
            true,
        );
    }
    Ok(())
}

fn normalize_audio(input: &Path, parent: &Path, stem: &str, quiet: bool) -> Result<(), String> {
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("mp3");
    convert_ffmpeg(
        input,
        parent,
        &format!("{}_norm", stem),
        ext,
        &["-af", "loudnorm=I=-16:TP=-1.5:LRA=11"],
        quiet,
    )
}

fn convert_pdf_to_png(input: &Path, parent: &Path, stem: &str) -> Result<(), String> {
    let notif_id = notify::progress("Exporting PDF pages…", stem, "󰈦");
    let out_prefix = parent.join(format!("{}_page", stem));
    if let Ok(status) = Command::new("pdftoppm")
        .args([
            "-png",
            "-r",
            "150",
            input.to_str().unwrap_or(""),
            out_prefix.to_str().unwrap_or(""),
        ])
        .status()
    {
        if status.success() {
            notify::done_dir(
                "PDF exported to PNG",
                &format!("Saved as {}_page-*.png", stem),
                "󰄬",
                notif_id,
                parent,
            );
            return Ok(());
        }
    }
    convert_ffmpeg(
        input,
        parent,
        &format!("{}_page1", stem),
        "png",
        &["-frames:v", "1"],
        false,
    )
}

fn extract_pdf_text(input: &Path) -> Result<(), String> {
    let notif_id = notify::progress("Extracting PDF text…", "Running pdftotext", "󰗊");
    let out = Command::new("pdftotext")
        .args([input.to_str().unwrap_or(""), "-"])
        .output()
        .map_err(|e| format!("pdftotext failed: {}", e))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        notify::error("PDF text error", &err, notif_id);
        return Err(err.to_string());
    }

    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        notify::send(
            "PDF has no selectable text",
            "Try exporting to PNG and running OCR.",
            "󰈦",
            notif_id,
            None,
            None,
            None,
        );
        return Ok(());
    }

    wl_copy(&text);
    notify::send(
        "PDF text copied to clipboard",
        &format!("{} characters extracted", text.len()),
        "󰄬",
        notif_id,
        None,
        None,
        None,
    );
    Ok(())
}

fn split_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in line.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == delim && !in_quotes {
            fields.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    fields.push(current.trim().to_string());
    fields
}

fn convert_csv_to_json(input: &Path, parent: &Path, stem: &str) -> Result<(), String> {
    let output = unique_output_path(parent, stem, "json");
    let file = File::open(input).map_err(|e| e.to_string())?;
    let reader = BufReader::new(file);
    let mut lines = reader.lines();

    let Some(Ok(header_line)) = lines.next() else {
        return Err("CSV file is empty".to_string());
    };
    let delim = if header_line.contains('\t') && !header_line.contains(',') {
        '\t'
    } else if header_line.contains(';') && !header_line.contains(',') {
        ';'
    } else {
        ','
    };

    let headers = split_csv_line(&header_line, delim);
    let mut rows = Vec::new();

    for line in lines.flatten() {
        if line.trim().is_empty() {
            continue;
        }
        let vals = split_csv_line(&line, delim);
        let mut obj = serde_json::Map::new();
        for (i, h) in headers.iter().enumerate() {
            let key = if h.is_empty() {
                format!("col_{}", i + 1)
            } else {
                h.clone()
            };
            let val_str = vals.get(i).cloned().unwrap_or_default();
            let val = if let Ok(n) = val_str.parse::<i64>() {
                Value::Number(n.into())
            } else if let Ok(f) = val_str.parse::<f64>() {
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .unwrap_or(Value::String(val_str))
            } else {
                Value::String(val_str)
            };
            obj.insert(key, val);
        }
        rows.push(Value::Object(obj));
    }

    let json_text = serde_json::to_string_pretty(&rows)
        .map_err(|e| format!("Error serializing JSON: {}", e))?;
    write_new_file(&output, json_text.as_bytes())?;
    wl_copy(&output.to_string_lossy());
    notify::done_file(
        "CSV converted to JSON",
        &format!(
            "{} rows ➔ {}",
            rows.len(),
            output.file_name().unwrap_or_default().to_string_lossy()
        ),
        "󰘦",
        None,
        &output,
        false,
    );
    Ok(())
}

fn compute_file_stats(input: &Path) -> Result<(), String> {
    let file = File::open(input).map_err(|e| e.to_string())?;
    let reader = BufReader::new(file);
    let mut lines_count = 0usize;
    let mut words_count = 0usize;
    let mut cols_count = 0usize;

    for (i, line) in reader.lines().flatten().enumerate() {
        lines_count += 1;
        words_count += line.split_whitespace().count();
        if i == 0 {
            cols_count = line.split(',').count().max(line.split('\t').count());
        }
    }

    let summary = if cols_count > 1 {
        format!(
            "{} rows • {} columns • {} words",
            lines_count, cols_count, words_count
        )
    } else {
        format!("{} lines • {} words", lines_count, words_count)
    };
    wl_copy(&summary);
    notify::info("File statistics (copied)", &summary, "󰈙");
    Ok(())
}

fn format_json_file(
    input: &Path,
    parent: &Path,
    stem: &str,
    pretty: bool,
) -> Result<(), String> {
    let raw = read_text_bounded(input, MAX_JSON_READ_BYTES)?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON: {}", e))?;

    let formatted = if pretty {
        serde_json::to_string_pretty(&parsed).map_err(|e| e.to_string())?
    } else {
        serde_json::to_string(&parsed).map_err(|e| e.to_string())?
    };

    let suffix = if pretty { "pretty" } else { "min" };
    let output = unique_output_path(parent, &format!("{}_{}", stem, suffix), "json");
    write_new_file(&output, formatted.as_bytes())?;
    wl_copy(&formatted);
    notify::done_file(
        if pretty { "JSON formatted" } else { "JSON minified" },
        &format!(
            "Saved {} (copied to clipboard)",
            output.file_name().unwrap_or_default().to_string_lossy()
        ),
        "󰘦",
        None,
        &output,
        false,
    );
    Ok(())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn convert_md_to_html(input: &Path, parent: &Path, stem: &str) -> Result<(), String> {
    let output = unique_output_path(parent, stem, "html");
    let md = read_text_bounded(input, MAX_TEXT_READ_BYTES)?;

    let mut body = String::new();
    for line in md.lines() {
        if let Some(h) = line.strip_prefix("### ") {
            body.push_str(&format!("<h3>{}</h3>\n", html_escape(h)));
        } else if let Some(h) = line.strip_prefix("## ") {
            body.push_str(&format!("<h2>{}</h2>\n", html_escape(h)));
        } else if let Some(h) = line.strip_prefix("# ") {
            body.push_str(&format!("<h1>{}</h1>\n", html_escape(h)));
        } else if let Some(li) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            body.push_str(&format!("<li>{}</li>\n", html_escape(li)));
        } else if line.trim().is_empty() {
            body.push_str("<br/>\n");
        } else {
            body.push_str(&format!("<p>{}</p>\n", html_escape(line)));
        }
    }

    let html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n<style>body{{font-family:system-ui,-apple-system,sans-serif;max-width:780px;margin:40px auto;padding:0 20px;line-height:1.6;background:#111318;color:#e2e4e9}}h1,h2,h3{{color:#89b4fa}}code,pre{{background:#1e1e2e;padding:2px 6px;border-radius:4px}}</style>\n</head>\n<body>\n{}\n</body>\n</html>",
        html_escape(stem),
        body
    );

    write_new_file(&output, html.as_bytes())?;
    wl_copy(&output.to_string_lossy());
    notify::done_file(
        "Markdown exported to HTML",
        &output.file_name().unwrap_or_default().to_string_lossy(),
        "󰌝",
        None,
        &output,
        false,
    );
    Ok(())
}

fn copy_text_content(input: &Path) -> Result<(), String> {
    let text = read_text_bounded(input, MAX_TEXT_READ_BYTES)?;
    wl_copy(&text);
    notify::info(
        "Content copied to clipboard",
        &format!("{} characters copied", text.len()),
        "󰅍",
    );
    Ok(())
}

pub fn make_executable(input: &Path) -> Result<(), String> {
    let meta = fs::metadata(input).map_err(|e| e.to_string())?;
    let mut perms = meta.permissions();
    let mode = perms.mode();
    let mut new_mode = mode | 0o100;
    if mode & 0o040 != 0 {
        new_mode |= 0o010;
    }
    if mode & 0o004 != 0 {
        new_mode |= 0o001;
    }
    perms.set_mode(new_mode);
    fs::set_permissions(input, perms).map_err(|e| e.to_string())?;
    notify::info(
        "Permissions updated",
        &format!(
            "chmod +x applied to {}",
            input.file_name().unwrap_or_default().to_string_lossy()
        ),
        "󰒓",
    );
    Ok(())
}

fn run_script_in_terminal(input: &Path) -> Result<(), String> {
    let dir = input.parent().unwrap_or_else(|| Path::new("."));
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let runner = match ext.as_str() {
        "py" => "python3",
        "js" => "node",
        "lua" => "lua",
        _ => "bash",
    };
    // Pass runner and script path as positional parameters ($1, $2) — zero shell interpolation!
    let _ = Command::new("uwsm-app")
        .args([
            "--",
            "xdg-terminal-exec",
            &format!("--dir={}", dir.to_string_lossy()),
            "-e",
            "bash",
            "-c",
            "\"$1\" \"$2\"; echo ''; read -rp 'Press Enter to close...'",
            "_",
            runner,
            input.to_str().unwrap_or(""),
        ])
        .spawn();
    Ok(())
}

fn run_binary_direct(input: &Path) -> Result<(), String> {
    let _ = make_executable(input);
    let _ = Command::new(input).spawn();
    notify::info(
        "Launching application",
        &input.file_name().unwrap_or_default().to_string_lossy(),
        "󰐊",
    );
    Ok(())
}

fn open_in_blender(input: &Path) -> Result<(), String> {
    let _ = Command::new("uwsm-app")
        .args(["--", "blender", input.to_str().unwrap_or("")])
        .spawn();
    notify::info(
        "Opening in Blender",
        &input.file_name().unwrap_or_default().to_string_lossy(),
        "󰂫",
    );
    Ok(())
}

fn list_archive_contents(input: &Path) -> Result<(), String> {
    let name_lower = input.to_string_lossy().to_lowercase();
    let mut cmd = if name_lower.ends_with(".zip") {
        let mut c = Command::new("unzip");
        c.args(["-l", input.to_str().unwrap_or("")]);
        c
    } else {
        let mut c = Command::new("tar");
        c.args(["--force-local", "-tf", input.to_str().unwrap_or("")]);
        c
    };

    let out = read_command_output_bounded(
        &mut cmd,
        Duration::from_secs(MAX_ARCHIVE_INSPECT_SECS),
        MAX_ARCHIVE_LIST_OUTPUT_BYTES,
    )?;

    let text = String::from_utf8_lossy(&out);
    let count = text.lines().count();
    wl_copy(&text);
    notify::info(
        "Archive contents (copied)",
        &format!("{} entries listed to clipboard", count),
        "󰈙",
    );
    Ok(())
}

fn copy_as_data_uri(input: &Path) -> Result<(), String> {
    let bytes = match read_file_bounded(input, MAX_DATA_URI_BYTES) {
        Ok(b) => b,
        Err(msg) => {
            notify::error("Cannot encode Data URI", &msg, None);
            return Err(msg);
        }
    };

    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mime = match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        "avif" => Some("image/avif"),
        _ => None,
    };

    let b64 = BASE64.encode(&bytes);
    let final_str = if let Some(m) = mime {
        format!("data:{};base64,{}", m, b64)
    } else {
        b64
    };

    wl_copy(&final_str);
    notify::info(
        if mime.is_some() {
            "Data URI copied"
        } else {
            "Base64 copied"
        },
        &format!("{} characters copied", final_str.len()),
        "󰘦",
    );
    Ok(())
}

fn sha256_file(input: &Path) -> Result<String, String> {
    let mut file = File::open(input).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn compute_sha256_batch(inputs: &[PathBuf]) -> Result<(), String> {
    let mut lines = Vec::new();
    for p in inputs {
        if p.is_file() {
            if let Ok(hash) = sha256_file(p) {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                lines.push(format!("{}  {}", hash, name));
            }
        }
    }
    let out = lines.join("\n");
    wl_copy(&out);
    notify::info(
        "SHA-256 checksums copied",
        &format!("{} files hashed to clipboard", lines.len()),
        "󰒃",
    );
    Ok(())
}

fn compute_sha256_or_dir_size(input: &Path) -> Result<(), String> {
    if input.is_dir() {
        let output = Command::new("du")
            .args(["-sh", "--", input.to_str().unwrap_or(".")])
            .output()
            .map_err(|e| e.to_string())?;
        let info = String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .next()
            .unwrap_or("0B")
            .to_string();
        wl_copy(&info);
        notify::info("Folder size", &format!("Total: {} (copied)", info), "󰋊");
        return Ok(());
    }

    let hash = sha256_file(input)?;
    wl_copy(&hash);
    notify::info(
        "SHA-256 copied to clipboard",
        &format!("{}…{}", &hash[..12], &hash[hash.len() - 12..]),
        "󰒃",
    );
    Ok(())
}

fn tokenize_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in s.chars() {
        let mapped = match ch {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => Some('a'),
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => Some('e'),
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => Some('i'),
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => Some('o'),
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => Some('u'),
            'ñ' | 'Ñ' => Some('n'),
            c if c.is_ascii_alphanumeric() => Some(c),
            _ => None,
        };
        if let Some(c) = mapped {
            if c.is_ascii_uppercase()
                && current
                    .chars()
                    .last()
                    .map(|last| last.is_ascii_lowercase())
                    .unwrap_or(false)
            {
                words.push(current.to_ascii_lowercase());
                current.clear();
            }
            current.push(c);
        } else if !current.is_empty() {
            words.push(current.to_ascii_lowercase());
            current.clear();
        }
    }
    if !current.is_empty() {
        words.push(current.to_ascii_lowercase());
    }
    words
}

pub fn slugify_string(s: &str) -> String {
    let out = tokenize_words(s).join("-");
    if out.is_empty() {
        "file".to_string()
    } else {
        out
    }
}

fn current_iso_date() -> String {
    if let Ok(out) = Command::new("date").arg("+%Y-%m-%d").output() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "2026-12-27".to_string()
}

fn normalize_filename(input: &Path, mode: &str, quiet: bool) -> Result<(), String> {
    let parent = input.parent().unwrap_or_else(|| Path::new("."));
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");

    let words = tokenize_words(stem);
    let new_stem = match mode {
        "kebab" => words.join("-"),
        "snake" => words.join("_"),
        "camel" => {
            let mut out = String::new();
            for (i, w) in words.iter().enumerate() {
                if i == 0 {
                    out.push_str(w);
                } else {
                    let mut chars = w.chars();
                    if let Some(first) = chars.next() {
                        out.push(first.to_ascii_uppercase());
                        out.push_str(chars.as_str());
                    }
                }
            }
            out
        }
        "date" => {
            let base = words.join("-");
            let date = current_iso_date();
            if base.starts_with(&date) {
                base
            } else {
                format!("{}_{}", date, base)
            }
        }
        "clean" => {
            let filtered: Vec<String> = words
                .into_iter()
                .filter(|w| {
                    !matches!(
                        w.as_str(),
                        "copy" | "copia" | "of" | "de" | "at" | "the" | "whatsapp" | "1" | "2" | "3"
                    )
                })
                .collect();
            filtered.join("-")
        }
        "lower" => stem
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        _ => words.join("-"),
    };

    let final_stem = if new_stem.is_empty() {
        "file".to_string()
    } else {
        new_stem
    };

    let new_path = if input.is_dir() {
        parent.join(&final_stem)
    } else if let Some(ext) = input.extension().and_then(|e| e.to_str()) {
        parent.join(format!("{}.{}", final_stem, ext.to_lowercase()))
    } else {
        parent.join(&final_stem)
    };

    if new_path == input {
        if !quiet {
            notify::info("Filename normalized", "Already matches that format.", "󰑕");
        }
        return Ok(());
    }
    if new_path.exists() {
        let msg = format!(
            "Already exists: {}",
            new_path.file_name().unwrap_or_default().to_string_lossy()
        );
        if !quiet {
            notify::error("Could not rename", &msg, None);
        }
        return Err(msg);
    }

    fs::rename(input, &new_path).map_err(|e| format!("Error renaming: {}", e))?;
    if !quiet {
        wl_copy(&new_path.to_string_lossy());
        notify::done_file(
            &format!("Renamed ({})", mode),
            &format!(
                "➔ {}",
                new_path.file_name().unwrap_or_default().to_string_lossy()
            ),
            "󰑕",
            None,
            &new_path,
            false,
        );
    }
    Ok(())
}

fn convert_ffmpeg(
    input: &Path,
    parent: &Path,
    stem: &str,
    target_ext: &str,
    extra_args: &[&str],
    quiet: bool,
) -> Result<(), String> {
    let output = unique_output_path(parent, stem, target_ext);
    let notif_id = if !quiet {
        notify::progress(
            "Processing with FFmpeg…",
            &format!(
                "Generating {}",
                output.file_name().unwrap_or_default().to_string_lossy()
            ),
            "󰕧",
        )
    } else {
        None
    };

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-i", input.to_str().unwrap_or("")]);
    cmd.args(extra_args);
    cmd.arg(output.to_str().unwrap_or(""));

    let res = cmd
        .output()
        .map_err(|e| format!("Error executing ffmpeg: {}", e))?;
    if !res.status.success() {
        let err = String::from_utf8_lossy(&res.stderr);
        if !quiet {
            notify::error("Conversion error", "FFmpeg returned an error.", notif_id);
        }
        return Err(err.to_string());
    }

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "Conversion ready",
            &output.file_name().unwrap_or_default().to_string_lossy(),
            "󰄬",
            notif_id,
            &output,
            false,
        );
    }
    Ok(())
}

fn convert_video_to_gif(
    input: &Path,
    parent: &Path,
    stem: &str,
    quiet: bool,
) -> Result<(), String> {
    let output = unique_output_path(parent, stem, "gif");
    let notif_id = if !quiet {
        notify::progress(
            "Generating animated GIF…",
            "Optimizing color palette with FFmpeg",
            "󰵸",
        )
    } else {
        None
    };

    let filter = "fps=15,scale=640:-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse";
    let res = Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            input.to_str().unwrap_or(""),
            "-vf",
            filter,
            "-loop",
            "0",
            output.to_str().unwrap_or(""),
        ])
        .output()
        .map_err(|e| e.to_string())?;

    if !res.status.success() {
        if !quiet {
            notify::error("Error creating GIF", "Could not convert video to GIF.", notif_id);
        }
        return Err("ffmpeg gif failed".to_string());
    }

    if !quiet {
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "GIF created",
            &output.file_name().unwrap_or_default().to_string_lossy(),
            "󰵸",
            notif_id,
            &output,
            true,
        );
    }
    Ok(())
}

fn compress_video(input: &Path, parent: &Path, stem: &str, quiet: bool) -> Result<(), String> {
    let output = unique_output_path(parent, &format!("{}_compact", stem), "mp4");
    let notif_id = if !quiet {
        notify::progress(
            "Compressing video…",
            "Encoding lightweight H.264 (<720p)",
            "󰙯",
        )
    } else {
        None
    };

    let res = Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            input.to_str().unwrap_or(""),
            "-vf",
            "scale='min(1280,iw)':-2",
            "-c:v",
            "libx264",
            "-crf",
            "28",
            "-preset",
            "veryfast",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            output.to_str().unwrap_or(""),
        ])
        .output()
        .map_err(|e| e.to_string())?;

    if !res.status.success() {
        if !quiet {
            notify::error("Error compressing", "FFmpeg failed to compress video.", notif_id);
        }
        return Err("compress failed".to_string());
    }

    if !quiet {
        let size_str = fs::metadata(&output)
            .map(|m| crate::context::format_size(m.len()))
            .unwrap_or_default();
        wl_copy(&output.to_string_lossy());
        notify::done_file(
            "Compressed video ready",
            &format!(
                "{} ({})",
                output.file_name().unwrap_or_default().to_string_lossy(),
                size_str
            ),
            "󰄬",
            notif_id,
            &output,
            false,
        );
    }
    Ok(())
}

fn mute_video(input: &Path, parent: &Path, stem: &str, quiet: bool) -> Result<(), String> {
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    convert_ffmpeg(
        input,
        parent,
        &format!("{}_muted", stem),
        ext,
        &["-c:v", "copy", "-an"],
        quiet,
    )
}

fn create_zip_single(input: &Path, parent: &Path, stem: &str) -> Result<(), String> {
    let output = unique_output_path(parent, stem, "zip");
    let file_name = input
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(".");
    let notif_id = notify::progress("Creating ZIP archive…", file_name, "󰗄");

    let res = Command::new("zip")
        .current_dir(parent)
        .args(["-r", "-q", output.to_str().unwrap_or(""), "--", file_name])
        .output()
        .map_err(|e| e.to_string())?;

    if !res.status.success() {
        notify::error("Error creating ZIP", "zip returned an error.", notif_id);
        return Err("zip failed".to_string());
    }

    wl_copy(&output.to_string_lossy());
    notify::done_file(
        "ZIP archive created",
        &output.file_name().unwrap_or_default().to_string_lossy(),
        "󰗄",
        notif_id,
        &output,
        false,
    );
    Ok(())
}

fn create_zip_batch(inputs: &[PathBuf]) -> Result<(), String> {
    let parent = inputs[0].parent().unwrap_or_else(|| Path::new("."));
    let output = unique_output_path(parent, &format!("archive_{}_items", inputs.len()), "zip");
    let notif_id = notify::progress(
        "Creating ZIP archive…",
        &format!("Bundling {} items", inputs.len()),
        "󰗄",
    );

    let all_same_parent = inputs.iter().all(|p| p.parent() == Some(parent));
    let mut cmd = Command::new("zip");
    if all_same_parent {
        cmd.current_dir(parent)
            .args(["-r", "-q", output.to_str().unwrap_or(""), "--"]);
        for p in inputs {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                cmd.arg(name);
            }
        }
    } else {
        cmd.args(["-r", "-q", "-j", output.to_str().unwrap_or(""), "--"]);
        for p in inputs {
            cmd.arg(p);
        }
    }

    let res = cmd.output().map_err(|e| e.to_string())?;
    if !res.status.success() {
        notify::error("Error creating ZIP", "zip returned an error.", notif_id);
        return Err("zip batch failed".to_string());
    }

    wl_copy(&output.to_string_lossy());
    notify::done_file(
        "ZIP archive created",
        &output.file_name().unwrap_or_default().to_string_lossy(),
        "󰗄",
        notif_id,
        &output,
        false,
    );
    Ok(())
}

fn create_tar_zst_single(input: &Path, parent: &Path, stem: &str) -> Result<(), String> {
    let output = unique_output_path(parent, stem, "tar.zst");
    let file_name = input
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(".");
    let notif_id = notify::progress("Creating .tar.zst…", file_name, "󰀼");

    let res = Command::new("tar")
        .current_dir(parent)
        .args(["--zstd", "-cf", output.to_str().unwrap_or(""), "--", file_name])
        .output()
        .map_err(|e| e.to_string())?;

    if !res.status.success() {
        notify::error("Error creating .tar.zst", "tar returned an error.", notif_id);
        return Err("tar.zst failed".to_string());
    }

    wl_copy(&output.to_string_lossy());
    notify::done_file(
        ".tar.zst package created",
        &output.file_name().unwrap_or_default().to_string_lossy(),
        "󰀼",
        notif_id,
        &output,
        false,
    );
    Ok(())
}

fn create_tar_zst_batch(inputs: &[PathBuf]) -> Result<(), String> {
    let parent = inputs[0].parent().unwrap_or_else(|| Path::new("."));
    let output = unique_output_path(parent, &format!("archive_{}_items", inputs.len()), "tar.zst");
    let notif_id = notify::progress(
        "Creating .tar.zst…",
        &format!("Compressing {} items", inputs.len()),
        "󰀼",
    );

    let all_same_parent = inputs.iter().all(|p| p.parent() == Some(parent));
    let mut cmd = Command::new("tar");
    if all_same_parent {
        cmd.current_dir(parent)
            .args(["--zstd", "-cf", output.to_str().unwrap_or(""), "--"]);
        for p in inputs {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                cmd.arg(name);
            }
        }
    } else {
        cmd.args(["--zstd", "-cf", output.to_str().unwrap_or("")]);
        for p in inputs {
            if let (Some(p_dir), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) {
                cmd.args(["-C", p_dir.to_str().unwrap_or("."), "--", name]);
            }
        }
    }

    let res = cmd.output().map_err(|e| e.to_string())?;
    if !res.status.success() {
        notify::error("Error creating .tar.zst", "tar returned an error.", notif_id);
        return Err("tar.zst batch failed".to_string());
    }

    wl_copy(&output.to_string_lossy());
    notify::done_file(
        ".tar.zst package created",
        &output.file_name().unwrap_or_default().to_string_lossy(),
        "󰀼",
        notif_id,
        &output,
        false,
    );
    Ok(())
}

fn has_unsafe_archive_path(entry_path: &str) -> bool {
    if entry_path.starts_with('/') || entry_path.starts_with('\\') {
        return true;
    }
    entry_path
        .split(['/', '\\'])
        .any(|seg| seg == "..")
}

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct TempDirGuard {
    path: Option<PathBuf>,
}

impl TempDirGuard {
    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(ref p) = self.path {
            remove_dir_all_force(p);
        }
    }
}

/// Removes a directory tree even if adversarial archive entries set read-only permissions.
/// Never follows symlinks while relaxing modes.
fn remove_dir_all_force(root: &Path) {
    if fs::remove_dir_all(root).is_ok() {
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(meta) = fs::symlink_metadata(&dir) {
            if meta.file_type().is_symlink() {
                let _ = fs::remove_file(&dir);
                continue;
            }
            if meta.is_dir() {
                let _ = fs::set_permissions(&dir, Permissions::from_mode(0o700));
                if let Ok(entries) = fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if let Ok(m) = fs::symlink_metadata(&p) {
                            if m.file_type().is_symlink() {
                                let _ = fs::remove_file(&p);
                            } else if m.is_dir() {
                                stack.push(p);
                            } else {
                                let _ = fs::set_permissions(&p, Permissions::from_mode(0o600));
                            }
                        }
                    }
                }
            }
        }
    }
    let _ = fs::remove_dir_all(root);
}

fn archive_copy_ext(input: &Path) -> &'static str {
    let lower = input
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if lower.ends_with(".zip") {
        "zip"
    } else if lower.ends_with(".tar.zst") {
        "tar.zst"
    } else if lower.ends_with(".tar.gz") {
        "tar.gz"
    } else if lower.ends_with(".tar.xz") {
        "tar.xz"
    } else if lower.ends_with(".tar.bz2") {
        "tar.bz2"
    } else if lower.ends_with(".tgz") {
        "tgz"
    } else if lower.ends_with(".txz") {
        "txz"
    } else if lower.ends_with(".tbz2") {
        "tbz2"
    } else if lower.ends_with(".tzst") {
        "tzst"
    } else if lower.ends_with(".tar") {
        "tar"
    } else {
        "archive"
    }
}

/// Copies the selected archive ONCE into a private `0600` file inside our verified
/// owner-only runtime directory, enforcing a strict compressed input byte cap.
/// Both pre-flight inspection and extraction operate exclusively on this private copy
/// so the source file cannot be swapped between checks (eliminating TOCTOU).
fn copy_archive_to_private_temp(
    input: &Path,
    runtime_dir: &Path,
    max_bytes: u64,
) -> Result<TempFileGuard, String> {
    let file = File::open(input).map_err(|e| format!("Could not open archive: {}", e))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Could not read archive metadata: {}", e))?;

    if !meta.is_file() {
        return Err("Archive target is not a regular file".to_string());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "Archive size ({}) exceeds the {} safety limit",
            crate::context::format_size(meta.len()),
            crate::context::format_size(max_bytes)
        ));
    }

    let ext = archive_copy_ext(input);
    let (mut dst, copy_path) = secure_tmp::create_private_file(runtime_dir, "archive_src", ext)?;
    let guard = TempFileGuard { path: copy_path };

    let mut limited = file.take(max_bytes.saturating_add(1));
    let copied = std::io::copy(&mut limited, &mut dst)
        .map_err(|e| format!("Failed to copy archive to private temp storage: {}", e))?;

    if copied > max_bytes {
        return Err(format!(
            "Archive grew past the {} safety limit while copying",
            crate::context::format_size(max_bytes)
        ));
    }

    dst.flush()
        .map_err(|e| format!("Failed to flush private archive copy: {}", e))?;
    drop(dst);

    Ok(guard)
}

/// Validates `unzip -Z -l` or `tar -tvf` listing text against strict safety ceilings:
/// - Maximum entry count (`max_entries`)
/// - Maximum total expanded size (`max_expanded_bytes`)
/// - Rejects path traversal (`..`, leading `/`) and unsafe symlink/hardlink/device/FIFO entries.
fn validate_archive_listing(
    listing: &str,
    is_zip: bool,
    max_entries: usize,
    max_expanded_bytes: u64,
) -> Result<(usize, u64), String> {
    let mut entries: usize = 0;
    let mut total_bytes: u64 = 0;

    for raw_line in listing.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if is_zip
            && (line.starts_with("Archive:")
                || line.starts_with("Zip file size:")
                || line == "Empty zipfile."
                || line.ends_with("uncompressed")
                || line.contains("bytes uncompressed,"))
        {
            continue;
        }

        let first_char = line.chars().next().unwrap_or(' ');
        if matches!(first_char, 'l' | 'h' | 'b' | 'c' | 'p') {
            return Err(format!(
                "Refusing archive containing symlink, hardlink, or special device entry: {}",
                line
            ));
        }
        if !matches!(first_char, '-' | 'd') {
            return Err(format!(
                "Refusing archive with unsupported entry type: {}",
                line
            ));
        }

        let cols: Vec<&str> = line.split_whitespace().collect();
        let (size, entry_path) = if is_zip {
            // Format: perms version os uncomp_size type comp_size method date time path...
            if cols.len() < 10 {
                return Err(format!("Malformed ZIP listing entry: {}", line));
            }
            let sz = cols[3]
                .parse::<u64>()
                .map_err(|_| format!("Unable to parse ZIP entry size: {}", line))?;
            let p = cols[9..].join(" ");
            (sz, p)
        } else {
            // Format: perms owner/group size date time path...
            if cols.len() < 6 {
                return Err(format!("Malformed tar listing entry: {}", line));
            }
            let sz = cols[2]
                .parse::<u64>()
                .map_err(|_| format!("Unable to parse tar entry size: {}", line))?;
            let p = cols[5..].join(" ");
            (sz, p)
        };

        if has_unsafe_archive_path(&entry_path) {
            return Err(format!(
                "Refusing archive with unsafe path traversal entry: {}",
                entry_path
            ));
        }

        entries += 1;
        if entries > max_entries {
            return Err(format!(
                "Archive exceeds maximum entry limit ({} entries)",
                max_entries
            ));
        }

        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > max_expanded_bytes {
            return Err(format!(
                "Archive expanded size exceeds {} safety limit",
                crate::context::format_size(max_expanded_bytes)
            ));
        }
    }

    Ok((entries, total_bytes))
}

fn inspect_archive_limits(
    archive: &Path,
    is_zip: bool,
    max_entries: usize,
    max_expanded_bytes: u64,
) -> Result<(usize, u64), String> {
    let mut cmd = if is_zip {
        let mut c = Command::new("unzip");
        c.args(["-Z", "-l", archive.to_str().unwrap_or("")]);
        c
    } else {
        let mut c = Command::new("tar");
        c.args(["--force-local", "-tvf", archive.to_str().unwrap_or("")]);
        c
    };

    let out = read_command_output_bounded(
        &mut cmd,
        Duration::from_secs(MAX_ARCHIVE_INSPECT_SECS),
        MAX_ARCHIVE_LIST_OUTPUT_BYTES * 2,
    )?;
    let listing = String::from_utf8_lossy(&out);
    validate_archive_listing(&listing, is_zip, max_entries, max_expanded_bytes)
}

/// Walks an extraction staging directory iteratively without following symlinks,
/// enforcing live entry-count, expanded-byte, and file-type safety ceilings.
fn measure_dir_tree_limits(
    root: &Path,
    max_entries: usize,
    max_bytes: u64,
    allow_vanished: bool,
) -> Result<(usize, u64), String> {
    let mut entries: usize = 0;
    let mut total_bytes: u64 = 0;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if allow_vanished && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Failed to inspect extracted directory: {}", e)),
        };

        for item in read_dir {
            let entry = match item {
                Ok(e) => e,
                Err(e) if allow_vanished && e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("Failed to read extracted entry: {}", e)),
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if allow_vanished && e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("Failed to stat extracted entry: {}", e)),
            };

            let ft = meta.file_type();
            if ft.is_symlink() || (!ft.is_file() && !ft.is_dir()) {
                return Err(format!(
                    "Refusing extracted symlink or special file: {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
            if ft.is_file() && meta.nlink() > 1 {
                return Err(format!(
                    "Refusing extracted hardlink entry: {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
            }

            entries += 1;
            if entries > max_entries {
                return Err(format!(
                    "Extraction exceeded maximum entry limit ({} entries)",
                    max_entries
                ));
            }

            if ft.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > max_bytes {
                    return Err(format!(
                        "Extraction exceeded {} expanded size safety limit",
                        crate::context::format_size(max_bytes)
                    ));
                }
            } else if ft.is_dir() {
                stack.push(path);
            }
        }
    }

    Ok((entries, total_bytes))
}

/// Spawns an archive extractor with a kernel `RLIMIT_FSIZE` cap and actively monitors
/// the private staging directory during extraction to enforce entry-count, expanded-byte,
/// file-type, and wall-clock limits even if archive headers were spoofed.
fn run_extract_with_live_limits(
    cmd: &mut Command,
    stage_dir: &Path,
    timeout: Duration,
    max_entries: usize,
    max_bytes: u64,
) -> Result<(usize, u64), String> {
    let fsize_cap = max_bytes as libc::rlim_t;
    unsafe {
        cmd.pre_exec(move || {
            let mut cur = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(libc::RLIMIT_FSIZE, &mut cur) == 0 {
                let new_max = if cur.rlim_max == libc::RLIM_INFINITY {
                    fsize_cap
                } else {
                    cur.rlim_max.min(fsize_cap)
                };
                let new_cur = new_max.min(fsize_cap);
                let lim = libc::rlimit {
                    rlim_cur: new_cur,
                    rlim_max: new_max,
                };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &lim) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start archive extractor: {}", e))?;

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "Extraction timed out after {} seconds",
                        timeout.as_secs()
                    ));
                }
                if let Err(limit_err) =
                    measure_dir_tree_limits(stage_dir, max_entries, max_bytes, true)
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(limit_err);
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(remaining.min(Duration::from_millis(15)));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed waiting for extractor: {}", e));
            }
        }
    };

    if !status.success() {
        if status.signal() == Some(libc::SIGXFSZ) {
            return Err(format!(
                "Extraction exceeded {} expanded size safety limit",
                crate::context::format_size(max_bytes)
            ));
        }
        // Also surface any live-limit breach that triggered the extractor's non-zero exit
        if let Err(limit_err) = measure_dir_tree_limits(stage_dir, max_entries, max_bytes, false) {
            return Err(limit_err);
        }
        return Err("Archive extractor returned an error.".to_string());
    }

    // Final authoritative scan after extractor exits, before publishing staging dir
    measure_dir_tree_limits(stage_dir, max_entries, max_bytes, false)
}

fn create_private_staging_dir(parent: &Path) -> Result<TempDirGuard, String> {
    let pid = std::process::id();
    let uid = unsafe { libc::getuid() };

    for _ in 0..32 {
        let name = format!(".omarchy_pie_stage_{}_{}", pid, secure_tmp::random_hex(8));
        let path = parent.join(name);
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        builder.recursive(false);
        match builder.create(&path) {
            Ok(()) => {
                let meta = fs::symlink_metadata(&path)
                    .map_err(|e| format!("Failed to verify staging directory: {}", e))?;
                if meta.file_type().is_symlink()
                    || !meta.is_dir()
                    || meta.uid() != uid
                    || (meta.permissions().mode() & 0o077) != 0
                {
                    remove_dir_all_force(&path);
                    return Err("Security violation while verifying staging directory".to_string());
                }
                return Ok(TempDirGuard { path: Some(path) });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed to create staging directory: {}", e)),
        }
    }

    Err("Exhausted attempts to create private staging directory".to_string())
}

fn rename_dir_noreplace(src: &Path, dst: &Path) -> std::io::Result<()> {
    let c_src = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path"))?;
    let c_dst = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path"))?;

    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            c_src.as_ptr(),
            libc::AT_FDCWD,
            c_dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ENOSYS) | Some(libc::EINVAL) => {
            if fs::symlink_metadata(dst).is_ok() {
                return Err(std::io::Error::from_raw_os_error(libc::EEXIST));
            }
            fs::rename(src, dst)
        }
        _ => Err(err),
    }
}

fn publish_staging_dir(
    stage_guard: &mut TempDirGuard,
    parent: &Path,
    base_name: &str,
) -> Result<PathBuf, String> {
    let stage_path = stage_guard.path().to_path_buf();
    for attempt in 0..64 {
        let candidate = if attempt == 0 {
            unique_output_dir(parent, base_name)
        } else {
            parent.join(format!("{}_{}", base_name, secure_tmp::random_hex(4)))
        };
        match rename_dir_noreplace(&stage_path, &candidate) {
            Ok(()) => {
                stage_guard.disarm();
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed to publish extracted directory: {}", e)),
        }
    }
    Err("Exhausted attempts to publish extracted directory".to_string())
}

fn unique_output_dir(base_dir: &Path, name: &str) -> PathBuf {
    let candidate = base_dir.join(name);
    if !candidate.exists() && fs::symlink_metadata(&candidate).is_err() {
        return candidate;
    }
    for i in 1..1000 {
        let numbered = base_dir.join(format!("{}_{}", name, i));
        if !numbered.exists() && fs::symlink_metadata(&numbered).is_err() {
            return numbered;
        }
    }
    base_dir.join(format!("{}_{}", name, secure_tmp::random_hex(4)))
}

fn extract_archive_with_limits(
    input: &Path,
    parent: &Path,
    stem: &str,
    runtime_dir: &Path,
    max_input_bytes: u64,
    max_entries: usize,
    max_expanded_bytes: u64,
    timeout: Duration,
) -> Result<(PathBuf, usize, u64), String> {
    let name_lower = input.to_string_lossy().to_lowercase();
    let is_zip = name_lower.ends_with(".zip");

    // 1. Copy the selected archive ONCE into a private bounded 0600 file
    let private_copy = copy_archive_to_private_temp(input, runtime_dir, max_input_bytes)?;

    // 2. Inspect THAT EXACT private copy before creating output files
    inspect_archive_limits(private_copy.path(), is_zip, max_entries, max_expanded_bytes)?;

    // 3. Extract THAT SAME private copy into a private 0700 staging directory
    //    while enforcing kernel RLIMIT_FSIZE and live entry/byte/type limits
    let mut stage_guard = create_private_staging_dir(parent)?;
    let stage_dir = stage_guard.path().to_path_buf();

    let mut cmd = if is_zip {
        let mut c = Command::new("unzip");
        c.args([
            "-q",
            "-n",
            private_copy.path().to_str().unwrap_or(""),
            "-d",
            stage_dir.to_str().unwrap_or(""),
        ]);
        c
    } else {
        let mut c = Command::new("tar");
        c.args([
            "--force-local",
            "--no-same-owner",
            "--no-same-permissions",
            "--no-overwrite-dir",
            "-xf",
            private_copy.path().to_str().unwrap_or(""),
            "-C",
            stage_dir.to_str().unwrap_or(""),
        ]);
        c
    };

    let (actual_entries, actual_bytes) =
        run_extract_with_live_limits(&mut cmd, &stage_dir, timeout, max_entries, max_expanded_bytes)?;

    // 4. Atomically publish validated staging directory without overwriting existing paths
    let clean_stem = stem.strip_suffix(".tar").unwrap_or(stem);
    let out_dir = publish_staging_dir(
        &mut stage_guard,
        parent,
        &format!("{}_extracted", clean_stem),
    )?;

    Ok((out_dir, actual_entries, actual_bytes))
}

fn extract_archive(input: &Path, parent: &Path, stem: &str) -> Result<(), String> {
    let notif_id = notify::progress(
        "Extracting archive…",
        &input.file_name().unwrap_or_default().to_string_lossy(),
        "󰿺",
    );

    let runtime_dir = match secure_tmp::get_secure_runtime_dir() {
        Ok(d) => d,
        Err(msg) => {
            notify::error("Extraction blocked", &msg, notif_id);
            return Err(msg);
        }
    };

    match extract_archive_with_limits(
        input,
        parent,
        stem,
        &runtime_dir,
        MAX_ARCHIVE_INPUT_BYTES,
        MAX_ARCHIVE_ENTRIES,
        MAX_ARCHIVE_EXPANDED_BYTES,
        Duration::from_secs(MAX_ARCHIVE_EXTRACT_SECS),
    ) {
        Ok((out_dir, entry_count, expanded_bytes)) => {
            wl_copy(&out_dir.to_string_lossy());
            notify::done_dir(
                "Archive extracted",
                &format!(
                    "{} ({} items, {})",
                    out_dir.file_name().unwrap_or_default().to_string_lossy(),
                    entry_count,
                    crate::context::format_size(expanded_bytes)
                ),
                "󰿺",
                notif_id,
                &out_dir,
            );
            Ok(())
        }
        Err(msg) => {
            notify::error("Extraction blocked", &msg, notif_id);
            Err(msg)
        }
    }
}

fn open_in_terminal(input: &Path) -> Result<(), String> {
    let dir = if input.is_dir() {
        input
    } else {
        input.parent().unwrap_or_else(|| Path::new("."))
    };
    let _ = Command::new("uwsm-app")
        .args([
            "--",
            "xdg-terminal-exec",
            &format!("--dir={}", dir.to_string_lossy()),
        ])
        .spawn();
    Ok(())
}

fn open_in_nvim(input: &Path) -> Result<(), String> {
    let dir = if input.is_dir() {
        input
    } else {
        input.parent().unwrap_or_else(|| Path::new("."))
    };
    let _ = Command::new("uwsm-app")
        .args([
            "--",
            "xdg-terminal-exec",
            &format!("--dir={}", dir.to_string_lossy()),
            "-e",
            "nvim",
            "--",
            input.to_str().unwrap_or("."),
        ])
        .spawn();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_make_executable_preserves_owner_only_isolation() {
        let dir = secure_tmp::get_secure_runtime_dir().expect("get runtime dir");
        let path = secure_tmp::write_private_file(&dir, "script", "sh", b"#!/bin/sh\necho ok\n")
            .expect("write script");

        let initial_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(initial_mode, 0o600);

        make_executable(&path).expect("make_executable");

        let updated_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(updated_mode, 0o700, "private 0600 file must become 0700, not 0755");

        let _ = fs::remove_file(path);
    }

    #[test]
    fn test_html_escape_prevents_xss() {
        assert_eq!(
            html_escape("<script>alert(\"x\")</script>"),
            "&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;"
        );
    }

    #[test]
    fn test_read_file_bounded_rejects_oversized_before_loading() {
        let dir = secure_tmp::get_secure_runtime_dir().expect("runtime dir");
        let payload = vec![b'A'; 4096];
        let path = secure_tmp::write_private_file(&dir, "big", "bin", &payload).expect("write");

        let err = read_file_bounded(&path, 1024).expect_err("must reject oversized file");
        assert!(err.contains("exceeds"));

        let ok = read_file_bounded(&path, 4096).expect("must accept file within limit");
        assert_eq!(ok.len(), 4096);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn test_validate_archive_listing_enforces_limits_and_blocks_traversal() {
        let good_zip = concat!(
            "Archive:  /tmp/test.zip\n",
            "Zip file size: 172 bytes, number of entries: 1\n",
            "-rw-r--r--  3.0 unx      512 tx      100 defN 26-Dec-29 12:07 docs/readme.txt\n",
            "1 file, 512 bytes uncompressed, 100 bytes compressed: 80.5%\n"
        );
        let (count, bytes) = validate_archive_listing(good_zip, true, 100, 1024).unwrap();
        assert_eq!((count, bytes), (1, 512));

        // Exceeds expanded byte ceiling (zip bomb)
        assert!(validate_archive_listing(good_zip, true, 100, 256).is_err());

        // Exceeds entry count ceiling
        assert!(validate_archive_listing(good_zip, true, 0, 4096).is_err());

        // Rejects symlink entry
        let symlink_tar = "lrwxrwxrwx user/user 0 2026-12-29 12:07 link -> /etc/passwd\n";
        assert!(validate_archive_listing(symlink_tar, false, 100, 4096).is_err());

        // Rejects path traversal
        let traversal_tar = "-rw-r--r-- user/user 12 2026-12-29 12:07 ../evil.sh\n";
        assert!(validate_archive_listing(traversal_tar, false, 100, 4096).is_err());
    }

    #[test]
    fn test_run_extract_with_live_limits_kills_hung_process() {
        let runtime_dir = secure_tmp::get_secure_runtime_dir().expect("runtime dir");
        let stage = create_private_staging_dir(&runtime_dir).expect("stage");
        let mut cmd = Command::new("sleep");
        cmd.arg("10");
        let start = Instant::now();
        let res = run_extract_with_live_limits(
            &mut cmd,
            stage.path(),
            Duration::from_millis(120),
            100,
            1024 * 1024,
        );
        assert!(res.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn test_copy_archive_to_private_temp_enforces_input_cap_and_mode_0600() {
        let runtime_dir = secure_tmp::get_secure_runtime_dir().expect("runtime dir");
        let payload = vec![b'Z'; 2048];
        let src = secure_tmp::write_private_file(&runtime_dir, "src_arch", "zip", &payload)
            .expect("write src");

        // Rejects archive larger than compressed input cap
        assert!(copy_archive_to_private_temp(&src, &runtime_dir, 1024).is_err());

        // Succeeds within cap, creates 0600 private copy, and removes copy on drop
        let copy_path;
        {
            let guard = copy_archive_to_private_temp(&src, &runtime_dir, 4096)
                .expect("copy within cap");
            copy_path = guard.path().to_path_buf();
            assert_ne!(copy_path, src);
            let meta = fs::symlink_metadata(&copy_path).expect("copy meta");
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            assert_eq!(meta.len(), 2048);
            assert!(copy_path.to_string_lossy().ends_with(".zip"));
        }
        assert!(
            !copy_path.exists(),
            "private archive copy must be deleted when guard drops"
        );

        let _ = fs::remove_file(src);
    }

    #[test]
    fn test_measure_dir_tree_limits_blocks_bytes_entries_and_symlinks() {
        let runtime_dir = secure_tmp::get_secure_runtime_dir().expect("runtime dir");
        let mut guard = create_private_staging_dir(&runtime_dir).expect("stage dir");
        let stage = guard.path().to_path_buf();

        fs::write(stage.join("a.txt"), vec![b'x'; 512]).unwrap();
        fs::write(stage.join("b.txt"), vec![b'y'; 512]).unwrap();

        let (entries, bytes) = measure_dir_tree_limits(&stage, 10, 2048, false).unwrap();
        assert_eq!((entries, bytes), (2, 1024));

        // Exceeds byte limit
        assert!(measure_dir_tree_limits(&stage, 10, 1000, false).is_err());
        // Exceeds entry limit
        assert!(measure_dir_tree_limits(&stage, 1, 2048, false).is_err());

        // Rejects symlink inside extracted tree
        std::os::unix::fs::symlink("/etc/passwd", stage.join("evil_link")).unwrap();
        assert!(measure_dir_tree_limits(&stage, 10, 2048, false).is_err());

        guard.disarm();
        remove_dir_all_force(&stage);
        assert!(!stage.exists());
    }

    #[test]
    fn test_extract_archive_single_copy_and_live_limits() {
        let runtime_dir = secure_tmp::get_secure_runtime_dir().expect("runtime dir");
        let work_guard = create_private_staging_dir(&runtime_dir).expect("work dir");
        let work = work_guard.path();

        // Build a real ZIP with 2 files totaling 2048 bytes
        let f1 = work.join("one.txt");
        let f2 = work.join("two.txt");
        fs::write(&f1, vec![b'A'; 1024]).unwrap();
        fs::write(&f2, vec![b'B'; 1024]).unwrap();

        let zip_path = work.join("sample.zip");
        let status = Command::new("zip")
            .current_dir(work)
            .args(["-q", "sample.zip", "one.txt", "two.txt"])
            .status()
            .expect("zip command");
        assert!(status.success());

        // 1. Succeeds within limits and cleans up private copy & staging dir
        let (out_dir, entries, bytes) = extract_archive_with_limits(
            &zip_path,
            work,
            "sample",
            &runtime_dir,
            1024 * 1024,
            10,
            4096,
            Duration::from_secs(15),
        )
        .expect("extract within limits");
        assert_eq!((entries, bytes), (2, 2048));
        assert!(out_dir.join("one.txt").exists());
        assert!(out_dir.join("two.txt").exists());

        // 2. Rejects when expanded byte limit is too small
        assert!(extract_archive_with_limits(
            &zip_path,
            work,
            "sample",
            &runtime_dir,
            1024 * 1024,
            10,
            1000,
            Duration::from_secs(15),
        )
        .is_err());

        // 3. Rejects when entry limit is too small
        assert!(extract_archive_with_limits(
            &zip_path,
            work,
            "sample",
            &runtime_dir,
            1024 * 1024,
            1,
            4096,
            Duration::from_secs(15),
        )
        .is_err());

        // 4. Directly verify live extraction monitor + RLIMIT_FSIZE (even if headers were bypassed)
        {
            let stage = create_private_staging_dir(work).expect("stage");
            let mut cmd = Command::new("unzip");
            cmd.args([
                "-q",
                "-n",
                zip_path.to_str().unwrap(),
                "-d",
                stage.path().to_str().unwrap(),
            ]);
            let err = run_extract_with_live_limits(
                &mut cmd,
                stage.path(),
                Duration::from_secs(15),
                10,
                1500, // less than 2048 total bytes across two 1024B files
            )
            .expect_err("live extractor monitor must reject expanded byte breach");
            assert!(err.contains("expanded size"));
        }

        // 5. Verify live extraction monitor enforces entry count breach directly
        {
            let stage = create_private_staging_dir(work).expect("stage");
            let mut cmd = Command::new("unzip");
            cmd.args([
                "-q",
                "-n",
                zip_path.to_str().unwrap(),
                "-d",
                stage.path().to_str().unwrap(),
            ]);
            let err = run_extract_with_live_limits(
                &mut cmd,
                stage.path(),
                Duration::from_secs(15),
                1, // less than 2 extracted files
                4096,
            )
            .expect_err("live extractor monitor must reject entry count breach");
            assert!(err.contains("entry limit"));
        }

        // 6. Verify zero stray .omarchy_pie_stage_* directories remain in work dir
        for entry in fs::read_dir(work).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(
                !name.starts_with(".omarchy_pie_stage_"),
                "stray staging directory left behind: {}",
                name
            );
        }
    }
}
