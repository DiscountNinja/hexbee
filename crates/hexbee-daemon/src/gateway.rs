//! LLM gateway (control plane): model selection, context, budgets, provider routing,
//! request lifecycle. Distinct from the inference worker that only executes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{DaemonError, DaemonResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedInference {
    pub model: String,
    pub system: Option<String>,
    pub prompt: String,
    pub num_predict: u32,
    pub think: bool,
    pub provider: ProviderRoute,
    pub job_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderRoute {
    LocalOllama { base_url: String },
    RemoteOpenAi { base_url: String },
}

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub default_model: String,
    pub ollama_base_url: String,
    pub default_num_predict: u32,
    pub think: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            default_model: "qwen3.5:4b".into(),
            ollama_base_url: "http://127.0.0.1:11434".into(),
            default_num_predict: 512,
            think: false,
        }
    }
}

pub struct LlmGateway {
    config: GatewayConfig,
}

impl LlmGateway {
    pub fn new(config: GatewayConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &GatewayConfig {
        &self.config
    }

    /// Prepare an inference request from a job payload. Does not run the model.
    pub fn prepare(&self, job_id: &str, payload: &Value) -> DaemonResult<PreparedInference> {
        let prompt = payload
            .get("prompt")
            .and_then(|v| v.as_str())
            .ok_or_else(|| DaemonError::Invalid("llm job missing prompt".into()))?
            .to_string();
        let system = payload
            .get("system")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let model = payload
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or(&self.config.default_model)
            .to_string();
        let num_predict = payload
            .get("num_predict")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32)
            .unwrap_or(self.config.default_num_predict);
        let think = payload
            .get("think")
            .and_then(|v| v.as_bool())
            .unwrap_or(self.config.think);
        let provider = match payload.get("provider").and_then(|v| v.as_str()) {
            Some("remote_openai") => {
                let base = payload
                    .get("base_url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("https://api.openai.com/v1");
                ProviderRoute::RemoteOpenAi {
                    base_url: base.into(),
                }
            }
            _ => ProviderRoute::LocalOllama {
                base_url: self.config.ollama_base_url.clone(),
            },
        };

        Ok(PreparedInference {
            model,
            system,
            prompt,
            num_predict,
            think,
            provider,
            job_id: job_id.to_string(),
        })
    }
}
