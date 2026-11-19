//! Scan a directory for adventure packs (`hex.toml` id + name).

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::campaign::{Result, StoreError};
use crate::config::HexConfig;

/// One pack found under an adventures directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdventureRef {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Workspace or pack root (folder that contains `hex.toml` or `canon/`).
    pub path: PathBuf,
}

#[derive(Debug, Deserialize)]
struct HexHead {
    id: String,
    name: String,
    #[serde(default = "default_version")]
    version: String,
}

fn default_version() -> String {
    "0.0.0".into()
}

/// Resolve `hex.toml` for a candidate adventure folder.
pub fn hex_toml_path(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("hex.toml");
    if direct.is_file() {
        return Some(direct);
    }
    let nested = dir.join("canon").join("hex.toml");
    if nested.is_file() {
        return Some(nested);
    }
    None
}

fn read_hex_head(path: &Path) -> Result<HexHead> {
    let raw = fs::read_to_string(path)?;
    toml::from_str(&raw).map_err(StoreError::Toml)
}

/// List playable adventure packs under `dir`.
///
/// Skips directories whose names start with `_` (templates such as `_blank`).
/// Missing or unreadable `dir` yields an empty list (not an error).
pub fn discover_adventures(dir: impl AsRef<Path>) -> Vec<AdventureRef> {
    let dir = dir.as_ref();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('_') {
            continue;
        }
        let Some(toml_path) = hex_toml_path(&path) else {
            continue;
        };
        let Ok(head) = read_hex_head(&toml_path) else {
            continue;
        };
        if head.id.trim().is_empty() {
            continue;
        }
        out.push(AdventureRef {
            id: head.id,
            name: head.name,
            version: head.version,
            path,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Default scan root: `./adventures` next to the process cwd.
pub fn default_adventures_dir() -> PathBuf {
    PathBuf::from("adventures")
}

/// Load optional pack prose (`intro.md` / `outro.md`). Missing → empty.
pub fn load_pack_prose(pack_root: &Path, file: &str) -> String {
    let path = pack_root.join(file);
    fs::read_to_string(path).unwrap_or_default()
}

/// Validate that a path’s hex.toml parses as [`HexConfig`] (full grants).
pub fn load_hex_config(pack_or_workspace: &Path) -> Result<HexConfig> {
    let toml_path = hex_toml_path(pack_or_workspace).ok_or_else(|| {
        StoreError::Missing(format!(
            "hex.toml under {}",
            pack_or_workspace.display()
        ))
    })?;
    let raw = fs::read_to_string(toml_path)?;
    Ok(toml::from_str(&raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discover_skips_underscore_and_finds_pack() {
        let root = std::env::temp_dir().join(format!("hexbee-adv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("_blank")).unwrap();
        fs::write(
            root.join("_blank").join("hex.toml"),
            r#"id = "blank"
name = "Blank"
version = "0.1.0"
"#,
        )
        .unwrap();
        let play = root.join("moon_run");
        fs::create_dir_all(&play).unwrap();
        fs::write(
            play.join("hex.toml"),
            r#"id = "moon_run"
name = "Moon Run"
version = "0.2.0"
"#,
        )
        .unwrap();
        let found = discover_adventures(&root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "moon_run");
        assert_eq!(found[0].name, "Moon Run");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discover_nested_canon_hex() {
        let root = std::env::temp_dir().join(format!("hexbee-adv-canon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let ws = root.join("tavernish");
        fs::create_dir_all(ws.join("canon")).unwrap();
        fs::write(
            ws.join("canon").join("hex.toml"),
            r#"id = "tavernish"
name = "Tavernish"
version = "1.0.0"
"#,
        )
        .unwrap();
        let found = discover_adventures(&root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "tavernish");
        let _ = fs::remove_dir_all(&root);
    }
}
