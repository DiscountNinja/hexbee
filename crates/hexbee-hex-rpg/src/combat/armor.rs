//! Worn armor — coverage slots + toughness.

use serde::{Deserialize, Serialize};

use super::mechanism::DamageMechanism;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArmorPiece {
    pub id: String,
    pub label: String,
    /// Body-plan part ids this piece covers.
    pub covers: Vec<String>,
    /// Soak against incoming effective damage.
    pub toughness: i32,
    #[serde(default)]
    pub light: bool,
}

impl ArmorPiece {
    pub fn clothing() -> Self {
        Self {
            id: "clothes".into(),
            label: "clothes".into(),
            covers: vec![
                "upper_torso".into(),
                "lower_torso".into(),
                "dominant_arm".into(),
                "off_arm".into(),
                "leg".into(),
            ],
            toughness: 1,
            light: true,
        }
    }

    pub fn gauntlets() -> Self {
        Self {
            id: "gauntlets".into(),
            label: "gauntlets".into(),
            covers: vec![
                "dominant_hand".into(),
                "off_hand".into(),
                "dominant_arm".into(),
                "off_arm".into(),
            ],
            toughness: 3,
            light: false,
        }
    }

    pub fn chestplate() -> Self {
        Self {
            id: "chestplate".into(),
            label: "chestplate".into(),
            covers: vec!["upper_torso".into(), "lower_torso".into()],
            toughness: 5,
            light: false,
        }
    }

    pub fn chain_undershirt() -> Self {
        Self {
            id: "chain_undershirt".into(),
            label: "chainmail undershirt".into(),
            covers: vec![
                "neck".into(),
                "upper_torso".into(),
                "lower_torso".into(),
                "dominant_arm".into(),
                "off_arm".into(),
                "leg".into(),
            ],
            toughness: 3,
            light: false,
        }
    }

    pub fn covers(&self, location: &str) -> bool {
        self.covers.iter().any(|c| c == location)
    }

    /// Effective soak for this mechanism at location (best matching piece).
    pub fn soak_for(&self, mechanism: DamageMechanism) -> i32 {
        let mut t = self.toughness;
        if self.light {
            t = t.max(1);
        }
        // Crush punches through light clothes; burn ignores metal somewhat.
        match mechanism {
            DamageMechanism::Crush if self.light => 0,
            DamageMechanism::Burn if !self.light => (t / 2).max(1),
            DamageMechanism::Penetrate => (t.saturating_sub(1)).max(0),
            _ => t,
        }
    }
}

pub fn best_soak(pieces: &[ArmorPiece], location: &str, mechanism: DamageMechanism) -> i32 {
    pieces
        .iter()
        .filter(|p| p.covers(location))
        .map(|p| p.soak_for(mechanism))
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chestplate_covers_torso() {
        let c = ArmorPiece::chestplate();
        assert!(c.covers("upper_torso"));
        assert_eq!(best_soak(&[c], "upper_torso", DamageMechanism::Cut), 5);
        assert_eq!(
            best_soak(&[ArmorPiece::clothing()], "head", DamageMechanism::Cut),
            0
        );
    }
}
