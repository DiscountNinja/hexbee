//! Homebrew location combat — dice pipeline, injuries, no HP as truth.

pub mod aoe;
pub mod armor;
pub mod body;
pub mod cast;
pub mod charges;
pub mod class;
pub mod distance;
pub mod env;
pub mod gear;
pub mod grapple;
pub mod infection;
pub mod initiative;
pub mod injury;
pub mod log;
pub mod mechanism;
pub mod morale;
pub mod pipeline;
pub mod proficiency;
pub mod resources;
pub mod schools;
pub mod session;
pub mod stealth;

pub use aoe::{cast_combat_from_draft, resolve_gear_combat};
pub use armor::ArmorPiece;
pub use body::{BodyPlan, CreatureSize};
pub use cast::{apply_redress, classify_cast, CastDraft};
pub use charges::InventoryCharges;
pub use distance::{DistanceBand, SceneDistances};
pub use gear::{GearCatalog, SkillKey, SpellSchool};
pub use infection::DiseaseSheet;
pub use initiative::{CombatPhase, InitiativeState};
pub use injury::InjurySheet;
pub use log::{CombatEvent, RoundLog};
pub use mechanism::DamageMechanism;
pub use morale::MoraleBoard;
pub use pipeline::{
    finish_off, resolve_attacker_turn, resolve_swing, vitality_hp, AttackResult, Fighter,
};
pub use proficiency::ProficiencyRank;
pub use resources::{ResourceConfig, ResourceSheet};
pub use schools::{
    resolve_alteration, resolve_conjuration, resolve_healing, resolve_illusion, resolve_ward,
    tick_hazards, tick_school_effects, SceneHazard, SchoolEffect, SkillRanks,
};

use rand::Rng;

use crate::weapons::Weapon;

/// Legacy combatant used by older call sites — wraps injury sheet + weapon.
#[derive(Debug, Clone)]
pub struct Combatant {
    pub name: String,
    pub hp: i32,
    pub max_hp: i32,
    pub weapon: Weapon,
    pub fighter: Fighter,
}

impl Combatant {
    pub fn from_weapon(name: impl Into<String>, weapon: Weapon, is_player: bool) -> Self {
        let name = name.into();
        let fighter = Fighter {
            id: name.to_lowercase().replace(' ', "_"),
            name: name.clone(),
            weapon,
            off_hand: None,
            dual_wield_proficient: false,
            proficiency: ProficiencyRank::Trained,
            str: 12,
            dex: 12,
            con: 12,
            size: CreatureSize::Medium,
            mounted: false,
            body: BodyPlan::humanoid(),
            armor: vec![ArmorPiece::clothing()],
            injuries: InjurySheet::default(),
            is_player,
            reach_override: None,
            prefer_mechanism: None,
            ranged_override: None,
        };
        Self {
            name,
            hp: 10,
            max_hp: 10,
            weapon,
            fighter,
        }
    }

    pub fn is_alive(&self) -> bool {
        self.fighter.is_alive() && !self.fighter.injuries.unconscious && self.hp > 0
    }

    fn sync_hp(&mut self) {
        self.sync_hp_public();
    }

    pub fn sync_hp_public(&mut self) {
        self.hp = vitality_hp(&self.fighter.injuries);
        if self.fighter.injuries.is_dead() || self.fighter.injuries.unconscious {
            // Unconscious still mirrors low vitality; dead is zero.
            if self.fighter.injuries.is_dead() {
                self.hp = 0;
            } else {
                self.hp = self.hp.min(1);
            }
        }
    }
}

/// One exchange using the new pipeline; updates HP mirror for status.
pub fn resolve_attack<R: Rng>(
    attacker: &Combatant,
    defender: &mut Combatant,
    rng: &mut R,
) -> AttackResult {
    let mut log = RoundLog {
        round: 0,
        events: vec![],
    };
    let mut def_fighter = defender.fighter.clone();
    resolve_swing(
        &attacker.fighter,
        &mut def_fighter,
        DistanceBand::Near,
        None,
        false,
        false,
        &mut log,
        rng,
    );
    defender.fighter = def_fighter;
    defender.sync_hp();

    let hit = log
        .events
        .iter()
        .any(|e| matches!(e, CombatEvent::Attack { hit: true, .. }));
    let damage = if hit {
        attacker.weapon.profile().die / 2
    } else {
        0
    };
    AttackResult {
        attacker: attacker.name.clone(),
        defender: defender.name.clone(),
        hit,
        damage,
        defender_hp_after: defender.hp,
        log_line: log.narration_fallback(),
    }
}
