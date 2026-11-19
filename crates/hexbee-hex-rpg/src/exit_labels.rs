//! Exit labels for Ways out / `go`.
//!
//! Wire targets stay scene ids. Destinations with a scene `alias` (maze cells) show
//! their **room id** (H3, CB1) so a blind maze stays mappable — not local HM1/HM2
//! slots that renumber every room. Destinations without `alias` keep today's
//! name-or-id behavior (wire id).

use std::collections::HashMap;

use hexbee_store::SceneDef;

/// One visible exit: display label + underlying scene id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitLabel {
    pub label: String,
    pub target_id: String,
}

/// Build player-facing exit labels for `from`'s exits (secrets filtered by caller).
///
/// - Destination with `alias` → wire `target` id (room identity for maze mapping)
/// - No alias → wire `target` id
pub fn exit_display_labels(
    from: &SceneDef,
    scenes: &HashMap<String, SceneDef>,
    include_secret: bool,
) -> Vec<ExitLabel> {
    from.exits
        .iter()
        .filter(|e| include_secret || !e.is_secret())
        .map(|e| {
            let target_id = e.target().to_string();
            // Maze-aliased destinations (and everyone else): show the room id so
            // `go H7` names the cell you enter, not a local exit slot.
            let _alias = scenes.get(&target_id).and_then(|s| s.exit_alias());
            let label = target_id.clone();
            ExitLabel { label, target_id }
        })
        .collect()
}

/// Resolve a player dest (label or wire id) to the target scene id.
pub fn match_exit_label(labels: &[ExitLabel], dest: &str) -> Option<String> {
    let want = dest.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    labels
        .iter()
        .find(|e| e.label.eq_ignore_ascii_case(&want) || e.target_id.eq_ignore_ascii_case(&want))
        .or_else(|| {
            labels
                .iter()
                .find(|e| e.label.to_lowercase().contains(&want))
        })
        .map(|e| e.target_id.clone())
}

/// Sticky / look location line: maze rooms include the cell id.
pub fn location_display(scene: &SceneDef) -> String {
    let name = scene.name.trim();
    if scene.exit_alias().is_some() {
        if name.is_empty() || name.eq_ignore_ascii_case(&scene.id) {
            format!("📍 {}", scene.id)
        } else {
            format!("📍 {name} ({})", scene.id)
        }
    } else if name.is_empty() {
        format!("📍 {}", scene.id)
    } else {
        format!("📍 {name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_store::ExitDef;

    fn scene(id: &str, alias: &str) -> SceneDef {
        SceneDef {
            id: id.into(),
            name: id.into(),
            alias: alias.into(),
            description: String::new(),
            exits: vec![],
            props: vec![],
            main: None,
            occupants: vec![],
            flags: serde_json::json!({}),
        }
    }

    fn room_with_exits(id: &str, targets: &[&str]) -> SceneDef {
        let mut s = scene(id, "");
        s.exits = targets
            .iter()
            .map(|t| ExitDef::Simple((*t).into()))
            .collect();
        s
    }

    #[test]
    fn aliased_destinations_show_room_ids() {
        let mut scenes = HashMap::new();
        scenes.insert("H1".into(), scene("H1", "HM"));
        scenes.insert("H2".into(), scene("H2", "HM"));
        scenes.insert("Hall".into(), scene("Hall", ""));
        let from = room_with_exits("H3", &["H1", "Hall", "H2"]);
        let labels = exit_display_labels(&from, &scenes, true);
        assert_eq!(labels[0].label, "H1");
        assert_eq!(labels[1].label, "Hall");
        assert_eq!(labels[2].label, "H2");
        assert_eq!(match_exit_label(&labels, "h2").as_deref(), Some("H2"));
    }

    #[test]
    fn location_display_includes_maze_cell_id() {
        let mut maze = scene("H7", "HM");
        maze.name = "Hedge Maze".into();
        assert_eq!(location_display(&maze), "📍 Hedge Maze (H7)");
        let hall = scene("Hall", "");
        let mut hall = hall;
        hall.name = "Great Hall".into();
        assert_eq!(location_display(&hall), "📍 Great Hall");
    }

    #[test]
    fn secrets_can_be_hidden() {
        let mut scenes = HashMap::new();
        scenes.insert("Laundry".into(), scene("Laundry", ""));
        scenes.insert("H11".into(), scene("H11", "HM"));
        let mut from = room_with_exits("Hall", &["H11"]);
        from.exits.push(ExitDef::Full {
            target: "Laundry".into(),
            lock: None,
            secret: Some(hexbee_store::SecretDef {
                reveal: "pull curtain".into(),
                aliases: vec![],
            }),
        });
        let public = exit_display_labels(&from, &scenes, false);
        assert_eq!(public.len(), 1);
        assert_eq!(public[0].label, "H11");
        let all = exit_display_labels(&from, &scenes, true);
        assert_eq!(all.len(), 2);
    }
}
