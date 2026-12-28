use crate::actions::{slugify_string, wl_copy};
use crate::notify;
use crate::secure_tmp;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use qrcode::render::svg;
use qrcode::QrCode;
use serde_json::json;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const SHARE_DURATION_SECS: u64 = 600;
const MAX_HTTP_HEADER_BYTES: usize = 8192;
const HEADER_READ_TIMEOUT_SECS: u64 = 5;
const CHUNK_WRITE_TIMEOUT_SECS: u64 = 15;
const MAX_CONCURRENT_CONNS: usize = 8;
const MAX_COMPLETED_DOWNLOADS: usize = 20;

pub fn stop_active_share() -> Result<(), String> {
    let runtime_dir = secure_tmp::get_secure_runtime_dir()?;
    secure_tmp::stop_recorded_share_pid(&runtime_dir);
    Ok(())
}

pub fn send_via_localsend(inputs: &[PathBuf]) -> Result<(), String> {
    if inputs.is_empty() {
        return Err("No files provided for LocalSend".to_string());
    }

    let summary = if inputs.len() == 1 {
        inputs[0]
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    } else {
        format!("{} items", inputs.len())
    };
    notify::info("Sending via LocalSend…", &summary, "󰄙");

    let path_strs: Vec<String> = inputs
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    let mut cmd = Command::new("systemd-run");
    cmd.args([
        "--user",
        "--quiet",
        "--collect",
        "localsend",
        "--headless",
        "send",
    ]);
    for p in &path_strs {
        cmd.arg(p);
    }

    if cmd.status().map(|s| s.success()).unwrap_or(false) {
        return Ok(());
    }

    let mut fb = Command::new("uwsm-app");
    fb.args(["--", "localsend"]);
    for p in &path_strs {
        fb.arg(p);
    }
    fb.spawn()
        .map_err(|e| format!("Could not start LocalSend: {}", e))?;
    Ok(())
}

fn detect_lan_ip() -> String {
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = socket.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

fn generate_qr_svg(url: &str, dir: &Path, prefix: &str) -> Result<PathBuf, String> {
    let code = QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    let svg_xml = code
        .render()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#111318"))
        .light_color(svg::Color("#ffffff"))
        .build();
    secure_tmp::write_private_file(dir, prefix, "svg", svg_xml.as_bytes())
}

fn push_qr_to_shell(url: &str, qr_path: &Path, subtitle: &str, expires_secs: u64, is_local: bool) {
    let payload = json!({
        "url": url,
        "qrPath": qr_path.to_string_lossy(),
        "subtitle": subtitle,
        "expiresSecs": expires_secs,
        "isLocal": is_local
    })
    .to_string();

    if let Ok(runtime_dir) = secure_tmp::get_secure_runtime_dir() {
        let _ = secure_tmp::write_atomic_private_file(
            &runtime_dir,
            "qr_state.json",
            payload.as_bytes(),
        );
    }

    for id in ["io.github.jeffcortez23.omarchy-pie", "elyefris.pie"] {
        let _ = Command::new("/usr/share/omarchy/bin/omarchy-shell")
            .env("OMARCHY_PATH", "/usr/share/omarchy")
            .args(["shell", "call", id, "showQr", &payload])
            .status();
    }
}

/// Packages multiple paths (or a single directory) into a private `0600` zip archive
/// inside `runtime_dir` for sharing. Returns `(archive_path, true)` if temporary.
fn prepare_share_target(inputs: &[PathBuf], runtime_dir: &Path) -> Result<(PathBuf, bool), String> {
    if inputs.len() == 1 && inputs[0].is_file() {
        return Ok((inputs[0].clone(), false));
    }

    let label = if inputs.len() == 1 {
        inputs[0]
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("folder")
            .to_string()
    } else {
        format!("omarchy_share_{}_items", inputs.len())
    };
    let safe_stem = slugify_string(&label);
    let stage_dir = runtime_dir.join(format!("stage_{}", secure_tmp::random_hex(6)));
    secure_tmp::ensure_secure_dir(&stage_dir, unsafe { libc::getuid() })?;
    let staged_zip = stage_dir.join(format!("{}.zip", safe_stem));

    let base_parent = inputs[0].parent().unwrap_or_else(|| Path::new("."));
    let all_same_parent = inputs.iter().all(|p| p.parent() == Some(base_parent));

    let status = if all_same_parent {
        let mut cmd = Command::new("zip");
        cmd.current_dir(base_parent)
            .args(["-r", "-q", staged_zip.to_str().unwrap_or(""), "--"]);
        for p in inputs {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                cmd.arg(name);
            }
        }
        cmd.status().map_err(|e| e.to_string())?
    } else {
        let mut cmd = Command::new("zip");
        cmd.args(["-r", "-q", "-j", staged_zip.to_str().unwrap_or(""), "--"]);
        for p in inputs {
            cmd.arg(p);
        }
        cmd.status().map_err(|e| e.to_string())?
    };

    if !status.success() || !staged_zip.is_file() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("Failed to package selection into ZIP for sharing".to_string());
    }

    // Explicitly tighten temporary archive to owner-only 0600
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(&staged_zip, fs::Permissions::from_mode(0o600));

    Ok((staged_zip, true))
}

pub fn upload_to_0x0(inputs: &[PathBuf]) -> Result<(), String> {
    let runtime_dir = secure_tmp::get_secure_runtime_dir()?;
    let (target_path, is_temp) = prepare_share_target(inputs, &runtime_dir)?;

    let escaped_path = target_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let res = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "60",
            "-A",
            "omarchy-pie/2.0",
            "-F",
            &format!("file=@\"{}\"", escaped_path),
            "https://0x0.st",
        ])
        .output()
        .map_err(|e| e.to_string())?;

    if is_temp {
        if let Some(stage_parent) = target_path.parent() {
            let _ = fs::remove_dir_all(stage_parent);
        }
    }

    let url = String::from_utf8_lossy(&res.stdout).trim().to_string();
    if !res.status.success() || !url.starts_with("https://") {
        notify::info(
            "0x0.st unavailable",
            "Falling back to local Wi-Fi QR server",
            "󰐲",
        );
        return serve_file_qr(inputs);
    }

    let qr_path = generate_qr_svg(&url, &runtime_dir, "qr_cloud")?;
    wl_copy(&url);
    push_qr_to_shell(&url, &qr_path, "Public link on 0x0.st (copied)", 0, false);
    notify::info("Uploaded to 0x0.st", &format!("{} (copied)", url), "󰇚");
    Ok(())
}

#[derive(Debug, Clone)]
struct ParsedHttpRequest {
    method: String,
    path: String,
    range_header: Option<String>,
}

/// Reads the FULL HTTP request header block (up to `\r\n\r\n` or `\n\n`) while enforcing:
/// - Strict ceiling of `MAX_HTTP_HEADER_BYTES` (8 KiB)
/// - Strict monotonic read deadline `min(HEADER_READ_TIMEOUT_SECS, remaining_share_deadline)`
///
/// Reading the entire header block is critical: closing a TCP socket while unread request
/// bytes remain in the kernel receive buffer triggers a TCP `RST` instead of `FIN`, which
/// causes mobile browsers (Android Chrome / iOS Safari) to fail or loop-restart downloads.
fn read_bounded_http_request(
    stream: &mut TcpStream,
    share_deadline: Instant,
) -> Option<ParsedHttpRequest> {
    let now = Instant::now();
    if now >= share_deadline {
        return None;
    }
    let remaining = share_deadline.saturating_duration_since(now);
    let read_deadline = now + remaining.min(Duration::from_secs(HEADER_READ_TIMEOUT_SECS));

    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];

    while buf.len() < MAX_HTTP_HEADER_BYTES {
        let current = Instant::now();
        if current >= read_deadline {
            return None;
        }
        let step_timeout = read_deadline.saturating_duration_since(current);
        let _ = stream.set_read_timeout(Some(step_timeout));

        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_HTTP_HEADER_BYTES - buf.len());
                buf.extend_from_slice(&chunk[..take]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n")
                    || buf.windows(2).any(|w| w == b"\n\n")
                {
                    break;
                }
            }
            Err(_) => return None,
        }
    }

    if Instant::now() >= share_deadline || buf.is_empty() {
        return None;
    }

    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    let first_line = lines.next()?.trim();
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?.to_uppercase();
    let raw_target = parts.next()?;
    let path = raw_target.split('?').next().unwrap_or(raw_target).to_string();

    let mut range_header = None;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_string());
            }
        }
    }

    Some(ParsedHttpRequest {
        method,
        path,
        range_header,
    })
}

/// Parses a single HTTP byte range (`bytes=start-end`, `bytes=start-`, `bytes=-suffix`).
fn parse_byte_range(header: &str, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    let spec = header.strip_prefix("bytes=")?.trim();
    // Only single-range requests; multi-range falls back to full 200 OK
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        // Suffix range: bytes=-500
        let suffix: u64 = end_s.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }
    let start: u64 = start_s.trim().parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_s.trim().is_empty() {
        total_len - 1
    } else {
        end_s.trim().parse::<u64>().ok()?.min(total_len - 1)
    };
    if start > end {
        return None;
    }
    Some((start, end))
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "opus" | "ogg" => "audio/ogg",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Streams exactly `bytes_to_send` from `file` to `stream` in 64 KiB chunks while
/// enforcing `share_deadline` on every write call so transfers never continue past expiry.
fn stream_range_before_deadline(
    file: &mut File,
    stream: &mut TcpStream,
    mut remaining_bytes: u64,
    share_deadline: Instant,
) -> Result<u64, String> {
    let mut chunk = [0u8; 65536];
    let mut sent_total: u64 = 0;

    while remaining_bytes > 0 {
        let now = Instant::now();
        if now >= share_deadline {
            return Err("Share deadline expired during transfer".to_string());
        }
        let remaining_time = share_deadline.saturating_duration_since(now);
        let write_timeout = remaining_time.min(Duration::from_secs(CHUNK_WRITE_TIMEOUT_SECS));
        let _ = stream.set_write_timeout(Some(write_timeout));

        let to_read = (chunk.len() as u64).min(remaining_bytes) as usize;
        let n = file.read(&mut chunk[..to_read]).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }

        let mut offset = 0;
        while offset < n {
            if Instant::now() >= share_deadline {
                return Err("Share deadline expired during write".to_string());
            }
            match stream.write(&chunk[offset..n]) {
                Ok(0) => return Err("Peer closed connection".to_string()),
                Ok(written) => {
                    offset += written;
                    sent_total += written as u64;
                    remaining_bytes = remaining_bytes.saturating_sub(written as u64);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    let _ = stream.flush();
    Ok(sent_total)
}

/// Performs a graceful TCP half-close (`FIN` instead of `RST`) so mobile browsers receive
/// every buffered byte cleanly before the socket is closed.
fn graceful_close(stream: &mut TcpStream, share_deadline: Instant) {
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    let now = Instant::now();
    if now < share_deadline {
        let drain_timeout = share_deadline
            .saturating_duration_since(now)
            .min(Duration::from_secs(2));
        let _ = stream.set_read_timeout(Some(drain_timeout));
        let mut sink = [0u8; 256];
        // Drain until peer sends FIN (Ok(0)) or brief timeout
        for _ in 0..8 {
            match stream.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }
    }
}

struct ShareContext {
    serve_target: PathBuf,
    expected_path: String,
    file_name: String,
    ascii_file_name: String,
    encoded_file_name: String,
    mime_type: &'static str,
    deadline: Instant,
    completed_downloads: AtomicUsize,
    active_conns: AtomicUsize,
}

fn handle_client(mut stream: TcpStream, peer: SocketAddr, ctx: Arc<ShareContext>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);

    let Some(req) = read_bounded_http_request(&mut stream, ctx.deadline) else {
        graceful_close(&mut stream, ctx.deadline);
        return;
    };

    if Instant::now() >= ctx.deadline {
        graceful_close(&mut stream, ctx.deadline);
        return;
    }

    if req.method != "GET" && req.method != "HEAD" {
        let _ = stream.write_all(
            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        graceful_close(&mut stream, ctx.deadline);
        return;
    }

    if req.path != ctx.expected_path {
        let _ = stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        graceful_close(&mut stream, ctx.deadline);
        return;
    }

    let Ok(mut file) = File::open(&ctx.serve_target) else {
        let _ = stream.write_all(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        graceful_close(&mut stream, ctx.deadline);
        return;
    };

    if Instant::now() >= ctx.deadline {
        graceful_close(&mut stream, ctx.deadline);
        return;
    }

    let total_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let (status_line, start, end, is_partial) = match req.range_header.as_deref() {
        Some(rh) => {
            if let Some((s, e)) = parse_byte_range(rh, total_len) {
                ("HTTP/1.1 206 Partial Content", s, e, true)
            } else {
                let err_resp = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    total_len
                );
                let _ = stream.write_all(err_resp.as_bytes());
                graceful_close(&mut stream, ctx.deadline);
                return;
            }
        }
        None => (
            "HTTP/1.1 200 OK",
            0,
            total_len.saturating_sub(1),
            false,
        ),
    };

    let content_len = if total_len == 0 { 0 } else { end - start + 1 };

    let mut headers = format!(
        "{}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Accept-Ranges: bytes\r\n\
         Content-Disposition: attachment; filename=\"{}\"; filename*=UTF-8''{}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n",
        status_line,
        ctx.mime_type,
        content_len,
        ctx.ascii_file_name,
        ctx.encoded_file_name,
    );
    if is_partial {
        headers.push_str(&format!(
            "Content-Range: bytes {}-{}/{}\r\n",
            start, end, total_len
        ));
    }
    headers.push_str("\r\n");

    let rem = ctx.deadline.saturating_duration_since(Instant::now());
    let _ = stream.set_write_timeout(Some(rem.min(Duration::from_secs(5))));
    if stream.write_all(headers.as_bytes()).is_err() {
        return;
    }

    if req.method == "HEAD" || content_len == 0 {
        graceful_close(&mut stream, ctx.deadline);
        return;
    }

    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return;
    }

    if stream_range_before_deadline(&mut file, &mut stream, content_len, ctx.deadline).is_ok() {
        // Count as completed download if it reached the end of the file
        if end + 1 >= total_len {
            let count = ctx.completed_downloads.fetch_add(1, Ordering::Relaxed) + 1;
            if count == 1 || count % 3 == 0 {
                notify::info(
                    "File downloaded via Wi-Fi",
                    &format!("Sent {} to {}", ctx.file_name, peer.ip()),
                    "󰐲",
                );
            }
        }
        graceful_close(&mut stream, ctx.deadline);
    }
}

pub fn serve_file_qr(inputs: &[PathBuf]) -> Result<(), String> {
    let runtime_dir = secure_tmp::get_secure_runtime_dir()?;
    secure_tmp::stop_recorded_share_pid(&runtime_dir);
    let _ = secure_tmp::write_atomic_private_file(
        &runtime_dir,
        "server.pid",
        std::process::id().to_string().as_bytes(),
    );

    let (serve_target, is_temp) = prepare_share_target(inputs, &runtime_dir)?;

    let listener = TcpListener::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let lan_ip = detect_lan_ip();
    let file_name = serve_target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download.bin")
        .to_string();
    let ascii_file_name: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded_file_name = utf8_percent_encode(&file_name, NON_ALPHANUMERIC).to_string();

    let safe_stem = slugify_string(
        serve_target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file"),
    );
    let ext = serve_target
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin")
        .to_lowercase();
    let mime_type = mime_for_ext(&ext);

    let token = secure_tmp::random_hex(8);
    let expected_path = format!("/{}/{}.{}", token, safe_stem, ext);
    let url = format!("http://{}:{}{}", lan_ip, port, expected_path);
    let qr_path = generate_qr_svg(&url, &runtime_dir, "qr_wifi")?;

    wl_copy(&url);
    push_qr_to_shell(
        &url,
        &qr_path,
        "Scan with your phone on the same Wi-Fi network",
        SHARE_DURATION_SECS,
        true,
    );

    let deadline = Instant::now() + Duration::from_secs(SHARE_DURATION_SECS);
    let ctx = Arc::new(ShareContext {
        serve_target: serve_target.clone(),
        expected_path,
        file_name,
        ascii_file_name,
        encoded_file_name,
        mime_type,
        deadline,
        completed_downloads: AtomicUsize::new(0),
        active_conns: AtomicUsize::new(0),
    });

    let _ = listener.set_nonblocking(true);

    while Instant::now() < deadline
        && ctx.completed_downloads.load(Ordering::Relaxed) < MAX_COMPLETED_DOWNLOADS
    {
        match listener.accept() {
            Ok((stream, peer)) => {
                // Bound concurrent worker threads to defend against resource exhaustion
                if ctx.active_conns.load(Ordering::Relaxed) >= MAX_CONCURRENT_CONNS {
                    drop(stream);
                    continue;
                }
                ctx.active_conns.fetch_add(1, Ordering::Relaxed);
                let worker_ctx = Arc::clone(&ctx);
                thread::spawn(move || {
                    handle_client(stream, peer, Arc::clone(&worker_ctx));
                    worker_ctx.active_conns.fetch_sub(1, Ordering::Relaxed);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                thread::sleep(remaining.min(Duration::from_millis(80)));
            }
            Err(_) => break,
        }
    }

    // Brief grace window for active in-flight transfer before deadline cleanup
    while ctx.active_conns.load(Ordering::Relaxed) > 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }

    let _ = fs::remove_file(&qr_path);
    if is_temp {
        if let Some(stage_parent) = serve_target.parent() {
            let _ = fs::remove_dir_all(stage_parent);
        }
    }
    let _ = fs::remove_file(runtime_dir.join("server.pid"));

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bounded_http_request_rejects_expired_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let client = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            thread::sleep(Duration::from_millis(250));
            let _ = s.write_all(b"GET /test HTTP/1.1\r\nHost: local\r\n\r\n");
        });

        let (mut server_stream, _) = listener.accept().unwrap();
        let short_deadline = Instant::now() + Duration::from_millis(60);
        let res = read_bounded_http_request(&mut server_stream, short_deadline);
        assert!(res.is_none(), "slow-drip peer must fail once share deadline expires");
        let _ = client.join();
    }

    #[test]
    fn test_bounded_http_request_drains_all_headers_and_parses_range() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let client = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            let req = concat!(
                "GET /abc123/test.png?dl=1 HTTP/1.1\r\n",
                "Host: 192.168.18.34:8080\r\n",
                "User-Agent: Chrome/130 Mobile\r\n",
                "Range: bytes=100-499\r\n",
                "\r\n"
            );
            s.write_all(req.as_bytes()).unwrap();
        });

        let (mut server_stream, _) = listener.accept().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let parsed = read_bounded_http_request(&mut server_stream, deadline).unwrap();
        assert_eq!(parsed.method, "GET");
        assert_eq!(parsed.path, "/abc123/test.png");
        assert_eq!(parsed.range_header.as_deref(), Some("bytes=100-499"));
        assert_eq!(parse_byte_range("bytes=100-499", 1000), Some((100, 499)));
        assert_eq!(parse_byte_range("bytes=0-", 1000), Some((0, 999)));
        assert_eq!(parse_byte_range("bytes=-200", 1000), Some((800, 999)));
        let _ = client.join();
    }
}
