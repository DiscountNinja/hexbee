//! Workers execute only. They never open the authoritative SQLite database.

mod inference;
mod media_encode;
mod vision;

pub use inference::InferenceWorker;
pub use media_encode::MediaEncodeWorker;
pub use vision::VisionWorker;

use std::sync::Arc;

use chrono::Utc;
use tokio::sync::mpsc;
use tracing::{error, info};

use crate::dispatcher::Placement;
use crate::gateway::LlmGateway;
use crate::jobs::WorkerCapability;
use crate::result_channel::ResultMessage;
use crate::store::DaemonStore;

pub struct WorkerPool {
    store: Arc<DaemonStore>,
    gateway: Arc<LlmGateway>,
    results_tx: mpsc::Sender<ResultMessage>,
    inference: InferenceWorker,
    encode: MediaEncodeWorker,
    vision: VisionWorker,
}

impl WorkerPool {
    pub fn new(
        store: Arc<DaemonStore>,
        gateway: Arc<LlmGateway>,
        results_tx: mpsc::Sender<ResultMessage>,
    ) -> Self {
        let inference = InferenceWorker::new("worker-inference-1");
        let encode = MediaEncodeWorker::new("worker-encode-1", store.media_dir());
        let vision = VisionWorker::new("worker-vision-1");
        Self {
            store,
            gateway,
            results_tx,
            inference,
            encode,
            vision,
        }
    }

    pub async fn register_all(&self) {
        for (id, caps) in [
            (
                self.inference.id(),
                vec![WorkerCapability::LlmInfer.as_str().to_string()],
            ),
            (
                self.encode.id(),
                vec![WorkerCapability::MediaEncode.as_str().to_string()],
            ),
            (
                self.vision.id(),
                vec![WorkerCapability::VisionSummarize.as_str().to_string()],
            ),
        ] {
            let _ = self
                .results_tx
                .send(ResultMessage::WorkerHealth {
                    worker_id: id.to_string(),
                    capabilities: caps,
                    busy: false,
                    overload: false,
                    detail: Some("registered".into()),
                    at: Utc::now(),
                })
                .await;
        }
    }

    pub async fn heartbeat(&self) {
        self.register_all().await;
    }

    pub async fn run_placement(&self, placement: Placement) {
        let job_id = placement.job.id.clone();
        let worker_id = placement.worker_id.clone();
        let _ = self.store.mark_running(&job_id);

        let _ = self
            .results_tx
            .send(ResultMessage::Progress {
                job_id: job_id.clone(),
                worker_id: worker_id.clone(),
                stage: "start".into(),
                percent: Some(0),
                at: Utc::now(),
            })
            .await;

        let result = match placement.job.required_capability {
            WorkerCapability::LlmInfer => {
                match self.gateway.prepare(&job_id, &placement.job.payload) {
                    Ok(prepared) => self.inference.execute(prepared).await,
                    Err(e) => Err(e.to_string()),
                }
            }
            WorkerCapability::MediaEncode => self.encode.execute(&placement.job).await,
            WorkerCapability::VisionSummarize => self.vision.execute(&placement.job).await,
        };

        match result {
            Ok((payload, artifacts)) => {
                let _ = self
                    .results_tx
                    .send(ResultMessage::TaskCompleted {
                        job_id,
                        worker_id,
                        payload,
                        artifact_refs: artifacts,
                        at: Utc::now(),
                    })
                    .await;
            }
            Err(error) => {
                error!(job_id = %placement.job.id, %error, "worker failed");
                let _ = self
                    .results_tx
                    .send(ResultMessage::TaskFailed {
                        job_id,
                        worker_id,
                        error,
                        retryable: true,
                        at: Utc::now(),
                    })
                    .await;
            }
        }
    }

    pub async fn run_loop(
        self: Arc<Self>,
        mut work_rx: mpsc::Receiver<Placement>,
        mut cancel_rx: mpsc::Receiver<String>,
    ) {
        self.register_all().await;
        info!("worker pool ready");
        loop {
            tokio::select! {
                Some(placement) = work_rx.recv() => {
                    self.run_placement(placement).await;
                }
                Some(job_id) = cancel_rx.recv() => {
                    // Local workers acknowledge cancel immediately (cooperative stub).
                    let _ = self.results_tx.send(ResultMessage::CancelAck {
                        job_id: job_id.clone(),
                        worker_id: "worker-pool".into(),
                        at: Utc::now(),
                    }).await;
                }
                else => break,
            }
        }
    }
}
