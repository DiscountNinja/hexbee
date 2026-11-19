//! Capability gate for daemon API mutations. Default-deny when unset.

use std::sync::Arc;

use crate::error::{DaemonError, DaemonResult};
use crate::store::DaemonStore;

pub struct DaemonGate {
    store: Arc<DaemonStore>,
}

impl DaemonGate {
    pub fn new(store: Arc<DaemonStore>) -> Self {
        Self { store }
    }

    pub fn require(&self, capability: &str) -> DaemonResult<()> {
        match self.store.grant_kind(capability)? {
            Some(kind) if kind == "grant" || kind == "program" => Ok(()),
            Some(kind) if kind == "lock" => Err(DaemonError::Denied(format!(
                "{capability} requires operator lock (kind={kind})"
            ))),
            Some(kind) => Err(DaemonError::Denied(format!(
                "{capability} denied (kind={kind})"
            ))),
            None => Err(DaemonError::Denied(format!(
                "{capability} not in grant table (default deny)"
            ))),
        }
    }

    /// Allow grant or lock (caller must create LockRequest for lock — Phase 2 stub allows with note).
    pub fn require_grant_or_lock(&self, capability: &str) -> DaemonResult<&'static str> {
        match self.store.grant_kind(capability)? {
            Some(kind) if kind == "grant" || kind == "program" => Ok("grant"),
            Some(kind) if kind == "lock" => Ok("lock"),
            Some(kind) => Err(DaemonError::Denied(format!(
                "{capability} denied (kind={kind})"
            ))),
            None => Err(DaemonError::Denied(format!(
                "{capability} not in grant table (default deny)"
            ))),
        }
    }
}
