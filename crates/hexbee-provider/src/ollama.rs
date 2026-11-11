use serde::Deserialize;
use tracing::{debug, info, warn};

use hexbee_core::metrics;

use crate::traits::{BoxFuture, LlmClient, LlmError, LlmResult, LlmStatus};

#[derive(Debug, Clone)]
pub struct OllamaClient {
    base_url: String,
    model: String,
    http: reqwest::Client,
    /// Ollama-only: how long the model stays loaded after a request (`-1` = until unload).
    keep_alive: serde_json::Value,
    num_predict_json: u32,
    num_predict_text: u32,
}

impl OllamaClient {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            http: reqwest::Client::new(),
            keep_alive: keep_alive_from_env(),
            num_predict_json: 120,
            num_predict_text: 160,
        }
    }

    /// Override keep-alive (tests / callers). Accepts seconds (`3600`), `-1`, or duration strings (`30m`).
    pub fn with_keep_alive(mut self, keep_alive: serde_json::Value) -> Self {
        self.keep_alive = keep_alive;
        self
    }

    /// Override Ollama `num_predict` for JSON and plain completions.
    pub fn with_predict(mut self, json: u32, text: u32) -> Self {
        self.num_predict_json = json;
        self.num_predict_text = text;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Tiny JSON completion so Ollama loads the weights into memory.
    pub async fn warm(&self) -> LlmResult<String> {
        self.complete_json(
            "Return ONLY JSON with key line (string).",
            r#"Reply ready as {"line":"ready"}."#,
        )
        .await
    }

    /// Ask Ollama to unload this model (`keep_alive: 0`).
    pub async fn unload(&self) -> LlmResult<()> {
        let url = format!("{}/api/generate", self.base_url);
        let body = serde_json::json!({
            "model": self.model,
            "keep_alive": 0,
            "stream": false,
        });
        debug!(model = %self.model, "ollama unload");
        let resp = self
            .http
            .post(&url)
            .timeout(std::time::Duration::from_secs(10))
            .json(&body)
            .send()
            .await
            .map_err(|e| LlmError::Http(e.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Http(e.to_string()))?;
        if !status.is_success() {
            warn!(%status, body = %text, model = %self.model, "ollama unload non-success");
            return Err(LlmError::Http(format!("unload status {status}: {text}")));
        }
        info!(model = %self.model, "ollama unloaded");
        Ok(())
    }

    fn model_listed(configured: &str, names: &[String]) -> bool {
        let want = configured.trim().to_lowercase();
        if want.is_empty() {
            return false;
        }
        names.iter().any(|n| {
            let have = n.trim().to_lowercase();
            have == want
                || have.starts_with(&format!("{want}:"))
                || want.starts_with(&format!("{have}:"))
        })
    }
}

#[derive(Debug, Deserialize)]
struct ChatResponse {
    message: Option<ChatMessage>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    content: String,
}

#[derive(Debug, Deserialize)]
struct TagsResponse {
    models: Option<Vec<TagModel>>,
}

#[derive(Debug, Deserialize)]
struct TagModel {
    name: Option<String>,
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PsResponse {
    models: Option<Vec<TagModel>>,
}

impl LlmClient for OllamaClient {
    fn complete<'a>(&'a self, system: &'a str, user: &'a str) -> BoxFuture<'a, LlmResult<String>> {
        self.chat(system, user, false)
    }

    fn complete_json<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> BoxFuture<'a, LlmResult<String>> {
        self.chat(system, user, true)
    }

    fn dialog<'a>(&'a self) -> &'a dyn LlmClient {
        self
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    fn probe<'a>(&'a self) -> BoxFuture<'a, LlmStatus> {
        Box::pin(async move {
            let tags_url = format!("{}/api/tags", self.base_url);
            debug!(%tags_url, model = %self.model, "ollama probe");
            let resp = match self
                .http
                .get(&tags_url)
                .timeout(std::time::Duration::from_secs(2))
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    warn!(error = %e, "ollama probe unreachable");
                    return LlmStatus::Offline {
                        detail: format!("unreachable: {e}"),
                    };
                }
            };
            if !resp.status().is_success() {
                let status = resp.status();
                warn!(%status, "ollama probe non-success");
                return LlmStatus::Offline {
                    detail: format!("status {status}"),
                };
            }
            let text = match resp.text().await {
                Ok(t) => t,
                Err(e) => {
                    return LlmStatus::Offline {
                        detail: format!("body read failed: {e}"),
                    };
                }
            };
            let parsed: TagsResponse = match serde_json::from_str(&text) {
                Ok(p) => p,
                Err(e) => {
                    return LlmStatus::Offline {
                        detail: format!("tags parse failed: {e}"),
                    };
                }
            };
            let names: Vec<String> = parsed
                .models
                .unwrap_or_default()
                .into_iter()
                .filter_map(|m| m.name.or(m.model))
                .collect();
            if names.is_empty() {
                return LlmStatus::Offline {
                    detail: "no models pulled".into(),
                };
            }
            if !Self::model_listed(&self.model, &names) {
                warn!(model = %self.model, available = ?names, "configured model not listed");
                return LlmStatus::Offline {
                    detail: format!("model '{}' not found", self.model),
                };
            }
            let running = self.running_models().await;
            let running = pick_running(&self.model, &running);
            info!(
                model = %self.model,
                running = ?running,
                "ollama probe online"
            );
            LlmStatus::Online {
                model: self.model.clone(),
                running,
            }
        })
    }
}

fn pick_running(configured: &str, running: &[String]) -> Option<String> {
    if running.is_empty() {
        return None;
    }
    running
        .iter()
        .find(|n| OllamaClient::model_listed(configured, std::slice::from_ref(*n)))
        .cloned()
        .or_else(|| running.first().cloned())
}

/// `HEXBEE_OLLAMA_KEEP_ALIVE` — seconds (`3600`), `-1` (stay loaded), or duration (`30m`, `24h`).
/// Default `-1` so play pauses do not unload the model. Ollama-only; other providers ignore this.
fn keep_alive_from_env() -> serde_json::Value {
    parse_keep_alive(std::env::var("HEXBEE_OLLAMA_KEEP_ALIVE").ok().as_deref())
}

fn parse_keep_alive(raw: Option<&str>) -> serde_json::Value {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => serde_json::json!(-1),
        Some(t) => {
            if let Ok(n) = t.parse::<i64>() {
                serde_json::json!(n)
            } else {
                serde_json::json!(t)
            }
        }
    }
}

impl OllamaClient {
    /// Models currently loaded in memory (`GET /api/ps`). Empty if none or probe fails.
    async fn running_models(&self) -> Vec<String> {
        let url = format!("{}/api/ps", self.base_url);
        let resp = match self
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(2))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                debug!(error = %e, "ollama /api/ps unreachable");
                return Vec::new();
            }
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let text = match resp.text().await {
            Ok(t) => t,
            Err(_) => return Vec::new(),
        };
        let parsed: PsResponse = match serde_json::from_str(&text) {
            Ok(p) => p,
            Err(e) => {
                debug!(error = %e, "ollama /api/ps parse failed");
                return Vec::new();
            }
        };
        parsed
            .models
            .unwrap_or_default()
            .into_iter()
            .filter_map(|m| m.name.or(m.model))
            .collect()
    }

    fn chat<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
        json_format: bool,
    ) -> BoxFuture<'a, LlmResult<String>> {
        Box::pin(async move {
            metrics::inc_llm_call();
            let url = format!("{}/api/chat", self.base_url);
            debug!(
                model = %self.model,
                system_len = system.len(),
                user_len = user.len(),
                json_format,
                "ollama request"
            );
            let mut body = serde_json::json!({
                "model": self.model,
                "stream": false,
                "keep_alive": self.keep_alive.clone(),
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": user},
                ],
                "options": {
                    "num_predict": if json_format {
                        self.num_predict_json
                    } else {
                        self.num_predict_text
                    },
                    "temperature": 0.4,
                }
            });
            if json_format {
                body["format"] = serde_json::json!("json");
            }
            debug!(keep_alive = %self.keep_alive, "ollama keep_alive");
            let resp = match self.http.post(&url).json(&body).send().await {
                Ok(r) => r,
                Err(e) => {
                    metrics::inc_llm_error();
                    warn!(error = %e, "ollama http send failed");
                    return Err(LlmError::Http(e.to_string()));
                }
            };
            let status = resp.status();
            let text = match resp.text().await {
                Ok(t) => t,
                Err(e) => {
                    metrics::inc_llm_error();
                    warn!(error = %e, "ollama body read failed");
                    return Err(LlmError::Http(e.to_string()));
                }
            };
            if !status.is_success() {
                metrics::inc_llm_error();
                warn!(%status, body = %text, "ollama non-success status");
                return Err(LlmError::Http(format!("status {status}: {text}")));
            }
            let parsed: ChatResponse = match serde_json::from_str(&text) {
                Ok(p) => p,
                Err(e) => {
                    metrics::inc_llm_error();
                    warn!(error = %e, body = %text, "ollama parse failed");
                    return Err(LlmError::Response(format!("{e}; body={text}")));
                }
            };
            if let Some(err) = parsed.error {
                metrics::inc_llm_error();
                warn!(%err, "ollama API error field");
                return Err(LlmError::Response(err));
            }
            match parsed.message.map(|m| m.content) {
                Some(content) => {
                    metrics::inc_llm_success();
                    info!(chars = content.len(), json_format, "ollama success");
                    Ok(content)
                }
                None => {
                    metrics::inc_llm_error();
                    warn!("ollama missing message");
                    Err(LlmError::Response("missing message".into()))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_listed_matches_tag_variants() {
        let names = vec!["qwen2.5:0.5b".into(), "llama3:latest".into()];
        assert!(OllamaClient::model_listed("qwen2.5:0.5b", &names));
        assert!(OllamaClient::model_listed("qwen2.5", &names));
        assert!(!OllamaClient::model_listed("mistral", &names));
    }

    #[test]
    fn pick_running_prefers_configured() {
        let running = vec!["llama3:latest".into(), "qwen2.5:0.5b".into()];
        assert_eq!(
            pick_running("qwen2.5:0.5b", &running).as_deref(),
            Some("qwen2.5:0.5b")
        );
        assert_eq!(
            pick_running("mistral", &running).as_deref(),
            Some("llama3:latest")
        );
        assert_eq!(pick_running("qwen2.5:0.5b", &[]), None);
    }

    #[test]
    fn keep_alive_default_is_indefinite() {
        assert_eq!(parse_keep_alive(None), serde_json::json!(-1));
        assert_eq!(parse_keep_alive(Some("")), serde_json::json!(-1));
        let client = OllamaClient::new("http://127.0.0.1:11434", "qwen2.5:0.5b")
            .with_keep_alive(serde_json::json!(-1));
        assert_eq!(client.keep_alive, serde_json::json!(-1));
    }

    #[test]
    fn keep_alive_parses_duration_and_seconds() {
        assert_eq!(parse_keep_alive(Some("30m")), serde_json::json!("30m"));
        assert_eq!(parse_keep_alive(Some("3600")), serde_json::json!(3600));
        assert_eq!(parse_keep_alive(Some("-1")), serde_json::json!(-1));
    }
}
