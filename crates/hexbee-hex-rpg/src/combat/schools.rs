//! School resolve pipelines — Ward / Illusion / Conjuration / Alteration / Healing.
//!
//! # Authoring positions (locked)
//!
//! - **Destruction** — direct harm now (bolt, bullet, direct poison). Weapon and spell share
//!   this pipeline; proficiency stays split (`weapon:` vs `school:destruction`).
//! - **Ward** — placed / indirect hazard (glyph, mine, deny). Physical traps use the same math.
//! - **Illusion** — perception, trickery, detection, counter-detection, and **charm**.
//!   Charm is hard Illusion: belief/trickery, not free mind-control. That gives a real counter
//!   path (sense / disbelief / Illusion skill) instead of only dispel.
//! - **Conjuration** — temporary created mass (never permanent). Solid barrier blocks; fake wall
//!   you walk through is Illusion.
//! - **Alteration** — mutate what already exists: form, place, status, bindings, buffs/debuffs,
//!   curses, teleport, dispel/counter, blind/paralysis, time. Buffs make ranking this school
//!   worthwhile — it is not a leftover misc bucket.
//! - **Healing** — treatment, recovery, resurrection.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::charges::{InventoryCharges, SpendError};
use super::distance::{DistanceBand, SceneDistances};
use super::gear::{
    GearDef, HealTarget, SchoolStats, SkillKey, SpellSchool, WardHazard, WardTrigger,
};
use super::injury::InjurySheet;
use super::log::{CombatEvent, RoundLog};
use super::proficiency::ProficiencyRank;

/// Player / NPC ranks for schools, weapon types, and trap skill.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillRanks {
    #[serde(default)]
    pub schools: HashMap<String, ProficiencyRank>,
    #[serde(default)]
    pub weapons: HashMap<String, ProficiencyRank>,
    #[serde(default)]
    pub trap: ProficiencyRank,
}

impl SkillRanks {
    pub fn rank_for(&self, key: &SkillKey) -> ProficiencyRank {
        match key {
            SkillKey::School(s) => self
                .schools
                .get(s.as_str())
                .copied()
                .unwrap_or(ProficiencyRank::Trained),
            SkillKey::Weapon(w) => self
                .weapons
                .get(w)
                .copied()
                .unwrap_or(ProficiencyRank::Trained),
            SkillKey::Trap => {
                // Trap skill, or Ward school rank if higher / unset trap → default Trained.
                let trap = if self.trap == ProficiencyRank::Untrained {
                    ProficiencyRank::Trained
                } else {
                    self.trap
                };
                let ward = self
                    .schools
                    .get("ward")
                    .copied()
                    .unwrap_or(ProficiencyRank::Untrained);
                trap.max(ward)
            }
        }
    }

    /// Convenience: set Destruction school high without touching weapon skills.
    pub fn set_school(&mut self, school: SpellSchool, rank: ProficiencyRank) {
        self.schools.insert(school.as_str().into(), rank);
    }

    pub fn set_weapon(&mut self, weapon: &str, rank: ProficiencyRank) {
        self.weapons.insert(weapon.into(), rank);
    }
}

/// Typed save-readable school effect (replaces stringy TimedWorldEffect).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchoolEffect {
    pub id: String,
    pub gear_id: String,
    pub school: SpellSchool,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub form_id: String,
    #[serde(default)]
    pub remaining_turns: Option<u32>,
    #[serde(default)]
    pub permanent: bool,
    /// Illusion: never blocks. Conjuration barrier: blocks until expired/broken.
    #[serde(default)]
    pub blocks_passage: bool,
    #[serde(default)]
    pub believability: i32,
    #[serde(default)]
    pub hp_or_soak: i32,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneHazard {
    pub id: String,
    pub gear_id: String,
    pub hazard: WardHazard,
    pub trigger: WardTrigger,
    pub epicenter: String,
    pub aoe_band: DistanceBand,
    #[serde(default)]
    pub remaining_turns: u32,
    #[serde(default)]
    pub damage_type: String,
    #[serde(default)]
    pub dice: String,
    /// True when placed via trap skill (same math as Ward).
    #[serde(default)]
    pub physical_trap: bool,
}

#[allow(dead_code)] // public helper; covered by unit tests until travel wires it
pub fn passage_blocked(effects: &[SchoolEffect], at_prop: &str) -> bool {
    effects.iter().any(|e| {
        e.blocks_passage
            && (e.target_id == at_prop || e.form_id == at_prop || e.id == at_prop)
            && (e.permanent || e.remaining_turns.map(|t| t > 0).unwrap_or(true))
    })
}

#[allow(dead_code)] // test helper for illusion vs conjuration passage rules
pub fn illusion_blocks_never(effects: &[SchoolEffect], at_prop: &str) -> bool {
    // Helper for tests: any illusion on prop must not block.
    effects
        .iter()
        .filter(|e| e.school == SpellSchool::Illusion && e.target_id == at_prop)
        .all(|e| !e.blocks_passage)
}

pub fn tick_school_effects(effects: &mut Vec<SchoolEffect>) {
    for e in effects.iter_mut() {
        if e.permanent {
            continue;
        }
        if let Some(t) = e.remaining_turns.as_mut() {
            *t = t.saturating_sub(1);
        }
    }
    effects.retain(|e| e.permanent || e.remaining_turns.map(|t| t > 0).unwrap_or(false));
}

pub fn tick_hazards(hazards: &mut Vec<SceneHazard>) {
    for h in hazards.iter_mut() {
        h.remaining_turns = h.remaining_turns.saturating_sub(1);
    }
    hazards.retain(|h| h.remaining_turns > 0);
}

/// Place Ward / trap hazard from YAML stats.
pub fn resolve_ward(
    gear: &GearDef,
    inv: &mut InventoryCharges,
    distances: &mut SceneDistances,
    caster_id: &str,
    epicenter: &str,
    next_id: u32,
    physical_trap: bool,
    log: &mut RoundLog,
) -> Result<SceneHazard, SpendError> {
    if gear.school != SpellSchool::Ward && !physical_trap {
        return Err(SpendError::NoCapability);
    }
    gear.validate_school_stats()
        .map_err(|e| SpendError::RechargeBlocked(e))?;
    let SchoolStats::Ward {
        hazard,
        trigger,
        duration_turns,
        aoe_band,
        damage_type,
        dice,
    } = &gear.school_stats
    else {
        return Err(SpendError::NoCapability);
    };
    inv.spend_shot(gear, ProficiencyRank::Trained)?;
    distances.set_epicenter(epicenter);
    let band = DistanceBand::parse(aoe_band).unwrap_or(DistanceBand::Near);
    let h = SceneHazard {
        id: format!("hz_{next_id}"),
        gear_id: gear.id.clone(),
        hazard: *hazard,
        trigger: *trigger,
        epicenter: epicenter.to_string(),
        aoe_band: band,
        remaining_turns: *duration_turns,
        damage_type: damage_type.clone(),
        dice: dice.clone(),
        physical_trap,
    };
    let _ = caster_id;
    if let Some(desc) = &gear.combat_description {
        log.push(CombatEvent::Flavor { text: desc.clone() });
    }
    log.push(CombatEvent::Flavor {
        text: format!(
            "Ward/trap {} placed at {} ({})",
            h.id,
            epicenter,
            hazard_label(*hazard)
        ),
    });
    Ok(h)
}

fn hazard_label(h: WardHazard) -> &'static str {
    match h {
        WardHazard::Blast => "blast",
        WardHazard::Stab => "stab",
        WardHazard::Deny => "deny",
    }
}

pub fn resolve_illusion(
    gear: &GearDef,
    inv: &mut InventoryCharges,
    target_id: &str,
    next_id: u32,
    log: &mut RoundLog,
) -> Result<SchoolEffect, SpendError> {
    if gear.school != SpellSchool::Illusion {
        return Err(SpendError::NoCapability);
    }
    gear.validate_school_stats()
        .map_err(|e| SpendError::RechargeBlocked(e))?;
    let SchoolStats::Illusion {
        believability,
        duration_turns,
        form_id,
        blocks_passage,
        ..
    } = &gear.school_stats
    else {
        return Err(SpendError::NoCapability);
    };
    if *blocks_passage {
        return Err(SpendError::RechargeBlocked(
            "illusion cannot block passage".into(),
        ));
    }
    inv.spend_shot(gear, ProficiencyRank::Trained)?;
    let effect = SchoolEffect {
        id: format!("se_{next_id}"),
        gear_id: gear.id.clone(),
        school: SpellSchool::Illusion,
        target_id: target_id.into(),
        form_id: form_id.clone(),
        remaining_turns: Some(*duration_turns),
        permanent: false,
        blocks_passage: false,
        believability: *believability,
        hp_or_soak: 0,
        note: "illusion".into(),
    };
    if let Some(desc) = &gear.combat_description {
        log.push(CombatEvent::Flavor { text: desc.clone() });
    }
    Ok(effect)
}

pub fn resolve_conjuration(
    gear: &GearDef,
    inv: &mut InventoryCharges,
    target_id: &str,
    next_id: u32,
    log: &mut RoundLog,
) -> Result<SchoolEffect, SpendError> {
    if gear.school != SpellSchool::Conjuration {
        return Err(SpendError::NoCapability);
    }
    gear.validate_school_stats()
        .map_err(|e| SpendError::RechargeBlocked(e))?;
    let SchoolStats::Conjuration {
        form_id,
        duration_turns,
        transparent,
        hp_or_soak,
        ..
    } = &gear.school_stats
    else {
        return Err(SpendError::NoCapability);
    };
    inv.spend_shot(gear, ProficiencyRank::Trained)?;
    let effect = SchoolEffect {
        id: format!("se_{next_id}"),
        gear_id: gear.id.clone(),
        school: SpellSchool::Conjuration,
        target_id: target_id.into(),
        form_id: form_id.clone(),
        remaining_turns: Some(*duration_turns),
        permanent: false,
        blocks_passage: true,
        believability: 0,
        hp_or_soak: *hp_or_soak,
        note: if *transparent {
            "transparent_barrier".into()
        } else {
            "barrier".into()
        },
    };
    if let Some(desc) = &gear.combat_description {
        log.push(CombatEvent::Flavor { text: desc.clone() });
    }
    Ok(effect)
}

pub fn resolve_alteration(
    gear: &GearDef,
    inv: &mut InventoryCharges,
    target_id: &str,
    next_id: u32,
    log: &mut RoundLog,
) -> Result<SchoolEffect, SpendError> {
    if gear.school != SpellSchool::Alteration {
        return Err(SpendError::NoCapability);
    }
    gear.validate_school_stats()
        .map_err(|e| SpendError::RechargeBlocked(e))?;
    let SchoolStats::Alteration {
        to_form,
        duration_turns,
        reversible,
        target_kind,
        ..
    } = &gear.school_stats
    else {
        return Err(SpendError::NoCapability);
    };
    inv.spend_shot(gear, ProficiencyRank::Trained)?;
    let permanent = duration_turns.is_none();
    let effect = SchoolEffect {
        id: format!("se_{next_id}"),
        gear_id: gear.id.clone(),
        school: SpellSchool::Alteration,
        target_id: target_id.into(),
        form_id: to_form.clone(),
        remaining_turns: *duration_turns,
        permanent,
        blocks_passage: false,
        believability: 0,
        hp_or_soak: 0,
        note: format!(
            "alteration:{} reversible={} kind={}",
            to_form, reversible, target_kind
        ),
    };
    if let Some(desc) = &gear.combat_description {
        log.push(CombatEvent::Flavor { text: desc.clone() });
    }
    Ok(effect)
}

pub fn resolve_healing(
    gear: &GearDef,
    inv: &mut InventoryCharges,
    sheet: &mut InjurySheet,
    target_is_self: bool,
    beat: u32,
    log: &mut RoundLog,
) -> Result<String, SpendError> {
    if gear.school != SpellSchool::Healing {
        return Err(SpendError::NoCapability);
    }
    gear.validate_school_stats()
        .map_err(|e| SpendError::RechargeBlocked(e))?;
    let SchoolStats::Healing {
        tend_quality,
        stops_bleed,
        clears_flags,
        targets,
        ..
    } = &gear.school_stats
    else {
        return Err(SpendError::NoCapability);
    };
    match targets {
        HealTarget::SelfTarget if !target_is_self => {
            return Err(SpendError::NoCapability);
        }
        HealTarget::Other if target_is_self => {
            return Err(SpendError::NoCapability);
        }
        _ => {}
    }
    inv.spend_shot(gear, ProficiencyRank::Trained)?;

    // Prefer bleeding wound; else first open wound.
    let id = sheet
        .injuries
        .iter()
        .find(|w| w.bleed.is_some())
        .or_else(|| sheet.injuries.first())
        .map(|w| w.id.clone());
    let Some(id) = id else {
        return Ok("No open wounds to mend.".into());
    };
    if sheet.has_foreign_body(&id) {
        return Err(SpendError::RechargeBlocked(
            "remove foreign body before healing".into(),
        ));
    }
    sheet
        .tend_wound(&id, *tend_quality, beat)
        .map_err(|e| SpendError::RechargeBlocked(e.into()))?;
    if *stops_bleed {
        if let Some(w) = sheet.injuries.iter_mut().find(|w| w.id == id) {
            w.bleed = None;
            w.flags.retain(|f| f != "bleeding");
        }
    }
    for flag in clears_flags {
        if let Some(w) = sheet.injuries.iter_mut().find(|w| w.id == id) {
            w.flags.retain(|f| f != flag);
        }
    }
    if let Some(desc) = &gear.combat_description {
        log.push(CombatEvent::Flavor { text: desc.clone() });
    }
    log.push(CombatEvent::Tend {
        actor: "caster".into(),
        wound_id: id.clone(),
        quality: *tend_quality,
    });
    Ok(format!("Mended wound {id} (quality {tend_quality})."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::gear::builtin_gear;
    use crate::combat::injury::make_wound;
    use crate::combat::mechanism::{DamageMechanism, WoundSeverity};

    #[test]
    fn destruction_school_does_not_boost_pistol() {
        let mut ranks = SkillRanks::default();
        ranks.set_school(SpellSchool::Destruction, ProficiencyRank::Master);
        ranks.set_weapon("pistol", ProficiencyRank::Untrained);
        let pistol = builtin_gear()
            .into_iter()
            .find(|g| g.id == "m1911")
            .unwrap();
        let fire = builtin_gear()
            .into_iter()
            .find(|g| g.id == "scroll_firebolt")
            .unwrap();
        assert_eq!(ranks.rank_for(&pistol.skill), ProficiencyRank::Untrained);
        assert_eq!(ranks.rank_for(&fire.skill), ProficiencyRank::Master);
    }

    #[test]
    fn illusion_vs_conjuration_passage() {
        let ill = builtin_gear()
            .into_iter()
            .find(|g| g.id == "illusion_false_wall")
            .unwrap();
        let conj = builtin_gear()
            .into_iter()
            .find(|g| g.id == "conjure_barrier")
            .unwrap();
        let mut inv = InventoryCharges::default();
        inv.ensure(&ill);
        inv.ensure(&conj);
        let mut log = RoundLog::default();
        let ie = resolve_illusion(&ill, &mut inv, "doorway", 1, &mut log).unwrap();
        let ce = resolve_conjuration(&conj, &mut inv, "doorway", 2, &mut log).unwrap();
        assert!(!ie.blocks_passage);
        assert!(ce.blocks_passage);
        assert!(!passage_blocked(&[ie.clone()], "doorway"));
        assert!(passage_blocked(&[ce], "doorway"));
        assert!(illusion_blocks_never(&[ie], "doorway"));
    }

    #[test]
    fn ward_places_hazard() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "ward_spike_glyph")
            .unwrap();
        let mut inv = InventoryCharges::default();
        inv.ensure(&g);
        let mut dist = SceneDistances::default();
        let mut log = RoundLog::default();
        let h = resolve_ward(&g, &mut inv, &mut dist, "pc", "doorway", 1, false, &mut log).unwrap();
        assert_eq!(h.hazard, WardHazard::Stab);
        assert!(h.remaining_turns > 0);
    }

    #[test]
    fn healing_tends() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "mend_wounds")
            .unwrap();
        let mut inv = InventoryCharges::default();
        inv.ensure(&g);
        let mut sheet = InjurySheet::default();
        sheet.apply_wound(
            make_wound(
                "w1",
                "arm",
                DamageMechanism::Cut,
                WoundSeverity::Moderate,
                false,
            ),
            99,
        );
        let mut log = RoundLog::default();
        let msg = resolve_healing(&g, &mut inv, &mut sheet, true, 1, &mut log).unwrap();
        assert!(msg.contains("Mended"));
        assert!(sheet.injuries[0].bleed.is_none());
    }

    #[test]
    fn alteration_polymorph() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "wand_polymorph")
            .unwrap();
        let mut inv = InventoryCharges::default();
        inv.ensure(&g);
        let mut log = RoundLog::default();
        let e = resolve_alteration(&g, &mut inv, "dewr", 1, &mut log).unwrap();
        assert_eq!(e.form_id, "toad");
        assert_eq!(e.remaining_turns, Some(5));
        assert!(!e.permanent);
    }
}
