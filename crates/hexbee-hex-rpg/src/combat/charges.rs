//! Per-item charges, reload turns, quiver draw pools, system-owned recharge.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::distance::{DistanceBand, SceneDistances};
use super::gear::{quiver_draw_pool, GearCatalog, GearDef, RechargeKind};
use super::proficiency::ProficiencyRank;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemCharges {
    pub gear_id: String,
    pub charges: i32,
    /// Held arrows / drawn shafts before reload turn.
    #[serde(default)]
    pub held_pool: u8,
    #[serde(default)]
    pub quiver: i32,
    /// True when this turn must be spent reloading (no attack).
    #[serde(default)]
    pub needs_reload_turn: bool,
}

impl ItemCharges {
    pub fn from_gear(g: &GearDef) -> Self {
        let is_bow = g.projectile_kind() == super::gear::ProjectileKind::Arrow;
        Self {
            gear_id: g.id.clone(),
            charges: if is_bow { 0 } else { g.charges },
            held_pool: 0,
            quiver: if is_bow { 20 } else { 0 },
            needs_reload_turn: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InventoryCharges {
    #[serde(default)]
    pub items: HashMap<String, ItemCharges>,
    /// Magazines / reagents in pack (id → count).
    #[serde(default)]
    pub reagents: HashMap<String, i32>,
    #[serde(default)]
    pub skill_slots: u8,
    #[serde(default = "default_slot_cap")]
    pub skill_slot_cap: u8,
    #[serde(default)]
    pub mana: i32,
}

fn default_slot_cap() -> u8 {
    3
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendError {
    UnknownItem,
    Empty,
    NeedsReload,
    OutOfRange,
    NoCapability,
    RechargeBlocked(String),
}

impl SpendError {
    pub fn message(&self) -> String {
        match self {
            Self::UnknownItem => "Unknown gear.".into(),
            Self::Empty => "No charges or ammo left.".into(),
            Self::NeedsReload => "Must spend this turn reloading.".into(),
            Self::OutOfRange => "Target is past this weapon's effective range.".into(),
            Self::NoCapability => "You cannot use that item.".into(),
            Self::RechargeBlocked(s) => s.clone(),
        }
    }
}

impl InventoryCharges {
    pub fn ensure(&mut self, g: &GearDef) -> &mut ItemCharges {
        self.items
            .entry(g.id.clone())
            .or_insert_with(|| ItemCharges::from_gear(g))
    }

    pub fn can_fire(&self, g: &GearDef) -> Result<(), SpendError> {
        let Some(item) = self.items.get(&g.id) else {
            return Ok(()); // not tracked yet — will init on spend
        };
        if item.needs_reload_turn {
            return Err(SpendError::NeedsReload);
        }
        if g.projectile_kind() == super::gear::ProjectileKind::Arrow {
            if item.held_pool == 0 && item.quiver <= 0 {
                return Err(SpendError::Empty);
            }
            if item.held_pool == 0 {
                return Err(SpendError::NeedsReload);
            }
            return Ok(());
        }
        if g.use_ammo && item.charges <= 0 {
            return Err(SpendError::Empty);
        }
        Ok(())
    }

    /// Spend one shot / charge. Returns Ok remaining.
    pub fn spend_shot(&mut self, g: &GearDef, prof: ProficiencyRank) -> Result<i32, SpendError> {
        self.can_fire(g)?;
        let item = self.ensure(g);
        if g.projectile_kind() == super::gear::ProjectileKind::Arrow {
            if item.held_pool == 0 {
                return Err(SpendError::NeedsReload);
            }
            item.held_pool -= 1;
            if item.held_pool == 0 && item.quiver > 0 {
                item.needs_reload_turn = true;
            }
            return Ok(item.held_pool as i32);
        }
        if g.use_ammo {
            if item.charges <= 0 {
                return Err(SpendError::Empty);
            }
            item.charges -= 1;
            if item.charges == 0 && g.reloadable {
                item.needs_reload_turn = true;
            }
            return Ok(item.charges);
        }
        let _ = prof;
        Ok(item.charges)
    }

    /// Firearm or bow reload turn — refills mag or draw pool.
    pub fn reload_turn(
        &mut self,
        g: &GearDef,
        prof: ProficiencyRank,
    ) -> Result<String, SpendError> {
        if g.projectile_kind() == super::gear::ProjectileKind::Arrow {
            let item = self.ensure(g);
            let pool = quiver_draw_pool(prof) as i32;
            let take = pool.min(item.quiver).max(0) as u8;
            if take == 0 {
                return Err(SpendError::Empty);
            }
            item.quiver -= take as i32;
            item.held_pool = take;
            item.needs_reload_turn = false;
            return Ok(format!("Drew {take} arrow(s) from the quiver."));
        }
        if !g.reloadable {
            return Err(SpendError::RechargeBlocked(
                "This item cannot be reloaded.".into(),
            ));
        }
        // Magazine reload from portable mag reagent if required.
        if g.recharge.kind == RechargeKind::PortableMag && !g.recharge.requires.is_empty() {
            let n = self
                .reagents
                .get(&g.recharge.requires)
                .copied()
                .unwrap_or(0);
            if n <= 0 {
                return Err(SpendError::RechargeBlocked(format!(
                    "Need {} to reload.",
                    g.recharge.requires
                )));
            }
            *self
                .reagents
                .entry(g.recharge.requires.clone())
                .or_insert(0) -= 1;
        }
        let cap = g.mag_capacity();
        let id = g.id.clone();
        let item = self.ensure(g);
        item.charges = cap;
        item.needs_reload_turn = false;
        Ok(format!("Reloaded {id} ({cap} charges)."))
    }

    /// System-owned recharge (enchanted table, etc.).
    pub fn recharge(
        &mut self,
        g: &GearDef,
        distances: &SceneDistances,
        actor_id: &str,
        catalog: &GearCatalog,
    ) -> Result<String, SpendError> {
        let _ = catalog;
        match g.recharge.kind {
            RechargeKind::None => Err(SpendError::RechargeBlocked("No recharge method.".into())),
            RechargeKind::PortableMag => self.reload_turn(g, ProficiencyRank::Trained),
            RechargeKind::EnchantedTable => {
                let tag = if g.recharge.requires.is_empty() {
                    "recharge_table"
                } else {
                    g.recharge.requires.as_str()
                };
                let near_table = distances.prop_tags.iter().any(|(prop, tags)| {
                    tags.iter().any(|t| t == tag)
                        && matches!(
                            distances.get(actor_id, prop),
                            DistanceBand::Here | DistanceBand::Near
                        )
                });
                if !near_table {
                    return Err(SpendError::RechargeBlocked(
                        "Must be near an enchanted recharge table.".into(),
                    ));
                }
                let item = self.ensure(g);
                item.charges = g.mag_capacity().max(g.charges);
                item.needs_reload_turn = false;
                Ok(format!("Recharged {} at the table.", g.id))
            }
            RechargeKind::RestNode | RechargeKind::Ritual | RechargeKind::Consumable => {
                let item = self.ensure(g);
                item.charges = g.mag_capacity().max(g.charges);
                Ok(format!("Recharged {}.", g.id))
            }
        }
    }

    pub fn rest_restore_slots(&mut self) {
        self.skill_slots = self.skill_slot_cap;
    }

    pub fn spend_slot(&mut self) -> Result<(), SpendError> {
        if self.skill_slots == 0 {
            return Err(SpendError::Empty);
        }
        self.skill_slots -= 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::gear::builtin_gear;

    fn bow() -> GearDef {
        builtin_gear()
            .into_iter()
            .find(|g| g.id == "short_bow")
            .unwrap()
    }

    fn pistol() -> GearDef {
        builtin_gear()
            .into_iter()
            .find(|g| g.id == "m1911")
            .unwrap()
    }

    #[test]
    fn untrained_bow_needs_reload_after_one() {
        let g = bow();
        let mut inv = InventoryCharges::default();
        let item = inv.ensure(&g);
        item.held_pool = 1;
        item.quiver = 10;
        inv.spend_shot(&g, ProficiencyRank::Untrained).unwrap();
        assert!(inv.can_fire(&g).is_err());
        let msg = inv.reload_turn(&g, ProficiencyRank::Untrained).unwrap();
        assert!(msg.contains("1"));
    }

    #[test]
    fn pistol_reload_needs_mag() {
        let g = pistol();
        let mut inv = InventoryCharges::default();
        {
            let item = inv.ensure(&g);
            item.charges = 0;
            item.needs_reload_turn = true;
        }
        assert!(inv.reload_turn(&g, ProficiencyRank::Trained).is_err());
        inv.reagents.insert("mag_45acp".into(), 1);
        assert!(inv.reload_turn(&g, ProficiencyRank::Trained).is_ok());
        assert_eq!(inv.items.get("m1911").unwrap().charges, 7);
    }
}
