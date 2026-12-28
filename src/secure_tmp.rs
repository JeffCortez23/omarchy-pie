use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Returns a verified owner-only per-user runtime directory.
///
/// Priority:
/// 1. `$XDG_RUNTIME_DIR/omarchy-pie` (typically `/run/user/<uid>/omarchy-pie`, mode 0700 tmpfs)
/// 2. `<temp_dir>/omarchy-pie-<uid>` (mode 0700, strictly owned by current user)
///
/// Security guarantees:
/// - Refuses symlinks via `symlink_metadata`.
/// - Verifies directory ownership matches `getuid()`.
/// - Enforces mode `0700` (`rwx------`) with zero group/other bits.
pub fn get_secure_runtime_dir() -> Result<PathBuf, String> {
    let current_uid = unsafe { libc::getuid() };

    let candidate = if let Ok(xdg_runtime) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = xdg_runtime.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_dir() {
            PathBuf::from(trimmed).join("omarchy-pie")
        } else {
            std::env::temp_dir().join(format!("omarchy-pie-{}", current_uid))
        }
    } else {
        std::env::temp_dir().join(format!("omarchy-pie-{}", current_uid))
    };

    ensure_secure_dir(&candidate, current_uid)?;
    Ok(candidate)
}

fn verify_dir_metadata(path: &Path, expected_uid: u32) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to read metadata for {:?}: {}", path, e))?;

    if meta.file_type().is_symlink() {
        return Err(format!(
            "Security violation: {:?} is a symlink, refusing to use",
            path
        ));
    }

    if !meta.is_dir() {
        return Err(format!(
            "Security violation: {:?} exists but is not a directory",
            path
        ));
    }

    if meta.uid() != expected_uid {
        return Err(format!(
            "Security violation: {:?} is owned by UID {} (expected {})",
            path,
            meta.uid(),
            expected_uid
        ));
    }

    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        fs::set_permissions(path, Permissions::from_mode(0o700))
            .map_err(|e| format!("Failed to tighten permissions on {:?}: {}", path, e))?;
        let updated = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        let updated_mode = updated.permissions().mode() & 0o777;
        if updated_mode & 0o077 != 0 {
            return Err(format!(
                "Security violation: {:?} permissions {:o} are not owner-only",
                path, updated_mode
            ));
        }
    }

    Ok(())
}

pub fn ensure_secure_dir(path: &Path, expected_uid: u32) -> Result<(), String> {
    if fs::symlink_metadata(path).is_ok() {
        return verify_dir_metadata(path, expected_uid);
    }

    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    builder.recursive(false);
    match builder.create(path) {
        Ok(_) => verify_dir_metadata(path, expected_uid),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            verify_dir_metadata(path, expected_uid)
        }
        Err(e) => Err(format!(
            "Failed to create secure runtime directory {:?}: {}",
            path, e
        )),
    }
}

/// Generates `n_bytes` of cryptographically secure random hex (2 * n_bytes chars)
/// from `/dev/urandom`, with a nanosecond/PID fallback only if `/dev/urandom` fails.
pub fn random_hex(n_bytes: usize) -> String {
    let mut buf = vec![0u8; n_bytes];
    let ok = File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok();

    if !ok {
        let mut seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e3779b97f4a7c15)
            ^ (std::process::id() as u64).wrapping_mul(0xbf58476d1ce4e5b9);
        for b in &mut buf {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *b = (seed & 0xff) as u8;
        }
    }

    let mut hex = String::with_capacity(n_bytes * 2);
    for b in buf {
        hex.push_str(&format!("{:02x}", b));
    }
    hex
}

/// Creates a new private file exclusively (`O_CREAT | O_EXCL`) with mode `0600`.
/// Never follows pre-existing files or symlinks.
pub fn create_private_file(
    dir: &Path,
    prefix: &str,
    ext: &str,
) -> Result<(File, PathBuf), String> {
    let pid = std::process::id();

    for _ in 0..64 {
        let token = random_hex(8);
        let filename = if ext.is_empty() {
            format!("{}_{}_{}", prefix, pid, token)
        } else {
            format!("{}_{}_{}.{}", prefix, pid, token, ext)
        };
        let path = dir.join(filename);

        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed to create private file {:?}: {}", path, e)),
        }
    }

    Err("Exhausted attempts to create unique private file".to_string())
}

/// Writes data to an exclusively created private file with mode `0600`.
pub fn write_private_file(
    dir: &Path,
    prefix: &str,
    ext: &str,
    data: &[u8],
) -> Result<PathBuf, String> {
    let (mut file, path) = create_private_file(dir, prefix, ext)?;
    file.write_all(data)
        .map_err(|e| format!("Failed to write private file {:?}: {}", path, e))?;
    file.flush()
        .map_err(|e| format!("Failed to flush private file {:?}: {}", path, e))?;
    Ok(path)
}

/// Atomically replaces a named private state file inside a verified `0700` directory
/// by creating an exclusive `0600` temp file and renaming it into place.
pub fn write_atomic_private_file(dir: &Path, target_name: &str, data: &[u8]) -> Result<PathBuf, String> {
    let tmp_path = write_private_file(dir, ".tmp", "part", data)?;
    let final_path = dir.join(target_name);
    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Security violation: refusing to overwrite symlink {:?}",
                final_path
            ));
        }
    }
    fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("Failed to atomically move {:?} to {:?}: {}", tmp_path, final_path, e)
    })?;
    Ok(final_path)
}

/// Safely terminates a previous `omarchy-pie` background share process recorded in `pid_file`.
/// Verifies `/proc/<pid>/comm` starts with `omarchy-pie` before sending SIGTERM,
/// preventing accidental signaling of an unrelated recycled PID.
pub fn stop_recorded_share_pid(dir: &Path) {
    let pid_file = dir.join("server.pid");
    let Ok(raw) = fs::read_to_string(&pid_file) else {
        return;
    };
    let pid_str = raw.trim();
    let Ok(pid) = pid_str.parse::<i32>() else {
        let _ = fs::remove_file(&pid_file);
        return;
    };
    if pid <= 1 || pid as u32 == std::process::id() {
        return;
    }

    let comm_path = format!("/proc/{}/comm", pid);
    if let Ok(comm) = fs::read_to_string(&comm_path) {
        if comm.trim().starts_with("omarchy-pie") {
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
    let _ = fs::remove_file(&pid_file);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_secure_runtime_dir_permissions() {
        let dir = get_secure_runtime_dir().expect("secure runtime dir creation should succeed");
        assert!(dir.exists());

        let meta = fs::symlink_metadata(&dir).expect("must get symlink metadata");
        assert!(!meta.file_type().is_symlink());
        assert!(meta.is_dir());

        let uid = unsafe { libc::getuid() };
        assert_eq!(meta.uid(), uid);

        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode & 0o077, 0);
    }

    #[test]
    fn test_private_file_creation_mode_0600() {
        let dir = get_secure_runtime_dir().expect("runtime dir");
        let path = write_private_file(&dir, "test_file", "tmp", b"secure payload")
            .expect("write private file");

        let meta = fs::symlink_metadata(&path).expect("metadata");
        assert!(!meta.file_type().is_symlink());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"secure payload");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn test_atomic_state_file_and_random_hex() {
        let dir = get_secure_runtime_dir().expect("runtime dir");
        let h1 = random_hex(8);
        let h2 = random_hex(8);
        assert_eq!(h1.len(), 16);
        assert_ne!(h1, h2);

        let path = write_atomic_private_file(&dir, "test_state.json", b"{\"ok\":true}")
            .expect("atomic write");
        let meta = fs::symlink_metadata(&path).expect("metadata");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"ok\":true}");
        let _ = fs::remove_file(path);
    }
}
