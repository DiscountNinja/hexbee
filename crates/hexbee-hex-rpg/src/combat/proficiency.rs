//! Weapon proficiency ranks → bonus die.

use rand::Rng;
use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum ProficiencyRank {
    #[default]
    Untrained,
    Novice,
    Trained,
    Adept,
    Expert,
    Master,
}

impl ProficiencyRank {
    pub fn die_faces(self) -> Option<u8> {
        match self {
            Self::Untrained => None,
            Self::Novice => Some(4),
            Self::Trained => Some(6),
            Self::Adept => Some(8),
            Self::Expert => Some(10),
            Self::Master => Some(12),
        }
    }

    pub fn roll<R: Rng>(self, rng: &mut R) -> i32 {
        match self.die_faces() {
            Some(f) => rng.gen_range(1..=f) as i32,
            None => 0,
        }
    }

    /// Soft vital-bias strength (0 = none).
    pub fn vital_bias(self) -> u8 {
        match self {
            Self::Untrained => 0,
            Self::Novice => 1,
            Self::Trained => 1,
            Self::Adept => 2,
            Self::Expert => 2,
            Self::Master => 3,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "untrained" | "none" => Some(Self::Untrained),
            "novice" => Some(Self::Novice),
            "trained" => Some(Self::Trained),
            "adept" => Some(Self::Adept),
            "expert" => Some(Self::Expert),
            "master" => Some(Self::Master),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_has_d12() {
        assert_eq!(ProficiencyRank::Master.die_faces(), Some(12));
        assert_eq!(ProficiencyRank::Untrained.die_faces(), None);
    }
}
