//! Hot-seat screen fog — keep antagonistic knowledge isolated.

use crate::state::{Location, TableMode, WorldState};

/// Whether the next seat must clear the board before seeing their scene.
pub fn needs_fog_gate(
    mode: TableMode,
    prev_actor: &str,
    next_actor: &str,
    prev_scene: Location,
    next_scene: Location,
) -> bool {
    if prev_actor == next_actor {
        return false;
    }
    match mode {
        TableMode::Pvp => true,
        TableMode::Pve => prev_scene != next_scene,
    }
}

/// Convenience over world seat map + table mode.
pub fn needs_fog_gate_world(
    world: &WorldState,
    prev_actor: &str,
    next_actor: &str,
) -> bool {
    let prev_scene = world.seat_scene(prev_actor);
    let next_scene = world.seat_scene(next_actor);
    needs_fog_gate(
        world.table_mode,
        prev_actor,
        next_actor,
        prev_scene,
        next_scene,
    )
}

pub fn fog_gate_prompt() -> &'static str {
    "Press space to begin turn."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pvp_fogs_same_room() {
        assert!(needs_fog_gate(
            TableMode::Pvp,
            "pc",
            "mira",
            Location::MainHall,
            Location::MainHall,
        ));
    }

    #[test]
    fn pve_same_room_no_fog() {
        assert!(!needs_fog_gate(
            TableMode::Pve,
            "pc",
            "mira",
            Location::MainHall,
            Location::MainHall,
        ));
    }

    #[test]
    fn pve_different_room_fogs() {
        assert!(needs_fog_gate(
            TableMode::Pve,
            "pc",
            "mira",
            Location::MainHall,
            Location::Kitchen,
        ));
    }
}
