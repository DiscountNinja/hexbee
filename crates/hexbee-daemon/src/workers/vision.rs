//! Vision summarize worker stub for doorbell day-summary jobs.

use serde_json::Value;
use tracing::info;

use crate::jobs::JobRecord;

pub struct VisionWorker {
    id: String,
}

impl VisionWorker {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn execute(&self, job: &JobRecord) -> Result<(Value, Vec<String>), String> {
        info!(worker = %self.id, job = %job.id, "vision.summarize start");
        let media_ids = job
            .payload
            .get("media_ids")
            .cloned()
            .unwrap_or_else(|| Value::Array(vec![]));
        let day = job
            .payload
            .get("day")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");

        Ok((
            serde_json::json!({
                "day": day,
                "summary": format!(
                    "Day {day}: reviewed {} clip(s); no high-priority incidents (stub).",
                    media_ids.as_array().map(|a| a.len()).unwrap_or(0)
                ),
                "media_ids": media_ids,
            }),
            vec![],
        ))
    }
}
