//! Scheduler: determines **what** work should run and **when**.
//! Does not place work on workers — that is the dispatcher.

use std::sync::Arc;

use chrono::Utc;
use tracing::debug;

use crate::error::DaemonResult;
use crate::jobs::JobRecord;
use crate::store::DaemonStore;

pub struct Scheduler {
    store: Arc<DaemonStore>,
}

impl Scheduler {
    pub fn new(store: Arc<DaemonStore>) -> Self {
        Self { store }
    }

    /// Advance pending → ready when deps and not_before allow; return ready jobs.
    pub fn tick(&self, limit: usize) -> DaemonResult<Vec<JobRecord>> {
        let now = Utc::now();
        let promoted = self.store.promote_ready_jobs(now)?;
        if promoted > 0 {
            debug!(promoted, "scheduler promoted pending jobs");
        }
        self.store.ready_jobs(limit)
    }

    pub fn cancel(&self, job_id: &str) -> DaemonResult<()> {
        self.store.request_cancel(job_id)
    }
}
