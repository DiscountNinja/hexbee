//! Simple wander patrols — shared RPG rules.
//!
//! Units with a wander trait pick a random authored exit every tick.
//! Callers decide the clock (Blackfall: every 3 spent actions).

use std::collections::HashMap;

use rand::Rng;
use serde::{Deserialize, Serialize};

/// One mobile presence instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wanderer {
    pub instance_id: String,
    pub archetype_id: String,
    pub scene_id: String,
}

/// True when sheet traits/flags mark the unit as a wanderer.
pub fn sheet_wanders(traits: &[String], flags: &[String]) -> bool {
    let hit = |s: &str| {
        let l = s.to_lowercase();
        matches!(l.as_str(), "wander" | "wandering" | "patrol" | "patrolling")
    };
    traits.iter().any(|t| hit(t)) || flags.iter().any(|f| hit(f))
}

/// Move each wanderer once: uniform random exit from their current room, or stay if none.
///
/// Returns `(instance_id, from_scene, to_scene)` for every actual move.
/// `exits_for` returns owned exit ids (avoids tying the callback to `'static` slices).
pub fn tick_wanderers<R: Rng, F>(
    wanderers: &mut [Wanderer],
    mut exits_for: F,
    rng: &mut R,
) -> Vec<(String, String, String)>
where
    F: FnMut(&str) -> Vec<String>,
{
    let mut moves = Vec::new();
    for w in wanderers.iter_mut() {
        let exits = exits_for(&w.scene_id);
        if exits.is_empty() {
            continue;
        }
        let idx = rng.gen_range(0..exits.len());
        let to = exits[idx].clone();
        if to == w.scene_id {
            continue;
        }
        let from = w.scene_id.clone();
        w.scene_id = to.clone();
        moves.push((w.instance_id.clone(), from, to));
    }
    moves
}

/// Pack-wide instance ids from scene occupant lists (sorted scene order).
///
/// Archetypes that appear once stay unadorned; repeats become `Archetype#n`.
pub fn seed_placements_from_scenes(
    scenes: &[(String, Vec<String>)],
) -> HashMap<String, Wanderer> {
    let mut flat: Vec<(String, String)> = Vec::new();
    for (scene_id, occupants) in scenes {
        for arch in occupants {
            flat.push((scene_id.clone(), arch.clone()));
        }
    }
    let mut totals: HashMap<String, usize> = HashMap::new();
    for (_, arch) in &flat {
        *totals.entry(arch.clone()).or_insert(0) += 1;
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = HashMap::new();
    for (scene_id, arch) in flat {
        let total = totals.get(&arch).copied().unwrap_or(1);
        let n = seen.entry(arch.clone()).or_insert(0);
        *n += 1;
        let instance_id = if total > 1 {
            format!("{arch}#{}", *n)
        } else {
            arch.clone()
        };
        out.insert(
            instance_id.clone(),
            Wanderer {
                instance_id,
                archetype_id: arch,
                scene_id,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    #[test]
    fn sheet_wanders_flags() {
        assert!(sheet_wanders(&["wandering".into()], &[]));
        assert!(sheet_wanders(&[], &["wander".into()]));
        assert!(!sheet_wanders(&["dumb".into()], &["slow".into()]));
    }

    #[test]
    fn tick_stays_without_exits() {
        let mut w = [Wanderer {
            instance_id: "Ogre_patrol#1".into(),
            archetype_id: "Ogre_patrol".into(),
            scene_id: "DeadEnd".into(),
        }];
        let mut rng = StdRng::seed_from_u64(1);
        let moves = tick_wanderers(&mut w, |_| Vec::new(), &mut rng);
        assert!(moves.is_empty());
        assert_eq!(w[0].scene_id, "DeadEnd");
    }

    #[test]
    fn tick_picks_known_exit() {
        let mut w = [Wanderer {
            instance_id: "Ogre_patrol#1".into(),
            archetype_id: "Ogre_patrol".into(),
            scene_id: "Hall".into(),
        }];
        let exits = vec!["Bar".into(), "Cellar".into()];
        let mut rng = StdRng::seed_from_u64(42);
        let moves = tick_wanderers(&mut w, |sid| {
            if sid == "Hall" {
                exits.clone()
            } else {
                Vec::new()
            }
        }, &mut rng);
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].0, "Ogre_patrol#1");
        assert_eq!(moves[0].1, "Hall");
        assert!(exits.contains(&moves[0].2));
        assert_eq!(w[0].scene_id, moves[0].2);
    }

    #[test]
    fn seed_global_instance_ids() {
        let scenes = vec![
            ("Hall".into(), vec!["Ogre_patrol".into(), "Ogre_patrol".into()]),
            ("Bar".into(), vec!["Ogre_patrol".into()]),
            ("Dining".into(), vec!["queen".into()]),
        ];
        let places = seed_placements_from_scenes(&scenes);
        assert!(places.contains_key("Ogre_patrol#1"));
        assert!(places.contains_key("Ogre_patrol#2"));
        assert!(places.contains_key("Ogre_patrol#3"));
        assert!(places.contains_key("queen"));
        assert_eq!(places["Ogre_patrol#3"].scene_id, "Bar");
        assert_eq!(places["queen"].scene_id, "Dining");
    }
}
