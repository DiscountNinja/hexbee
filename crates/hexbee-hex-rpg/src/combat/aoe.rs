//! Multi-bolt, AoE epicenter, ranged gear resolve (offline math).

use rand::Rng;

use super::armor::best_soak;
use super::body::bias_toward_vital;
use super::cast::CastDraft;
use super::charges::{InventoryCharges, SpendError};
use super::distance::{DistanceBand, SceneDistances};
use super::gear::{GearCatalog, GearDef, SpellSchool};
use super::injury::make_wound;
use super::log::{CombatEvent, RoundLog};
use super::mechanism::{DamageMechanism, WoundSeverity};
use super::pipeline::Fighter;
use super::proficiency::ProficiencyRank;
use super::schools::SkillRanks;

fn roll_die<R: Rng>(faces: u8, rng: &mut R) -> i32 {
    rng.gen_range(1..=faces) as i32
}

/// Hard miss if band not in gear range_bands.
pub fn ranged_in_band(gear: &GearDef, band: DistanceBand) -> bool {
    if band == DistanceBand::Out {
        return false;
    }
    gear.in_range(band)
}

/// Apply one hit location roll → wound onto sheet.
fn apply_gear_hit<R: Rng>(
    gear: &GearDef,
    attacker_name: &str,
    defender: &mut Fighter,
    margin: i32,
    stick: bool,
    log: &mut RoundLog,
    rng: &mut R,
) {
    let faces = defender.body.die_faces();
    let raw = roll_die(faces, rng) as u8;
    let loc_roll = bias_toward_vital(raw, &defender.body, ProficiencyRank::Trained.vital_bias());
    let part = defender
        .body
        .part_for_roll(loc_roll)
        .cloned()
        .unwrap_or_else(|| defender.body.parts[0].clone());

    let mechanism = gear.mechanism();
    let die = gear.die_faces();
    let mut dmg = roll_die(die, rng);
    dmg += margin / 3;

    let soak = best_soak(&defender.armor, &part.id, mechanism);
    let effective = (dmg - soak).max(0);
    let severity = WoundSeverity::from_effective(effective);

    let wound_id = format!("w_{}_{}", defender.injuries.injuries.len() + 1, part.id);
    let mut wound = make_wound(&wound_id, &part.id, mechanism, severity, part.carrying);

    // Electricity: burn-like surface + pain spike + KO chance.
    if mechanism == DamageMechanism::Electricity {
        wound.pain += mechanism.pain_spike(severity);
        let chance = mechanism.electricity_ko_chance(severity);
        if rng.gen_range(1..=100) <= chance as i32 {
            defender.injuries.unconscious = true;
            log.push(CombatEvent::Switch {
                subject: defender.name.clone(),
                switch: "unconscious".into(),
                reason: "electric_shock".into(),
            });
        }
    }

    if stick && mechanism == DamageMechanism::Penetrate {
        wound.flags.push("foreign_body".into());
    }
    // Bullets: avulsion pass-through — explicitly no foreign_body.
    if gear.pass_through() {
        wound.flags.retain(|f| f != "foreign_body");
    }

    if severity == WoundSeverity::Catastrophic
        && !part.vital
        && (part.carrying || part.mobility || part.grip)
    {
        wound.flags.push("amputate".into());
        crate::combat::InjurySheet::apply_stump_bleed(&mut wound);
    }

    let bleed_started = wound.bleed.is_some();
    let thresh = defender.consciousness_threshold();
    defender.injuries.apply_wound(wound, thresh);

    if severity == WoundSeverity::Catastrophic && part.vital {
        defender.injuries.set_death_switch(part.id.clone());
        log.push(CombatEvent::Switch {
            subject: defender.name.clone(),
            switch: "dead".into(),
            reason: part.id.clone(),
        });
    } else if defender.injuries.unconscious {
        log.push(CombatEvent::Switch {
            subject: defender.name.clone(),
            switch: "unconscious".into(),
            reason: "pain_threshold".into(),
        });
    }

    log.push(CombatEvent::Attack {
        attacker: attacker_name.into(),
        defender: defender.name.clone(),
        weapon: gear.label.clone().if_empty(&gear.id),
        hit: true,
        margin,
        roll_d20: None,
        attack_total: None,
        defense_tn: None,
        damage_roll: None,
        damage_effective: None,
        location: Some(part.label.clone()),
        mechanism: Some(mechanism.as_str().into()),
        severity: Some(severity.as_str().into()),
        bleed_started,
        bleed_elapsed: None,
        bleed_lethal_at: None,
        silent: false,
        dual_wield_penalty: false,
    });
}

trait StrExt {
    fn if_empty(&self, alt: &str) -> String;
}
impl StrExt for String {
    fn if_empty(&self, alt: &str) -> String {
        if self.is_empty() {
            alt.into()
        } else {
            self.clone()
        }
    }
}

fn attack_margin<R: Rng>(prof: ProficiencyRank, specialty: i32, rng: &mut R) -> (i32, bool) {
    let d20 = roll_die(20, rng);
    let p = prof.roll(rng);
    let total = d20 + p + specialty;
    let tn = 10 + 2; // soft TN for ranged
    let margin = total - tn;
    (margin, margin >= 0)
}

/// Resolve Destruction-school gear: spend → range check → bolts or AoE → wounds.
/// Proficiency comes from `ranks` via gear.skill (weapon: vs school:) — never mix them.
pub fn resolve_gear_combat<R: Rng>(
    gear: &GearDef,
    inv: &mut InventoryCharges,
    distances: &mut SceneDistances,
    attacker: &Fighter,
    defenders: &mut [(String, Fighter)],
    primary_id: &str,
    ranks: &SkillRanks,
    specialty_bonus: i32,
    log: &mut RoundLog,
    rng: &mut R,
) -> Result<(), SpendError> {
    if gear.school != SpellSchool::Destruction {
        return Err(SpendError::NoCapability);
    }
    gear.validate_school_stats()
        .map_err(|e| SpendError::RechargeBlocked(e))?;

    let prof = ranks.rank_for(&gear.skill);
    let specialty = specialty_bonus.min(1);

    // Spend one primary charge / arrow before resolve.
    inv.spend_shot(gear, prof)?;

    let to_primary = distances.get(&attacker.id, primary_id);
    if !ranged_in_band(gear, to_primary) {
        log.push(CombatEvent::Attack {
            attacker: attacker.name.clone(),
            defender: primary_id.into(),
            weapon: gear.id.clone(),
            hit: false,
            margin: 0,
            roll_d20: None,
            attack_total: None,
            defense_tn: None,
            damage_roll: None,
            damage_effective: None,
            location: None,
            mechanism: None,
            severity: None,
            bleed_started: false,
            bleed_elapsed: None,
            bleed_lethal_at: None,
            silent: false,
            dual_wield_penalty: false,
        });
        return Ok(()); // spent but hard miss past bands
    }

    if let Some(desc) = &gear.combat_description {
        log.push(CombatEvent::Flavor { text: desc.clone() });
    }

    let stick = gear.sticks();

    if gear.is_aoe() {
        // Epicenter at primary target (or throw landing).
        distances.set_epicenter(primary_id);
        let aoe_lim = DistanceBand::parse(gear.aoe_band_str()).unwrap_or(DistanceBand::Near);
        let loc_rolls = gear.location_rolls();
        for (id, def) in defenders.iter_mut() {
            let band = distances.band_to_epicenter(id);
            if band.rank() > aoe_lim.rank() {
                continue;
            }
            for _ in 0..loc_rolls {
                if !def.is_alive() {
                    break;
                }
                let (margin, hit) = attack_margin(prof, specialty, rng);
                if !hit {
                    log.push(CombatEvent::Attack {
                        attacker: attacker.name.clone(),
                        defender: def.name.clone(),
                        weapon: gear.id.clone(),
                        hit: false,
                        margin,
                        roll_d20: None,
                        attack_total: None,
                        defense_tn: None,
                        damage_roll: None,
                        damage_effective: None,
                        location: None,
                        mechanism: None,
                        severity: None,
                        bleed_started: false,
                        bleed_elapsed: None,
                        bleed_lethal_at: None,
                        silent: false,
                        dual_wield_penalty: false,
                    });
                    continue;
                }
                apply_gear_hit(gear, &attacker.name, def, margin, stick, log, rng);
            }
        }
        return Ok(());
    }

    // Single-target multi-bolt (FireBolt).
    let bolts = gear.bolts();
    if let Some((_, def)) = defenders.iter_mut().find(|(id, _)| id == primary_id) {
        for _ in 0..bolts {
            if !def.is_alive() {
                break;
            }
            let (margin, hit) = attack_margin(prof, specialty, rng);
            if !hit {
                log.push(CombatEvent::Attack {
                    attacker: attacker.name.clone(),
                    defender: def.name.clone(),
                    weapon: gear.id.clone(),
                    hit: false,
                    margin,
                    roll_d20: None,
                    attack_total: None,
                    defense_tn: None,
                    damage_roll: None,
                    damage_effective: None,
                    location: None,
                    mechanism: None,
                    severity: None,
                    bleed_started: false,
                    bleed_elapsed: None,
                    bleed_lethal_at: None,
                    silent: false,
                    dual_wield_penalty: false,
                });
                continue;
            }
            apply_gear_hit(gear, &attacker.name, def, margin, stick, log, rng);
        }
    }
    Ok(())
}

/// Legal gate then resolve Destruction from a CastDraft.
pub fn cast_combat_from_draft<R: Rng>(
    draft: &CastDraft,
    catalog: &GearCatalog,
    inv: &mut InventoryCharges,
    distances: &mut SceneDistances,
    attacker: &Fighter,
    defenders: &mut [(String, Fighter)],
    ranks: &SkillRanks,
    specialty_bonus: i32,
    log: &mut RoundLog,
    rng: &mut R,
) -> Result<(), String> {
    let gear = catalog
        .get(&draft.spell_or_item_id)
        .ok_or_else(|| "Unknown spell/item.".to_string())?;
    if gear.school != SpellSchool::Destruction {
        return Err("Not a Destruction item — use school pipeline.".into());
    }
    let primary = draft
        .target_ids
        .first()
        .cloned()
        .or_else(|| defenders.first().map(|(id, _)| id.clone()))
        .unwrap_or_else(|| "dewr".into());
    resolve_gear_combat(
        gear,
        inv,
        distances,
        attacker,
        defenders,
        &primary,
        ranks,
        specialty_bonus,
        log,
        rng,
    )
    .map_err(|e| e.message())
}

/// Collect actors within AoE of epicenter (for callers that filter first).
#[allow(dead_code)]
pub fn actors_in_blast(
    distances: &SceneDistances,
    actor_ids: &[String],
    max_band: DistanceBand,
) -> Vec<String> {
    actor_ids
        .iter()
        .filter(|id| distances.band_to_epicenter(id).rank() <= max_band.rank())
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::armor::ArmorPiece;
    use crate::combat::body::BodyPlan;
    use crate::combat::gear::builtin_gear;
    use crate::combat::injury::InjurySheet;
    use crate::weapons::Weapon;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    fn fighter(id: &str, name: &str) -> Fighter {
        Fighter {
            id: id.into(),
            name: name.into(),
            weapon: Weapon::None,
            off_hand: None,
            dual_wield_proficient: false,
            proficiency: ProficiencyRank::Trained,
            str: 12,
            dex: 12,
            con: 12,
            size: crate::combat::CreatureSize::Medium,
            mounted: false,
            body: BodyPlan::humanoid(),
            armor: vec![ArmorPiece::clothing()],
            injuries: InjurySheet::default(),
            is_player: false,
            reach_override: None,
            prefer_mechanism: None,
            ranged_override: None,
        }
    }

    #[test]
    fn firebolt_three_bolts() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "scroll_firebolt")
            .unwrap();
        let mut inv = InventoryCharges::default();
        inv.ensure(&g);
        let mut dist = SceneDistances::default();
        dist.set("pc", "dewr", DistanceBand::Near);
        dist.set_center("pc", DistanceBand::Near);
        dist.set_center("dewr", DistanceBand::Near);
        let atk = fighter("pc", "You");
        let mut defs = vec![("dewr".into(), fighter("dewr", "Dewr"))];
        let mut log = RoundLog::default();
        let mut rng = StdRng::seed_from_u64(7);
        let ranks = SkillRanks::default();
        resolve_gear_combat(
            &g, &mut inv, &mut dist, &atk, &mut defs, "dewr", &ranks, 0, &mut log, &mut rng,
        )
        .unwrap();
        let attacks = log
            .events
            .iter()
            .filter(|e| matches!(e, CombatEvent::Attack { .. }))
            .count();
        assert_eq!(attacks, 3);
        assert_eq!(inv.items.get("scroll_firebolt").unwrap().charges, 0);
    }

    #[test]
    fn out_of_range_hard_miss() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "m1911")
            .unwrap();
        let mut inv = InventoryCharges::default();
        inv.ensure(&g).charges = 7;
        let mut dist = SceneDistances::default();
        dist.set("pc", "dewr", DistanceBand::Out);
        let atk = fighter("pc", "You");
        let mut defs = vec![("dewr".into(), fighter("dewr", "Dewr"))];
        let mut log = RoundLog::default();
        let mut rng = StdRng::seed_from_u64(1);
        let ranks = SkillRanks::default();
        resolve_gear_combat(
            &g, &mut inv, &mut dist, &atk, &mut defs, "dewr", &ranks, 0, &mut log, &mut rng,
        )
        .unwrap();
        assert!(defs[0].1.injuries.is_healthy());
        assert_eq!(inv.items.get("m1911").unwrap().charges, 6);
    }

    #[test]
    fn pistol_ignores_destruction_school_rank() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "m1911")
            .unwrap();
        let mut ranks = SkillRanks::default();
        ranks.set_school(
            crate::combat::gear::SpellSchool::Destruction,
            ProficiencyRank::Master,
        );
        ranks.set_weapon("pistol", ProficiencyRank::Untrained);
        assert_eq!(ranks.rank_for(&g.skill), ProficiencyRank::Untrained);
    }

    #[test]
    fn arrow_sticks_bullet_does_not() {
        let bow = builtin_gear()
            .into_iter()
            .find(|x| x.id == "short_bow")
            .unwrap();
        let pistol = builtin_gear()
            .into_iter()
            .find(|x| x.id == "m1911")
            .unwrap();
        assert!(bow.sticks());
        assert!(pistol.pass_through());
        assert!(!pistol.sticks());
    }

    #[test]
    fn grenade_hits_near_epicenter() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "frag_grenade")
            .unwrap();
        let mut inv = InventoryCharges::default();
        inv.ensure(&g);
        let mut dist = SceneDistances::default();
        dist.set("pc", "dewr", DistanceBand::Near);
        dist.set("pc", "groll", DistanceBand::Near);
        dist.set("dewr", "groll", DistanceBand::Near);
        let atk = fighter("pc", "You");
        let mut defs = vec![
            ("dewr".into(), fighter("dewr", "Dewr")),
            ("groll".into(), fighter("groll", "Groll")),
        ];
        let mut log = RoundLog::default();
        let mut rng = StdRng::seed_from_u64(99);
        let ranks = SkillRanks::default();
        resolve_gear_combat(
            &g, &mut inv, &mut dist, &atk, &mut defs, "dewr", &ranks, 0, &mut log, &mut rng,
        )
        .unwrap();
        let attacks = log
            .events
            .iter()
            .filter(|e| matches!(e, CombatEvent::Attack { .. }))
            .count();
        // 2 targets × 2 location rolls = up to 4 attack events
        assert!(
            attacks >= 2,
            "aoe should roll multiple attacks, got {attacks}"
        );
    }
}
