//! Damage mechanisms — bleed, tend, heal profiles (incl. frostbite & electricity).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageMechanism {
    Cut,
    Stab,
    Crush,
    Bite,
    Scratch,
    Penetrate,
    Burn,
    Avulsion,
    Frostbite,
    Electricity,
}

impl DamageMechanism {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cut => "cut",
            Self::Stab => "stab",
            Self::Crush => "crush",
            Self::Bite => "bite",
            Self::Scratch => "scratch",
            Self::Penetrate => "penetrate",
            Self::Burn => "burn",
            Self::Avulsion => "avulsion",
            Self::Frostbite => "frostbite",
            Self::Electricity => "electricity",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "cut" => Some(Self::Cut),
            "stab" => Some(Self::Stab),
            "crush" => Some(Self::Crush),
            "bite" => Some(Self::Bite),
            "scratch" | "claw" | "claws" => Some(Self::Scratch),
            "penetrate" => Some(Self::Penetrate),
            "burn" | "fire" => Some(Self::Burn),
            "avulsion" => Some(Self::Avulsion),
            "frostbite" | "frost" | "cold" => Some(Self::Frostbite),
            "electricity" | "electric" | "shock" | "lightning" => Some(Self::Electricity),
            _ => None,
        }
    }

    pub fn base_bleed_rate(self) -> i32 {
        match self {
            // Crush/blunt: no arterial bleed — danger is structure / limb loss.
            Self::Burn | Self::Frostbite | Self::Electricity | Self::Crush => 0,
            // Claw scratches weep — light/minor only (capped in make_wound).
            Self::Scratch => 1,
            Self::Cut | Self::Bite => 2,
            Self::Stab | Self::Penetrate => 3,
            Self::Avulsion => 4,
        }
    }

    /// Relative heal difficulty (higher = slower). Frostbite matches burn.
    pub fn heal_divisor(self) -> f32 {
        match self {
            Self::Scratch => 0.5,
            Self::Cut => 1.0,
            Self::Stab | Self::Penetrate => 1.25,
            Self::Crush => 1.5,
            Self::Bite => 1.4,
            Self::Burn | Self::Frostbite | Self::Electricity => 1.75,
            Self::Avulsion => 2.5,
        }
    }

    pub fn infection_prone(self) -> bool {
        matches!(self, Self::Bite | Self::Avulsion | Self::Penetrate)
    }

    /// Tend profile shared with burn for frostbite/electric surface injury.
    pub fn tend_like_burn(self) -> bool {
        matches!(self, Self::Burn | Self::Frostbite | Self::Electricity)
    }

    /// Extra pain on hit before KO roll (electricity).
    pub fn pain_spike(self, severity: WoundSeverity) -> i32 {
        if self != Self::Electricity {
            return 0;
        }
        match severity {
            WoundSeverity::Light => 1,
            WoundSeverity::Moderate => 2,
            WoundSeverity::Deep => 3,
            WoundSeverity::Severe => 4,
            WoundSeverity::Catastrophic => 5,
        }
    }

    /// Chance in percent to force unconsciousness from electricity.
    pub fn electricity_ko_chance(self, severity: WoundSeverity) -> u8 {
        if self != Self::Electricity {
            return 0;
        }
        match severity {
            WoundSeverity::Light => 5,
            WoundSeverity::Moderate => 10,
            WoundSeverity::Deep => 20,
            WoundSeverity::Severe => 40,
            WoundSeverity::Catastrophic => 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WoundSeverity {
    Light,
    Moderate,
    Deep,
    Severe,
    Catastrophic,
}

impl WoundSeverity {
    pub fn from_effective(eff: i32) -> Self {
        match eff {
            i if i <= 2 => Self::Light,
            3..=5 => Self::Moderate,
            6..=8 => Self::Deep,
            9..=11 => Self::Severe,
            _ => Self::Catastrophic,
        }
    }

    pub fn bleed_scale(self) -> i32 {
        match self {
            Self::Light => 0,
            Self::Moderate => 1,
            Self::Deep => 2,
            Self::Severe => 3,
            Self::Catastrophic => 4,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Moderate => "moderate",
            Self::Deep => "deep",
            Self::Severe => "severe",
            Self::Catastrophic => "catastrophic",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_bands() {
        assert_eq!(WoundSeverity::from_effective(1), WoundSeverity::Light);
        assert_eq!(WoundSeverity::from_effective(7), WoundSeverity::Deep);
        assert_eq!(
            WoundSeverity::from_effective(15),
            WoundSeverity::Catastrophic
        );
    }

    #[test]
    fn frostbite_like_burn() {
        assert!(DamageMechanism::Frostbite.tend_like_burn());
        assert_eq!(
            DamageMechanism::Frostbite.heal_divisor(),
            DamageMechanism::Burn.heal_divisor()
        );
    }

    #[test]
    fn electricity_ko_scales() {
        assert_eq!(
            DamageMechanism::Electricity.electricity_ko_chance(WoundSeverity::Deep),
            20
        );
    }

    #[test]
    fn claw_aliases_scratch() {
        assert_eq!(DamageMechanism::parse("claw"), Some(DamageMechanism::Scratch));
        assert_eq!(DamageMechanism::parse("claws"), Some(DamageMechanism::Scratch));
    }
}
