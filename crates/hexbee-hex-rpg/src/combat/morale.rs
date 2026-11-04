//! Morale and faction join / collective flee.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const MORALE_MIN: i32 = -5;
pub const MORALE_MAX: i32 = 5;
pub const BREAK_FLOOR: i32 = -3;
pub const FLEE_FLOOR: i32 = -4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoraleState {
    pub score: i32,
    #[serde(default)]
    pub fleeing: bool,
    #[serde(default)]
    pub broken: bool,
    #[serde(default)]
    pub factions: Vec<String>,
}

impl Default for MoraleState {
    fn default() -> Self {
        Self {
            score: 0,
            fleeing: false,
            broken: false,
            factions: Vec::new(),
        }
    }
}

impl MoraleState {
    pub fn apply(&mut self, delta: i32) {
        self.score = (self.score + delta).clamp(MORALE_MIN, MORALE_MAX);
        if self.score <= FLEE_FLOOR {
            self.fleeing = true;
            self.broken = true;
        } else if self.score <= BREAK_FLOOR {
            self.broken = true;
        } else if self.score > BREAK_FLOOR {
            self.broken = false;
            if self.score > FLEE_FLOOR {
                self.fleeing = false;
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MoraleBoard {
    #[serde(default)]
    pub by_id: HashMap<String, MoraleState>,
}

impl MoraleBoard {
    pub fn get_mut(&mut self, id: &str) -> &mut MoraleState {
        self.by_id.entry(id.to_string()).or_default()
    }

    pub fn apply_event_deltas(&mut self, deltas: &[(String, i32)]) {
        for (id, d) in deltas {
            self.get_mut(id).apply(*d);
        }
    }

    /// Merge group morale when actors meet. If majority fleeing, all flee.
    pub fn merge_group(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let scores: Vec<i32> = ids
            .iter()
            .map(|id| self.get_mut(id).score)
            .collect();
        let fleeing_n = ids
            .iter()
            .filter(|id| self.get_mut(id).fleeing)
            .count();
        let mean = scores.iter().sum::<i32>() / scores.len() as i32;
        let herd_flee = fleeing_n * 2 >= ids.len(); // majority or tie → flee with the pack
        for id in ids {
            let m = self.get_mut(id);
            m.score = mean.clamp(MORALE_MIN, MORALE_MAX);
            if herd_flee {
                m.fleeing = true;
                m.broken = true;
            } else if mean > BREAK_FLOOR {
                // Fresh allies rally the routers.
                m.fleeing = false;
                m.broken = false;
            }
        }
    }

    /// Who joins a fight from offended faction tags.
    pub fn joiners_for_offense(
        &self,
        offended_factions: &[String],
        present: &[(String, Vec<String>)],
    ) -> Vec<String> {
        present
            .iter()
            .filter(|(_, tags)| tags.iter().any(|t| offended_factions.contains(t)))
            .map(|(id, _)| id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flee_threshold() {
        let mut m = MoraleState::default();
        m.apply(-4);
        assert!(m.fleeing);
    }

    #[test]
    fn five_flee_sweep_two() {
        let mut board = MoraleBoard::default();
        for i in 0..5 {
            let id = format!("g{i}");
            board.get_mut(&id).fleeing = true;
            board.get_mut(&id).score = -4;
        }
        board.get_mut("g5").score = 2;
        board.get_mut("g6").score = 2;
        let ids: Vec<_> = (0..7).map(|i| format!("g{i}")).collect();
        board.merge_group(&ids);
        assert!(board.get_mut("g5").fleeing);
        assert!(board.get_mut("g6").fleeing);
    }

    #[test]
    fn faction_joiners() {
        let board = MoraleBoard::default();
        let present = vec![
            ("bro1".into(), vec!["family_smith".into()]),
            ("patron".into(), vec!["crowd".into()]),
        ];
        let j = board.joiners_for_offense(&["family_smith".into()], &present);
        assert_eq!(j, vec!["bro1".to_string()]);
    }
}
