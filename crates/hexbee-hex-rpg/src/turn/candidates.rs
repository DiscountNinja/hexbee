//! Build the closed SceneBind candidate list from a presence list.

use std::collections::HashSet;

use crate::organs::{SceneCandidate, SceneKind};

/// Dedupe `(id, label, kind)` entries into [`SceneCandidate`]s. The longer label wins on a repeat id.
/// With `room_label`, append the closed `room` candidate unless an entry already used that id.
pub fn candidates_from_presence<I, A, B>(entries: I, room_label: Option<&str>) -> Vec<SceneCandidate>
where
    I: IntoIterator<Item = (A, B, SceneKind)>,
    A: Into<String>,
    B: Into<String>,
{
    let mut out: Vec<SceneCandidate> = Vec::new();
    let mut seen = HashSet::new();
    for (id, label, kind) in entries {
        let id = id.into();
        let label = label.into();
        if seen.insert(id.clone()) {
            out.push(SceneCandidate { id, kind, label });
        } else if let Some(c) = out.iter_mut().find(|c| c.id == id) {
            if label.len() > c.label.len() {
                c.label = label;
            }
        }
    }
    if let Some(label) = room_label {
        if seen.insert("room".into()) {
            out.push(SceneCandidate {
                id: "room".into(),
                kind: SceneKind::Place,
                label: label.to_string(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupes_and_adds_room() {
        let list = candidates_from_presence(
            [
                ("guard", "Guard", SceneKind::Character),
                ("guard", "Guard captain", SceneKind::Character),
                ("door", "iron door", SceneKind::Object),
            ],
            Some("Hall (the room)"),
        );
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].label, "Guard captain");
        assert_eq!(list[2].id, "room");
        assert_eq!(list[2].kind, SceneKind::Place);
    }

    #[test]
    fn no_room_when_not_asked() {
        let list = candidates_from_presence([("a", "A", SceneKind::Object)], None);
        assert_eq!(list.len(), 1);
    }
}
