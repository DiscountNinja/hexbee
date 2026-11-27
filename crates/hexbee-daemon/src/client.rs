//! Thin operator client against the daemon HTTP API.

use serde_json::Value;

use crate::error::{DaemonError, DaemonResult};

#[derive(Clone)]
pub struct DaemonClient {
    base: String,
    http: reqwest::Client,
}

impl DaemonClient {
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            http: reqwest::Client::new(),
        }
    }

    pub fn default_local() -> Self {
        Self::new("http://127.0.0.1:7420")
    }

    async fn get(&self, path: &str) -> DaemonResult<Value> {
        let url = format!("{}{}", self.base, path);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| DaemonError::Msg(e.to_string()))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| DaemonError::Msg(e.to_string()))?;
        if !status.is_success() {
            return Err(DaemonError::Msg(format!(
                "HTTP {status}: {}",
                body.get("error").unwrap_or(&body)
            )));
        }
        Ok(body)
    }

    async fn post_json(&self, path: &str, body: &Value) -> DaemonResult<Value> {
        let url = format!("{}{}", self.base, path);
        let resp = self
            .http
            .post(&url)
            .json(body)
            .send()
            .await
            .map_err(|e| DaemonError::Msg(e.to_string()))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| DaemonError::Msg(e.to_string()))?;
        if !status.is_success() {
            return Err(DaemonError::Msg(format!(
                "HTTP {status}: {}",
                body.get("error").unwrap_or(&body)
            )));
        }
        Ok(body)
    }

    pub async fn health(&self) -> DaemonResult<Value> {
        self.get("/health").await
    }

    pub async fn status(&self) -> DaemonResult<Value> {
        self.get("/v1/status").await
    }

    pub async fn events(&self, limit: usize) -> DaemonResult<Value> {
        self.get(&format!("/v1/events?limit={limit}")).await
    }

    pub async fn jobs(&self, limit: usize) -> DaemonResult<Value> {
        self.get(&format!("/v1/jobs?limit={limit}")).await
    }

    pub async fn workers(&self) -> DaemonResult<Value> {
        self.get("/v1/workers").await
    }

    pub async fn devices(&self) -> DaemonResult<Value> {
        self.get("/v1/devices").await
    }

    pub async fn pair_device(&self, name: &str, role: &str) -> DaemonResult<Value> {
        self.post_json(
            "/v1/devices",
            &serde_json::json!({ "name": name, "role": role }),
        )
        .await
    }

    pub async fn cancel_job(&self, id: &str) -> DaemonResult<Value> {
        self.post_json(&format!("/v1/jobs/{id}/cancel"), &serde_json::json!({}))
            .await
    }

    pub async fn set_grant(&self, capability: &str, kind: &str) -> DaemonResult<Value> {
        self.post_json(
            &format!("/v1/grants/{capability}"),
            &serde_json::json!({ "kind": kind }),
        )
        .await
    }

    pub async fn doorbell_press(&self, pairing_token: &str) -> DaemonResult<Value> {
        self.post_json(
            "/v1/devices/doorbell",
            &serde_json::json!({ "pairing_token": pairing_token }),
        )
        .await
    }

    pub async fn create_project(&self, objective: &str) -> DaemonResult<Value> {
        self.post_json(
            "/v1/projects",
            &serde_json::json!({ "objective": objective }),
        )
        .await
    }

    pub async fn projects(&self, limit: usize) -> DaemonResult<Value> {
        self.get(&format!("/v1/projects?limit={limit}")).await
    }

    pub async fn project(&self, id: &str) -> DaemonResult<Value> {
        self.get(&format!("/v1/projects/{id}")).await
    }

    pub async fn pause_project(&self, id: &str) -> DaemonResult<Value> {
        self.post_json(&format!("/v1/projects/{id}/pause"), &serde_json::json!({}))
            .await
    }

    pub async fn continue_project(&self, id: &str) -> DaemonResult<Value> {
        self.post_json(
            &format!("/v1/projects/{id}/continue"),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn cancel_project(&self, id: &str) -> DaemonResult<Value> {
        self.post_json(
            &format!("/v1/projects/{id}/cancel"),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn company_tick(&self) -> DaemonResult<Value> {
        self.post_json("/v1/company/tick", &serde_json::json!({}))
            .await
    }

    pub async fn questions(&self, project_id: &str) -> DaemonResult<Value> {
        self.get(&format!("/v1/projects/{project_id}/questions"))
            .await
    }

    pub async fn answer_question(
        &self,
        project_id: &str,
        question_id: &str,
        answer: &str,
    ) -> DaemonResult<Value> {
        self.post_json(
            &format!("/v1/projects/{project_id}/answer"),
            &serde_json::json!({ "question_id": question_id, "answer": answer }),
        )
        .await
    }

    pub async fn company_tools(&self) -> DaemonResult<Value> {
        self.get("/v1/company/tools").await
    }

    pub async fn locks(&self, limit: usize) -> DaemonResult<Value> {
        self.get(&format!("/v1/locks?limit={limit}")).await
    }

    pub async fn approve_lock(&self, id: &str) -> DaemonResult<Value> {
        self.post_json(&format!("/v1/locks/{id}/approve"), &serde_json::json!({}))
            .await
    }

    pub async fn deny_lock(&self, id: &str) -> DaemonResult<Value> {
        self.post_json(&format!("/v1/locks/{id}/deny"), &serde_json::json!({}))
            .await
    }

    pub async fn pending_device_tools(&self, pairing_token: &str) -> DaemonResult<Value> {
        self.get(&format!(
            "/v1/devices/tools/pending?pairing_token={pairing_token}"
        ))
        .await
    }

    pub async fn device_tool_result(
        &self,
        id: &str,
        pairing_token: &str,
        ok: bool,
        output: Value,
    ) -> DaemonResult<Value> {
        self.post_json(
            &format!("/v1/devices/tools/{id}/result"),
            &serde_json::json!({
                "pairing_token": pairing_token,
                "ok": ok,
                "output": output,
            }),
        )
        .await
    }

    pub async fn enqueue_device_tool(
        &self,
        device_id: &str,
        capability: &str,
        payload: Value,
    ) -> DaemonResult<Value> {
        self.post_json(
            "/v1/devices/tools",
            &serde_json::json!({
                "device_id": device_id,
                "capability": capability,
                "payload": payload,
            }),
        )
        .await
    }

    pub async fn upload_clip(
        &self,
        pairing_token: &str,
        filename: &str,
        bytes: Vec<u8>,
        priority: i64,
    ) -> DaemonResult<Value> {
        let url = format!("{}/v1/devices/upload", self.base);
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(filename.to_string())
            .mime_str("application/octet-stream")
            .map_err(|e| DaemonError::Msg(e.to_string()))?;
        let form = reqwest::multipart::Form::new()
            .text("pairing_token", pairing_token.to_string())
            .text("priority", priority.to_string())
            .part("file", part);
        let resp = self
            .http
            .post(&url)
            .multipart(form)
            .send()
            .await
            .map_err(|e| DaemonError::Msg(e.to_string()))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| DaemonError::Msg(e.to_string()))?;
        if !status.is_success() {
            return Err(DaemonError::Msg(format!(
                "HTTP {status}: {}",
                body.get("error").unwrap_or(&body)
            )));
        }
        Ok(body)
    }
}
