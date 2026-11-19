//! Closed NPC activity bag — program picks with weighted RNG; no LLM.

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::state::{Location, NpcId, WorldState};

/// What an NPC is doing this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    #[default]
    Idle,
    Move,
    Loot,
    Inspect,
    Search,
    Work,
    Clean,
    Nap,
    Hunt,
    Cook,
    Serve,
    Wander,
}

impl Activity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Move => "move",
            Self::Loot => "loot",
            Self::Inspect => "inspect",
            Self::Search => "search",
            Self::Work => "work",
            Self::Clean => "clean",
            Self::Nap => "nap",
            Self::Hunt => "hunt",
            Self::Cook => "cook",
            Self::Serve => "serve",
            Self::Wander => "wander",
        }
    }
}

/// Stance / grant bits that bias the activity bag.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActorStance {
    #[serde(default)]
    pub follow_pc: bool,
    #[serde(default)]
    pub alarm: bool,
}

/// One applied presence change from a tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceDelta {
    pub npc: NpcId,
    pub from: Location,
    pub to: Location,
    pub activity: Activity,
}

fn role_weights(npc: NpcId, stance: &ActorStance, marks_here: &[String]) -> Vec<(Activity, u32)> {
    let mut w = Vec::new();
    if stance.alarm || marks_here.iter().any(|m| m == "alarm" || m == "body") {
        w.push((Activity::Search, 8));
        w.push((Activity::Move, 4));
        w.push((Activity::Inspect, 3));
        return w;
    }
    if stance.follow_pc {
        w.push((Activity::Move, 10));
        w.push((Activity::Idle, 2));
        return w;
    }
    match npc {
        NpcId::Sally => {
            w.push((Activity::Work, 4));
            w.push((Activity::Serve, 4));
            w.push((Activity::Clean, 3));
            w.push((Activity::Cook, 2));
            w.push((Activity::Move, 2));
            w.push((Activity::Idle, 2));
        }
        NpcId::Dewr => {
            w.push((Activity::Work, 5));
            w.push((Activity::Idle, 4));
            w.push((Activity::Inspect, 2));
            w.push((Activity::Move, 1));
        }
        NpcId::Groll => {
            w.push((Activity::Idle, 6));
            w.push((Activity::Inspect, 2));
            w.push((Activity::Move, 1));
        }
        NpcId::Dremis => {
            w.push((Activity::Idle, 7));
            w.push((Activity::Inspect, 2));
            w.push((Activity::Search, 1));
        }
        NpcId::Patron | NpcId::Goblin => {
            w.push((Activity::Idle, 5));
            w.push((Activity::Wander, 3));
            w.push((Activity::Move, 2));
        }
    }
    if marks_here
        .iter()
        .any(|m| m == "dirty" || m == "broken_chair")
        && matches!(npc, NpcId::Sally)
    {
        w.push((Activity::Clean, 6));
    }
    w
}

fn pick_weighted(weights: &[(Activity, u32)], rng: &mut impl Rng) -> Activity {
    let total: u32 = weights.iter().map(|(_, n)| *n).sum();
    if total == 0 {
        return Activity::Idle;
    }
    let mut roll = rng.gen_range(0..total);
    for (act, n) in weights {
        if roll < *n {
            return *act;
        }
        roll -= *n;
    }
    Activity::Idle
}

fn neighbor_rooms(here: Location) -> Vec<Location> {
    match here {
        Location::Outside => vec![Location::MainHall],
        Location::MainHall => vec![
            Location::Outside,
            Location::Kitchen,
            Location::Upstairs,
            Location::StorageRoom,
        ],
        Location::Kitchen => vec![Location::MainHall],
        Location::Upstairs => vec![Location::MainHall],
        Location::StorageRoom => vec![Location::MainHall],
    }
}

fn serve_destination(here: Location) -> Location {
    match here {
        Location::Kitchen => Location::MainHall,
        Location::MainHall => Location::Kitchen,
        other => other,
    }
}

/// Default home room for a quest NPC (tavern canon).
pub fn home_for(npc: NpcId) -> Location {
    match npc {
        NpcId::Dewr => Location::Outside,
        NpcId::Sally | NpcId::Groll | NpcId::Patron | NpcId::Goblin => Location::MainHall,
        NpcId::Dremis => Location::StorageRoom,
    }
}

/// Porch is Dewr-only; sealed storage is Dremis-only. Others stay in open tavern rooms.
pub fn npc_may_occupy(npc: NpcId, loc: Location) -> bool {
    match loc {
        Location::Outside => matches!(npc, NpcId::Dewr),
        Location::StorageRoom => matches!(npc, NpcId::Dremis),
        Location::MainHall | Location::Kitchen | Location::Upstairs => true,
    }
}

fn allowed_neighbors(npc: NpcId, here: Location) -> Vec<Location> {
    neighbor_rooms(here)
        .into_iter()
        .filter(|loc| npc_may_occupy(npc, *loc))
        .collect()
}

/// Advance one NPC: pick activity, maybe move. Returns a delta when scene changes.
pub fn tick_npc(world: &mut WorldState, npc: NpcId, rng: &mut impl Rng) -> Option<PresenceDelta> {
    let (scene, stance, alive) = {
        let rt = world.npc_mut(npc)?;
        if !rt.alive {
            return None;
        }
        (rt.scene, rt.stance.clone(), rt.alive)
    };
    if !alive {
        return None;
    }
    let from = scene;

    // Rescue illegal occupancy (e.g. Groll wandered onto the porch).
    if !npc_may_occupy(npc, from) {
        let to = home_for(npc);
        if let Some(rt) = world.npc_mut(npc) {
            rt.activity = Activity::Move;
            rt.scene = to;
        }
        return Some(PresenceDelta {
            npc,
            from,
            to,
            activity: Activity::Move,
        });
    }

    let marks = world.marks_at(scene);
    let weights = role_weights(npc, &stance, &marks);
    let activity = pick_weighted(&weights, rng);
    let mut to = from;

    // Follow grant: always close the gap before other activity flavor.
    if stance.follow_pc && from != world.location {
        to = world.location;
        if let Some(rt) = world.npc_mut(npc) {
            rt.activity = Activity::Move;
            rt.scene = to;
        }
        return Some(PresenceDelta {
            npc,
            from,
            to,
            activity: Activity::Move,
        });
    }

    match activity {
        Activity::Move | Activity::Wander => {
            let opts = allowed_neighbors(npc, from);
            if !opts.is_empty() {
                let dest = opts[rng.gen_range(0..opts.len())];
                // Soft bias: stay near home unless wandering.
                if activity == Activity::Wander || rng.gen_bool(0.45) {
                    to = dest;
                } else if rng.gen_bool(0.2) {
                    let home = home_for(npc);
                    if npc_may_occupy(npc, home) {
                        to = home;
                    }
                }
            }
        }
        Activity::Serve => {
            let dest = serve_destination(from);
            if npc_may_occupy(npc, dest) {
                to = dest;
            }
        }
        Activity::Clean => {
            world.clear_mark(scene, "dirty");
        }
        Activity::Search | Activity::Inspect => {
            if marks.iter().any(|m| m == "body" || m == "alarm") {
                if let Some(rt) = world.npc_mut(npc) {
                    rt.stance.alarm = true;
                }
            }
        }
        _ => {}
    }

    if !npc_may_occupy(npc, to) {
        to = from;
    }

    if let Some(rt) = world.npc_mut(npc) {
        rt.activity = activity;
        rt.scene = to;
    }

    if to != from {
        Some(PresenceDelta {
            npc,
            from,
            to,
            activity,
        })
    } else {
        None
    }
}

/// Grant `follow_pc` when attitude is maxed (+2). Program grant, not LLM.
pub fn maybe_grant_quest_follow(world: &mut WorldState, npc: NpcId) -> bool {
    let slug = npc.slug();
    if world.attitude_toward(slug) < 2 {
        return false;
    }
    let Some(rt) = world.npc_mut(npc) else {
        return false;
    };
    if rt.stance.follow_pc {
        return false;
    }
    rt.stance.follow_pc = true;
    true
}

/// Tick all living quest NPCs once. Returns presence deltas (moves).
pub fn tick_all_quest_npcs(world: &mut WorldState, rng: &mut impl Rng) -> Vec<PresenceDelta> {
    let ids = [NpcId::Dewr, NpcId::Sally, NpcId::Groll, NpcId::Dremis];
    let mut out = Vec::new();
    for id in ids {
        if let Some(d) = tick_npc(world, id, rng) {
            out.push(d);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[test]
    fn sally_can_leave_hall_on_serve() {
        let mut world = WorldState::default();
        world.ensure_presence();
        assert_eq!(world.sally.scene, Location::MainHall);
        let mut rng = StdRng::seed_from_u64(7);
        // Force enough ticks that Serve/Move likely fires.
        let mut moved = false;
        for _ in 0..40 {
            if let Some(d) = tick_npc(&mut world, NpcId::Sally, &mut rng) {
                if d.npc == NpcId::Sally {
                    moved = true;
                    break;
                }
            }
        }
        assert!(moved || world.sally.activity != Activity::Idle);
    }

    #[test]
    fn follow_pc_moves_toward_player() {
        let mut world = WorldState::default();
        world.ensure_presence();
        world.location = Location::Kitchen;
        world.sally.stance.follow_pc = true;
        world.sally.scene = Location::MainHall;
        let mut rng = StdRng::seed_from_u64(1);
        let d = tick_npc(&mut world, NpcId::Sally, &mut rng);
        assert!(d.is_some());
        assert_eq!(world.sally.scene, Location::Kitchen);
    }

    #[test]
    fn attitude_max_grants_quest_follow() {
        let mut world = WorldState::default();
        world.ensure_presence();
        assert!(!maybe_grant_quest_follow(&mut world, NpcId::Sally));
        world
            .situation
            .apply(crate::worlds::SituationKnob::Attitude {
                npc: "sally".into(),
                delta: 2,
            });
        assert!(maybe_grant_quest_follow(&mut world, NpcId::Sally));
        assert!(world.sally.stance.follow_pc);
    }

    #[test]
    fn occupancy_porch_and_storage_locked() {
        assert!(npc_may_occupy(NpcId::Dewr, Location::Outside));
        assert!(!npc_may_occupy(NpcId::Groll, Location::Outside));
        assert!(!npc_may_occupy(NpcId::Sally, Location::Outside));
        assert!(npc_may_occupy(NpcId::Dremis, Location::StorageRoom));
        assert!(!npc_may_occupy(NpcId::Groll, Location::StorageRoom));
        assert!(!npc_may_occupy(NpcId::Dewr, Location::StorageRoom));
        assert!(!npc_may_occupy(NpcId::Sally, Location::StorageRoom));
    }

    #[test]
    fn groll_outside_ejected_to_hall_on_tick() {
        let mut world = WorldState::default();
        world.ensure_presence();
        world.groll.scene = Location::Outside;
        let mut rng = StdRng::seed_from_u64(3);
        let d = tick_npc(&mut world, NpcId::Groll, &mut rng).expect("rescue delta");
        assert_eq!(d.from, Location::Outside);
        assert_eq!(d.to, Location::MainHall);
        assert_eq!(world.groll.scene, Location::MainHall);
    }

    #[test]
    fn groll_never_moves_to_outside_or_storage() {
        let mut world = WorldState::default();
        world.ensure_presence();
        world.groll.scene = Location::MainHall;
        let mut rng = StdRng::seed_from_u64(99);
        for _ in 0..200 {
            let _ = tick_npc(&mut world, NpcId::Groll, &mut rng);
            assert_ne!(world.groll.scene, Location::Outside);
            assert_ne!(world.groll.scene, Location::StorageRoom);
        }
    }

    #[test]
    fn sally_never_enters_storage() {
        let mut world = WorldState::default();
        world.ensure_presence();
        world.sally.scene = Location::MainHall;
        let mut rng = StdRng::seed_from_u64(42);
        for _ in 0..200 {
            let _ = tick_npc(&mut world, NpcId::Sally, &mut rng);
            assert_ne!(world.sally.scene, Location::StorageRoom);
            assert_ne!(world.sally.scene, Location::Outside);
        }
    }

    #[test]
    fn dremis_may_remain_in_storage() {
        let mut world = WorldState::default();
        world.ensure_presence();
        assert_eq!(world.dremis.scene, Location::StorageRoom);
        let mut rng = StdRng::seed_from_u64(5);
        for _ in 0..40 {
            let _ = tick_npc(&mut world, NpcId::Dremis, &mut rng);
        }
        assert_eq!(world.dremis.scene, Location::StorageRoom);
    }
}
