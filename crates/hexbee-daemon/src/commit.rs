//! Validate-and-commit path for the result channel. Only the daemon writes SQLite.

use std::sync::Arc;

use tracing::{info, warn};

use crate::error::{DaemonError, DaemonResult};
use crate::result_channel::ResultMessage;
use crate::store::DaemonStore;

pub struct ResultCommitter {
    store: Arc<DaemonStore>,
}

impl ResultCommitter {
    pub fn new(store: Arc<DaemonStore>) -> Self {
        Self { store }
    }

    pub fn apply(&self, msg: ResultMessage) -> DaemonResult<()> {
        match msg {
            ResultMessage::TaskCompleted {
                job_id,
                worker_id,
                payload,
                artifact_refs,
                ..
            } => {
                let job = self
                    .store
                    .get_job(&job_id)?
                    .ok_or_else(|| DaemonError::NotFound(format!("job {job_id}")))?;
                if job.assigned_worker.as_deref() != Some(worker_id.as_str())
                    && job.assigned_worker.is_some()
                {
                    warn!(
                        job_id = %job_id,
                        expected = ?job.assigned_worker,
                        got = %worker_id,
                        "completion from unexpected worker; accepting after validation"
                    );
                }
                // Persist completion as an event; media paths only if they live under media_dir.
                let media_root = self.store.media_dir();
                for art in &artifact_refs {
                    let path = std::path::Path::new(art);
                    if !path.starts_with(&media_root) && path.is_absolute() {
                        return Err(DaemonError::Denied(format!(
                            "artifact outside media dir: {art}"
                        )));
                    }
                }
                self.store.append_event(
                    "job.completed",
                    None,
                    &serde_json::json!({
                        "job_id": job_id,
                        "worker_id": worker_id,
                        "payload": payload,
                        "artifact_refs": artifact_refs,
                    }),
                )?;
                self.store.mark_succeeded(&job_id)?;
                self.mark_worker_idle(&worker_id, "idle after success")?;
                info!(job_id = %job_id, "job succeeded");
                Ok(())
            }
            ResultMessage::TaskFailed {
                job_id,
                worker_id,
                error,
                retryable,
                ..
            } => {
                self.store.append_event(
                    "job.failed",
                    None,
                    &serde_json::json!({
                        "job_id": job_id,
                        "worker_id": worker_id,
                        "error": error,
                        "retryable": retryable,
                    }),
                )?;
                self.store.mark_failed(&job_id, &error, retryable)?;
                self.mark_worker_idle(&worker_id, "idle after failure")?;
                Ok(())
            }
            ResultMessage::Progress {
                job_id,
                worker_id,
                stage,
                percent,
                ..
            } => {
                self.store
                    .set_progress(&job_id, &worker_id, &stage, percent)?;
                Ok(())
            }
            ResultMessage::WorkerHealth {
                worker_id,
                capabilities,
                busy,
                overload,
                detail,
                ..
            } => {
                self.store.upsert_worker(
                    &worker_id,
                    &capabilities,
                    busy,
                    overload,
                    detail.as_deref(),
                )?;
                Ok(())
            }
            ResultMessage::CancelAck {
                job_id,
                worker_id,
                ..
            } => {
                self.store.append_event(
                    "job.cancel_ack",
                    None,
                    &serde_json::json!({ "job_id": job_id, "worker_id": worker_id }),
                )?;
                self.store.mark_cancelled(&job_id)?;
                self.mark_worker_idle(&worker_id, "cancelled")?;
                Ok(())
            }
        }
    }

    fn mark_worker_idle(&self, worker_id: &str, detail: &str) -> DaemonResult<()> {
        let caps = self
            .store
            .list_workers()?
            .into_iter()
            .find(|w| w.id == worker_id)
            .map(|w| w.capabilities)
            .unwrap_or_default();
        if caps.is_empty() {
            return Ok(());
        }
        self.store
            .upsert_worker(worker_id, &caps, false, false, Some(detail))?;
        Ok(())
    }
}
