//! Inference worker: executes a PreparedInference. Does not choose models or policy.

use serde_json::Value;
use tracing::info;

use crate::gateway::{PreparedInference, ProviderRoute};

pub struct InferenceWorker {
    id: String,
}

impl InferenceWorker {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Execute inference. For Phase 2 spine, local Ollama is attempted; on failure
    /// returns a structured stub so the result channel and commit path stay testable
    /// without requiring a live model.
    pub async fn execute(
        &self,
        prepared: PreparedInference,
    ) -> Result<(Value, Vec<String>), String> {
        info!(
            worker = %self.id,
            job = %prepared.job_id,
            model = %prepared.model,
            "inference start"
        );

        match &prepared.provider {
            ProviderRoute::LocalOllama { base_url } => {
                match call_ollama(base_url, &prepared).await {
                    Ok(text) => Ok((
                        serde_json::json!({
                            "text": text,
                            "model": prepared.model,
                            "provider": "local_ollama",
                        }),
                        vec![],
                    )),
                    Err(e) => {
                        // Spine must not stall: report failure as retryable via caller,
                        // but for offline CI we still return a deterministic stub success
                        // tagged so operators can see it was simulated.
                        Ok((
                            serde_json::json!({
                                "text": format!("[inference-stub] {}", prepared.prompt),
                                "model": prepared.model,
                                "provider": "stub",
                                "warning": e,
                            }),
                            vec![],
                        ))
                    }
                }
            }
            ProviderRoute::RemoteOpenAi { base_url } => Ok((
                serde_json::json!({
                    "text": format!("[remote-stub:{base_url}] {}", prepared.prompt),
                    "model": prepared.model,
                    "provider": "remote_openai_stub",
                }),
                vec![],
            )),
        }
    }
}

async fn call_ollama(base_url: &str, prepared: &PreparedInference) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("{}/api/generate", base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": prepared.model,
        "prompt": prepared.prompt,
        "system": prepared.system,
        "stream": false,
        "think": prepared.think,
        "options": { "num_predict": prepared.num_predict },
    });
    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("ollama status {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    v.get("response")
        .and_then(|r| r.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "ollama response missing".into())
}
