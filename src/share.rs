use crate::actions::{slugify_string, wl_copy};
use crate::notify;
use crate::secure_tmp;
use qrcode::render::svg;
use qrcode::QrCode;
use serde_json::json;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const SHARE_DURATION_SECS: u64 = 600;
const MAX_HTTP_HEADER_BYTES: usize = 4096;
const HEADER_READ_TIMEOUT_SECS: u64 = 5;
const CHUNK_WRITE_TIMEOUT_SECS: u64 = 10;
const MAX_REQUESTS_SERVED: usize = 12;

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

    // Use Omarchy's systemd-run pattern for LocalSend headless send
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

    // Fallback to direct launch via uwsm-app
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
        let _ = secure_tmp::write_atomic_private_file(&runtime_dir, "qr_state.json", payload.as_bytes());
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
    let (_, zip_path) = secure_tmp::create_private_file(runtime_dir, &safe_stem, "zip")?;
    // `zip` refuses to write into a 0-byte existing file, so create an exclusive
    // subdirectory inside the 0700 runtime_dir and let zip create the file inside it.
    let _ = fs::remove_file(&zip_path);
    let stage_dir = runtime_dir.join(format!("stage_{}", secure_tmp::random_hex(6)));
    secure_tmp::ensure_secure_dir(&stage_dir, unsafe { libc::getuid() })?;
    let staged_zip = stage_dir.join(format!("{}.zip", safe_stem));

    let base_parent = inputs[0].parent().unwrap_or_else(|| Path::new("."));
    let all_same_parent = inputs.iter().all(|p| p.parent() == Some(base_parent));

    let status = if all_same_parent {
        let mut cmd = Command::new("zip");
        cmd.current_dir(base_parent)
            .args(["-r", "-q", staged_zip.to_str().unwrap_or("")]);
        for p in inputs {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                cmd.arg(name);
            }
        }
        cmd.status().map_err(|e| e.to_string())?
    } else {
        let mut cmd = Command::new("zip");
        cmd.args(["-r", "-q", "-j", staged_zip.to_str().unwrap_or("")]);
        for p in inputs {
            cmd.arg(p);
        }
        cmd.status().map_err(|e| e.to_string())?
    };

    if !status.success() || !staged_zip.is_file() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("Failed to package selection into ZIP for sharing".to_string());
    }

    Ok((staged_zip, true))
}

pub fn upload_to_0x0(inputs: &[PathBuf]) -> Result<(), String> {
    let runtime_dir = secure_tmp::get_secure_runtime_dir()?;
    let (target_path, is_temp) = prepare_share_target(inputs, &runtime_dir)?;

    let res = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "60",
            "-A",
            "omarchy-pie/2.0",
            "-F",
            &format!("file=@{}", target_path.to_string_lossy()),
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

/// Reads an HTTP request line with a strict byte ceiling (`MAX_HTTP_HEADER_BYTES`)
/// and a strict monotonic wall-time deadline (`min(HEADER_READ_TIMEOUT_SECS, remaining)`),
/// defending against slow-drip / slowloris peers trying to hold a connection past expiry.
fn read_bounded_request_line(stream: &mut TcpStream, share_deadline: Instant) -> Option<String> {
    let now = Instant::now();
    if now >= share_deadline {
        return None;
    }
    let remaining = share_deadline.saturating_duration_since(now);
    let read_deadline = now + remaining.min(Duration::from_secs(HEADER_READ_TIMEOUT_SECS));

    let mut buf = Vec::with_capacity(512);
    let mut byte = [0u8; 256];

    while buf.len() < MAX_HTTP_HEADER_BYTES {
        let current = Instant::now();
        if current >= read_deadline {
            return None;
        }
        let step_timeout = read_deadline.saturating_duration_since(current);
        let _ = stream.set_read_timeout(Some(step_timeout));

        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_HTTP_HEADER_BYTES - buf.len());
                buf.extend_from_slice(&byte[..take]);
                if buf.windows(2).any(|w| w == b"\r\n") || buf.contains(&b'\n') {
                    break;
                }
            }
            Err(_) => return None,
        }
    }

    if Instant::now() >= share_deadline {
        return None;
    }

    let text = String::from_utf8_lossy(&buf);
    text.lines().next().map(|l| l.trim().to_string())
}

/// Streams a file to `stream` in 64 KiB chunks while strictly enforcing `share_deadline`
/// on every write call so transfers never continue past expiration.
fn stream_file_before_deadline(
    file: &mut File,
    stream: &mut TcpStream,
    share_deadline: Instant,
) -> Result<u64, String> {
    let mut chunk = [0u8; 65536];
    let mut sent_total: u64 = 0;

    loop {
        let now = Instant::now();
        if now >= share_deadline {
            return Err("Share deadline expired during transfer".to_string());
        }
        let remaining = share_deadline.saturating_duration_since(now);
        let write_timeout = remaining.min(Duration::from_secs(CHUNK_WRITE_TIMEOUT_SECS));
        let _ = stream.set_write_timeout(Some(write_timeout));

        let n = file.read(&mut chunk).map_err(|e| e.to_string())?;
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
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    let _ = stream.flush();
    Ok(sent_total)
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
        .replace('"', "_");
    let safe_stem = slugify_string(
        serve_target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file"),
    );
    let ext = serve_target
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin");

    // Unguessable one-time session token in URL path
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

    let _ = listener.set_nonblocking(true);
    let deadline = Instant::now() + Duration::from_secs(SHARE_DURATION_SECS);
    let mut served_count = 0usize;

    while Instant::now() < deadline && served_count < MAX_REQUESTS_SERVED {
        match listener.accept() {
            Ok((mut stream, peer)) => {
                // Ensure the accepted client socket is blocking so timeouts behave deterministically
                let _ = stream.set_nonblocking(false);

                // Strictly bounded read with deadline check
                let Some(request_line) = read_bounded_request_line(&mut stream, deadline) else {
                    continue;
                };

                // Re-check deadline AFTER reading request and BEFORE opening the file
                if Instant::now() >= deadline {
                    break;
                }

                // Validate GET + exact secret token path
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let req_path = parts.next().unwrap_or("");

                if method != "GET" && method != "HEAD" {
                    let _ = stream.write_all(
                        b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }

                if req_path != expected_path {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }

                if let Ok(mut f) = File::open(&serve_target) {
                    if Instant::now() >= deadline {
                        break;
                    }
                    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
                    let headers = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"{}\"\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                        len, file_name
                    );
                    let rem = deadline.saturating_duration_since(Instant::now());
                    let _ = stream.set_write_timeout(Some(rem.min(Duration::from_secs(5))));
                    if stream.write_all(headers.as_bytes()).is_ok() {
                        if method == "HEAD" {
                            continue;
                        }
                        if stream_file_before_deadline(&mut f, &mut stream, deadline).is_ok() {
                            served_count += 1;
                            notify::info(
                                "File downloaded via Wi-Fi",
                                &format!("Sent {} to {}", file_name, peer.ip()),
                                "󰐲",
                            );
                        }
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                std::thread::sleep(remaining.min(Duration::from_millis(100)));
            }
            Err(_) => break,
        }
    }

    // Cleanup ephemeral artifacts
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
    use std::thread;

    #[test]
    fn test_bounded_request_line_rejects_expired_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let client = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            // Slow drip: hold socket open without writing newline
            thread::sleep(Duration::from_millis(250));
            let _ = s.write_all(b"GET /test HTTP/1.1\r\n\r\n");
        });

        let (mut server_stream, _) = listener.accept().unwrap();
        // Deadline is only 60ms away — must time out and return None before peer finishes!
        let short_deadline = Instant::now() + Duration::from_millis(60);
        let res = read_bounded_request_line(&mut server_stream, short_deadline);
        assert!(res.is_none(), "slow-drip peer must fail once share deadline expires");
        let _ = client.join();
    }

    #[test]
    fn test_bounded_request_line_accepts_valid_fast_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let client = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(b"GET /abc123/test.png HTTP/1.1\r\nHost: local\r\n\r\n")
                .unwrap();
        });

        let (mut server_stream, _) = listener.accept().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let line = read_bounded_request_line(&mut server_stream, deadline);
        assert_eq!(line.as_deref(), Some("GET /abc123/test.png HTTP/1.1"));
        let _ = client.join();
    }
}
