//! Media encode worker stub. Proves offload: does not touch authoritative SQLite.

use std::path::{Path, PathBuf};

use serde_json::Value;
use tokio::time::{sleep, Duration};
use tracing::info;

use crate::jobs::JobRecord;

pub struct MediaEncodeWorker {
    id: String,
    media_dir: PathBuf,
}

impl MediaEncodeWorker {
    pub fn new(id: impl Into<String>, media_dir: impl AsRef<Path>) -> Self {
        Self {
            id: id.into(),
            media_dir: media_dir.as_ref().to_path_buf(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn execute(&self, job: &JobRecord) -> Result<(Value, Vec<String>), String> {
        info!(worker = %self.id, job = %job.id, "media.encode start");

        let src = job
            .payload
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "media.encode job missing path".to_string())?;

        // Simulate non-trivial work without blocking the daemon API loop.
        sleep(Duration::from_millis(50)).await;

        let out_name = format!("{}.encoded.stub", job.id);
        let out_path = self.media_dir.join(&out_name);
        let note = format!("encoded-stub from {src}");
        tokio::fs::write(&out_path, note.as_bytes())
            .await
            .map_err(|e| e.to_string())?;

        Ok((
            serde_json::json!({
                "source": src,
                "encoded_path": out_path.to_string_lossy(),
                "codec": "stub",
            }),
            vec![out_path.to_string_lossy().to_string()],
        ))
    }
}
