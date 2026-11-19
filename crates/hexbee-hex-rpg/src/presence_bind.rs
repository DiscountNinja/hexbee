//! Bind a player line to a room occupant instance (shared RPG rules).

use crate::roster::{expand_occupant_instances, number_display_labels};

/// One resolved presence target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceTarget {
    pub instance_id: String,
    pub archetype_id: String,
    pub label: String,
}

/// Build the numbered cast for a room from archetype occupant ids.
pub fn presence_cast(
    occupant_ids: &[String],
    name_of: &dyn Fn(&str) -> String,
) -> Vec<PresenceTarget> {
    let instances = expand_occupant_instances(occupant_ids);
    let named: Vec<(String, String)> = instances
        .iter()
        .map(|(instance, arch)| (instance.clone(), name_of(arch)))
        .collect();
    number_display_labels(&named)
        .into_iter()
        .enumerate()
        .map(|(i, (instance_id, label))| PresenceTarget {
            instance_id,
            archetype_id: instances[i].1.clone(),
            label,
        })
        .collect()
}

/// Resolve a talk/fight line to one presence target in this room.
///
/// Matches numbered labels (`ogre 2`), bare names, and instance/archetype ids.
/// Undirected talk/fight (no subject) prefers `greeter` when present in the cast.
pub fn bind_presence_line(
    line: &str,
    cast: &[PresenceTarget],
    greeter: Option<&str>,
) -> Option<PresenceTarget> {
    if cast.is_empty() {
        return None;
    }
    let lower = line.to_lowercase();
    let subject = extract_subject(&lower);

    if let Some(subj) = subject {
        // Prefer exact numbered label match ("ogre soldier 2").
        for t in cast {
            if t.label.to_lowercase() == subj {
                return Some(t.clone());
            }
        }
        for t in cast {
            if t.instance_id.to_lowercase() == subj || t.archetype_id.to_lowercase() == subj {
                return Some(t.clone());
            }
        }
        // "ogre 2" / "patrol 1" — label contains subject tokens.
        for t in cast {
            let lab = t.label.to_lowercase();
            if lab.contains(&subj) || subj.split_whitespace().all(|w| lab.contains(w)) {
                return Some(t.clone());
            }
        }
        // First cast member whose archetype/name word appears.
        for t in cast {
            let arch = t.archetype_id.to_lowercase();
            let lab = t.label.to_lowercase();
            for word in subj.split_whitespace() {
                if word.len() < 3 {
                    continue;
                }
                if arch.contains(word) || lab.contains(word) {
                    return Some(t.clone());
                }
            }
        }
        return None;
    }

    // Undirected: greeter archetype, else first.
    if let Some(g) = greeter {
        if let Some(t) = cast.iter().find(|t| t.archetype_id == g || t.instance_id == g) {
            return Some(t.clone());
        }
    }
    cast.first().cloned()
}

fn extract_subject(lower: &str) -> Option<String> {
    let verbs = [
        "talk to ",
        "talk with ",
        "speak to ",
        "speak with ",
        "say to ",
        "ask ",
        "fight ",
        "attack ",
        "hit ",
        "strike ",
        "kill ",
    ];
    for v in verbs {
        if let Some(rest) = lower.strip_prefix(v) {
            let s = rest
                .trim()
                .trim_start_matches("the ")
                .trim_start_matches("a ")
                .trim_start_matches("an ")
                .trim();
            if !s.is_empty() && s != "someone" && s != "anybody" {
                return Some(s.to_string());
            }
            return None;
        }
    }
    // "say hello to ogre 2"
    if let Some(idx) = lower.find(" to ") {
        let s = lower[idx + 4..]
            .trim()
            .trim_start_matches("the ")
            .trim();
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hall_cast() -> Vec<PresenceTarget> {
        let ids = vec![
            "Ogre".into(),
            "Ogre".into(),
            "Ogre_patrol".into(),
            "Ogre_patrol".into(),
        ];
        presence_cast(&ids, &|arch| match arch {
            "Ogre" | "Ogre_patrol" => "Ogre Soldier".into(),
            other => other.into(),
        })
    }

    #[test]
    fn bind_ogre_2() {
        let cast = hall_cast();
        let t = bind_presence_line("talk to ogre soldier 2", &cast, Some("Ogre_patrol")).unwrap();
        assert_eq!(t.label, "Ogre Soldier 2");
        assert_eq!(t.instance_id, "Ogre#2");
    }

    #[test]
    fn bind_undirected_greeter() {
        let cast = hall_cast();
        let t = bind_presence_line("talk", &cast, Some("Ogre_patrol")).unwrap();
        assert_eq!(t.archetype_id, "Ogre_patrol");
        assert!(t.instance_id.starts_with("Ogre_patrol"));
    }

    #[test]
    fn bind_fight_patrol() {
        let cast = hall_cast();
        let t = bind_presence_line("fight ogre soldier 3", &cast, None).unwrap();
        assert_eq!(t.label, "Ogre Soldier 3");
    }
}
