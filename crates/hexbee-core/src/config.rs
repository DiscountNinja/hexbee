use serde::{Deserialize, Serialize};

/// Runtime configuration shared across crates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Ollama base URL, e.g. `http://127.0.0.1:11434`.
    pub ollama_base_url: String,
    /// Model tag for small JSON calls, and the fallback when the dialog tag is missing.
    pub ollama_model: String,
    /// Model tag for narration, speech, and path classification (Purpose, SceneBind).
    pub ollama_dialog_model: String,
    /// Optional RNG seed for deterministic play / tests.
    pub rng_seed: Option<u64>,
    /// Log file path (informational; init uses env / default).
    pub log_file: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ollama_base_url: "http://127.0.0.1:11434".to_string(),
            ollama_model: std::env::var("HEXBEE_MODEL")
                .unwrap_or_else(|_| "qwen3.5:0.8b".to_string()),
            ollama_dialog_model: std::env::var("HEXBEE_DIALOG_MODEL")
                .unwrap_or_else(|_| "phi4-mini".to_string()),
            rng_seed: std::env::var("HEXBEE_SEED")
                .ok()
                .and_then(|s| s.parse().ok()),
            log_file: std::env::var("HEXBEE_LOG_FILE")
                .unwrap_or_else(|_| "logs/hexbee.log".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_model_default_is_phi4_mini() {
        // Only assert hardcoded fallbacks when env is unset for these keys.
        if std::env::var_os("HEXBEE_MODEL").is_some()
            || std::env::var_os("HEXBEE_DIALOG_MODEL").is_some()
        {
            return;
        }
        let cfg = Config::default();
        assert_eq!(cfg.ollama_dialog_model, "phi4-mini");
        assert_eq!(cfg.ollama_model, "qwen3.5:0.8b");
    }
}
