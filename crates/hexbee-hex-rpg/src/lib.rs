//! Tavern RPG hex module.

mod activity;
mod bridge;
mod cards;
mod checks;
mod combat;
mod fog;
mod game;
mod marks;
mod module;
mod organs;
mod parse;
mod rounds;
mod rules;
mod scene;
mod secrets;
mod social;
mod prices;
mod bind;
mod direction;
mod clarify;
mod soft_play;
mod lexicon;
mod moves;
mod progress;
mod skills;
mod slang;
mod npc_bind;
mod state;
mod transit;
mod weapons;
mod world_doc;
mod worlds;

pub use bridge::{
    default_world_from_campaign, is_default_player_name, needs_chargen, sync_campaign_to_world,
    sync_world_to_campaign,
};
pub use cards::{load_builtin_cards, CharacterCard};
pub use checks::{dc_for, resolve_d20_check, CheckKind, CheckResult};
pub use combat::{
    classify_cast, resolve_attack, resolve_attacker_turn, resolve_gear_combat, resolve_swing,
    vitality_hp, BodyPlan, CastDraft, CombatEvent, Combatant, CreatureSize, DamageMechanism,
    DistanceBand, Fighter, GearCatalog, InjurySheet, InventoryCharges, ProficiencyRank, RoundLog,
    SchoolEffect, SkillRanks, SpellSchool,
};
pub use game::{GameEvent, SceneEnd, TavernGame};
pub use module::{bundled_campaign_dir, bundled_save_dir, bundled_workspace_dir, TavernHex};
pub use organs::cast::finalize_npc_line;
pub use parse::{parse_action, PlayerAction};
pub use progress::{
    bundled_characters_dir, cumulative_xp_for_level, try_grant, xp_to_next, ExpSpentLedger,
    GrantRequest, PlayerCareer, ProgressPool, ProgressVerb, MAX_LEVEL,
};
pub use rules::{match_rules, RuleHit, TurnMode};
pub use lexicon::{Lexicon, LexiconKind, LexiconRoute};
pub use secrets::SecretsCatalog;
pub use worlds::{apply_canon, apply_check_success, CanonPatch, Situation, SituationKnob};
pub use social::{detect_talk_check, is_pure_banter, is_off_book_social, wants_social_outcome};
pub use scene::{
    AmbientNpc, SceneCoordinator, SceneSnapshot, TalkFocus, TalkMiss, TalkRequest,
    TalkSelectKind, TalkSelector,
};
pub use skills::{
    ability_mod, Ability, AbilityScores, BuildPreset, CharacterBuild, Skill, PROFICIENCY_BONUS,
    SKILL_PICKS, STANDARD_ARRAY,
};
pub use activity::{tick_all_quest_npcs, Activity, ActorStance, PresenceDelta};
pub use fog::{fog_gate_prompt, needs_fog_gate, needs_fog_gate_world};
pub use marks::{react_at, tavern_reactions, MarkReaction, ReactionThen};
pub use state::{Location, NpcId, PlayerState, TableMode, WorldState};
pub use transit::{narrate_presence_deltas, narrate_soft_transit};
pub use world_doc::{is_room_survey_line, is_soft_search_line, SoftFlag, WorldDoc};
pub use weapons::{weapon_damage_range, Weapon};

