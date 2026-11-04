//! Silent attacks and wake scope.

use serde::{Deserialize, Serialize};

use crate::weapons::{can_be_silent, Weapon};

use super::log::{CombatEvent, RoundLog};
use super::proficiency::ProficiencyRank;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeScope {
    Scene,
    GreaterWorld,
}

pub fn attempt_silent(
    weapon: Weapon,
    prof: ProficiencyRank,
    noise_threshold: u8,
    fortress_context: bool,
    log: &mut RoundLog,
) -> bool {
    if can_be_silent(weapon, prof) && weapon.profile().noise <= noise_threshold {
        return true;
    }
    let scope = if fortress_context {
        WakeScope::GreaterWorld
    } else {
        WakeScope::Scene
    };
    log.push(CombatEvent::Wake {
        scope: match scope {
            WakeScope::Scene => "scene".into(),
            WakeScope::GreaterWorld => "greater_world".into(),
        },
        reason: format!("noise from {}", weapon.display_name()),
    });
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trained_knife_can_be_silent() {
        let mut log = RoundLog::default();
        assert!(attempt_silent(
            Weapon::Knife,
            ProficiencyRank::Trained,
            2,
            false,
            &mut log
        ));
        assert!(log.events.is_empty());
    }

    #[test]
    fn warpick_wakes_scene() {
        let mut log = RoundLog::default();
        assert!(!attempt_silent(
            Weapon::WarPick,
            ProficiencyRank::Master,
            2,
            false,
            &mut log
        ));
        assert!(!log.events.is_empty());
    }
}
