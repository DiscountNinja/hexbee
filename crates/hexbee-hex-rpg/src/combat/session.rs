//! Helpers to build fighters from world state and apply combat aftermath.

use crate::state::{NpcId, NpcRuntime, PlayerState, WorldState};
use crate::weapons::Weapon;

use super::armor::ArmorPiece;
use super::body::{BodyPlan, CreatureSize};
use super::distance::DistanceBand;
use super::infection::DiseaseTrack;
use super::log::{CombatEvent, RoundLog};
use super::pipeline::{vitality_hp, Fighter};
use super::proficiency::ProficiencyRank;
use super::stealth::attempt_silent;

pub fn player_fighter(p: &PlayerState) -> Fighter {
    player_fighter_with_weapon(p, None)
}

/// Build the PC fighter; `weapon_override` is used for room soft improvised weapons.
pub fn player_fighter_with_weapon(p: &PlayerState, weapon_override: Option<Weapon>) -> Fighter {
    Fighter {
        id: "pc".into(),
        name: if p.name.trim().is_empty() {
            "You".into()
        } else {
            p.name.clone()
        },
        weapon: weapon_override.unwrap_or(p.weapon),
        off_hand: if weapon_override.is_some() {
            None
        } else {
            p.off_hand
        },
        dual_wield_proficient: p.dual_wield_proficient,
        proficiency: ProficiencyRank::Trained,
        str: p.build.abilities.str,
        dex: p.build.abilities.dex,
        con: p.build.abilities.con,
        size: CreatureSize::Medium,
        mounted: p.mounted,
        body: BodyPlan::humanoid(),
        armor: vec![ArmorPiece::clothing()],
        injuries: p.injuries.clone(),
        is_player: true,
        reach_override: None,
        prefer_mechanism: None,
        ranged_override: None,
    }
}

pub fn npc_fighter(npc: &NpcRuntime, display: &str) -> Fighter {
    Fighter {
        id: npc.id.slug().into(),
        name: display.into(),
        weapon: npc.weapon,
        off_hand: None,
        dual_wield_proficient: false,
        proficiency: ProficiencyRank::Trained,
        str: 12,
        dex: 12,
        con: 12,
        size: npc.size,
        mounted: false,
        body: if npc.size <= CreatureSize::Small {
            BodyPlan::creature()
        } else {
            BodyPlan::humanoid()
        },
        armor: vec![ArmorPiece::clothing()],
        injuries: npc.injuries.clone(),
        is_player: false,
        reach_override: None,
        prefer_mechanism: None,
        ranged_override: None,
    }
}

pub fn sync_player_from_fighter(p: &mut PlayerState, f: &Fighter) {
    p.injuries = f.injuries.clone();
    p.hp = vitality_hp(&f.injuries);
    if f.injuries.is_dead() {
        p.hp = 0;
    }
}

pub fn sync_npc_from_fighter(npc: &mut NpcRuntime, f: &Fighter) {
    npc.injuries = f.injuries.clone();
    npc.hp = vitality_hp(&f.injuries);
    npc.alive = f.injuries.is_alive() && !f.injuries.is_dead();
    if f.injuries.is_dead() {
        npc.hp = 0;
        npc.alive = false;
    }
}

pub fn npc_mut<'a>(world: &'a mut WorldState, id: NpcId) -> Option<&'a mut NpcRuntime> {
    match id {
        NpcId::Dewr => Some(&mut world.dewr),
        NpcId::Groll => Some(&mut world.groll),
        NpcId::Dremis => Some(&mut world.dremis),
        NpcId::Sally => Some(&mut world.sally),
        NpcId::Goblin | NpcId::Patron => None,
    }
}

pub fn ensure_combat_distance(world: &mut WorldState, foe_id: &str) {
    if world.distances.get("pc", foe_id) == DistanceBand::Out {
        world.distances.set("pc", foe_id, DistanceBand::Near);
    }
}

/// Apply morale deltas after a round log; start disease tracks from bites.
pub fn apply_round_aftermath(world: &mut WorldState, foe_id: &str, log: &RoundLog) {
    let mut deltas = Vec::new();
    for e in &log.events {
        match e {
            CombatEvent::Attack {
                attacker,
                defender,
                hit,
                severity,
                mechanism,
                silent,
                ..
            } => {
                if *hit {
                    let atk_id = if attacker == "You" || attacker == &world.player.name {
                        "pc"
                    } else {
                        foe_id
                    };
                    let def_id = if defender == "You" || defender == &world.player.name {
                        "pc"
                    } else {
                        foe_id
                    };
                    deltas.push((atk_id.to_string(), 1));
                    deltas.push((def_id.to_string(), -1));
                    if severity.as_deref() == Some("catastrophic") {
                        deltas.push((def_id.to_string(), -2));
                        deltas.push((atk_id.to_string(), 1));
                    }
                    if mechanism.as_deref() == Some("bite") && def_id == "pc" {
                        maybe_start_infection(&mut world.player.diseases, "bite");
                    }
                    if !*silent {
                        // noise already logged via stealth when used
                    }
                }
            }
            CombatEvent::Switch {
                subject, switch, ..
            } if switch == "dead" || switch == "unconscious" => {
                let id = if subject == "You" || subject == &world.player.name {
                    "pc"
                } else {
                    foe_id
                };
                deltas.push((id.to_string(), -3));
            }
            _ => {}
        }
    }
    world.morale.apply_event_deltas(&deltas);

    // Tick diseases on the player each combat round.
    for (id, survived) in world.player.diseases.tick_all() {
        if !survived {
            world
                .player
                .injuries
                .set_death_switch(format!("disease:{id}"));
            world.player.hp = 0;
        }
    }
    world.player.resources.tick_survival(&world.resource_config);
    world.player.injuries.tick_tend_cooldowns();
}

fn maybe_start_infection(sheet: &mut super::infection::DiseaseSheet, kind: &str) {
    if sheet.tracks.iter().any(|t| t.id.contains(kind)) {
        return;
    }
    sheet
        .tracks
        .push(DiseaseTrack::wound_infection(format!("{kind}_inf")));
}

pub fn try_silent_swing(
    weapon: Weapon,
    prof: ProficiencyRank,
    fortress: bool,
    log: &mut RoundLog,
) -> bool {
    attempt_silent(weapon, prof, 2, fortress, log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_fighter_copies_injuries() {
        let mut p = PlayerState::default();
        p.injuries.set_death_switch("test");
        let f = player_fighter(&p);
        assert!(f.injuries.is_dead());
    }
}
