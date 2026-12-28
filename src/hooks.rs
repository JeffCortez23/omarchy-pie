use std::env;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{symlink, DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing to traverse symlink {:?}", path));
        }
        if !meta.is_dir() {
            return Err(format!("{:?} exists and is not a directory", path));
        }
        let _ = fs::set_permissions(path, Permissions::from_mode(0o700));
        return Ok(());
    }
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    builder.recursive(true);
    builder
        .create(path)
        .map_err(|e| format!("Failed to create directory {:?}: {}", path, e))?;
    let _ = fs::set_permissions(path, Permissions::from_mode(0o700));
    Ok(())
}

fn write_trusted_file(path: &Path, mode: u32, content: &[u8]) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(path);
        }
    }
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .map_err(|e| format!("Failed to write {:?}: {}", path, e))?;
    f.write_all(content)
        .map_err(|e| format!("Failed to write content to {:?}: {}", path, e))?;
    let _ = fs::set_permissions(path, Permissions::from_mode(mode));
    Ok(())
}

/// Installs:
/// 1. `~/.local/bin/omarchy-pie` symlink pointing to `<plugin_dir>/bin/omarchy-pie`
/// 2. Native Folio plugin in `~/.local/share/folio/plugins/omarchy-pie/`
///    (strictly owner-owned, non-group/world-writable per Folio's plugin trust check)
pub fn install_hooks(plugin_dir: Option<&Path>) -> Result<(), String> {
    let home = env::var("HOME").map_err(|_| "HOME environment variable not set".to_string())?;
    let home_path = PathBuf::from(&home);

    // 1. Symlink ~/.local/bin/omarchy-pie if plugin_dir has bin/omarchy-pie
    let local_bin_dir = home_path.join(".local/bin");
    fs::create_dir_all(&local_bin_dir).map_err(|e| e.to_string())?;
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
        .unwrap_or_else(|| home_path.join(".local/share"));

    let folio_plugins_root = data_home.join("folio/plugins");
    let folio_plugin_dir = folio_plugins_root.join("omarchy-pie");
    let folio_i18n_dir = folio_plugin_dir.join("i18n");

    // Folio requires the plugin folder and its manifest to be owner-owned and not group/other writable.
    ensure_private_dir(&folio_plugin_dir)?;
    ensure_private_dir(&folio_i18n_dir)?;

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

    let en_json = r#"{
  "Omarchy Pie…": "Omarchy Pie…"
}
"#;
    let es_json = r#"{
  "Omarchy Pie…": "Omarchy Pie…"
}
"#;

    write_trusted_file(
        &folio_plugin_dir.join("manifest.json"),
        0o600,
        folio_manifest.as_bytes(),
    )?;
    write_trusted_file(&folio_i18n_dir.join("en.json"), 0o600, en_json.as_bytes())?;
    write_trusted_file(&folio_i18n_dir.join("es.json"), 0o600, es_json.as_bytes())?;
    write_trusted_file(
        &folio_i18n_dir.join("es-MX.json"),
        0o600,
        es_json.as_bytes(),
    )?;

    Ok(())
}
