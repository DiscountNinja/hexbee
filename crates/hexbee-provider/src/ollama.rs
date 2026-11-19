use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use serde::Deserialize;
use tracing::{debug, info, warn};

use hexbee_core::metrics;

use crate::model_predict::{
    next_predict, persist_predict, PredictRole, PLAY_INFLATE_DOUBLES, PREDICT_CAP,
};
use crate::traits::{BoxFuture, LlmClient, LlmError, LlmResult, LlmStatus};

#[derive(Debug, Clone)]
pub struct OllamaClient {
    base_url: String,
    model: String,
    http: reqwest::Client,
    /// Ollama-only: how long the model stays loaded after a request (`-1` = until unload).
    keep_alive: serde_json::Value,
    num_predict_json: Arc<AtomicU32>,
    num_predict_text: Arc<AtomicU32>,
    /// Which store key to update when play-time inflate succeeds.
    predict_role: PredictRole,
    /// When false, empty replies are returned as-is with no bump/retry (bench settle / tests).
    inflate_on_empty: Arc<AtomicBool>,
}

impl OllamaClient {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            http: reqwest::Client::new(),
            keep_alive: keep_alive_from_env(),
            num_predict_json: Arc::new(AtomicU32::new(120)),
            num_predict_text: Arc::new(AtomicU32::new(160)),
            predict_role: PredictRole::Json,
            inflate_on_empty: Arc::new(AtomicBool::new(true)),
        }
    }

    /// Override keep-alive (tests / callers). Accepts seconds (`3600`), `-1`, or duration strings (`30m`).
    pub fn with_keep_alive(mut self, keep_alive: serde_json::Value) -> Self {
        self.keep_alive = keep_alive;
        self
    }

    /// Override Ollama `num_predict` for JSON and plain completions.
    pub fn with_predict(self, json: u32, text: u32) -> Self {
        self.num_predict_json.store(json, Ordering::Relaxed);
        self.num_predict_text.store(text, Ordering::Relaxed);
        self
    }

    /// Tag this peer for local predict persistence (json vs dialog).
    pub fn with_predict_role(mut self, role: PredictRole) -> Self {
        self.predict_role = role;
        self
    }

    pub fn with_inflate(self, enabled: bool) -> Self {
        self.inflate_on_empty.store(enabled, Ordering::Relaxed);
        self
    }

    pub fn set_inflate_on_empty(&self, enabled: bool) {
        self.inflate_on_empty.store(enabled, Ordering::Relaxed);
    }

    pub fn inflate_on_empty(&self) -> bool {
        self.inflate_on_empty.load(Ordering::Relaxed)
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn num_predict_json(&self) -> u32 {
        self.num_predict_json.load(Ordering::Relaxed)
    }

    pub fn num_predict_text(&self) -> u32 {
        self.num_predict_text.load(Ordering::Relaxed)
    }

    pub fn predict_role(&self) -> PredictRole {
        self.predict_role
    }

    /// Set both JSON and text predict budgets (bench settle / store overlay).
    pub fn set_predict(&self, n: u32) {
        let n = n.min(PREDICT_CAP).max(1);
        self.num_predict_json.store(n, Ordering::Relaxed);
        self.num_predict_text.store(n, Ordering::Relaxed);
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
        self.chat_with_inflate(system, user, false)
    }

    fn complete_json<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> BoxFuture<'a, LlmResult<String>> {
        self.chat_with_inflate(system, user, true)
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

/// Whether to request model thinking (`HEXBEE_OLLAMA_THINK=1`). Default: off.
fn think_enabled() -> bool {
    match std::env::var("HEXBEE_OLLAMA_THINK") {
        Ok(v) => {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
        }
        Err(_) => false,
    }
}

fn chat_request_body(
    model: &str,
    keep_alive: &serde_json::Value,
    system: &str,
    user: &str,
    predict: u32,
    json_format: bool,
    think: bool,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "stream": false,
        "think": think,
        "keep_alive": keep_alive,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "options": {
            "num_predict": predict,
            "temperature": 0.4,
        }
    });
    if json_format {
        body["format"] = serde_json::json!("json");
    }
    body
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

    /// Play path: on empty content, double predict up to [`PLAY_INFLATE_DOUBLES`] times.
    fn chat_with_inflate<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
        json_format: bool,
    ) -> BoxFuture<'a, LlmResult<String>> {
        Box::pin(async move {
            let mut doubles = 0u32;
            let mut bumped = false;
            loop {
                let content = self.chat_once(system, user, json_format).await?;
                if !content.trim().is_empty() || !self.inflate_on_empty() {
                    if bumped && !content.trim().is_empty() {
                        let n = if json_format {
                            self.num_predict_json()
                        } else {
                            self.num_predict_text()
                        };
                        if let Err(e) = persist_predict(self.predict_role, &self.model, n) {
                            warn!(error = %e, "persist predict failed");
                        } else {
                            info!(
                                model = %self.model,
                                role = self.predict_role.as_str(),
                                predict = n,
                                "predict inflated and saved"
                            );
                        }
                    }
                    return Ok(content);
                }
                if doubles >= PLAY_INFLATE_DOUBLES {
                    warn!(
                        model = %self.model,
                        predict = self.num_predict_json(),
                        "predict inflate exhausted"
                    );
                    return Ok(content);
                }
                let cur = if json_format {
                    self.num_predict_json()
                } else {
                    self.num_predict_text()
                };
                let nxt = next_predict(cur);
                if nxt <= cur {
                    warn!(
                        model = %self.model,
                        predict = cur,
                        "predict inflate exhausted"
                    );
                    return Ok(content);
                }
                warn!(
                    model = %self.model,
                    from = cur,
                    to = nxt,
                    "empty ollama content; inflating num_predict"
                );
                self.num_predict_json.store(nxt, Ordering::Relaxed);
                self.num_predict_text.store(nxt, Ordering::Relaxed);
                bumped = true;
                doubles += 1;
            }
        })
    }

    fn chat_once<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
        json_format: bool,
    ) -> BoxFuture<'a, LlmResult<String>> {
        Box::pin(async move {
            metrics::inc_llm_call();
            let url = format!("{}/api/chat", self.base_url);
            let predict = if json_format {
                self.num_predict_json()
            } else {
                self.num_predict_text()
            };
            debug!(
                model = %self.model,
                system_len = system.len(),
                user_len = user.len(),
                json_format,
                predict,
                "ollama request"
            );
            // Top-level `think` (not options): qwen3.5 thinking otherwise burns num_predict
            // and returns empty content. Default off for play latency; HEXBEE_OLLAMA_THINK=1 to enable.
            let think = think_enabled();
            let body = chat_request_body(
                &self.model,
                &self.keep_alive,
                system,
                user,
                predict,
                json_format,
                think,
            );
            debug!(keep_alive = %self.keep_alive, think, "ollama keep_alive");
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
                    info!(chars = content.len(), json_format, predict, "ollama success");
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
    fn chat_body_defaults_think_false() {
        let body = chat_request_body(
            "qwen3.5:4b",
            &serde_json::json!(-1),
            "sys",
            "user",
            768,
            true,
            false,
        );
        assert_eq!(body["think"], serde_json::json!(false));
        assert_eq!(body["format"], serde_json::json!("json"));
        assert_eq!(body["options"]["num_predict"], 768);
    }

    #[test]
    fn keep_alive_parses_duration_and_seconds() {
        assert_eq!(parse_keep_alive(Some("30m")), serde_json::json!("30m"));
        assert_eq!(parse_keep_alive(Some("3600")), serde_json::json!(3600));
        assert_eq!(parse_keep_alive(Some("-1")), serde_json::json!(-1));
    }
}
