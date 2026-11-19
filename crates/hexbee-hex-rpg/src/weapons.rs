//! Weapons — enum for sheets plus combat profiles (die, mechanisms, range type).

use serde::{Deserialize, Serialize};

use crate::combat::distance::MeleeRangeType;
use crate::combat::mechanism::DamageMechanism;
use crate::combat::proficiency::ProficiencyRank;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Weapon {
    Knife,
    Mace,
    /// Oversized club — crush, long reach (ogre arms).
    GiantClub,
    BattleAxe,
    RoyalSword,
    Spear,
    WarPick,
    Hammer,
    Bow,
    /// Soft room prop — short crush (stool, mug, …).
    ImprovisedBlunt,
    /// Soft room prop — short cut (glass, shard, …).
    ImprovisedSharp,
    /// Soft room prop — long crush (broom, pole, …).
    ImprovisedReach,
    None,
}

impl Weapon {
    pub fn display_name(self) -> &'static str {
        match self {
            Weapon::Knife => "knife",
            Weapon::Mace => "mace",
            Weapon::GiantClub => "giant club",
            Weapon::BattleAxe => "battle axe",
            Weapon::RoyalSword => "royal sword",
            Weapon::Spear => "spear",
            Weapon::WarPick => "warpick",
            Weapon::Hammer => "hammer",
            Weapon::Bow => "bow",
            Weapon::ImprovisedBlunt => "improvised blunt",
            Weapon::ImprovisedSharp => "improvised sharp",
            Weapon::ImprovisedReach => "improvised reach",
            Weapon::None => "unarmed",
        }
    }

    pub fn is_improvised(self) -> bool {
        matches!(
            self,
            Weapon::ImprovisedBlunt | Weapon::ImprovisedSharp | Weapon::ImprovisedReach
        )
    }

    /// Max soft-weapon uses before the prop breaks.
    pub fn improvised_max_uses(self) -> u32 {
        match self {
            Weapon::ImprovisedSharp => 1,
            Weapon::ImprovisedBlunt | Weapon::ImprovisedReach => 2,
            _ => 0,
        }
    }

    pub fn improvised_kind_tag(self) -> &'static str {
        match self {
            Weapon::ImprovisedBlunt => "blunt",
            Weapon::ImprovisedSharp => "sharp",
            Weapon::ImprovisedReach => "reach",
            _ => "none",
        }
    }

    pub fn profile(self) -> WeaponProfile {
        match self {
            Weapon::Knife => WeaponProfile {
                die: 4,
                mechanisms: vec![DamageMechanism::Cut, DamageMechanism::Stab],
                range: MeleeRangeType::Short,
                finesse: true,
                force: false,
                quiet: true,
                crushing: false,
                shallow: true,
                noise: 1,
                ranged: false,
            },
            Weapon::Mace => WeaponProfile {
                die: 8,
                mechanisms: vec![DamageMechanism::Crush],
                range: MeleeRangeType::Medium,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 3,
                ranged: false,
            },
            Weapon::GiantClub => WeaponProfile {
                die: 10,
                mechanisms: vec![DamageMechanism::Crush],
                range: MeleeRangeType::Long,
                finesse: false,
                force: true,
                quiet: false,
                crushing: true,
                shallow: false,
                noise: 4,
                ranged: false,
            },
            Weapon::Hammer => WeaponProfile {
                die: 8,
                mechanisms: vec![DamageMechanism::Crush],
                range: MeleeRangeType::Medium,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 3,
                ranged: false,
            },
            Weapon::BattleAxe => WeaponProfile {
                die: 10,
                mechanisms: vec![DamageMechanism::Cut, DamageMechanism::Crush],
                range: MeleeRangeType::Medium,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 4,
                ranged: false,
            },
            Weapon::RoyalSword => WeaponProfile {
                die: 8,
                mechanisms: vec![DamageMechanism::Cut, DamageMechanism::Stab],
                range: MeleeRangeType::Medium,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 3,
                ranged: false,
            },
            Weapon::Spear => WeaponProfile {
                die: 8,
                mechanisms: vec![DamageMechanism::Stab, DamageMechanism::Penetrate],
                range: MeleeRangeType::Long,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 2,
                ranged: false,
            },
            Weapon::WarPick => WeaponProfile {
                die: 12,
                mechanisms: vec![DamageMechanism::Crush, DamageMechanism::Penetrate],
                range: MeleeRangeType::Medium,
                finesse: false,
                force: true,
                quiet: false,
                crushing: true,
                shallow: false,
                noise: 5,
                ranged: false,
            },
            Weapon::Bow => WeaponProfile {
                die: 6,
                mechanisms: vec![DamageMechanism::Penetrate],
                range: MeleeRangeType::Short, // unused for melee compare
                finesse: true,
                force: false,
                quiet: true,
                crushing: false,
                shallow: false,
                noise: 1,
                ranged: true,
            },
            Weapon::ImprovisedBlunt => WeaponProfile {
                die: 6,
                mechanisms: vec![DamageMechanism::Crush],
                range: MeleeRangeType::Short,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 3,
                ranged: false,
            },
            Weapon::ImprovisedSharp => WeaponProfile {
                die: 4,
                mechanisms: vec![DamageMechanism::Cut],
                range: MeleeRangeType::Short,
                finesse: true,
                force: false,
                quiet: false,
                crushing: false,
                shallow: true,
                noise: 2,
                ranged: false,
            },
            Weapon::ImprovisedReach => WeaponProfile {
                die: 6,
                mechanisms: vec![DamageMechanism::Crush],
                range: MeleeRangeType::Long,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 3,
                ranged: false,
            },
            Weapon::None => WeaponProfile {
                die: 4,
                mechanisms: vec![DamageMechanism::Crush],
                range: MeleeRangeType::Short,
                finesse: false,
                force: true,
                quiet: false,
                crushing: false,
                shallow: false,
                noise: 2,
                ranged: false,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct WeaponProfile {
    pub die: u8,
    pub mechanisms: Vec<DamageMechanism>,
    pub range: MeleeRangeType,
    pub finesse: bool,
    pub force: bool,
    pub quiet: bool,
    pub crushing: bool,
    pub shallow: bool,
    pub noise: u8,
    pub ranged: bool,
}

impl WeaponProfile {
    pub fn default_mechanism(&self) -> DamageMechanism {
        self.mechanisms
            .first()
            .copied()
            .unwrap_or(DamageMechanism::Crush)
    }

    pub fn pick_mechanism(&self, prefer: Option<DamageMechanism>) -> DamageMechanism {
        if let Some(p) = prefer {
            if self.mechanisms.contains(&p) {
                return p;
            }
        }
        self.default_mechanism()
    }
}

/// Inclusive damage range for legacy callers / display.
pub fn weapon_damage_range(weapon: Weapon) -> Option<(u8, u8)> {
    match weapon {
        Weapon::None => Some((1, 4)),
        w => {
            let d = w.profile().die;
            Some((1, d))
        }
    }
}

pub fn can_be_silent(weapon: Weapon, prof: ProficiencyRank) -> bool {
    let p = weapon.profile();
    p.quiet && prof >= ProficiencyRank::Trained
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knife_and_large_weapons() {
        assert_eq!(weapon_damage_range(Weapon::Knife), Some((1, 4)));
        assert_eq!(weapon_damage_range(Weapon::Mace), Some((1, 8)));
        assert_eq!(weapon_damage_range(Weapon::WarPick), Some((1, 12)));
        assert!(Weapon::Spear.profile().range == MeleeRangeType::Long);
        assert!(Weapon::Knife.profile().shallow);
    }

    #[test]
    fn improvised_profiles() {
        assert_eq!(Weapon::ImprovisedBlunt.profile().die, 6);
        assert_eq!(Weapon::ImprovisedBlunt.profile().range, MeleeRangeType::Short);
        assert_eq!(Weapon::ImprovisedSharp.profile().die, 4);
        assert_eq!(Weapon::ImprovisedReach.profile().range, MeleeRangeType::Long);
        assert_eq!(Weapon::ImprovisedBlunt.improvised_max_uses(), 2);
        assert_eq!(Weapon::ImprovisedSharp.improvised_max_uses(), 1);
    }
}
