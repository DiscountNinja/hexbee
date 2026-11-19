use hexbee_store::{path_matches_pattern, CapabilityKind, HexConfig, StorePatch};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockRequest {
    pub id: String,
    pub capability: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Default)]
pub struct LockQueue {
    pub pending: Vec<LockRequest>,
    next_id: u32,
}

impl LockQueue {
    pub fn propose(&mut self, capability: impl Into<String>, payload: serde_json::Value) -> String {
        self.next_id += 1;
        let id = format!("lock-{:04}", self.next_id);
        self.pending.push(LockRequest {
            id: id.clone(),
            capability: capability.into(),
            payload,
        });
        id
    }

    pub fn approve(&mut self, id: &str) -> Option<LockRequest> {
        if let Some(pos) = self.pending.iter().position(|r| r.id == id) {
            Some(self.pending.remove(pos))
        } else {
            None
        }
    }

    pub fn deny(&mut self, id: &str) -> bool {
        if let Some(pos) = self.pending.iter().position(|r| r.id == id) {
            self.pending.remove(pos);
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Allow,
    Deny(String),
    Lock(LockRequest),
}

#[derive(Debug, Clone)]
pub struct CapabilityGate {
    pub config: HexConfig,
    pub locks: LockQueue,
}

impl CapabilityGate {
    pub fn new(config: HexConfig) -> Self {
        Self {
            config,
            locks: LockQueue::default(),
        }
    }

    pub fn check_patches(&self, patches: &[StorePatch]) -> GateDecision {
        let writable = self.writable_paths();
        for patch in patches {
            if !writable.iter().any(|p| path_matches_pattern(&patch.path, p)) {
                warn!(path = %patch.path, "capability gate denied patch");
                return GateDecision::Deny(format!("path not granted: {}", patch.path));
            }
        }
        GateDecision::Allow
    }

    pub fn check_capability(&mut self, capability: &str, payload: serde_json::Value) -> GateDecision {
        let Some(entry) = self.config.grants.iter().find(|g| g.capability == capability) else {
            warn!(%capability, "capability denied (not in grant table)");
            return GateDecision::Deny(format!("capability not granted: {capability}"));
        };
        match entry.kind {
            CapabilityKind::Grant | CapabilityKind::Program => GateDecision::Allow,
            CapabilityKind::Deny => {
                warn!(%capability, "capability denied");
                GateDecision::Deny(format!("capability denied: {capability}"))
            }
            CapabilityKind::Lock => {
                let id = self.locks.propose(capability, payload.clone());
                info!(%id, %capability, "lock request queued");
                GateDecision::Lock(LockRequest {
                    id,
                    capability: capability.into(),
                    payload,
                })
            }
        }
    }

    pub fn writable_paths(&self) -> Vec<String> {
        self.config
            .grants
            .iter()
            .find(|g| g.capability == "store.patch")
            .map(|g| g.writable_paths.clone())
            .unwrap_or_default()
    }

    pub fn grants_display(&self) -> String {
        let mut lines = vec!["Active grants:".into()];
        for g in &self.config.grants {
            lines.push(format!(
                "  {} — {:?}{}",
                g.capability,
                g.kind,
                if g.writable_paths.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", g.writable_paths.join(", "))
                }
            ));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_store::HexConfig;

    #[test]
    fn deny_forbidden_patch() {
        let gate = CapabilityGate::new(HexConfig::default());
        let decision = gate.check_patches(&[StorePatch::set_i64("actors.pc.stats.might", 99)]);
        assert!(matches!(decision, GateDecision::Deny(_)));
    }

    #[test]
    fn allow_state_patch() {
        let gate = CapabilityGate::new(HexConfig::default());
        let decision = gate.check_patches(&[StorePatch::set_str("state.current_scene", "hall")]);
        assert_eq!(decision, GateDecision::Allow);
    }

    #[test]
    fn allow_whole_runtime_blob() {
        let gate = CapabilityGate::new(HexConfig::default());
        let decision = gate.check_patches(&[StorePatch::new(
            "runtime",
            serde_json::json!({"location": "Outside"}),
        )]);
        assert_eq!(decision, GateDecision::Allow);
    }

    #[test]
    fn mail_send_denied() {
        let mut gate = CapabilityGate::new(HexConfig::default());
        let decision = gate.check_capability("mail.send", serde_json::json!({}));
        assert!(matches!(decision, GateDecision::Deny(_)));
    }

    #[test]
    fn lock_preserves_payload() {
        let mut cfg = HexConfig::default();
        cfg.grants.push(hexbee_store::GrantEntry {
            capability: "mcp.demo.call".into(),
            kind: CapabilityKind::Lock,
            writable_paths: vec![],
        });
        let mut gate = CapabilityGate::new(cfg);
        let payload = serde_json::json!({
            "server": "demo",
            "tool": "echo",
            "arguments": { "msg": "hi" }
        });
        let decision = gate.check_capability("mcp.demo.call", payload.clone());
        match decision {
            GateDecision::Lock(req) => {
                assert_eq!(req.capability, "mcp.demo.call");
                assert_eq!(req.payload, payload);
                assert_eq!(gate.locks.pending.len(), 1);
                assert_eq!(gate.locks.pending[0].payload, payload);
            }
            other => panic!("expected Lock, got {other:?}"),
        }
    }

    #[test]
    fn approve_and_deny_mutate_queue() {
        let mut cfg = HexConfig::default();
        cfg.grants.push(hexbee_store::GrantEntry {
            capability: "mcp.demo.call".into(),
            kind: CapabilityKind::Lock,
            writable_paths: vec![],
        });
        let mut gate = CapabilityGate::new(cfg);
        let _ = gate.check_capability(
            "mcp.demo.call",
            serde_json::json!({"server":"demo","tool":"a","arguments":{}}),
        );
        let _ = gate.check_capability(
            "mcp.demo.call",
            serde_json::json!({"server":"demo","tool":"b","arguments":{}}),
        );
        assert_eq!(gate.locks.pending.len(), 2);
        let id0 = gate.locks.pending[0].id.clone();
        let id1 = gate.locks.pending[1].id.clone();
        assert!(gate.locks.deny(&id0));
        assert_eq!(gate.locks.pending.len(), 1);
        let approved = gate.locks.approve(&id1).expect("approve");
        assert_eq!(approved.capability, "mcp.demo.call");
        assert!(gate.locks.pending.is_empty());
        assert!(gate.locks.approve(&id1).is_none());
        assert!(!gate.locks.deny(&id0));
    }

    #[test]
    fn missing_capability_denied() {
        let mut gate = CapabilityGate::new(HexConfig::default());
        let decision = gate.check_capability("mcp.missing.call", serde_json::json!({}));
        assert!(matches!(decision, GateDecision::Deny(_)));
    }
}
