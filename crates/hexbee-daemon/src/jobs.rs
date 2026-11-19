//! Job types owned by the control plane.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Pending,
    Ready,
    Dispatched,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    DeadLetter,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Dispatched => "dispatched",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::DeadLetter => "dead_letter",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => Self::Pending,
            "ready" => Self::Ready,
            "dispatched" => Self::Dispatched,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "dead_letter" => Self::DeadLetter,
            _ => return None,
        })
    }
}

/// Capability a worker must advertise to run a job.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkerCapability {
    #[serde(rename = "llm.infer")]
    LlmInfer,
    #[serde(rename = "media.encode")]
    MediaEncode,
    #[serde(rename = "vision.summarize")]
    VisionSummarize,
}

impl WorkerCapability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LlmInfer => "llm.infer",
            Self::MediaEncode => "media.encode",
            Self::VisionSummarize => "vision.summarize",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "llm.infer" => Self::LlmInfer,
            "media.encode" => Self::MediaEncode,
            "vision.summarize" => Self::VisionSummarize,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub kind: String,
    pub payload: serde_json::Value,
    pub required_capability: WorkerCapability,
    pub priority: i64,
    pub not_before: DateTime<Utc>,
    pub status: JobStatus,
    pub attempts: u32,
    pub max_attempts: u32,
    pub depends_on: Option<String>,
    pub assigned_worker: Option<String>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnqueueJob {
    pub kind: String,
    pub payload: serde_json::Value,
    pub required_capability: WorkerCapability,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default = "Utc::now")]
    pub not_before: DateTime<Utc>,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    pub depends_on: Option<String>,
}

fn default_priority() -> i64 {
    100
}

fn default_max_attempts() -> u32 {
    3
}
