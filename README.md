# Omarchy Pie

Context-aware radial action wheel for [Omarchy](https://omarchy.org/) (**Files / Folio** + Hyprland + Quickshell), powered by a native Rust backend.

Select one or multiple files in **Files (`folio`)** — or copy a file/screenshot to your clipboard — press **`SUPER + Z`** (or right-click → **Omarchy Pie…** natively inside Folio), and a circular radial wheel opens right at your cursor with tools tailored to that exact selection.

[![Version](https://img.shields.io/badge/version-2.0.0-blue.svg)](CHANGELOG.md)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Omarchy Plugin](https://img.shields.io/badge/omarchy-plugin-6366f1.svg)](https://omarchy.org)
[![Rust: 2021 Edition](https://img.shields.io/badge/Rust-2021-orange.svg?logo=rust)](https://www.rust-lang.org)

![Omarchy Pie Preview](preview.png)

---

## ✨ Features

### 🗂️ Native Files (`folio`) Integration
- **Built-in Folio Right-Click Plugin**: Automatically registers `~/.local/share/folio/plugins/omarchy-pie/` with strict owner-only permissions (`0700`/`0600`). Right-click (or `Alt+Enter`) any file, folder, or multi-file selection in **Files (`folio`)** and pick **Omarchy Pie…**.
- **Native Multi-File Batch Support**: Select 2 or 20 files in Folio and run batch conversions, scaling, optimization, filename normalization, `.ZIP` / `.tar.zst` bundling, LocalSend, or Wi-Fi QR sharing in one stroke.
- **Native Folio Chooser Fallback**: Summon Omarchy Pie from anywhere even with nothing selected or copied — it launches Omarchy's native `omarchy-file-select` (`folio chooser`) so you can pick files on the fly.
- **Quick Preview & Reveal in Files**: Jump directly into `folio preview` (Space quick-look) or reveal output folders in Folio directly from the wheel or from clickable notification buttons.

### 🎯 Ergonomic Radial UX (`PieOverlay.qml`)
- **Live Image Thumbnail Hub**: Single-image targets display a crisp live preview thumbnail inside the center hub alongside pixel dimensions and file size.
- **Hover-Click, Drag-Release & Scroll**: Supports click-to-select, press-drag-release marking gestures, mouse wheel cycling, right-click to go back, and safe click-outside dismissal.
- **Full Keyboard Control**: Instant `1`–`8` numeric triggers, Arrow / `hjkl` / `Tab` navigation, `Enter` / `Space` confirm, `Backspace` / `Esc` back or close.
- **Omarchy Motion & Live Theme/Language**: Follows your active Omarchy theme surfaces, `Style.space` scaling, `Style.duration` / `Style.easeOut` curves, and live `i18n` translations (`en`, `es`).

### 🛠️ Context-Aware Toolsets
- 🖼️ **Images (`.png`, `.jpg`, `.webp`, `.avif`, `.heic`, `.jxl`, `.gif`, `.bmp`, `.svg`)**:
  - **Convert ▸**: WebP, PNG, JPG, AVIF, 64×64 `.ICO` Favicon, Grayscale (ImageMagick + Rust `image` + FFmpeg).
  - **Scale ▸**: `50%`, `75%`, `25%`, `Max 1080p`, `Max 720p`, `Avatar 512×512` (Lanczos3).
  - **Optimize**: Reduces file size while preserving exact dimensions and stripping metadata.
  - **Transform ▸**: Rotate 90° CW/CCW, Rotate 180°, Mirror Flip, **5-Color HEX Palette**, **Strip EXIF / GPS**.
  - **OCR Text**: Extracts text directly to Wayland clipboard via Tesseract.
  - **More ▸**: Folio Quick Preview, Copy Image Pixels to Clipboard, Reveal in Files, SHA-256, ZIP.
- 📡 **Instant Sharing (`Share ▸`)**:
  - **LocalSend**: Headless device transfer (`localsend --headless send`) for single files, folders, or multi-file batches.
  - **Wi-Fi QR Server**: Ephemeral local HTTP server with an unguessable one-time URL token, strict 10-minute monotonic deadline (bounded header reads + chunked transfer timeout), live countdown, Copy URL button, and instant **Stop & Close**.
  - **Cloud Upload (`0x0.st`)**: Temporary public link + scannable QR code.
  - **Copy Path(s) & Base64 Data URI**: Instant clipboard copy.
- 🏷️ **Intelligent Filename Normalizer (`Normalize ▸` / `Rename All ▸`)**:
  - `kebab-case`, `snake_case`, `camelCase`, `YYYY-MM-DD_` ISO date prefix, **Clean Clutter** (removes `(1)`, `Copy`, `WhatsApp`, brackets), and `lowercase`.
- 🎬 **Video & Audio (`.mp4`, `.mkv`, `.mov`, `.webm`, `.mp3`, `.wav`, `.flac`, `.opus`)**:
  - Palette-optimized GIF, extract MP3 192k, compact H.264 (`<720p`), lossless audio mute, PNG frame capture, EBU R128 loudness normalization (`loudnorm`), Opus/FLAC/WAV transcoding.
- 📊 **PDF, Data, Docs, Code, 3D & Archives**:
  - **PDF**: Export pages to 150 DPI PNG (`pdftoppm`) or extract selectable text (`pdftotext`).
  - **CSV / TSV**: Convert to typed JSON array, count rows/columns/words.
  - **JSON / Markdown / Code**: Format & minify JSON, Markdown → escaped dark HTML, safe `chmod +x` (owner-only isolation: `0600` → `0700`), run script in terminal (zero shell interpolation), Neovim & Blender launchers, archive extraction/listing, and SHA-256 checksums.

---

## 📋 Requirements

### Core
- **Omarchy Linux** (v4.6+) with Quickshell (`omarchy-shell`), Hyprland, and **Files (`folio`)**.
- `wl-clipboard` (`wl-paste`, `wl-copy`).

### Optional CLI Tools (for extended file actions)
| Tool | Package | Used For |
| :--- | :--- | :--- |
| `magick` | `imagemagick` | HEIC/JXL/SVG/AVIF image conversion & EXIF stripping |
| `ffmpeg` | `ffmpeg` | Video/audio transcoding, GIF palette, compression, loudnorm |
| `tesseract` | `tesseract` | Optical Character Recognition (OCR) |
| `localsend` | `localsend` | Wireless nearby device file sharing |
| `pdftoppm` / `pdftotext` | `poppler` | PDF to PNG rendering and PDF text extraction |
| `zip` / `unzip` / `tar` | `zip`, `unzip`, `tar` | Creating and extracting `.zip` and `.tar.zst` archives |
| `curl` | `curl` | Temporary file upload to `0x0.st` |

---

## 🚀 Installation

### 1. Install the Omarchy Shell Overlay Plugin

```bash
omarchy plugin add https://github.com/JeffCortez23/omarchy-pie.git --enable
```

### 2. Build the Rust Backend from Source (`--locked`)

No precompiled executable binary is bundled in this repository so you always run code built directly from the reviewed Rust source and pinned `Cargo.lock`:

```bash
cd ~/.config/omarchy/plugins/io.github.jeffcortez23.omarchy-pie
cargo build --release --locked
install -Dm755 target/release/omarchy-pie ~/.local/bin/omarchy-pie
~/.local/bin/omarchy-pie install-hooks
```

`omarchy-pie install-hooks` registers the native **Files (`folio`)** right-click plugin in `~/.local/share/folio/plugins/omarchy-pie/` with owner-only permissions (`0700`/`0600`). Press `F5` in any open Folio window to load it immediately.

### Recommended Hyprland Keybinding (`~/.config/hypr/bindings.lua`)

Add this binding to `~/.config/hypr/bindings.lua` so pressing **`SUPER + Z`** captures the selected item(s) in **Files (`folio`)** (or uses your clipboard / opens Folio's file chooser):

```lua
local paths = require("default.hypr.paths")

o.bind("SUPER + Z", "Omarchy Pie (Radial File Menu)", function()
  local win = hl.get_active_window()
  local class = win and (win.class or ""):lower() or ""
  if class == "folio" or class:find("folio") or class:find("nautilus") or class:find("thunar") or class:find("dolphin") or class:find("nemo") or class:find("pcmanfm") then
    hl.dispatch(hl.dsp.send_key_state({ mods = "CTRL", key = "C", state = "down" }))
    hl.timer(function()
      hl.dispatch(hl.dsp.send_key_state({ mods = "CTRL", key = "C", state = "up" }))
      hl.timer(function()
        hl.exec_cmd(paths.home .. "/.local/bin/omarchy-pie")
      end, { timeout = 50, type = "oneshot" })
    end, { timeout = 35, type = "oneshot" })
  else
    hl.exec_cmd(paths.home .. "/.local/bin/omarchy-pie")
  end
end)
```

Reload Hyprland with `hyprctl reload`.

---

## 🗑️ Removal

To cleanly uninstall Omarchy Pie and remove all installed hooks:

```bash
omarchy plugin remove io.github.jeffcortez23.omarchy-pie --yes
rm -rf ~/.local/share/folio/plugins/omarchy-pie ~/.local/bin/omarchy-pie
```

Then remove the `SUPER + Z` block from `~/.config/hypr/bindings.lua` if you added it.

---

## ⚡ CLI Reference

```bash
# Auto-detect selection / clipboard / Folio chooser and open radial wheel
omarchy-pie

# Summon directly for one or multiple paths
omarchy-pie summon ~/Pictures/shot.png
omarchy-pie summon ~/Pictures/a.png ~/Pictures/b.png

# Open Folio's native file chooser and launch wheel on chosen file(s)
omarchy-pie pick

# Inspect JSON payload for a selection without opening UI
omarchy-pie inspect ~/Pictures/shot.png

# Execute an action directly on one or multiple files
omarchy-pie exec to_webp ~/Pictures/a.png ~/Pictures/b.png
omarchy-pie exec send_localsend ~/Downloads/report.pdf

# Stop any active local Wi-Fi QR server immediately
omarchy-pie stop-share
```

---

## 🔒 Security Design

- **Source-Only Verifiable Build**: No opaque prebuilt ELF binaries are checked into the repository, and no startup `Service.qml` executes code automatically on shell load. Users compile directly from the reviewed Rust source with `cargo build --release --locked`.
- **Owner-only Runtime Directory**: All temporary files (clipboard screenshots, QR SVGs, staged ZIPs, PID files) are written inside a verified `$XDG_RUNTIME_DIR/omarchy-pie` directory (fallback `/tmp/omarchy-pie-<uid>`) with strict UID ownership, mode `0700`, and symlink rejection.
- **Exclusive Private Files & Bounded Reads**: Every temp file is created atomically with `O_CREAT | O_EXCL` and mode `0600`. All in-memory file reads (Data URI, clipboard copy, JSON, Markdown) validate file-descriptor metadata size **before** allocating or reading and enforce hard `take(limit + 1)` ceilings.
- **Bounded Archive Extraction**: Pre-flight inspection enforces strict limits on entry count (≤ 5,000), total expanded size (≤ 1 GiB), symlinks/devices, and path traversal (`..` / leading `/`) before writing to disk, plus hard wall-clock timeouts (15 s inspect, 120 s extract) with automatic cleanup on abort.
- **Hardened Wi-Fi QR Server**: Enforces an unguessable per-session URL token, bounded HTTP request reads (`<= 8 KiB`), monotonic 600-second expiration across `accept()`, header reads, file open, and chunked writes, plus PID process-name verification before signaling.
- **Owner-only `chmod +x`**: Preserves existing group/other isolation (`0600` becomes `0700`, never `0755`).
- **PlainText QML UI**: Every QML `Text` element explicitly sets `textFormat: Text.PlainText`, and zero shell string interpolation is used in scripts or hooks.

---

## 🛠️ Running Tests

```bash
cargo test --locked
```

---

## 📁 Project Architecture

```text
omarchy-pie/
├── Cargo.toml            # Rust metadata & dependencies
├── Cargo.lock            # Pinned dependency lockfile
├── src/
│   ├── main.rs           # CLI, multi-target resolution, Folio chooser & shell IPC
│   ├── context.rs        # Single-file & multi-file batch radial menu builder
│   ├── actions.rs        # Bounded file & archive actions (ImageMagick, Rust image, FFmpeg, OCR)
│   ├── share.rs          # LocalSend, 0x0.st & hardened ephemeral Wi-Fi QR HTTP server
│   ├── notify.rs         # Native omarchy-notification-send with progress & Folio actions
│   ├── hooks.rs          # Native Folio right-click plugin installer (explicit CLI step)
│   └── secure_tmp.rs     # Verified 0700 runtime dir & O_CREAT|O_EXCL 0600 files
├── PieOverlay.qml        # Omarchy-native Quickshell radial wheel & QR card
├── i18n/                 # Live Omarchy translations (en.json, es.json)
├── manifest.json         # Omarchy plugin manifest (overlay only)
├── preview.png           # Marketplace preview banner
├── CHANGELOG.md          # Release history
└── LICENSE               # MIT License
```

---

## 📄 License & Changelog

- Full release notes: [CHANGELOG.md](CHANGELOG.md).
- Distributed under the [MIT License](LICENSE). Copyright (c) 2026 Jeff Cortez.
