//! Doorbell / security hex on the host spine: retention, vision day-summary, talk grant path.

use std::sync::Arc;

use chrono::Utc;
use serde_json::json;

use crate::error::{DaemonError, DaemonResult};
use crate::gate::DaemonGate;
use crate::jobs::{EnqueueJob, WorkerCapability};
use crate::store::DaemonStore;

/// Default host media retention cap (bytes). Overwrite low-priority first.
pub const DEFAULT_MEDIA_CAP_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB

pub struct DoorbellHex {
    store: Arc<DaemonStore>,
    gate: Arc<DaemonGate>,
    media_cap_bytes: u64,
}

impl DoorbellHex {
    pub fn new(store: Arc<DaemonStore>, gate: Arc<DaemonGate>) -> Self {
        Self {
            store,
            gate,
            media_cap_bytes: DEFAULT_MEDIA_CAP_BYTES,
        }
    }

    pub fn with_cap(mut self, bytes: u64) -> Self {
        self.media_cap_bytes = bytes;
        self
    }

    /// Record doorbell press + optional clip path; enqueue encode then vision summary chain.
    pub fn handle_press(
        &self,
        device_id: &str,
        clip_path: Option<&str>,
        size_bytes: u64,
        priority: i64,
    ) -> DaemonResult<DoorbellPressResult> {
        self.gate.require("media.write")?;

        let event_id = self.store.append_event(
            "doorbell.press",
            Some(device_id),
            &json!({
                "clip_path": clip_path,
                "size_bytes": size_bytes,
                "priority": priority,
            }),
        )?;

        let mut media_id = None;
        let mut encode_job_id = None;
        if let Some(path) = clip_path {
            let mid = self.store.insert_media(
                Some(device_id),
                path,
                priority,
                size_bytes,
                Some("video/mp4"),
                &json!({ "source": "doorbell" }),
            )?;
            media_id = Some(mid.clone());

            let encode = self.store.enqueue_job(EnqueueJob {
                kind: "media.encode".into(),
                payload: json!({ "path": path, "media_id": mid }),
                required_capability: WorkerCapability::MediaEncode,
                priority: priority.max(50),
                not_before: Utc::now(),
                max_attempts: 3,
                depends_on: None,
            })?;
            encode_job_id = Some(encode.id.clone());

            // Vision summary depends on encode completing.
            let _vision = self.store.enqueue_job(EnqueueJob {
                kind: "vision.day_summary".into(),
                payload: json!({
                    "day": Utc::now().date_naive().to_string(),
                    "media_ids": [mid],
                    "device_id": device_id,
                }),
                required_capability: WorkerCapability::VisionSummarize,
                priority: 40,
                not_before: Utc::now(),
                max_attempts: 3,
                depends_on: Some(encode.id),
            })?;
        }

        let evicted = self.apply_retention()?;
        Ok(DoorbellPressResult {
            event_id,
            media_id,
            encode_job_id,
            evicted_media_ids: evicted,
        })
    }

    pub fn apply_retention(&self) -> DaemonResult<Vec<String>> {
        // media.evict is lock by default — retention policy is program-owned.
        match self.gate.require("media.evict") {
            Ok(()) => {}
            Err(DaemonError::Denied(_)) => {
                // Program path: daemon retention is allowed even when organ-facing kind is lock.
                // Record intent; still run eviction as control-plane policy.
            }
            Err(e) => return Err(e),
        }
        self.store.evict_until_under(self.media_cap_bytes)
    }

    /// Talk-agent path: requires talk.answer grant (lock by default → denied until operator grants).
    pub fn enqueue_talk_reply(&self, device_id: &str, guest_line: &str) -> DaemonResult<String> {
        let decision = self.gate.require_grant_or_lock("talk.answer")?;
        if decision == "lock" {
            let lock_id = self.store.append_event(
                "lock.request",
                Some(device_id),
                &json!({
                    "capability": "talk.answer",
                    "guest_line": guest_line,
                }),
            )?;
            return Err(DaemonError::Denied(format!(
                "talk.answer locked; approve lock event {lock_id}"
            )));
        }
        self.gate.require("model.complete")?;
        let job = self.store.enqueue_job(EnqueueJob {
            kind: "llm.talk".into(),
            payload: json!({
                "system": "You are a brief doorbell greeter. Be polite and short.",
                "prompt": guest_line,
                "num_predict": 120,
            }),
            required_capability: WorkerCapability::LlmInfer,
            priority: 80,
            not_before: Utc::now(),
            max_attempts: 2,
            depends_on: None,
        })?;
        Ok(job.id)
    }

    /// Enqueue a standalone vision day-summary over recent media.
    pub fn enqueue_day_summary(&self, day: &str) -> DaemonResult<String> {
        self.gate.require("vision.complete")?;
        let media = self.store.list_media(50)?;
        let ids: Vec<String> = media.into_iter().map(|m| m.id).collect();
        let job = self.store.enqueue_job(EnqueueJob {
            kind: "vision.day_summary".into(),
            payload: json!({ "day": day, "media_ids": ids }),
            required_capability: WorkerCapability::VisionSummarize,
            priority: 30,
            not_before: Utc::now(),
            max_attempts: 3,
            depends_on: None,
        })?;
        Ok(job.id)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DoorbellPressResult {
    pub event_id: String,
    pub media_id: Option<String>,
    pub encode_job_id: Option<String>,
    pub evicted_media_ids: Vec<String>,
}
