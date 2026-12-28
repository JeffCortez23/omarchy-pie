use crate::secure_tmp;
use std::env;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};

/// Verifies or creates a single directory component safely without traversing symlinks,
/// enforcing ownership by `expected_uid` and mode `0700`.
fn ensure_owned_dir_step(path: &Path, expected_uid: u32, tighten_0700: bool) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Security violation: {:?} is a symlink", path));
        }
        if !meta.is_dir() {
            return Err(format!("Security violation: {:?} is not a directory", path));
        }
        if meta.uid() != expected_uid {
            return Err(format!(
                "Security violation: {:?} owned by UID {} (expected {})",
                path,
                meta.uid(),
                expected_uid
            ));
        }
        if tighten_0700 {
            secure_tmp::ensure_secure_dir(path, expected_uid)?;
        }
        return Ok(());
    }

    secure_tmp::ensure_secure_dir(path, expected_uid)
}

/// Installs:
/// 1. `~/.local/bin/omarchy-pie` symlink pointing to `<plugin_dir>/bin/omarchy-pie`
/// 2. Native Folio plugin in `~/.local/share/folio/plugins/omarchy-pie/`
///    (strictly owner-owned, non-group/world-writable per Folio's plugin trust check)
pub fn install_hooks(plugin_dir: Option<&Path>) -> Result<(), String> {
    let home = env::var("HOME").map_err(|_| "HOME environment variable not set".to_string())?;
    let home_path = PathBuf::from(&home);
    let uid = unsafe { libc::getuid() };

    // 1. Symlink ~/.local/bin/omarchy-pie if plugin_dir has bin/omarchy-pie
    let local_dir = home_path.join(".local");
    ensure_owned_dir_step(&local_dir, uid, false)?;
    let local_bin_dir = local_dir.join("bin");
    ensure_owned_dir_step(&local_bin_dir, uid, false)?;
    let bin_link = local_bin_dir.join("omarchy-pie");

    if let Some(dir) = plugin_dir {
        let candidate = dir.join("bin/omarchy-pie");
        if candidate.is_file() {
            if let Ok(canon_cand) = fs::canonicalize(&candidate) {
                let needs_link = fs::canonicalize(&bin_link)
                    .map(|existing| existing != canon_cand)
                    .unwrap_or(true);
                if needs_link {
                    let _ = fs::remove_file(&bin_link);
                    let _ = symlink(&canon_cand, &bin_link);
                }
            }
        }
    }

    // 2. Native Folio plugin (~/.local/share/folio/plugins/omarchy-pie/)
    let data_home = env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| local_dir.join("share"));

    ensure_owned_dir_step(&data_home, uid, false)?;
    let folio_root = data_home.join("folio");
    ensure_owned_dir_step(&folio_root, uid, false)?;
    let folio_plugins_root = folio_root.join("plugins");
    ensure_owned_dir_step(&folio_plugins_root, uid, true)?;
    let folio_plugin_dir = folio_plugins_root.join("omarchy-pie");
    ensure_owned_dir_step(&folio_plugin_dir, uid, true)?;
    let folio_i18n_dir = folio_plugin_dir.join("i18n");
    ensure_owned_dir_step(&folio_i18n_dir, uid, true)?;

    let folio_manifest = r#"{
  "folio": 1,
  "requires": ["omarchy-pie"],
  "actions": [
    {
      "id": "open-pie",
      "label": "Omarchy Pie…",
      "command": ["omarchy-pie", "summon"],
      "detach": true
    }
  ]
}
"#;

    let en_json = "{\n  \"Omarchy Pie…\": \"Omarchy Pie…\"\n}\n";
    let es_json = "{\n  \"Omarchy Pie…\": \"Omarchy Pie…\"\n}\n";

    secure_tmp::write_atomic_private_file(
        &folio_plugin_dir,
        "manifest.json",
        folio_manifest.as_bytes(),
    )?;
    secure_tmp::write_atomic_private_file(&folio_i18n_dir, "en.json", en_json.as_bytes())?;
    secure_tmp::write_atomic_private_file(&folio_i18n_dir, "es.json", es_json.as_bytes())?;
    secure_tmp::write_atomic_private_file(&folio_i18n_dir, "es-MX.json", es_json.as_bytes())?;

    Ok(())
}
