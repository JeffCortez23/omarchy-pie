use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PieSlice {
    pub id: String,
    pub label: String,
    pub subtitle: String,
    pub icon: String,
    pub category: String,
    pub keeps_open: bool,
    #[serde(default)]
    pub sub_slices: Vec<PieSlice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PiePayload {
    pub file_paths: Vec<String>,
    pub file_path: String,
    pub file_name: String,
    pub file_count: usize,
    pub file_size: String,
    pub file_kind: String,
    pub file_icon: String,
    pub is_image: bool,
    pub dimensions: String,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub monitor_width: i32,
    pub monitor_height: i32,
    pub slices: Vec<PieSlice>,
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

fn slice(
    id: &str,
    label: &str,
    subtitle: &str,
    icon: &str,
    category: &str,
    keeps_open: bool,
) -> PieSlice {
    PieSlice {
        id: id.to_string(),
        label: label.to_string(),
        subtitle: subtitle.to_string(),
        icon: icon.to_string(),
        category: category.to_string(),
        keeps_open,
        sub_slices: Vec::new(),
    }
}

fn menu_slice(
    id: &str,
    label: &str,
    subtitle: &str,
    icon: &str,
    category: &str,
    sub_slices: Vec<PieSlice>,
) -> PieSlice {
    PieSlice {
        id: id.to_string(),
        label: label.to_string(),
        subtitle: subtitle.to_string(),
        icon: icon.to_string(),
        category: category.to_string(),
        keeps_open: false,
        sub_slices,
    }
}

fn share_submenu(is_batch: bool) -> PieSlice {
    let mut subs = vec![
        slice(
            "send_localsend",
            "LocalSend",
            if is_batch {
                "Send all selected items via LocalSend"
            } else {
                "Send to nearby devices via LocalSend"
            },
            "󰄙",
            "share",
            false,
        ),
        slice(
            "share_qr",
            "Wi-Fi QR",
            if is_batch {
                "Zip & serve over local Wi-Fi with QR code"
            } else {
                "Local HTTP server with instant QR code"
            },
            "󰐲",
            "share",
            true,
        ),
        slice(
            "upload_0x0",
            "Upload 0x0.st",
            "Upload temporary link + scannable QR",
            "󰇚",
            "share",
            true,
        ),
        slice(
            "copy_path",
            if is_batch { "Copy Paths" } else { "Copy Path" },
            "Copy absolute path(s) to clipboard",
            "󰅍",
            "dev",
            false,
        ),
    ];
    if !is_batch {
        subs.push(slice(
            "copy_data_uri",
            "Copy Base64",
            "Encode file as Data URI / Base64",
            "󰘦",
            "dev",
            false,
        ));
    }
    menu_slice(
        "menu_share",
        "Share ▸",
        "LocalSend, Wi-Fi QR, cloud upload or copy",
        "󰐲",
        "share",
        subs,
    )
}

fn normalize_name_submenu(is_batch: bool) -> PieSlice {
    menu_slice(
        "menu_normalize",
        if is_batch {
            "Rename All ▸"
        } else {
            "Normalize ▸"
        },
        "Clean filename format (kebab, snake, date…)",
        "󰑕",
        "dev",
        vec![
            slice(
                "norm_kebab",
                "kebab-case",
                "my-clean-file.ext (URL-friendly)",
                "󰑕",
                "dev",
                false,
            ),
            slice(
                "norm_snake",
                "snake_case",
                "my_clean_file.ext (underscores)",
                "󰌌",
                "dev",
                false,
            ),
            slice(
                "norm_camel",
                "camelCase",
                "myCleanFile.ext (code style)",
                "󰅩",
                "dev",
                false,
            ),
            slice(
                "norm_date",
                "Date Prefix",
                "Prepend YYYY-MM-DD_ timestamp",
                "󰃭",
                "dev",
                false,
            ),
            slice(
                "norm_clean",
                "Clean Clutter",
                "Remove (1), Copy, WhatsApp, brackets",
                "󰃢",
                "tools",
                false,
            ),
            slice(
                "norm_lower",
                "lowercase",
                "Convert filename(s) to lowercase",
                "󰬵",
                "dev",
                false,
            ),
        ],
    )
}

fn image_scale_submenu() -> PieSlice {
    menu_slice(
        "menu_scale",
        "Scale ▸",
        "Resize dimensions or fit to HD / Avatar",
        "󰩨",
        "convert",
        vec![
            slice("scale_50", "50% Scale", "Halve width and height", "󰩨", "convert", false),
            slice("scale_75", "75% Scale", "Gentle downscale keeping detail", "󰩨", "convert", false),
            slice("scale_25", "25% Scale", "Compact thumbnail (1/4 size)", "󰩨", "convert", false),
            slice("scale_1080", "Max 1080p", "Fit longest edge to 1920px", "󰍹", "convert", false),
            slice("scale_720", "Max 720p", "Fit longest edge to 1280px", "󰍹", "convert", false),
            slice("scale_square", "Avatar 512×512", "Centered square 1:1 crop", "󰆞", "convert", false),
        ],
    )
}

fn image_convert_submenu(ext: Option<&str>) -> PieSlice {
    let mut subs = Vec::new();
    if ext != Some("webp") {
        subs.push(slice("to_webp", "To WebP", "Ultra-lightweight modern web format", "󰋩", "convert", false));
    }
    if ext != Some("png") {
        subs.push(slice("to_png", "To PNG", "Lossless format with transparency", "󰸭", "convert", false));
    }
    if ext != Some("jpg") && ext != Some("jpeg") {
        subs.push(slice("to_jpg", "To JPG", "Universal compatible JPEG", "󰈥", "convert", false));
    }
    if ext != Some("avif") {
        subs.push(slice("to_avif", "To AVIF", "Next-gen compact compression", "󰋩", "convert", false));
    }
    subs.push(slice("to_ico", "Favicon .ICO", "64×64 icon for web & apps", "󰀻", "convert", false));
    subs.push(slice("img_grayscale", "Grayscale", "Convert to black & white", "󰏘", "tools", false));

    menu_slice(
        "menu_convert_img",
        "Convert ▸",
        "WebP, PNG, JPG, AVIF, ICO or Grayscale",
        "󰋩",
        "convert",
        subs,
    )
}

fn image_transform_submenu(is_batch: bool) -> PieSlice {
    let mut subs = vec![
        slice("rot_90_cw", "Rotate 90° ↻", "Rotate 90° clockwise", "󰑵", "tools", false),
        slice("rot_90_ccw", "Rotate 90° ↺", "Rotate 90° counter-clockwise", "󰑴", "tools", false),
        slice("rot_180", "Rotate 180°", "Flip orientation 180°", "󰑵", "tools", false),
        slice("flip_h", "Mirror Flip", "Flip horizontally", "󰹳", "tools", false),
        slice("strip_exif", "Strip EXIF", "Remove GPS and camera metadata", "󰒃", "privacy", false),
    ];
    if !is_batch {
        subs.insert(
            4,
            slice("extract_palette", "HEX Palette", "Copy 5 dominant HEX colors", "󰏘", "dev", false),
        );
    }
    menu_slice(
        "menu_transform_img",
        "Transform ▸",
        "Rotate, flip, strip EXIF or extract colors",
        "󰑵",
        "tools",
        subs,
    )
}

fn image_tools_submenu() -> PieSlice {
    menu_slice(
        "menu_tools_img",
        "More ▸",
        "Folio preview, copy image, reveal or SHA-256",
        "󰒓",
        "tools",
        vec![
            slice("folio_preview", "Quick Preview", "Open in Folio floating preview", "󰈈", "tools", false),
            slice("copy_image", "Copy Image", "Copy image pixels to clipboard", "󰅍", "dev", false),
            slice("reveal_folio", "Reveal in Files", "Open parent folder in Folio", "󰉋", "tools", false),
            slice("sha256_sum", "SHA-256", "Copy SHA-256 checksum", "󰒃", "dev", false),
            slice("archive_zip", "To .ZIP", "Package image into ZIP", "󰗄", "convert", false),
        ],
    )
}

fn archive_submenu() -> PieSlice {
    menu_slice(
        "menu_archive",
        "Archive ▸",
        "Compress selection into .ZIP or .tar.zst",
        "󰀼",
        "convert",
        vec![
            slice("archive_zip", "Create .ZIP", "Universal ZIP archive", "󰗄", "convert", false),
            slice("archive_zst", "Create .tar.zst", "Ultra-fast Zstandard archive", "󰀼", "convert", false),
        ],
    )
}

fn is_raster_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "heic" | "heif" | "jxl" | "bmp" | "gif" | "tiff" | "tif" | "ico"
    )
}

fn is_video_ext(ext: &str) -> bool {
    matches!(ext, "mp4" | "mkv" | "mov" | "webm" | "avi" | "flv" | "m4v")
}

fn is_audio_ext(ext: &str) -> bool {
    matches!(ext, "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus")
}

fn path_ext(p: &Path) -> String {
    p.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
}

pub fn build_payload(
    paths: &[PathBuf],
    cursor_x: i32,
    cursor_y: i32,
    monitor_width: i32,
    monitor_height: i32,
) -> PiePayload {
    let first = &paths[0];
    let file_paths: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    // Batch mode (2+ selected items from Folio or clipboard)
    if paths.len() > 1 {
        let total_bytes: u64 = paths
            .iter()
            .filter_map(|p| fs::metadata(p).ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum();
        let file_size = format_size(total_bytes);

        let all_images = paths.iter().all(|p| p.is_file() && is_raster_image_ext(&path_ext(p)));
        let all_videos = paths.iter().all(|p| p.is_file() && is_video_ext(&path_ext(p)));
        let all_audio = paths.iter().all(|p| p.is_file() && is_audio_ext(&path_ext(p)));

        let (file_name, file_kind, file_icon, slices) = if all_images {
            (
                format!("{} images", paths.len()),
                "BATCH IMAGES".to_string(),
                "󰸉".to_string(),
                vec![
                    image_convert_submenu(None),
                    image_scale_submenu(),
                    slice("compress_img", "Optimize All", "Reduce file size keeping resolution", "󰗄", "convert", false),
                    image_transform_submenu(true),
                    share_submenu(true),
                    slice("send_localsend", "LocalSend All", "Send all images via LocalSend", "󰄙", "share", false),
                    archive_submenu(),
                    normalize_name_submenu(true),
                ],
            )
        } else if all_videos {
            (
                format!("{} videos", paths.len()),
                "BATCH VIDEOS".to_string(),
                "󰕧".to_string(),
                vec![
                    slice("compress_discord", "Compress All", "Encode all to compact H.264 (<720p)", "󰙯", "convert", false),
                    slice("extract_mp3", "Extract MP3s", "Extract MP3 192k from each video", "󰎆", "convert", false),
                    slice("mute_video", "Mute All", "Strip audio tracks losslessly", "󰝟", "tools", false),
                    archive_submenu(),
                    share_submenu(true),
                    slice("send_localsend", "LocalSend All", "Send all videos via LocalSend", "󰄙", "share", false),
                    normalize_name_submenu(true),
                    slice("copy_path", "Copy Paths", "Copy all absolute paths", "󰅍", "dev", false),
                ],
            )
        } else if all_audio {
            (
                format!("{} audio files", paths.len()),
                "BATCH AUDIO".to_string(),
                "󰎆".to_string(),
                vec![
                    slice("extract_mp3", "To MP3", "Convert all to MP3 192kbps", "󰎆", "convert", false),
                    slice("audio_to_opus", "To Opus", "Compress all to Opus 96kbps", "󰋋", "convert", false),
                    slice("audio_normalize", "Normalize Vol", "EBU R128 loudness leveling", "󰓃", "tools", false),
                    archive_submenu(),
                    share_submenu(true),
                    slice("send_localsend", "LocalSend All", "Send all audio via LocalSend", "󰄙", "share", false),
                    normalize_name_submenu(true),
                    slice("copy_path", "Copy Paths", "Copy all absolute paths", "󰅍", "dev", false),
                ],
            )
        } else {
            (
                format!("{} items", paths.len()),
                "SELECTION".to_string(),
                "󰉓".to_string(),
                vec![
                    slice("archive_zip", "Create .ZIP", "Bundle all selected items into ZIP", "󰗄", "convert", false),
                    slice("archive_zst", "Create .tar.zst", "Bundle all items with Zstandard", "󰀼", "convert", false),
                    slice("send_localsend", "LocalSend All", "Send selection via LocalSend", "󰄙", "share", false),
                    share_submenu(true),
                    normalize_name_submenu(true),
                    slice("copy_path", "Copy Paths", "Copy all paths to clipboard", "󰅍", "dev", false),
                    slice("sha256_sum", "SHA-256 All", "Copy SHA-256 checksums", "󰒃", "dev", false),
                    slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
                ],
            )
        };

        return PiePayload {
            file_paths,
            file_path: first.to_string_lossy().to_string(),
            file_name,
            file_count: paths.len(),
            file_size,
            file_kind,
            file_icon,
            is_image: false,
            dimensions: String::new(),
            cursor_x,
            cursor_y,
            monitor_width,
            monitor_height,
            slices,
        };
    }

    // Single file or folder
    let file_path = first.to_string_lossy().to_string();
    let file_name = first
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();

    let metadata = fs::metadata(first).ok();
    let file_size = metadata
        .as_ref()
        .map(|m| {
            if m.is_dir() {
                let count = fs::read_dir(first).map(|d| d.count()).unwrap_or(0);
                format!("{} items", count)
            } else {
                format_size(m.len())
            }
        })
        .unwrap_or_else(|| "0 B".to_string());

    if first.is_dir() {
        return PiePayload {
            file_paths,
            file_path,
            file_name,
            file_count: 1,
            file_size,
            file_kind: "FOLDER".to_string(),
            file_icon: "󰉋".to_string(),
            is_image: false,
            dimensions: String::new(),
            cursor_x,
            cursor_y,
            monitor_width,
            monitor_height,
            slices: vec![
                slice("archive_zip", "Create .ZIP", "Compress folder into .zip", "󰗄", "convert", false),
                slice("archive_zst", "Create .zst", "Compress with fast Zstandard", "󰀼", "convert", false),
                normalize_name_submenu(false),
                slice("send_localsend", "LocalSend", "Send folder to nearby device", "󰄙", "share", false),
                share_submenu(false),
                slice("open_terminal", "Terminal Here", "Open terminal in this folder", "󰆍", "dev", false),
                slice("open_nvim", "In Neovim", "Open folder in Neovim", "", "dev", false),
                slice("sha256_sum", "Folder Size", "Calculate total disk usage", "󰋊", "tools", false),
            ],
        };
    }

    let name_lower = file_name.to_lowercase();
    let ext = path_ext(first);

    let mut dimensions = String::new();
    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tiff" | "tif"
    ) {
        if let Ok((w, h)) = image::image_dimensions(first) {
            dimensions = format!("{}×{}", w, h);
        }
    }

    let (file_kind, file_icon, is_image, slices) = match ext.as_str() {
        // 1. Raster Images
        e if is_raster_image_ext(e) => (
            format!("IMAGE {}", ext.to_uppercase()),
            "󰋩".to_string(),
            matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico"),
            vec![
                image_convert_submenu(Some(&ext)),
                image_scale_submenu(),
                slice("compress_img", "Optimize", "Reduce MB/KB keeping same resolution", "󰗄", "convert", false),
                image_transform_submenu(false),
                share_submenu(false),
                slice("ocr_text", "OCR Text", "Extract text to clipboard via Tesseract", "󰗊", "tools", false),
                normalize_name_submenu(false),
                image_tools_submenu(),
            ],
        ),

        // 2. Vector SVG
        "svg" => (
            "VECTOR SVG".to_string(),
            "󰜡".to_string(),
            true,
            vec![
                slice("to_png", "Render PNG", "Export SVG vector to PNG", "󰸭", "convert", false),
                slice("to_webp", "Render WebP", "Export SVG vector to WebP", "󰋩", "convert", false),
                slice("copy_data_uri", "Data URI SVG", "Copy data:image/svg+xml;base64", "󰅍", "dev", false),
                slice("copy_content", "Copy XML", "Copy SVG source to clipboard", "󰘦", "dev", false),
                share_submenu(false),
                slice("folio_preview", "Quick Preview", "Open in Folio floating preview", "󰈈", "tools", false),
                normalize_name_submenu(false),
                slice("open_nvim", "Edit SVG", "Open SVG source in Neovim", "", "dev", false),
            ],
        ),

        // 3. Video files
        e if is_video_ext(e) => (
            format!("VIDEO {}", ext.to_uppercase()),
            "󰕧".to_string(),
            false,
            vec![
                slice("video_to_gif", "To GIF", "Animated GIF with optimized palette", "󰵸", "convert", false),
                slice("extract_mp3", "Extract MP3", "Extract audio track as MP3 192k", "󰎆", "convert", false),
                slice("compress_discord", "Compress", "Compact H.264 (<720p) for sharing", "󰙯", "convert", false),
                slice("mute_video", "Mute Audio", "Strip audio track without re-encoding", "󰝟", "tools", false),
                share_submenu(false),
                slice("video_thumbnail", "Capture Frame", "Save keyframe snapshot as PNG", "󰄀", "tools", false),
                normalize_name_submenu(false),
                slice("folio_preview", "Quick Preview", "Preview video in Folio", "󰈈", "tools", false),
            ],
        ),

        // 4. Audio files
        e if is_audio_ext(e) => (
            format!("AUDIO {}", ext.to_uppercase()),
            "󰎆".to_string(),
            false,
            vec![
                if ext == "mp3" {
                    slice("audio_to_opus", "To Opus", "Compress to lightweight Opus 96k", "󰋋", "convert", false)
                } else {
                    slice("extract_mp3", "To MP3", "Convert to MP3 192kbps", "󰎆", "convert", false)
                },
                if ext == "wav" {
                    slice("audio_to_flac", "To FLAC", "Lossless FLAC compression", "󰕾", "convert", false)
                } else {
                    slice("audio_to_wav", "To WAV", "Uncompressed PCM WAV", "󰕾", "convert", false)
                },
                slice("audio_normalize", "Normalize Vol", "EBU R128 loudness leveling", "󰓃", "tools", false),
                normalize_name_submenu(false),
                share_submenu(false),
                slice("folio_preview", "Quick Preview", "Listen in Folio preview", "󰈈", "tools", false),
                slice("sha256_sum", "SHA-256", "Copy SHA-256 checksum", "󰒃", "dev", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 5. PDF Documents
        "pdf" => (
            "PDF DOCUMENT".to_string(),
            "󰈦".to_string(),
            false,
            vec![
                slice("pdf_to_png", "To PNG Pages", "Render every page to 150 DPI PNG", "󰸭", "convert", false),
                slice("pdf_to_text", "Extract Text", "Copy PDF text to clipboard", "󰗊", "tools", false),
                archive_submenu(),
                normalize_name_submenu(false),
                share_submenu(false),
                slice("folio_preview", "Quick Preview", "Inspect PDF in Folio preview", "󰈈", "tools", false),
                slice("sha256_sum", "SHA-256", "Calculate SHA-256 checksum", "󰒃", "dev", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 6. CSV / TSV Data tables
        "csv" | "tsv" => (
            format!("DATA {}", ext.to_uppercase()),
            "󰈛".to_string(),
            false,
            vec![
                slice("csv_to_json", "To JSON", "Convert table to typed JSON array", "󰘦", "convert", false),
                slice("file_stats", "Row/Col Stats", "Count rows, columns & words", "󰄨", "tools", false),
                slice("archive_zst", "Compress .zst", "Compress dataset with Zstandard", "󰀼", "convert", false),
                normalize_name_submenu(false),
                share_submenu(false),
                slice("open_nvim", "In Neovim", "Inspect dataset in Neovim", "", "dev", false),
                slice("sha256_sum", "SHA-256", "Copy SHA-256 checksum", "󰒃", "dev", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 7. JSON / TOML / YAML Configs
        "json" | "jsonc" | "toml" | "yaml" | "yml" => (
            format!("CONFIG {}", ext.to_uppercase()),
            "󰘦".to_string(),
            false,
            vec![
                if ext.starts_with("json") {
                    slice("json_pretty", "Format JSON", "Pretty-print & indent JSON", "󰉼", "tools", false)
                } else {
                    slice("file_stats", "Line Stats", "Count lines and words", "󰈙", "tools", false)
                },
                if ext.starts_with("json") {
                    slice("json_minify", "Minify JSON", "Compact JSON to one line", "󰗄", "convert", false)
                } else {
                    slice("archive_zip", "To .ZIP", "Package into ZIP archive", "󰗄", "convert", false)
                },
                slice("copy_content", "Copy Content", "Copy file text to clipboard", "󰅍", "dev", false),
                slice("open_nvim", "In Neovim", "Edit in Neovim", "", "dev", false),
                share_submenu(false),
                normalize_name_submenu(false),
                slice("folio_preview", "Quick Preview", "Preview in Folio", "󰈈", "tools", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 8. Markdown & Text
        "md" | "txt" | "rst" | "log" => (
            format!("TEXT {}", ext.to_uppercase()),
            "󰍔".to_string(),
            false,
            vec![
                if ext == "md" {
                    slice("md_to_html", "To HTML", "Export Markdown to styled HTML", "󰌝", "convert", false)
                } else {
                    slice("archive_zst", "To .tar.zst", "Compress with Zstandard", "󰀼", "convert", false)
                },
                slice("copy_content", "Copy Text", "Copy full content to clipboard", "󰅍", "dev", false),
                slice("file_stats", "Word Count", "Lines, words & character stats", "󰈙", "tools", false),
                slice("open_nvim", "In Neovim", "Edit document in Neovim", "", "dev", false),
                share_submenu(false),
                slice("folio_preview", "Quick Preview", "Render preview in Folio", "󰈈", "tools", false),
                normalize_name_submenu(false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 9. Scripts & Source Code
        "sh" | "bash" | "zsh" | "py" | "rs" | "go" | "js" | "ts" | "lua" | "qml" | "c" | "cpp" | "html" | "css" => (
            format!("CODE {}", ext.to_uppercase()),
            "󰅩".to_string(),
            false,
            vec![
                slice("open_nvim", "In Neovim", "Open source file in Neovim", "", "dev", false),
                slice("chmod_x", "Make +x", "Grant owner execute permission", "󰒓", "tools", false),
                slice("run_script", "Run Script", "Execute safely in terminal", "󰆍", "dev", false),
                slice("copy_content", "Copy Code", "Copy source code to clipboard", "󰅍", "dev", false),
                share_submenu(false),
                normalize_name_submenu(false),
                slice("file_stats", "Lines (LOC)", "Count lines and words", "󰈙", "tools", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 10. 3D / Blender
        "blend" | "blend1" | "obj" | "fbx" | "stl" | "gltf" | "glb" => (
            format!("3D {}", ext.to_uppercase()),
            "󰆧".to_string(),
            false,
            vec![
                slice("open_blender", "Open Blender", "Open 3D scene in Blender", "󰂫", "tools", false),
                slice("archive_zst", "To .tar.zst", "Compress 3D project with Zstandard", "󰀼", "convert", false),
                slice("archive_zip", "To .ZIP", "Package 3D project in ZIP", "󰗄", "convert", false),
                normalize_name_submenu(false),
                share_submenu(false),
                slice("sha256_sum", "SHA-256", "Copy SHA-256 hash", "󰒃", "dev", false),
                slice("open_terminal", "Terminal Here", "Open terminal in folder", "󰆍", "dev", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 11. Archives
        "zip" | "tar" | "gz" | "zst" | "xz" | "bz2" | "7z" | "rar" | "tgz" => (
            format!("ARCHIVE {}", ext.to_uppercase()),
            "󰀼".to_string(),
            false,
            vec![
                slice("extract_archive", "Extract Here", "Unpack into clean subfolder", "󰿺", "tools", false),
                slice("list_archive", "List Contents", "Copy archive entry list", "󰈙", "tools", false),
                slice("folio_preview", "Quick Preview", "Inspect entries in Folio", "󰈈", "tools", false),
                normalize_name_submenu(false),
                share_submenu(false),
                slice("sha256_sum", "SHA-256", "Verify SHA-256 checksum", "󰒃", "dev", false),
                slice("open_terminal", "Terminal Here", "Open terminal in folder", "󰆍", "dev", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 12. AppImage / Binaries
        "appimage" | "run" | "bin" => (
            "EXECUTABLE".to_string(),
            "󰀻".to_string(),
            false,
            vec![
                slice("chmod_x", "Make +x", "Grant owner execute permission", "󰒓", "tools", false),
                slice("run_binary", "Run App", "Launch executable directly", "󰐊", "tools", false),
                slice("sha256_sum", "SHA-256", "Verify SHA-256 signature", "󰒃", "dev", false),
                normalize_name_submenu(false),
                share_submenu(false),
                slice("archive_zst", "To .tar.zst", "Compress binary with Zstandard", "󰀼", "convert", false),
                slice("open_terminal", "Terminal Here", "Open terminal in folder", "󰆍", "dev", false),
                slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
            ],
        ),

        // 13. Generic fallback
        _ => {
            let label = if name_lower.ends_with(".tar.zst")
                || name_lower.ends_with(".tar.xz")
                || name_lower.ends_with(".tar.gz")
            {
                "TAR ARCHIVE".to_string()
            } else if ext.is_empty() {
                "FILE".to_string()
            } else {
                format!("FILE {}", ext.to_uppercase())
            };
            (
                label,
                "󰈔".to_string(),
                false,
                vec![
                    slice("archive_zip", "To .ZIP", "Package into ZIP archive", "󰗄", "convert", false),
                    slice("archive_zst", "To .tar.zst", "Compress with Zstandard", "󰀼", "convert", false),
                    normalize_name_submenu(false),
                    slice("sha256_sum", "SHA-256", "Copy SHA-256 checksum", "󰒃", "dev", false),
                    share_submenu(false),
                    slice("folio_preview", "Quick Preview", "Open in Folio preview", "󰈈", "tools", false),
                    slice("open_nvim", "In Neovim", "Open file in Neovim", "", "dev", false),
                    slice("reveal_folio", "Reveal in Files", "Open folder in Folio", "󰉋", "tools", false),
                ],
            )
        }
    };

    PiePayload {
        file_paths,
        file_path,
        file_name,
        file_count: 1,
        file_size,
        file_kind,
        file_icon,
        is_image,
        dimensions,
        cursor_x,
        cursor_y,
        monitor_width,
        monitor_height,
        slices,
    }
}
