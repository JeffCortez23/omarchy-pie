# Changelog

All notable changes to the **Omarchy Pie** plugin will be documented in this file.

---

## [2.0.0] - 2026-12-27

### Added
- **Native Files (`folio`) Integration**:
  - Automatic native Folio plugin installation (`~/.local/share/folio/plugins/omarchy-pie/`) with strict owner-only trust permissions (`0700` dirs, `0600` manifest and `i18n` files). Right-clicking (or `Alt+Enter`) any item or multi-selection in Folio now offers **Omarchy Pie…** directly.
  - Native `omarchy-file-select` (`folio chooser`) interactive fallback when summoned without a file selected or copied, plus dedicated `omarchy-pie pick` subcommand.
  - Native **Quick Preview** (`folio preview`) and **Reveal in Files** (`folio <dir>`) actions directly inside the radial menu and on clickable notification toasts.
  - Hyprland `SUPER + Z` keybinding detection updated for `folio` and `folio-preview`.
- **Full Multi-File Batch Support**:
  - Accepts multiple paths from Folio's right-click plugin (`"$@"`), Wayland `text/uri-list`, or CLI.
  - Dedicated batch profiles for multi-image, multi-video, multi-audio, and mixed selections (batch convert, scale, optimize, transform, rename, bundle into single `.ZIP` / `.tar.zst`, LocalSend All, and Wi-Fi QR ZIP).
- **Redesigned Radial UI (`PieOverlay.qml`)**:
  - Live thumbnail preview in the center hub for single-image targets.
  - Responsive `Style.space(...)`, `Style.font.*`, `Style.duration(...)`, and `Style.easeOut` Omarchy design tokens (zero bounce, respects `omarchy toggle animations`).
  - Improved Fitts's Law hit-testing with active directional hub-rim indicator and safe click-outside dismissal.
  - Mouse wheel slice cycling, press-drag-release marking gestures, `hjkl`/arrow/`Tab` navigation, and screen-clamped hint pill.
  - Live `Commons.Translations` localization (`i18n/en.json`, `i18n/es.json`).
  - Enhanced QR Share card with clickable **Copy URL** button, live countdown timer, and **Stop & Close** button (`omarchy-pie stop-share`).
- **Native Omarchy Notifications (`src/notify.rs`)**:
  - Uses `omarchy-notification-send` with Nerd Font glyphs, live in-place progress updates (`-p` / `-r`), image thumbnails (`--image`), and clickable **Preview** / **Open in Files** actions.
- **Additional File Actions**:
  - `copy_image` (copy image pixels to Wayland clipboard), `pdf_to_text` (`pdftotext`), and ImageMagick (`magick`) support for HEIC, JPEG XL, SVG, and AVIF.

### Security
- **Source-Only Verifiable Build**:
  - Removed the checked-in `bin/omarchy-pie` ELF binary and automatic `Service.qml` startup hook runner; `manifest.json` is now purely `"overlay"` and users compile directly from the reviewed Rust source with `cargo build --release --locked`.
- **Bounded Clipboard & File Reads + Archive Extraction (`src/main.rs`, `src/actions.rs`)**:
  - Added `read_command_stdout_bounded` and `capture_clipboard_png_bounded` in `src/main.rs` to enforce strict byte limits and wall-clock deadlines on all `wl-paste` clipboard captures (`64 KiB` / `2 s` for MIME type lists, `512 KiB` / `2 s` for URI lists & text paths, `25 MiB` / `5 s` for PNG screenshots), killing stalled or overflowing clipboard processes immediately and rejecting oversized selections (and `> 512` path entries or `> 4096 B` lines) before opening files or writing temporary PNGs.
  - Added `read_file_bounded` checking opened file-descriptor metadata size BEFORE reading and enforcing a hard `take(limit + 1)` cap across Data URI (`25 MiB`), clipboard images (`50 MiB`), JSON (`25 MiB`), Markdown, and text copy (`10 MiB`).
  - Added TOCTOU-free single-copy archive inspection and bounded extraction (`extract_archive` & `list_archive_contents`): copies the selected archive once into a private `0600` file (max 512 MiB) inside the verified `0700` runtime directory, inspects and extracts that same private copy into an owner-only `0700` staging directory with kernel `RLIMIT_FSIZE`, live in-flight entry-count (`<= 5,000`), expanded-byte (`<= 1 GiB`), symlink/hardlink/device rejection, 15 s inspection / 120 s extraction timeouts, atomic `RENAME_NOREPLACE` publishing, and automatic cleanup on abort.
- **Hardened Wi-Fi QR HTTP Server (`src/share.rs`)**:
  - Replaced wall-clock timeout with monotonic `Instant` 600-second deadline enforced before `accept()`, during bounded header reads (`<= 4096` bytes, total header timeout `min(5s, remaining)`), before opening the file, and during chunked streaming transfers.
  - Added cryptographic random 16-hex-char per-session URL token verified on every request.
  - Safe PID termination verifies `/proc/<pid>/comm` belongs to `omarchy-pie` before signaling.
- **Zero Shell Interpolation**:
  - Replaced `bash -c` hook bootstrapping in `Service.qml` with native `omarchy-pie install-hooks`.
  - Replaced string-interpolated `run_script_in_terminal` with positional argv parameters (`$1`, `$2`).
  - Added HTML escaping to Markdown-to-HTML output and enforced `textFormat: Text.PlainText` on every QML `Text` element.

---

## [1.0.0] - 2026-10-20

### Added
- Initial release of **Omarchy Pie** (`io.github.jeffcortez23.omarchy-pie`) with Quickshell radial overlay, Rust backend, image/video/audio/document tools, filename normalization, LocalSend, and Wi-Fi QR sharing.
- Verified owner-only per-user runtime directory (`0700`), exclusive private temporary files (`O_CREAT | O_EXCL`, mode `0600`), and owner-only `chmod +x` (`0600` → `0700`).
