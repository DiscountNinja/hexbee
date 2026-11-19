//! Concealment, notice contests, ambush/muffle, super-hearing, AOS select — shared RPG.

use hexbee_store::ActorSheet;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::combat::ProficiencyRank;
use crate::faction::{
    effective_flags, factions_hostile, sheet_attentive, sheet_faction, Faction,
};
use crate::fighter_sheet::weapon_from_label;
use crate::skills::{ability_mod, PROFICIENCY_BONUS};
use crate::weapons::can_be_silent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Concealment {
    #[default]
    Clear,
    Stealth,
    Hidden,
    Hiding,
}

impl Concealment {
    pub fn blocks_auto_notice(self) -> bool {
        !matches!(self, Self::Clear)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Stealth => "stealth",
            Self::Hidden => "hidden",
            Self::Hiding => "hiding",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConcealDeny {
    pub reason: String,
}

fn has_trait(traits: &[String], want: &str) -> bool {
    let w = want.to_lowercase();
    traits.iter().any(|t| t.eq_ignore_ascii_case(&w))
}

fn inventory_has_cloak(inventory: &[String]) -> bool {
    inventory
        .iter()
        .any(|i| i.to_lowercase().contains("cloak"))
}

pub fn can_enter_concealment(
    posture: Concealment,
    traits: &[String],
    inventory: &[String],
    props_available: bool,
) -> Result<(), ConcealDeny> {
    match posture {
        Concealment::Clear => Ok(()),
        Concealment::Stealth => {
            if has_trait(traits, "stealth") {
                Ok(())
            } else {
                Err(ConcealDeny {
                    reason: "You need the stealth trait.".into(),
                })
            }
        }
        Concealment::Hidden => {
            if !has_trait(traits, "stealth") {
                return Err(ConcealDeny {
                    reason: "You need the stealth trait.".into(),
                });
            }
            if !inventory_has_cloak(inventory) {
                return Err(ConcealDeny {
                    reason: "You need a cloak to hide.".into(),
                });
            }
            Ok(())
        }
        Concealment::Hiding => {
            if !has_trait(traits, "stealth") {
                return Err(ConcealDeny {
                    reason: "You need the stealth trait.".into(),
                });
            }
            if !props_available {
                return Err(ConcealDeny {
                    reason: "Nothing here to hide behind.".into(),
                });
            }
            Ok(())
        }
    }
}

fn score_from_stats(stats: &Value, key: &str, default: i32) -> i32 {
    stats
        .get(key)
        .or_else(|| stats.get(&key.to_uppercase()))
        .and_then(|v| v.as_i64())
        .map(|n| n as i32)
        .unwrap_or(default)
}

pub fn stealth_bonus(traits: &[String], stats: &Value) -> i32 {
    let trained = has_trait(traits, "stealth");
    let dex = score_from_stats(stats, "dex", if trained { 14 } else { 10 });
    let mut b = ability_mod(dex);
    if trained {
        b += PROFICIENCY_BONUS as i32;
    }
    b
}

pub fn awareness_bias(traits: &[String], flags: &[String]) -> i32 {
    let mut bias = 0;
    for s in traits.iter().chain(flags.iter()) {
        match s.to_lowercase().as_str() {
            "dumb" | "slow" => bias -= 2,
            "detective" | "cautious" | "command" => bias += 2,
            _ => {}
        }
    }
    bias
}

pub fn stealth_enter_dc(hardest_bias: i32) -> u8 {
    (10 + hardest_bias).clamp(5, 30) as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StealthEnterRoll {
    pub roll: i32,
    pub bonus: i32,
    pub total: i32,
    pub dc: u8,
    pub success: bool,
}

impl StealthEnterRoll {
    pub fn report(self, posture: &str) -> String {
        let verb = if self.success {
            format!("You slip into {posture}")
        } else {
            format!("Stealth fails — you stay exposed")
        };
        format!(
            "{verb} (d20 {} {:+} = {} vs DC {}).",
            self.roll, self.bonus, self.total, self.dc
        )
    }
}

/// d20 + stealth bonus vs enter DC.
pub fn resolve_stealth_enter<R: Rng>(bonus: i32, dc: u8, rng: &mut R) -> StealthEnterRoll {
    let roll = rng.gen_range(1..=20);
    let total = roll + bonus;
    StealthEnterRoll {
        roll,
        bonus,
        total,
        dc,
        success: total >= i32::from(dc),
    }
}

pub fn roll_stealth_enter<R: Rng>(bonus: i32, dc: u8, rng: &mut R) -> bool {
    resolve_stealth_enter(bonus, dc, rng).success
}

pub fn perception_total<R: Rng>(
    traits: &[String],
    flags: &[String],
    stats: &Value,
    rng: &mut R,
) -> i32 {
    let wis = score_from_stats(stats, "wis", 10);
    rng.gen_range(1..=20) + ability_mod(wis) + awareness_bias(traits, flags)
}

pub fn npc_notices_seat<R: Rng>(
    seat_concealment: Concealment,
    seat_stealth_total: i32,
    npc_traits: &[String],
    npc_flags: &[String],
    npc_stats: &Value,
    rng: &mut R,
) -> bool {
    if !sheet_attentive(npc_traits, npc_flags) {
        return false;
    }
    if !seat_concealment.blocks_auto_notice() {
        return true;
    }
    let perc = perception_total(npc_traits, npc_flags, npc_stats, rng);
    perc >= seat_stealth_total
}

pub fn ambush_keeps_concealment(hit: bool, weapon_label: &str, traits: &[String]) -> bool {
    if !hit {
        return false;
    }
    if has_trait(traits, "muffle") {
        return true;
    }
    let w = weapon_from_label(weapon_label);
    can_be_silent(w, ProficiencyRank::Trained)
}

pub fn muffle_preserves_move(traits: &[String]) -> bool {
    has_trait(traits, "muffle")
}

pub fn break_concealment_on_move(traits: &[String]) -> bool {
    !muffle_preserves_move(traits)
}

/// Occupant row for adjacent hearing.
pub struct HearingOccupant<'a> {
    pub display_name: &'a str,
    pub intentionally_hiding: bool,
}

pub fn super_hearing_adjacent_labels(
    listener_traits: &[String],
    adjacent: &[HearingOccupant<'_>],
) -> Vec<String> {
    if !has_trait(listener_traits, "super-hearing")
        && !has_trait(listener_traits, "super_hearing")
    {
        return Vec::new();
    }
    adjacent
        .iter()
        .filter(|o| !o.intentionally_hiding)
        .map(|o| o.display_name.to_string())
        .collect()
}

#[derive(Debug, Clone)]
pub struct AoSCandidate {
    pub instance_id: String,
    pub controllable: bool,
    pub faction: Faction,
    pub traits: Vec<String>,
    pub flags: Vec<String>,
    pub runtime_flags: Option<Vec<String>>,
    pub stats: Value,
}

/// Pick opposing attentive NPCs that notice the seat (stable id order).
pub fn select_aos_targets<R: Rng>(
    seat_faction: Faction,
    seat_concealment: Concealment,
    seat_stealth_total: i32,
    room: &[AoSCandidate],
    rng: &mut R,
) -> Vec<String> {
    let mut ids: Vec<String> = room
        .iter()
        .filter(|c| {
            if c.controllable {
                return false;
            }
            if !factions_hostile(seat_faction, c.faction) {
                return false;
            }
            let flags = effective_flags(&c.flags, c.runtime_flags.as_deref());
            npc_notices_seat(
                seat_concealment,
                seat_stealth_total,
                &c.traits,
                &flags,
                &c.stats,
                rng,
            )
        })
        .map(|c| c.instance_id.clone())
        .collect();
    ids.sort();
    ids
}

pub fn candidate_from_sheet(
    instance_id: impl Into<String>,
    sheet: &ActorSheet,
    runtime_flags: Option<Vec<String>>,
) -> AoSCandidate {
    AoSCandidate {
        instance_id: instance_id.into(),
        controllable: sheet.player_controllable,
        faction: sheet_faction(sheet),
        traits: sheet.traits.clone(),
        flags: sheet.flags.clone(),
        runtime_flags,
        stats: sheet.stats.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use serde_json::json;

    #[test]
    fn stealth_bonus_uses_dex_and_training() {
        let trained = stealth_bonus(&["stealth".into()], &json!({"dex": 16}));
        // mod(+3) + prof(+2)
        assert_eq!(trained, 5);
        let untrained = stealth_bonus(&[], &json!({"dex": 10}));
        assert_eq!(untrained, 0);
    }

    #[test]
    fn resolve_stealth_shows_parts() {
        let mut rng = StdRng::seed_from_u64(1);
        let r = resolve_stealth_enter(5, 10, &mut rng);
        assert!(r.roll >= 1 && r.roll <= 20);
        assert_eq!(r.total, r.roll + 5);
        assert_eq!(r.success, r.total >= 10);
        let msg = r.report("stealth");
        assert!(msg.contains("d20"));
        assert!(msg.contains("DC 10"));
    }

    #[test]
    fn hide_needs_cloak() {
        let err = can_enter_concealment(
            Concealment::Hidden,
            &["stealth".into()],
            &["knife".into()],
            true,
        )
        .unwrap_err();
        assert!(err.reason.contains("cloak"));
        assert!(can_enter_concealment(
            Concealment::Hidden,
            &["stealth".into()],
            &["Myst Cloak".into()],
            true,
        )
        .is_ok());
    }

    #[test]
    fn clear_always_noticed_if_attentive() {
        let mut rng = StdRng::seed_from_u64(1);
        assert!(npc_notices_seat(
            Concealment::Clear,
            99,
            &[],
            &[],
            &json!({}),
            &mut rng
        ));
        assert!(!npc_notices_seat(
            Concealment::Clear,
            99,
            &["asleep".into()],
            &[],
            &json!({}),
            &mut rng
        ));
    }

    #[test]
    fn aos_skips_controllable() {
        let mut rng = StdRng::seed_from_u64(2);
        let room = vec![AoSCandidate {
            instance_id: "player2".into(),
            controllable: true,
            faction: Faction::Antagonist,
            traits: vec![],
            flags: vec![],
            runtime_flags: None,
            stats: json!({}),
        }];
        let hits = select_aos_targets(
            Faction::Protagonist,
            Concealment::Clear,
            10,
            &room,
            &mut rng,
        );
        assert!(hits.is_empty());
    }

    #[test]
    fn super_hearing_filters_hiding() {
        let labels = super_hearing_adjacent_labels(
            &["super-hearing".into()],
            &[
                HearingOccupant {
                    display_name: "Ogre",
                    intentionally_hiding: false,
                },
                HearingOccupant {
                    display_name: "Spy",
                    intentionally_hiding: true,
                },
            ],
        );
        assert_eq!(labels, vec!["Ogre".to_string()]);
    }

    #[test]
    fn muffle_keeps_move() {
        assert!(muffle_preserves_move(&["muffle".into()]));
        assert!(break_concealment_on_move(&[]));
    }
}
