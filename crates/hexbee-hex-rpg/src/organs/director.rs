//! Director organ — scene beat, focus, presence (no invented items/kills).
//! Runs after committed patches; paints framing for Narrator, never store writes.
#![allow(dead_code)]

use crate::scene::{SceneCoordinator, TalkFocus};
use crate::state::WorldState;

pub struct DirectorOrgan;

impl DirectorOrgan {
    pub fn beat_summary(world: &WorldState, scene: &SceneCoordinator) -> String {
        format!(
            "scene={} present={}",
            world.location.display_name(),
            scene.snapshot(world).visible_npcs.len()
        )
    }

    pub fn beat_plan(world: &WorldState, scene: &SceneCoordinator, outcome: &str) -> String {
        format!(
            "Director beat: {} | outcome={} | {}",
            world.location.display_name(),
            outcome,
            Self::beat_summary(world, scene)
        )
    }

    /// Continue budget: allow at most `budget` follow-up organ beats (0–1 typical).
    pub fn should_continue(budget: u8) -> bool {
        budget > 0
    }

    /// Pick one present speaker for directed-but-ambiguous talk.
    /// Sticky selector first, else sole quest face, else first visible quest NPC, else first ambient.
    pub fn pick_speaker(world: &WorldState, scene: &SceneCoordinator) -> Option<TalkFocus> {
        if let Some(focus) = scene.selector_focus_if_present(world) {
            return Some(focus);
        }
        let quest = SceneCoordinator::visible_npcs(world);
        if quest.len() == 1 {
            return Some(TalkFocus::Quest(quest[0]));
        }
        if let Some(id) = quest.first() {
            return Some(TalkFocus::Quest(*id));
        }
        let amb = scene.ambient_here(world.location);
        amb.first()
            .map(|a| TalkFocus::Ambient(a.id.clone()))
    }
}
