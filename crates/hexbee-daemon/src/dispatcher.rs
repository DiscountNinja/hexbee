//! Dispatcher: determines **where** ready work should run.
//! Consumes scheduler-ready jobs and binds them to workers by capability.

use std::sync::Arc;

use tracing::{debug, warn};

use crate::error::DaemonResult;
use crate::jobs::JobRecord;
use crate::store::DaemonStore;

#[derive(Debug, Clone)]
pub struct Placement {
    pub job: JobRecord,
    pub worker_id: String,
}

pub struct Dispatcher {
    store: Arc<DaemonStore>,
}

impl Dispatcher {
    pub fn new(store: Arc<DaemonStore>) -> Self {
        Self { store }
    }

    /// Place as many ready jobs as idle capable workers allow (serial per scarce resource).
    pub fn place(&self, ready: &[JobRecord]) -> DaemonResult<Vec<Placement>> {
        let mut placements = Vec::new();
        let mut claimed_workers = std::collections::HashSet::new();

        for job in ready {
            let candidates = self.store.idle_workers_with(&job.required_capability)?;
            let Some(worker) = candidates
                .into_iter()
                .find(|w| !claimed_workers.contains(&w.id))
            else {
                debug!(
                    job_id = %job.id,
                    cap = job.required_capability.as_str(),
                    "no idle worker for job"
                );
                continue;
            };

            match self.store.mark_dispatched(&job.id, &worker.id) {
                Ok(()) => {
                    let _ = self.store.upsert_worker(
                        &worker.id,
                        &worker.capabilities,
                        true,
                        false,
                        Some("dispatched"),
                    );
                    claimed_workers.insert(worker.id.clone());
                    placements.push(Placement {
                        job: job.clone(),
                        worker_id: worker.id,
                    });
                }
                Err(e) => warn!(job_id = %job.id, error = %e, "dispatch race"),
            }
        }
        Ok(placements)
    }
}
