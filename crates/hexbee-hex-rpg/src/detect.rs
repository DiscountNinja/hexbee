//! Two-turn Detect channel — shared RPG.
//!
//! Cast on spend 1; resolve on the next spent action (unless cancelled).
//! Resolve reveals the room and clears concealment for seats in that scene
//! (caller applies).

use serde::{Deserialize, Serialize};

/// Sheet trait `detect`.
pub fn sheet_can_detect(traits: &[String], flags: &[String]) -> bool {
    let hit = |s: &str| s.eq_ignore_ascii_case("detect");
    traits.iter().any(|t| hit(t)) || flags.iter().any(|f| hit(f))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectChannel {
    pub caster_id: String,
    pub scene_id: String,
    /// True after cast; false once resolved or cancelled.
    pub pending_resolve: bool,
    /// Set on cast so the same spent-action tick does not resolve immediately.
    #[serde(default)]
    pub fresh_cast: bool,
}

impl DetectChannel {
    pub fn cast(caster_id: impl Into<String>, scene_id: impl Into<String>) -> Self {
        Self {
            caster_id: caster_id.into(),
            scene_id: scene_id.into(),
            pending_resolve: true,
            fresh_cast: true,
        }
    }

    /// Call once per spent action. Skips the cast spend; resolves on the next.
    pub fn try_resolve(&mut self) -> Option<String> {
        if !self.pending_resolve {
            return None;
        }
        if self.fresh_cast {
            self.fresh_cast = false;
            return None;
        }
        self.pending_resolve = false;
        Some(self.scene_id.clone())
    }

    pub fn cancel(&mut self) {
        self.pending_resolve = false;
        self.fresh_cast = false;
    }

    pub fn is_pending(&self) -> bool {
        self.pending_resolve
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_trait() {
        assert!(sheet_can_detect(&["detect".into()], &[]));
        assert!(!sheet_can_detect(&["detective".into()], &[]));
    }

    #[test]
    fn two_turn_channel() {
        let mut ch = DetectChannel::cast("player2", "Hall");
        assert!(ch.is_pending());
        assert!(ch.try_resolve().is_none(), "cast spend skips");
        assert!(ch.is_pending());
        let scene = ch.try_resolve().expect("resolve");
        assert_eq!(scene, "Hall");
        assert!(!ch.is_pending());
        assert!(ch.try_resolve().is_none());
    }

    #[test]
    fn cancel_blocks_resolve() {
        let mut ch = DetectChannel::cast("player2", "Hall");
        ch.cancel();
        assert!(ch.try_resolve().is_none());
    }
}
