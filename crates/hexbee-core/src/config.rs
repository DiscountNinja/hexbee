use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Runtime configuration shared across crates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Ollama base URL, e.g. `http://127.0.0.1:11434`.
    pub ollama_base_url: String,
    /// Model tag for classify / JSON calls, and the fallback when the dialog tag is missing.
    pub ollama_model: String,
    /// Model tag for narration, speech, Purpose, and SceneBind.
    pub ollama_dialog_model: String,
    /// Optional RNG seed for deterministic play / tests.
    pub rng_seed: Option<u64>,
    /// Log file path (informational; init uses env / default).
    pub log_file: String,
}

/// Partial user prefs from `~/.config/hexbee/config.toml` (no secrets).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserConfigFile {
    #[serde(default)]
    pub ollama_base_url: Option<String>,
    #[serde(default)]
    pub ollama_model: Option<String>,
    #[serde(default)]
    pub ollama_dialog_model: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self::load()
    }
}

impl Config {
    /// Built-in tags when no user file or env is set.
    pub fn builtin() -> Self {
        Self {
            ollama_base_url: "http://127.0.0.1:11434".to_string(),
            ollama_model: "phi4-mini".to_string(),
            ollama_dialog_model: "qwen3.5:2b".to_string(),
            rng_seed: None,
            log_file: "logs/hexbee.log".to_string(),
        }
    }

    /// Defaults → user config.toml → `HEXBEE_*` env (env wins).
    pub fn load() -> Self {
        let mut cfg = Self::builtin();
        cfg.merge_user_file(&load_user_config_file(&resolve_config_path()));
        cfg.apply_env();
        cfg
    }

    /// Merge non-empty fields from a user prefs file.
    pub fn merge_user_file(&mut self, file: &UserConfigFile) {
        if let Some(url) = file.ollama_base_url.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty())
        {
            self.ollama_base_url = url.to_string();
        }
        if let Some(m) = file.ollama_model.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            self.ollama_model = m.to_string();
        }
        if let Some(m) = file
            .ollama_dialog_model
            .as_ref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            self.ollama_dialog_model = m.to_string();
        }
    }

    /// Apply process env overrides (one-shot).
    pub fn apply_env(&mut self) {
        if let Ok(url) = std::env::var("HEXBEE_OLLAMA_URL") {
            let url = url.trim();
            if !url.is_empty() {
                self.ollama_base_url = url.to_string();
            }
        }
        if let Ok(m) = std::env::var("HEXBEE_MODEL") {
            let m = m.trim();
            if !m.is_empty() {
                self.ollama_model = m.to_string();
            }
        }
        if let Ok(m) = std::env::var("HEXBEE_DIALOG_MODEL") {
            let m = m.trim();
            if !m.is_empty() {
                self.ollama_dialog_model = m.to_string();
            }
        }
        if let Ok(s) = std::env::var("HEXBEE_SEED") {
            self.rng_seed = s.parse().ok();
        }
        if let Ok(path) = std::env::var("HEXBEE_LOG_FILE") {
            let path = path.trim();
            if !path.is_empty() {
                self.log_file = path.to_string();
            }
        }
    }

    /// Snapshot model fields for writing user prefs (preserves other keys if we only set models).
    pub fn to_user_file(&self) -> UserConfigFile {
        UserConfigFile {
            ollama_base_url: Some(self.ollama_base_url.clone()),
            ollama_model: Some(self.ollama_model.clone()),
            ollama_dialog_model: Some(self.ollama_dialog_model.clone()),
        }
    }

    /// Persist model/provider prefs to the user config path.
    pub fn save_user_prefs(&self) -> Result<(), String> {
        save_user_config_file(&resolve_config_path(), &self.to_user_file())
    }
}

/// Default `~/.config/hexbee/config.toml` (or `$XDG_CONFIG_HOME/hexbee/config.toml`).
pub fn default_config_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("hexbee").join("config.toml");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("hexbee")
            .join("config.toml");
    }
    PathBuf::from("config.toml")
}

/// `HEXBEE_CONFIG` override, else default path.
pub fn resolve_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("HEXBEE_CONFIG") {
        return PathBuf::from(p);
    }
    default_config_path()
}

fn load_user_config_file(path: &Path) -> UserConfigFile {
    if !path.exists() {
        return UserConfigFile::default();
    }
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).unwrap_or_default(),
        Err(_) => UserConfigFile::default(),
    }
}

fn save_user_config_file(path: &Path, file: &UserConfigFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let text = toml::to_string_pretty(file).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Load user prefs from an explicit path (tests).
pub fn load_user_config_at(path: &Path) -> UserConfigFile {
    load_user_config_file(path)
}

/// Save user prefs to an explicit path (tests).
pub fn save_user_config_at(path: &Path, file: &UserConfigFile) -> Result<(), String> {
    save_user_config_file(path, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_defaults_are_phi4_classify_and_qwen_dialog() {
        let cfg = Config::builtin();
        assert_eq!(cfg.ollama_model, "phi4-mini");
        assert_eq!(cfg.ollama_dialog_model, "qwen3.5:2b");
    }

    #[test]
    fn merge_user_file_overrides_models() {
        let mut cfg = Config::builtin();
        cfg.merge_user_file(&UserConfigFile {
            ollama_base_url: None,
            ollama_model: Some("tiny".into()),
            ollama_dialog_model: Some("big".into()),
        });
        assert_eq!(cfg.ollama_model, "tiny");
        assert_eq!(cfg.ollama_dialog_model, "big");
        assert_eq!(cfg.ollama_base_url, "http://127.0.0.1:11434");
    }

    #[test]
    fn user_config_round_trip_temp_file() {
        let dir = std::env::temp_dir().join(format!(
            "hexbee-config-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let file = UserConfigFile {
            ollama_base_url: Some("http://127.0.0.1:11434".into()),
            ollama_model: Some("phi4-mini".into()),
            ollama_dialog_model: Some("qwen3.5:2b".into()),
        };
        save_user_config_at(&path, &file).unwrap();
        let loaded = load_user_config_at(&path);
        assert_eq!(loaded.ollama_model.as_deref(), Some("phi4-mini"));
        assert_eq!(loaded.ollama_dialog_model.as_deref(), Some("qwen3.5:2b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
