//! Per-scene marks and closed reaction tables (no LLM).

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::activity::Activity;
use crate::state::{Location, NpcId, WorldState};

/// One authored reaction: mark + who → next activity / alarm / move home.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkReaction {
    pub mark: String,
    /// Empty = any NPC; otherwise npc slug.
    #[serde(default)]
    pub npc: String,
    pub then: ReactionThen,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReactionThen {
    Alarm,
    Investigate,
    Clean,
    Ignore,
}

/// Built-in tavern reactions (campaign packs can replace later).
pub fn tavern_reactions() -> Vec<MarkReaction> {
    vec![
        MarkReaction {
            mark: "body".into(),
            npc: String::new(),
            then: ReactionThen::Alarm,
        },
        MarkReaction {
            mark: "alarm".into(),
            npc: String::new(),
            then: ReactionThen::Investigate,
        },
        MarkReaction {
            mark: "dirty".into(),
            npc: "sally".into(),
            then: ReactionThen::Clean,
        },
        MarkReaction {
            mark: "broken_chair".into(),
            npc: "sally".into(),
            then: ReactionThen::Clean,
        },
    ]
}

/// Apply closed reactions for NPCs currently in `loc`. Returns alarm raised.
pub fn react_at(
    world: &mut WorldState,
    loc: Location,
    reactions: &[MarkReaction],
    rng: &mut impl Rng,
) -> bool {
    let marks = world.marks_at(loc);
    if marks.is_empty() {
        return false;
    }
    let mut alarm = false;
    let present: Vec<NpcId> = [NpcId::Dewr, NpcId::Sally, NpcId::Groll, NpcId::Dremis]
        .into_iter()
        .filter(|id| world.npc(*id).is_some_and(|n| n.alive && n.scene == loc))
        .collect();

    for npc in present {
        let slug = npc.slug();
        for rule in reactions {
            if !marks.iter().any(|m| m == &rule.mark) {
                continue;
            }
            if !rule.npc.is_empty() && rule.npc != slug {
                continue;
            }
            // Optional perception-ish roll for investigate/alarm (DC 10).
            let notice = matches!(rule.then, ReactionThen::Ignore) || rng.gen_range(1..=20) >= 8;
            if !notice {
                continue;
            }
            match rule.then {
                ReactionThen::Alarm => {
                    if let Some(rt) = world.npc_mut(npc) {
                        rt.stance.alarm = true;
                        rt.activity = Activity::Search;
                    }
                    world.add_mark(loc, "alarm");
                    alarm = true;
                }
                ReactionThen::Investigate => {
                    if let Some(rt) = world.npc_mut(npc) {
                        rt.activity = Activity::Search;
                    }
                }
                ReactionThen::Clean => {
                    if let Some(rt) = world.npc_mut(npc) {
                        rt.activity = Activity::Clean;
                    }
                    world.clear_mark(loc, &rule.mark);
                }
                ReactionThen::Ignore => {}
            }
        }
    }
    alarm
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[test]
    fn body_raises_alarm_for_present_npc() {
        let mut world = WorldState::default();
        world.ensure_presence();
        world.sally.scene = Location::MainHall;
        world.add_mark(Location::MainHall, "body");
        let mut rng = StdRng::seed_from_u64(2);
        let alarm = react_at(
            &mut world,
            Location::MainHall,
            &tavern_reactions(),
            &mut rng,
        );
        assert!(
            alarm
                || world.sally.stance.alarm
                || world
                    .marks_at(Location::MainHall)
                    .iter()
                    .any(|m| m == "alarm")
        );
    }
}
