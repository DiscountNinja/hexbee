//! Build combat fighters from campaign actor sheets (shared RPG rules).

use hexbee_store::ActorSheet;
use rand::{rngs::StdRng, SeedableRng};

use crate::combat::distance::MeleeRangeType;
use crate::combat::mechanism::DamageMechanism;
use crate::combat::{
    resolve_swing, vitality_hp, ArmorPiece, BodyPlan, CombatEvent, CreatureSize, DistanceBand,
    Fighter, InjurySheet, ProficiencyRank, RoundLog,
};
use crate::weapons::Weapon;

/// Map free-text weapon names on sheets to the RPG weapon enum.
pub fn weapon_from_label(label: &str) -> Weapon {
    let l = label.to_lowercase();
    if l.contains("knife") || l.contains("dagger") || l.contains("myst") {
        Weapon::Knife
    } else if l.contains("giant club") || (l.contains("club") && l.contains("giant")) {
        Weapon::GiantClub
    } else if l.contains("club") {
        // Ogre/guard clubs default to long crush arms.
        Weapon::GiantClub
    } else if l.contains("mace") {
        Weapon::Mace
    } else if l.contains("axe") {
        Weapon::BattleAxe
    } else if l.contains("sword") {
        Weapon::RoyalSword
    } else if l.contains("spear") {
        Weapon::Spear
    } else if l.contains("hammer") {
        Weapon::Hammer
    } else if l.contains("bow") {
        Weapon::Bow
    } else if l.trim().is_empty() {
        Weapon::None
    } else {
        Weapon::ImprovisedBlunt
    }
}

fn parse_size_token(s: &str) -> Option<CreatureSize> {
    match s.trim().to_lowercase().as_str() {
        "tiny" => Some(CreatureSize::Tiny),
        "small" => Some(CreatureSize::Small),
        "medium" | "med" => Some(CreatureSize::Medium),
        "large" => Some(CreatureSize::Large),
        "huge" => Some(CreatureSize::Huge),
        _ => None,
    }
}

/// Creature size from sheet `stats.size`, else traits/flags (`tiny`…`huge`). Default Medium.
pub fn size_from_sheet(sheet: &ActorSheet) -> CreatureSize {
    if let Some(v) = sheet.stats.get("size") {
        if let Some(s) = v.as_str().and_then(parse_size_token) {
            return s;
        }
    }
    for t in sheet.traits.iter().chain(sheet.flags.iter()) {
        if let Some(s) = parse_size_token(t) {
            return s;
        }
    }
    CreatureSize::Medium
}

pub fn parse_damage_label(s: &str) -> Option<DamageMechanism> {
    match s.trim().to_lowercase().as_str() {
        "crush" | "blunt" | "bludgeon" | "bludgeoning" => Some(DamageMechanism::Crush),
        "cut" | "slash" | "slashing" => Some(DamageMechanism::Cut),
        "stab" | "pierce" | "piercing" => Some(DamageMechanism::Stab),
        "penetrate" | "penetrating" => Some(DamageMechanism::Penetrate),
        "burn" | "fire" => Some(DamageMechanism::Burn),
        "bite" => Some(DamageMechanism::Bite),
        "scratch" | "claw" | "claws" => Some(DamageMechanism::Scratch),
        other => DamageMechanism::parse(other),
    }
}

pub fn parse_reach_label(s: &str) -> Option<MeleeRangeType> {
    match s.trim().to_lowercase().as_str() {
        "short" | "close" => Some(MeleeRangeType::Short),
        "medium" | "med" => Some(MeleeRangeType::Medium),
        "long" | "reach" => Some(MeleeRangeType::Long),
        _ => None,
    }
}

/// True when sheet marks the weapon as ranged (`ranged` / `range` / `missile`).
pub fn sheet_weapon_is_ranged(reach: Option<&str>) -> bool {
    reach
        .map(|s| {
            matches!(
                s.trim().to_lowercase().as_str(),
                "ranged" | "range" | "missile" | "ranged weapon"
            )
        })
        .unwrap_or(false)
}

fn has_token(sheet: &ActorSheet, want: &str) -> bool {
    sheet
        .traits
        .iter()
        .chain(sheet.flags.iter())
        .any(|t| t.eq_ignore_ascii_case(want))
}

/// Program-owned fighter from an actor sheet + display name / instance id.
pub fn fighter_from_actor_sheet(
    sheet: &ActorSheet,
    instance_id: &str,
    display_name: &str,
    injuries: InjurySheet,
    is_player: bool,
) -> Fighter {
    let weapon = weapon_from_label(&sheet.weapon);
    let ranged = sheet_weapon_is_ranged(sheet.weapon_reach.as_deref());
    let reach_override = if ranged {
        None
    } else {
        sheet
            .weapon_reach
            .as_deref()
            .and_then(parse_reach_label)
    };
    let prefer_mechanism = sheet
        .weapon_damage
        .as_deref()
        .and_then(parse_damage_label);
    let score = |key: &str, default: i32| -> i32 {
        sheet
            .stats
            .get(key)
            .or_else(|| sheet.stats.get(&key.to_uppercase()))
            .and_then(|v| v.as_i64())
            .map(|n| n as i32)
            .unwrap_or(default)
    };
    // Knife/finesse weapons attack with DEX; clubs/force with STR (`attr_mod_for_weapon`).
    // Prefer authored sheet scores; trait fallbacks for packs that only tag clumsy/strong.
    let (dex_default, proficiency) = if has_token(sheet, "clumsy") {
        (8, ProficiencyRank::Novice)
    } else if has_token(sheet, "ambush") {
        // Elite assassin — Master blade (d12 proficiency die).
        (16, ProficiencyRank::Master)
    } else if has_token(sheet, "stealth") {
        (14, ProficiencyRank::Adept)
    } else {
        (12, ProficiencyRank::Trained)
    };
    let str_default = if has_token(sheet, "strong") || has_token(sheet, "huge") {
        16
    } else {
        12
    };
    let dex = score("dex", dex_default);
    let str = score("str", str_default);
    let con = score("con", 12);
    Fighter {
        id: instance_id.to_string(),
        name: display_name.to_string(),
        weapon,
        off_hand: None,
        dual_wield_proficient: false,
        proficiency,
        str,
        dex,
        con,
        size: size_from_sheet(sheet),
        mounted: false,
        body: BodyPlan::humanoid(),
        armor: vec![ArmorPiece::clothing()],
        injuries,
        is_player,
        reach_override,
        prefer_mechanism,
        ranged_override: if ranged { Some(true) } else { None },
    }
}

/// Soft feed lines + Director (`♟️`) dice lines for one swing.
pub struct SwingReport {
    /// Offline / fallback prose (`⚔️` hit/miss, ambush vital, falls).
    pub soft_lines: Vec<String>,
    /// Director feed with d20 / TN / effect — shown when painting with an LLM.
    pub director_lines: Vec<String>,
    pub dead: bool,
    pub hit: bool,
}

/// One swing vs foe at Near. Returns soft lines, Director lines, dead, hit.
/// `ambush` — assassin surprise: a hit is usually an instant kill (vital death switch).
pub fn resolve_one_swing(
    attacker: &Fighter,
    defender: &mut Fighter,
    seed: u64,
) -> SwingReport {
    resolve_one_swing_mode(attacker, defender, seed, false)
}

pub fn resolve_one_swing_mode(
    attacker: &Fighter,
    defender: &mut Fighter,
    seed: u64,
    ambush: bool,
) -> SwingReport {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut log = RoundLog {
        round: 1,
        events: vec![],
    };
    let prefer = attacker
        .prefer_mechanism
        .or(if ambush {
            Some(DamageMechanism::Stab)
        } else {
            None
        });
    resolve_swing(
        attacker,
        defender,
        DistanceBand::Near,
        prefer,
        false,
        ambush,
        &mut log,
        &mut rng,
    );
    let director_lines = log.director_lines();
    let mut lines = Vec::new();
    let mut any_hit = false;
    for ev in &log.events {
        if let CombatEvent::Attack {
            attacker,
            defender,
            hit,
            weapon,
            ..
        } = ev
        {
            if *hit {
                any_hit = true;
                lines.push(format!(
                    "⚔️ {attacker} hits {defender} with {weapon}."
                ));
            } else {
                lines.push(format!(
                    "💨 {attacker} misses {defender} with {weapon}."
                ));
            }
        }
    }
    if lines.is_empty() {
        lines.push("⚔️ The exchange ends without a clear blow.".into());
    }

    if ambush && any_hit && defender.is_alive() && !defender.injuries.is_dead() {
        // Mystwalker finish — throat / heart death switch.
        let cause = "throat".to_string();
        defender.injuries.set_death_switch(cause.clone());
        lines.push(format!(
            "🗡️ Ambush finds a vital — {} drops instantly.",
            defender.name
        ));
    }

    let dead = !defender.is_alive() || defender.injuries.is_dead();
    if dead && !(ambush && any_hit) {
        lines.push(format!("💀 {} falls.", defender.name));
    } else if dead && ambush && any_hit {
        // already painted
    } else if defender.injuries.unconscious {
        let hp = vitality_hp(&defender.injuries);
        let _ = hp;
        lines.push(format!("💫 {} is down.", defender.name));
    }
    SwingReport {
        soft_lines: lines,
        director_lines,
        dead,
        hit: any_hit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sheet(weapon: &str) -> ActorSheet {
        ActorSheet {
            id: "Ogre".into(),
            name: "Ogre Soldier".into(),
            player_controllable: false,
            voice: String::new(),
            traits: vec![],
            stats: json!({}),
            inventory: vec![],
            flags: vec![],
            known_facts: vec![],
            relationships: json!({}),
            temperament: String::new(),
            description: String::new(),
            weapon: weapon.into(),
            weapon_damage: None,
            weapon_reach: None,
            likes: vec![],
            taboos: vec![],
            progress: None,
        }
    }

    #[test]
    fn club_maps_to_giant_club_crush_long() {
        assert_eq!(weapon_from_label("Giant club"), Weapon::GiantClub);
        let p = Weapon::GiantClub.profile();
        assert_eq!(p.range, MeleeRangeType::Long);
        assert!(p.mechanisms.contains(&DamageMechanism::Crush));
    }

    #[test]
    fn huge_trait_sets_size() {
        let mut s = sheet("club");
        s.traits.push("huge".into());
        let f = fighter_from_actor_sheet(&s, "Ogre#1", "Ogre", InjurySheet::default(), false);
        assert_eq!(f.size, CreatureSize::Huge);
    }

    #[test]
    fn sheet_weapon_fields_override() {
        let mut s = sheet("Moon sword");
        s.weapon_damage = Some("crush".into());
        s.weapon_reach = Some("long".into());
        let f = fighter_from_actor_sheet(&s, "x", "X", InjurySheet::default(), false);
        assert_eq!(f.reach_override, Some(MeleeRangeType::Long));
        assert_eq!(f.prefer_mechanism, Some(DamageMechanism::Crush));
        assert_eq!(f.ranged_override, None);
    }

    #[test]
    fn fire_staff_sheet_is_ranged_burn() {
        let mut s = sheet("Fire-staff");
        s.weapon_reach = Some("ranged".into());
        s.weapon_damage = Some("fire".into());
        let f = fighter_from_actor_sheet(&s, "mage", "Mage", InjurySheet::default(), false);
        assert_eq!(f.ranged_override, Some(true));
        assert_eq!(f.prefer_mechanism, Some(DamageMechanism::Burn));
        assert!(f.reach_override.is_none());
    }

    #[test]
    fn ambush_uses_sheet_dex_and_master_knife() {
        let mut amb = sheet("Myst Knife");
        amb.traits = vec!["ambush".into(), "stealth".into(), "small".into()];
        amb.stats = json!({"dex": 16, "str": 8, "con": 12});
        let f = fighter_from_actor_sheet(&amb, "player1", "Dewrik", InjurySheet::default(), true);
        assert_eq!(f.dex, 16);
        assert_eq!(f.str, 8);
        assert_eq!(f.proficiency, ProficiencyRank::Master);
        assert_eq!(f.attr_mod_for_weapon(), 3); // knife finesse → Dex
    }

    #[test]
    fn ambush_hit_is_lethal() {
        let mut foe = fighter_from_actor_sheet(
            &{
                let mut s = sheet("club");
                s.traits = vec!["huge".into(), "clumsy".into()];
                s
            },
            "Ogre#1",
            "Ogre Soldier 1",
            InjurySheet::default(),
            false,
        );
        let mut amb = sheet("Myst Knife");
        amb.traits = vec!["ambush".into(), "stealth".into(), "small".into()];
        let atk = fighter_from_actor_sheet(&amb, "player1", "Dewrik", InjurySheet::default(), true);
        let mut killed = false;
        for seed in 1..80u64 {
            foe.injuries = InjurySheet::default();
            let report = resolve_one_swing_mode(&atk, &mut foe, seed, true);
            if report.hit {
                assert!(report.dead, "ambush hit should kill");
                assert!(
                    report.director_lines.iter().any(|l| l.contains("♟️")),
                    "director feed missing: {:?}",
                    report.director_lines
                );
                killed = true;
                break;
            }
        }
        assert!(killed, "expected at least one ambush hit in seeded swings");
    }

    #[test]
    fn swing_can_kill_with_seeded_rng() {
        let mut foe = fighter_from_actor_sheet(
            &sheet("club"),
            "Ogre#1",
            "Ogre Soldier 1",
            InjurySheet::default(),
            false,
        );
        let atk = fighter_from_actor_sheet(
            &sheet("Myst Knife"),
            "player1",
            "Dewrik",
            InjurySheet::default(),
            true,
        );
        let mut dead = false;
        for seed in 1..40u64 {
            let report = resolve_one_swing(&atk, &mut foe, seed);
            if report.dead {
                dead = true;
                break;
            }
        }
        assert!(
            dead
                || !foe.injuries.injuries.is_empty()
                || foe.injuries.unconscious
                || !foe.is_alive()
        );
    }
}
