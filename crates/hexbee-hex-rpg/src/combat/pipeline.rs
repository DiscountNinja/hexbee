//! Attack → defense → location → armor → severity pipeline.

use rand::Rng;

use crate::skills::ability_mod;
use crate::weapons::Weapon;

use super::armor::{best_soak, ArmorPiece};
use super::body::{bias_toward_vital, BodyPlan, CreatureSize};
use super::distance::{melee_range_accuracy_steps, DistanceBand, MeleeRangeType};
use super::injury::{make_wound, InjurySheet};
use super::log::{CombatEvent, RoundLog};
use super::mechanism::{DamageMechanism, WoundSeverity};
use super::proficiency::ProficiencyRank;

#[derive(Debug, Clone)]
pub struct Fighter {
    pub id: String,
    pub name: String,
    pub weapon: Weapon,
    pub off_hand: Option<Weapon>,
    pub dual_wield_proficient: bool,
    pub proficiency: ProficiencyRank,
    pub str: i32,
    pub dex: i32,
    pub con: i32,
    pub size: CreatureSize,
    pub mounted: bool,
    pub body: BodyPlan,
    pub armor: Vec<ArmorPiece>,
    pub injuries: InjurySheet,
    pub is_player: bool,
    /// Sheet override for weapon reach (e.g. club → long).
    pub reach_override: Option<MeleeRangeType>,
    /// Preferred damage mechanism from sheet (`crush` / blunt, …).
    pub prefer_mechanism: Option<DamageMechanism>,
    /// Sheet `weapon_reach: ranged` — treat as a ranged weapon.
    pub ranged_override: Option<bool>,
}

impl Fighter {
    pub fn effective_size(&self) -> CreatureSize {
        if self.mounted {
            self.size.bump(1)
        } else {
            self.size
        }
    }

    pub fn is_alive(&self) -> bool {
        self.injuries.is_alive()
    }

    pub fn consciousness_threshold(&self) -> i32 {
        8 + ability_mod(self.con).max(0)
    }

    pub fn attr_mod_for_weapon(&self) -> i32 {
        let p = self.weapon.profile();
        if p.finesse && !p.force {
            ability_mod(self.dex).clamp(-3, 3)
        } else if p.force && !p.finesse {
            ability_mod(self.str).clamp(-3, 3)
        } else {
            ability_mod(self.str)
                .max(ability_mod(self.dex))
                .clamp(-3, 3)
        }
    }
}

fn roll_die<R: Rng>(faces: u8, rng: &mut R) -> i32 {
    rng.gen_range(1..=faces) as i32
}

/// Resolve one attack swing. Mutates defender injuries; appends to log.
pub fn resolve_swing<R: Rng>(
    attacker: &Fighter,
    defender: &mut Fighter,
    distance: DistanceBand,
    prefer_mechanism: Option<DamageMechanism>,
    dual_wield_penalty: bool,
    silent_ok: bool,
    log: &mut RoundLog,
    rng: &mut R,
) {
    if !defender.is_alive() || !attacker.is_alive() {
        return;
    }
    let mut profile = attacker.weapon.profile();
    if let Some(r) = attacker.reach_override {
        profile.range = r;
    }
    if attacker.ranged_override == Some(true) {
        profile.ranged = true;
        profile.finesse = true;
        profile.force = false;
    }
    let prefer_mechanism = prefer_mechanism.or(attacker.prefer_mechanism);
    if profile.ranged {
        if matches!(distance, DistanceBand::Out) {
            log.push(CombatEvent::Attack {
                attacker: attacker.name.clone(),
                defender: defender.name.clone(),
                weapon: attacker.weapon.display_name().into(),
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
                dual_wield_penalty,
            });
            return;
        }
    } else if !distance.melee_ok() {
        log.push(CombatEvent::Attack {
            attacker: attacker.name.clone(),
            defender: defender.name.clone(),
            weapon: attacker.weapon.display_name().into(),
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
            dual_wield_penalty,
        });
        return;
    }

    // Constriction: long weapons hampered when flagged on attacker context — caller can pass
    // via dual_wield_penalty-like flag; handled as accuracy −d4 if long + cramped.
    let def_range = defender
        .reach_override
        .unwrap_or(defender.weapon.profile().range);
    let mut reach_steps = melee_range_accuracy_steps(profile.range, def_range);
    if distance == DistanceBand::Here && profile.range == MeleeRangeType::Long {
        reach_steps = -1; // cramped
    }

    let d20 = roll_die(20, rng);
    let prof = attacker.proficiency.roll(rng);
    let attr = attacker.attr_mod_for_weapon();
    let mut reach_bonus = 0;
    for _ in 0..reach_steps.unsigned_abs() {
        let d = roll_die(4, rng);
        if reach_steps > 0 {
            reach_bonus += d;
        } else {
            reach_bonus -= d;
        }
    }
    let mut penalty = 0;
    if dual_wield_penalty {
        penalty -= roll_die(4, rng);
    }

    let attack_total = d20 + prof + attr + reach_bonus + penalty;
    let def_prof = defender.proficiency.roll(rng);
    let def_tn = 10 + def_prof + ability_mod(defender.dex).clamp(-3, 3);
    let margin = attack_total - def_tn;
    let hit = margin >= 0;

    if !hit {
        log.push(CombatEvent::Attack {
            attacker: attacker.name.clone(),
            defender: defender.name.clone(),
            weapon: attacker.weapon.display_name().into(),
            hit: false,
            margin,
            roll_d20: Some(d20),
            attack_total: Some(attack_total),
            defense_tn: Some(def_tn),
            damage_roll: None,
            damage_effective: None,
            location: None,
            mechanism: None,
            severity: None,
            bleed_started: false,
            bleed_elapsed: None,
            bleed_lethal_at: None,
            silent: silent_ok && profile.quiet,
            dual_wield_penalty,
        });
        return;
    }

    let faces = defender.body.die_faces();
    let raw = roll_die(faces, rng) as u8;
    let loc_roll = bias_toward_vital(raw, &defender.body, attacker.proficiency.vital_bias());
    let part = defender
        .body
        .part_for_roll(loc_roll)
        .cloned()
        .unwrap_or_else(|| defender.body.parts[0].clone());

    let mechanism = profile.pick_mechanism(prefer_mechanism);
    let damage_die = roll_die(profile.die, rng);
    let mut dmg = damage_die;
    dmg += margin / 3;
    // Size advantage bigger → smaller (unless high proficiency bypass).
    let size_delta = attacker
        .effective_size()
        .advantage_over(defender.effective_size());
    if size_delta > 0 && attacker.proficiency < ProficiencyRank::Expert {
        dmg += size_delta;
    }
    if profile.shallow && !part.vital {
        dmg = dmg.min(5);
    }
    if profile.crushing {
        dmg += 2;
    }

    let soak = best_soak(&defender.armor, &part.id, mechanism);
    let effective = (dmg - soak).max(0);
    let mut severity = WoundSeverity::from_effective(effective);
    if part.vital && attacker.proficiency >= ProficiencyRank::Adept && effective >= 3 {
        severity = severity.max(WoundSeverity::Deep);
    }

    let wound_id = format!("w_{}_{}", defender.injuries.injuries.len() + 1, part.id);
    let mut wound = make_wound(&wound_id, &part.id, mechanism, severity, part.carrying);
    if part.grip {
        wound.flags.push("grip_impaired".into());
    }
    if part.mobility {
        wound.flags.push("mobility_impaired".into());
    }

    let mut death_cause = None;
    let mut stump_tear = false;
    if severity == WoundSeverity::Catastrophic {
        if let Some(sw) = &part.death_switch {
            death_cause = Some(sw.clone());
        } else if part.vital {
            death_cause = Some(part.id.clone());
        } else if part.carrying || part.mobility || part.grip {
            // Limb destroyed — crush prefers loss over bleed; any tear opens a stump.
            wound.flags.push("amputate".into());
            InjurySheet::apply_stump_bleed(&mut wound);
            stump_tear = true;
        }
    }

    let bleed_started = wound.bleed.is_some();
    let (bleed_elapsed, bleed_lethal_at) = wound
        .bleed
        .as_ref()
        .map(|b| (Some(b.elapsed), Some(b.lethal_at)))
        .unwrap_or((None, None));
    defender
        .injuries
        .apply_wound(wound, defender.consciousness_threshold());
    if let Some(cause) = death_cause {
        defender.injuries.set_death_switch(cause.clone());
        log.push(CombatEvent::Switch {
            subject: defender.name.clone(),
            switch: "dead".into(),
            reason: cause,
        });
    } else if defender.injuries.unconscious {
        log.push(CombatEvent::Switch {
            subject: defender.name.clone(),
            switch: "unconscious".into(),
            reason: if stump_tear {
                "limb_loss".into()
            } else {
                "pain_threshold".into()
            },
        });
    } else if stump_tear {
        log.push(CombatEvent::Switch {
            subject: defender.name.clone(),
            switch: "maimed".into(),
            reason: part.id.clone(),
        });
    }

    log.push(CombatEvent::Attack {
        attacker: attacker.name.clone(),
        defender: defender.name.clone(),
        weapon: attacker.weapon.display_name().into(),
        hit: true,
        margin,
        roll_d20: Some(d20),
        attack_total: Some(attack_total),
        defense_tn: Some(def_tn),
        damage_roll: Some(damage_die),
        damage_effective: Some(effective),
        location: Some(part.label.clone()),
        mechanism: Some(mechanism.as_str().into()),
        severity: Some(severity.as_str().into()),
        bleed_started,
        bleed_elapsed,
        bleed_lethal_at,
        silent: silent_ok && profile.quiet,
        dual_wield_penalty,
    });
}

/// One turn's attacks for a fighter (1 or 2 if dual wielding).
pub fn resolve_attacker_turn<R: Rng>(
    attacker: &Fighter,
    defender: &mut Fighter,
    distance: DistanceBand,
    log: &mut RoundLog,
    rng: &mut R,
) {
    let silent = crate::weapons::can_be_silent(attacker.weapon, attacker.proficiency);
    let dual = attacker.off_hand.is_some();
    let penalty = dual && !attacker.dual_wield_proficient;
    resolve_swing(
        attacker, defender, distance, None, penalty, silent, log, rng,
    );
    if dual && defender.is_alive() && attacker.is_alive() {
        let mut off = attacker.clone();
        if let Some(w) = attacker.off_hand {
            off.weapon = w;
        }
        resolve_swing(
            &off,
            defender,
            distance,
            None,
            penalty,
            silent && crate::weapons::can_be_silent(off.weapon, attacker.proficiency),
            log,
            rng,
        );
    }
}

pub fn finish_off(attacker: &Fighter, defender: &mut Fighter, log: &mut RoundLog) {
    if !defender.injuries.unconscious && defender.is_alive() {
        return;
    }
    defender
        .injuries
        .set_death_switch(format!("finish_off_by_{}", attacker.id));
    log.push(CombatEvent::FinishOff {
        actor: attacker.name.clone(),
        target: defender.name.clone(),
    });
    log.push(CombatEvent::Switch {
        subject: defender.name.clone(),
        switch: "dead".into(),
        reason: "finish_off".into(),
    });
}

/// Legacy-shaped result for old call sites.
#[derive(Debug, Clone)]
pub struct AttackResult {
    pub attacker: String,
    pub defender: String,
    pub hit: bool,
    pub damage: u8,
    pub defender_hp_after: i32,
    pub log_line: String,
}

/// Map injury state to a fake HP for status bars (100 healthy → 0 dead).
pub fn vitality_hp(sheet: &InjurySheet) -> i32 {
    if sheet.is_dead() {
        return 0;
    }
    let mut hp = 10;
    for w in &sheet.injuries {
        hp -= 1 + w.severity.bleed_scale();
    }
    if sheet.unconscious {
        hp = hp.min(1);
    }
    hp.max(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    fn fighter(name: &str, weapon: Weapon) -> Fighter {
        Fighter {
            id: name.to_lowercase(),
            name: name.into(),
            weapon,
            off_hand: None,
            dual_wield_proficient: false,
            proficiency: ProficiencyRank::Trained,
            str: 12,
            dex: 14,
            con: 12,
            size: CreatureSize::Medium,
            mounted: false,
            body: BodyPlan::humanoid(),
            armor: vec![ArmorPiece::clothing()],
            injuries: InjurySheet::default(),
            is_player: name == "You",
            reach_override: None,
            prefer_mechanism: None,
            ranged_override: None,
        }
    }

    #[test]
    fn swing_can_wound() {
        let mut rng = StdRng::seed_from_u64(42);
        let atk = fighter("You", Weapon::Knife);
        let mut def = fighter("Dewr", Weapon::Knife);
        let mut log = RoundLog {
            round: 1,
            events: vec![],
        };
        for _ in 0..20 {
            if !def.is_alive() {
                break;
            }
            resolve_swing(
                &atk,
                &mut def,
                DistanceBand::Near,
                None,
                false,
                true,
                &mut log,
                &mut rng,
            );
        }
        assert!(
            !def.injuries.is_healthy()
                || log
                    .events
                    .iter()
                    .any(|e| matches!(e, CombatEvent::Attack { hit: true, .. }))
        );
    }

    #[test]
    fn finish_off_kills_unconscious() {
        let atk = fighter("You", Weapon::Knife);
        let mut def = fighter("Dewr", Weapon::Knife);
        def.injuries.unconscious = true;
        let mut log = RoundLog::default();
        finish_off(&atk, &mut def, &mut log);
        assert!(def.injuries.is_dead());
    }

    #[test]
    fn dual_wield_logs_two_swings() {
        let mut rng = StdRng::seed_from_u64(3);
        let mut atk = fighter("You", Weapon::Knife);
        atk.off_hand = Some(Weapon::Knife);
        atk.dual_wield_proficient = false;
        let mut def = fighter("Dewr", Weapon::None);
        let mut log = RoundLog::default();
        resolve_attacker_turn(&atk, &mut def, DistanceBand::Near, &mut log, &mut rng);
        let swings = log
            .events
            .iter()
            .filter(|e| matches!(e, CombatEvent::Attack { .. }))
            .count();
        assert!(
            swings >= 2,
            "dual wield should attempt two attacks, got {swings}"
        );
    }

    #[test]
    fn mounted_bumps_size() {
        let mut f = fighter("You", Weapon::Spear);
        f.mounted = true;
        assert_eq!(f.effective_size(), CreatureSize::Large);
    }
}
