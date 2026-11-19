//! Result channel: workers → daemon. Daemon validates and commits.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Messages workers (and health probes) send back to the control plane.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResultMessage {
    TaskCompleted {
        job_id: String,
        worker_id: String,
        payload: serde_json::Value,
        #[serde(default)]
        artifact_refs: Vec<String>,
        at: DateTime<Utc>,
    },
    TaskFailed {
        job_id: String,
        worker_id: String,
        error: String,
        #[serde(default)]
        retryable: bool,
        at: DateTime<Utc>,
    },
    Progress {
        job_id: String,
        worker_id: String,
        stage: String,
        #[serde(default)]
        percent: Option<u8>,
        at: DateTime<Utc>,
    },
    WorkerHealth {
        worker_id: String,
        capabilities: Vec<String>,
        #[serde(default)]
        busy: bool,
        #[serde(default)]
        overload: bool,
        #[serde(default)]
        detail: Option<String>,
        at: DateTime<Utc>,
    },
    CancelAck {
        job_id: String,
        worker_id: String,
        at: DateTime<Utc>,
    },
}

impl ResultMessage {
    pub fn job_id(&self) -> Option<&str> {
        match self {
            Self::TaskCompleted { job_id, .. }
            | Self::TaskFailed { job_id, .. }
            | Self::Progress { job_id, .. }
            | Self::CancelAck { job_id, .. } => Some(job_id),
            Self::WorkerHealth { .. } => None,
        }
    }

    pub fn worker_id(&self) -> &str {
        match self {
            Self::TaskCompleted { worker_id, .. }
            | Self::TaskFailed { worker_id, .. }
            | Self::Progress { worker_id, .. }
            | Self::WorkerHealth { worker_id, .. }
            | Self::CancelAck { worker_id, .. } => worker_id,
        }
    }
}
