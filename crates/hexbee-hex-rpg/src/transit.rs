//! Enter / leave narration when cast crosses the acting seat's doorway.

use crate::activity::PresenceDelta;
use crate::organs::format_narrator_line;
use crate::state::{Location, NpcId};

/// Template Narrator lines for presence deltas that touch `viewer_room`.
pub fn narrate_presence_deltas(viewer_room: Location, deltas: &[PresenceDelta]) -> Vec<String> {
    let mut lines = Vec::new();
    for d in deltas {
        if d.to == viewer_room && d.from != viewer_room {
            lines.push(format_narrator_line(&enter_line(d.npc, d.to)));
        } else if d.from == viewer_room && d.to != viewer_room {
            lines.push(format_narrator_line(&leave_line(d.npc, d.to)));
        }
    }
    lines
}

fn enter_line(npc: NpcId, to: Location) -> String {
    match npc {
        NpcId::Sally => match to {
            Location::MainHall => "Sally slips back into the hall with a tray.".into(),
            Location::Kitchen => {
                "Sally pushes into the kitchen, apron already dusty with flour.".into()
            }
            _ => format!("Sally steps into the {}.", to.display_name()),
        },
        NpcId::Dewr => format!("Dewr slouches into the {}.", to.display_name()),
        NpcId::Groll => format!("The cloaked figure drifts into the {}.", to.display_name()),
        NpcId::Dremis => format!("A heavy presence fills the {}.", to.display_name()),
        other => format!(
            "{} arrives in the {}.",
            other.display_name(),
            to.display_name()
        ),
    }
}

fn leave_line(npc: NpcId, toward: Location) -> String {
    match npc {
        NpcId::Sally => format!("Sally heads toward the {}.", toward.display_name()),
        NpcId::Dewr => format!("Dewr pads off toward the {}.", toward.display_name()),
        NpcId::Groll => format!("The cloak slips away toward the {}.", toward.display_name()),
        NpcId::Dremis => format!(
            "The weight in the room eases as he withdraws toward the {}.",
            toward.display_name()
        ),
        other => format!(
            "{} leaves toward the {}.",
            other.display_name(),
            toward.display_name()
        ),
    }
}

/// Soft creature enter/leave (e.g. kitty).
pub fn narrate_soft_transit(name: &str, entered: bool, room: Location) -> String {
    if entered {
        format_narrator_line(&format!(
            "The {name} pads into the {}.",
            room.display_name()
        ))
    } else {
        format_narrator_line(&format!(
            "The {name} slips away from the {}.",
            room.display_name()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::{Activity, PresenceDelta};

    #[test]
    fn enter_and_leave_emit_lines() {
        let deltas = vec![
            PresenceDelta {
                npc: NpcId::Sally,
                from: Location::Kitchen,
                to: Location::MainHall,
                activity: Activity::Serve,
            },
            PresenceDelta {
                npc: NpcId::Groll,
                from: Location::MainHall,
                to: Location::Upstairs,
                activity: Activity::Move,
            },
        ];
        let lines = narrate_presence_deltas(Location::MainHall, &deltas);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("Sally") || lines[0].contains("tray"));
        assert!(
            lines[1].contains("cloak") || lines[1].contains("Groll") || lines[1].contains("slips")
        );
    }
}
