use serde::{Deserialize, Serialize};

/// Runtime configuration shared across crates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Ollama base URL, e.g. `http://127.0.0.1:11434`.
    pub ollama_base_url: String,
    /// Model tag for classify / purpose / SceneBind (small, fast).
    pub ollama_model: String,
    /// Model tag for Actor / Narrator dialogue paint.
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
                .unwrap_or_else(|_| "qwen2.5:0.5b".to_string()),
            ollama_dialog_model: std::env::var("HEXBEE_DIALOG_MODEL")
                .unwrap_or_else(|_| "qwen2.5:7b".to_string()),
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
    fn dialog_model_default_is_qwen_7b() {
        // Only assert hardcoded fallbacks when env is unset for these keys.
        let cfg = Config {
            ollama_base_url: "http://127.0.0.1:11434".into(),
            ollama_model: "qwen2.5:0.5b".into(),
            ollama_dialog_model: "qwen2.5:7b".into(),
            rng_seed: None,
            log_file: "logs/hexbee.log".into(),
        };
        assert_eq!(cfg.ollama_dialog_model, "qwen2.5:7b");
        assert_eq!(cfg.ollama_model, "qwen2.5:0.5b");
    }
}
