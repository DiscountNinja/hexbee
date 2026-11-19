//! Hot-seat screen fog — keep antagonistic knowledge isolated.

use crate::state::{Location, TableMode, WorldState};

/// Shared fog policy using string scene ids (YAML graphs and Location keys).
pub fn needs_fog_gate_scenes(
    mode: TableMode,
    prev_actor: &str,
    next_actor: &str,
    prev_scene: &str,
    next_scene: &str,
) -> bool {
    if prev_actor == next_actor {
        return false;
    }
    match mode {
        TableMode::Pvp => true,
        TableMode::Pve => prev_scene != next_scene,
    }
}

/// Whether the next seat must clear the board before seeing their scene.
pub fn needs_fog_gate(
    mode: TableMode,
    prev_actor: &str,
    next_actor: &str,
    prev_scene: Location,
    next_scene: Location,
) -> bool {
    needs_fog_gate_scenes(
        mode,
        prev_actor,
        next_actor,
        prev_scene.display_name(),
        next_scene.display_name(),
    )
}

/// Convenience over world seat map + table mode.
pub fn needs_fog_gate_world(world: &WorldState, prev_actor: &str, next_actor: &str) -> bool {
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

    #[test]
    fn string_scenes_pve_and_pvp() {
        assert!(!needs_fog_gate_scenes(
            TableMode::Pve,
            "player1",
            "player1_b",
            "Hall",
            "Hall",
        ));
        assert!(needs_fog_gate_scenes(
            TableMode::Pve,
            "player1",
            "player2",
            "S",
            "Hall",
        ));
        assert!(needs_fog_gate_scenes(
            TableMode::Pvp,
            "player1",
            "player2",
            "Hall",
            "Hall",
        ));
    }
}
