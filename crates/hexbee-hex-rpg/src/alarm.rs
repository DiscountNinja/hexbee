//! Alarm / body-found Int check and VIP protect pathing — shared RPG.

use std::collections::{HashMap, HashSet, VecDeque};

use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::skills::ability_mod;

/// Default DC for noticing a corpse or loud disturbance.
pub const ALARM_INT_DC: i32 = 12;

/// Protect VIP for this many spent actions after a successful alarm Int.
pub const PROTECT_ROUNDS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectState {
    pub vip_archetype: String,
    pub saferoom_id: String,
    pub rounds_left: u32,
}

impl ProtectState {
    pub fn start(vip_archetype: impl Into<String>, saferoom_id: impl Into<String>) -> Self {
        Self {
            vip_archetype: vip_archetype.into(),
            saferoom_id: saferoom_id.into(),
            rounds_left: PROTECT_ROUNDS,
        }
    }

    /// Decrement after one spent-action protect tick. Returns true while still active.
    pub fn tick(&mut self) -> bool {
        if self.rounds_left == 0 {
            return false;
        }
        self.rounds_left = self.rounds_left.saturating_sub(1);
        self.rounds_left > 0
    }

    pub fn active(&self) -> bool {
        self.rounds_left > 0
    }
}

/// Scene YAML `flags.saferoom` / `safe_room` (bool or truthy string).
pub fn scene_is_saferoom(flags: &Value) -> bool {
    flag_truthy(flags, "saferoom") || flag_truthy(flags, "safe_room")
}

fn flag_truthy(flags: &Value, key: &str) -> bool {
    match flags.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => {
            let l = s.to_lowercase();
            matches!(l.as_str(), "true" | "1" | "yes" | "saferoom" | "safe")
        }
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

/// First saferoom id from `(scene_id, flags)` pairs (stable sort by id).
pub fn pick_saferoom(scenes: &[(String, Value)]) -> Option<String> {
    let mut ids: Vec<String> = scenes
        .iter()
        .filter(|(_, f)| scene_is_saferoom(f))
        .map(|(id, _)| id.clone())
        .collect();
    ids.sort();
    ids.into_iter().next()
}

/// Sheet trait/flag `vip`.
pub fn sheet_is_vip(traits: &[String], flags: &[String]) -> bool {
    let hit = |s: &str| s.eq_ignore_ascii_case("vip");
    traits.iter().any(|t| hit(t)) || flags.iter().any(|f| hit(f))
}

fn score_from_stats(stats: &Value, key: &str, default: i32) -> i32 {
    stats
        .get(key)
        .or_else(|| stats.get(&key.to_uppercase()))
        .and_then(|v| v.as_i64())
        .map(|n| n as i32)
        .unwrap_or(default)
}

/// d20 + Int mod vs DC. Returns (success, roll, total).
pub fn alarm_int_check<R: Rng>(stats: &Value, dc: i32, rng: &mut R) -> (bool, i32, i32) {
    let int_score = score_from_stats(stats, "int", 10);
    let bonus = ability_mod(int_score);
    let roll = rng.gen_range(1..=20);
    let total = roll + bonus;
    (total >= dc, roll, total)
}

/// BFS next hop from `from` toward `goal` using authored exits. None if already there or unreachable.
pub fn step_toward(
    from: &str,
    goal: &str,
    exits_for: &HashMap<String, Vec<String>>,
) -> Option<String> {
    if from == goal {
        return None;
    }
    let mut prev: HashMap<String, String> = HashMap::new();
    let mut q = VecDeque::new();
    let mut seen = HashSet::new();
    q.push_back(from.to_string());
    seen.insert(from.to_string());
    while let Some(cur) = q.pop_front() {
        let Some(exits) = exits_for.get(&cur) else {
            continue;
        };
        for next in exits {
            if seen.contains(next) {
                continue;
            }
            seen.insert(next.clone());
            prev.insert(next.clone(), cur.clone());
            if next == goal {
                // Walk back to the hop out of `from`.
                let mut step = next.clone();
                while let Some(p) = prev.get(&step) {
                    if p == from {
                        return Some(step);
                    }
                    step = p.clone();
                }
                return Some(next.clone());
            }
            q.push_back(next.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use serde_json::json;

    #[test]
    fn saferoom_flag_parse() {
        assert!(scene_is_saferoom(&json!({"saferoom": true})));
        assert!(scene_is_saferoom(&json!({"safe_room": true})));
        assert!(!scene_is_saferoom(&json!({})));
        assert!(!scene_is_saferoom(&json!({"saferoom": false})));
    }

    #[test]
    fn pick_first_saferoom() {
        let scenes = vec![
            ("Dining".into(), json!({})),
            ("Throneroom".into(), json!({"saferoom": true})),
            ("Cellar".into(), json!({})),
        ];
        assert_eq!(pick_saferoom(&scenes).as_deref(), Some("Throneroom"));
    }

    #[test]
    fn step_toward_one_hop() {
        let mut exits = HashMap::new();
        exits.insert("Hall".into(), vec!["Bar".into(), "Cellar".into()]);
        exits.insert("Bar".into(), vec!["Hall".into()]);
        exits.insert("Cellar".into(), vec!["Hall".into()]);
        assert_eq!(
            step_toward("Hall", "Cellar", &exits).as_deref(),
            Some("Cellar")
        );
        assert_eq!(step_toward("Cellar", "Cellar", &exits), None);
    }

    #[test]
    fn step_toward_two_hops() {
        let mut exits = HashMap::new();
        exits.insert("A".into(), vec!["B".into()]);
        exits.insert("B".into(), vec!["A".into(), "C".into()]);
        exits.insert("C".into(), vec!["B".into()]);
        assert_eq!(step_toward("A", "C", &exits).as_deref(), Some("B"));
    }

    #[test]
    fn protect_ticks_down() {
        let mut p = ProtectState::start("queen", "Throneroom");
        assert!(p.active());
        assert!(p.tick());
        assert!(p.tick());
        assert!(!p.tick());
        assert!(!p.active());
    }

    #[test]
    fn int_check_uses_stats() {
        let mut rng = StdRng::seed_from_u64(7);
        let (ok, roll, total) = alarm_int_check(&json!({"int": 18}), 5, &mut rng);
        assert!(ok);
        assert!(roll >= 1 && roll <= 20);
        assert_eq!(total, roll + 4);
    }

    #[test]
    fn vip_trait() {
        assert!(sheet_is_vip(&["vip".into()], &[]));
        assert!(sheet_is_vip(&[], &["VIP".into()]));
        assert!(!sheet_is_vip(&["drunk".into()], &[]));
    }
}
