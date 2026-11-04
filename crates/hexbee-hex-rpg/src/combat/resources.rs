//! Optional ammo, mana, and survival meters — pack/world config.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceConfig {
    #[serde(default)]
    pub track_ammo: bool,
    #[serde(default)]
    pub track_mana: bool,
    #[serde(default)]
    pub survival: bool,
    #[serde(default = "default_ammo")]
    pub starting_ammo: i32,
    #[serde(default = "default_mana")]
    pub starting_mana: i32,
}

fn default_ammo() -> i32 {
    20
}
fn default_mana() -> i32 {
    10
}

impl Default for ResourceConfig {
    fn default() -> Self {
        Self {
            track_ammo: false,
            track_mana: false,
            survival: false,
            starting_ammo: 20,
            starting_mana: 10,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResourceSheet {
    #[serde(default)]
    pub ammo: i32,
    #[serde(default)]
    pub mana: i32,
    /// 0 = full, 100 = starving.
    #[serde(default)]
    pub hunger: i32,
    /// 0 = rested, 100 = exhausted.
    #[serde(default)]
    pub fatigue: i32,
}

impl ResourceSheet {
    pub fn from_config(cfg: &ResourceConfig) -> Self {
        Self {
            ammo: if cfg.track_ammo { cfg.starting_ammo } else { 0 },
            mana: if cfg.track_mana { cfg.starting_mana } else { 0 },
            hunger: 0,
            fatigue: 0,
        }
    }

    pub fn spend_ammo(&mut self, cfg: &ResourceConfig) -> bool {
        if !cfg.track_ammo {
            return true;
        }
        if self.ammo <= 0 {
            return false;
        }
        self.ammo -= 1;
        true
    }

    pub fn spend_mana(&mut self, cfg: &ResourceConfig, cost: i32) -> bool {
        if !cfg.track_mana {
            return true;
        }
        if self.mana < cost {
            return false;
        }
        self.mana -= cost;
        true
    }

    pub fn eat(&mut self, amount: i32) {
        self.hunger = (self.hunger - amount).max(0);
    }

    pub fn rest(&mut self, amount: i32) {
        self.fatigue = (self.fatigue - amount).max(0);
    }

    /// Body-part function penalty from hunger/fatigue (0–3).
    pub fn function_penalty(&self, cfg: &ResourceConfig) -> i32 {
        if !cfg.survival {
            return 0;
        }
        let h = self.hunger / 40;
        let f = self.fatigue / 40;
        (h + f).min(3)
    }

    pub fn tick_survival(&mut self, cfg: &ResourceConfig) {
        if !cfg.survival {
            return;
        }
        self.hunger = (self.hunger + 1).min(100);
        self.fatigue = (self.fatigue + 1).min(100);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ammo_blocks_when_empty() {
        let cfg = ResourceConfig {
            track_ammo: true,
            ..Default::default()
        };
        let mut s = ResourceSheet {
            ammo: 1,
            ..Default::default()
        };
        assert!(s.spend_ammo(&cfg));
        assert!(!s.spend_ammo(&cfg));
    }
}
