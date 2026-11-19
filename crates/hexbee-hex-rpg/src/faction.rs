//! Faction sides and attentiveness — shared RPG rules.

use hexbee_store::ActorSheet;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Faction {
    Protagonist,
    Antagonist,
    Neutral,
}

/// Parse `relationships` object keys or a string value.
pub fn faction_from_relationships(rel: &Value) -> Faction {
    let hit = |s: &str| {
        let l = s.trim().to_lowercase();
        if l == "protagonist" || l == "protag" {
            Some(Faction::Protagonist)
        } else if l == "antagonist" || l == "antag" {
            Some(Faction::Antagonist)
        } else {
            None
        }
    };
    match rel {
        Value::String(s) => hit(s).unwrap_or(Faction::Neutral),
        Value::Object(map) => {
            for k in map.keys() {
                if let Some(f) = hit(k) {
                    return f;
                }
            }
            for v in map.values() {
                if let Value::String(s) = v {
                    if let Some(f) = hit(s) {
                        return f;
                    }
                }
            }
            Faction::Neutral
        }
        Value::Array(arr) => {
            for v in arr {
                if let Value::String(s) = v {
                    if let Some(f) = hit(s) {
                        return f;
                    }
                }
            }
            Faction::Neutral
        }
        _ => Faction::Neutral,
    }
}

pub fn sheet_faction(sheet: &ActorSheet) -> Faction {
    faction_from_relationships(&sheet.relationships)
}

pub fn factions_hostile(a: Faction, b: Faction) -> bool {
    matches!(
        (a, b),
        (Faction::Protagonist, Faction::Antagonist)
            | (Faction::Antagonist, Faction::Protagonist)
    )
}

/// False when the unit is asleep, working, or otherwise busy.
pub fn sheet_attentive(traits: &[String], flags: &[String]) -> bool {
    let busy = |s: &str| {
        matches!(
            s.to_lowercase().as_str(),
            "asleep" | "sleeping" | "working" | "busy" | "distracted"
        )
    };
    !traits.iter().any(|t| busy(t)) && !flags.iter().any(|f| busy(f))
}

/// NPC that can participate in attack-on-sight (caller still checks opposing faction).
pub fn is_aos_attacker(sheet: &ActorSheet) -> bool {
    !sheet.player_controllable && sheet_faction(sheet) != Faction::Neutral
}

/// Merge sheet flags with runtime overrides (wake strips asleep, etc.).
pub fn effective_flags(sheet_flags: &[String], runtime: Option<&[String]>) -> Vec<String> {
    runtime
        .map(|r| r.to_vec())
        .unwrap_or_else(|| sheet_flags.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn relationships_case_insensitive() {
        assert_eq!(
            faction_from_relationships(&json!({"Antagonist": true})),
            Faction::Antagonist
        );
        assert_eq!(
            faction_from_relationships(&json!("protagonist")),
            Faction::Protagonist
        );
        assert_eq!(faction_from_relationships(&json!({})), Faction::Neutral);
    }

    #[test]
    fn hostility_only_opposing() {
        assert!(factions_hostile(
            Faction::Protagonist,
            Faction::Antagonist
        ));
        assert!(!factions_hostile(Faction::Protagonist, Faction::Neutral));
        assert!(!factions_hostile(Faction::Protagonist, Faction::Protagonist));
    }

    #[test]
    fn attentive_skips_asleep() {
        assert!(!sheet_attentive(&["asleep".into()], &[]));
        assert!(!sheet_attentive(&[], &["busy".into()]));
        assert!(sheet_attentive(&["dumb".into()], &["slow".into()]));
    }
}
