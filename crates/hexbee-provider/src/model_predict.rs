//! Local per-model `num_predict` budgets (`~/.config/hexbee/model_predict.toml`).
//!
//! Role defaults live in code; this file only stores values discovered by
//! inflate-on-empty or `benchmark`. Not campaign soft-save.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use hexbee_core::resolve_config_path;

/// Which DualOllama peer the budget applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PredictRole {
    Json,
    Dialog,
}

impl PredictRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Dialog => "dialog",
        }
    }
}

/// Global ceiling for adaptive predict (not per-model magic).
pub const PREDICT_CAP: u32 = 4096;

/// At most this many doubles during a single play completion.
pub const PLAY_INFLATE_DOUBLES: u32 = 2;

/// Classify / Fast JSON starting budget.
pub const JSON_NUM_PREDICT: u32 = 120;

/// Dialog / Narrator starting budget (role default, not per-model).
pub const DIALOG_NUM_PREDICT_DEFAULT: u32 = 768;

/// Default path beside user prefs: `…/hexbee/model_predict.toml`.
pub fn default_model_predict_path() -> PathBuf {
    resolve_config_path()
        .parent()
        .map(|p| p.join("model_predict.toml"))
        .unwrap_or_else(|| PathBuf::from("model_predict.toml"))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelPredictFile {
    #[serde(default)]
    pub json: BTreeMap<String, PredictEntry>,
    #[serde(default)]
    pub dialog: BTreeMap<String, PredictEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PredictEntry {
    pub predict: u32,
}

impl ModelPredictFile {
    pub fn get(&self, role: PredictRole, model: &str) -> Option<u32> {
        let map = match role {
            PredictRole::Json => &self.json,
            PredictRole::Dialog => &self.dialog,
        };
        map.get(model.trim()).map(|e| e.predict)
    }

    pub fn set(&mut self, role: PredictRole, model: &str, predict: u32) {
        let model = model.trim().to_string();
        if model.is_empty() {
            return;
        }
        let map = match role {
            PredictRole::Json => &mut self.json,
            PredictRole::Dialog => &mut self.dialog,
        };
        map.insert(model, PredictEntry { predict });
    }
}

pub fn load_model_predict(path: &Path) -> ModelPredictFile {
    if !path.exists() {
        return ModelPredictFile::default();
    }
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).unwrap_or_default(),
        Err(_) => ModelPredictFile::default(),
    }
}

pub fn load_model_predict_default() -> ModelPredictFile {
    load_model_predict(&default_model_predict_path())
}

/// Atomic write (temp + rename) so mid-turn saves cannot corrupt the file.
pub fn save_model_predict(path: &Path, file: &ModelPredictFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let text = toml::to_string_pretty(file).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, &text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

pub fn save_model_predict_default(file: &ModelPredictFile) -> Result<(), String> {
    save_model_predict(&default_model_predict_path(), file)
}

/// Persist one role/tag budget (read-modify-write).
pub fn persist_predict(role: PredictRole, model: &str, predict: u32) -> Result<(), String> {
    let mut file = load_model_predict_default();
    file.set(role, model, predict);
    save_model_predict_default(&file)
}

/// Lookup stored budget, else `None` (caller applies role default).
pub fn stored_predict(role: PredictRole, model: &str) -> Option<u32> {
    load_model_predict_default().get(role, model)
}

/// Next budget after an empty reply.
pub fn next_predict(current: u32) -> u32 {
    current.saturating_mul(2).min(PREDICT_CAP).max(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_dialog_budget() {
        let dir = std::env::temp_dir().join(format!(
            "hexbee-predict-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("model_predict.toml");
        let mut file = ModelPredictFile::default();
        file.set(PredictRole::Dialog, "qwen3.5:4b", 1536);
        save_model_predict(&path, &file).unwrap();
        let loaded = load_model_predict(&path);
        assert_eq!(loaded.get(PredictRole::Dialog, "qwen3.5:4b"), Some(1536));
        assert_eq!(loaded.get(PredictRole::Json, "qwen3.5:4b"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_predict_doubles_and_caps() {
        assert_eq!(next_predict(768), 1536);
        assert_eq!(next_predict(2048), 4096);
        assert_eq!(next_predict(4096), 4096);
    }
}
