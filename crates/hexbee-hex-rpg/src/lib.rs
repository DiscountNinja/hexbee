//! RPG ruleset crate: shared combat/skills/organs/roster, plus adventure modules.
//!
//! Hierarchy: Kernel `HexModule` → this crate's rules → adventure (tavern | blackfall).
//! Adventures supply place graph, cast, and quest fiction; they do not reimplement
//! talk, combat, bind, or checks.

mod activity;
mod adventure;
mod alarm;
mod bind;
mod bridge;
mod cards;
mod checks;
mod clarify;
mod combat;
mod detect;
mod direction;
mod duty;
mod exit_labels;
mod faction;
mod fighter_sheet;
mod fog;
mod game;
mod identify_touch;
mod lexicon;
mod locks;
mod presence_bind;
mod stealth_presence;
mod marks;
mod module;
mod moves;
mod npc_bind;
mod organs;
mod parse;
mod prices;
mod progress;
mod rounds;
mod roster;
mod rules;
mod scene;
mod secrets;
mod skills;
mod slang;
mod social;
mod soft_play;
mod state;
mod transit;
pub mod turn;
mod vigilance;
mod wander;
mod weapons;
mod world_doc;
mod worlds;

pub use activity::{tick_all_quest_npcs, Activity, ActorStance, PresenceDelta};
pub use alarm::{
    alarm_int_check, pick_saferoom, scene_is_saferoom, sheet_is_vip, step_toward, ProtectState,
    ALARM_INT_DC, PROTECT_ROUNDS,
};
pub use bridge::{
    default_world_from_campaign, is_default_player_name, needs_chargen, sync_campaign_to_world,
    sync_world_to_campaign,
};
pub use detect::{sheet_can_detect, DetectChannel};
pub use duty::{
    can_fill_glass, cellar_has_wine, cupbearer_next, fill_glass, inventory_has_bottle,
    scene_is_wine_cellar, sheet_cupbearer, sheet_wine_drinker, tick_wine_drink, CupbearerAction,
    WineBottle, WineGlass, BOTTLE_POURS_MAX, BOTTLE_POURS_MIN, WINE_DRINK_EVERY,
};
pub use exit_labels::{exit_display_labels, location_display, match_exit_label, ExitLabel};
pub use cards::{load_builtin_cards, CharacterCard};
pub use checks::{dc_for, resolve_d20_check, CheckKind, CheckResult};
pub use combat::{
    classify_cast, resolve_attack, resolve_attacker_turn, resolve_gear_combat, resolve_swing,
    vitality_hp, BodyPlan, CastDraft, CombatEvent, Combatant, CreatureSize, DamageMechanism,
    DistanceBand, Fighter, GearCatalog, InjurySheet, InventoryCharges, ProficiencyRank, RoundLog,
    SchoolEffect, SkillRanks, SpellSchool,
};
pub use faction::{
    effective_flags, faction_from_relationships, factions_hostile, is_aos_attacker,
    sheet_attentive, sheet_faction, Faction,
};
pub use fighter_sheet::{
    fighter_from_actor_sheet, parse_damage_label, parse_reach_label, resolve_one_swing,
    resolve_one_swing_mode, sheet_weapon_is_ranged, size_from_sheet, weapon_from_label,
    SwingReport,
};
pub use identify_touch::{identify_touch_report, IdentifyDeny, IdentifyReport};
pub use locks::{
    find_secret_exit_revealed_by, inventory_has_key, normalize_action, resolve_lockpick,
    secret_reveal_matches, try_key_unlock, try_lockpick, LockpickResult, UnlockOutcome,
};
pub use fog::{
    fog_gate_prompt, needs_fog_gate, needs_fog_gate_scenes, needs_fog_gate_world,
};
pub use presence_bind::{bind_presence_line, presence_cast, PresenceTarget};
pub use game::{GameEvent, SceneEnd, TavernGame};
pub use lexicon::{Lexicon, LexiconKind, LexiconRoute};
pub use marks::{react_at, tavern_reactions, MarkReaction, ReactionThen};
pub use adventure::{party_mode_menu_lines, CitadelHex, PartyMode};
pub use module::{bundled_campaign_dir, bundled_save_dir, bundled_workspace_dir, TavernHex};
pub use organs::cast::finalize_npc_line;
pub use organs::{
    paint_committed_action, paint_committed_action_blocking, ActionNarrationRequest,
};
pub use parse::{parse_action, PlayerAction};
pub use progress::{
    bundled_characters_dir, cumulative_xp_for_level, try_grant, try_grant_if_allowed, xp_to_next,
    ExpSpentLedger, GrantRequest, PlayerCareer, ProgressPool, ProgressVerb, MAX_LEVEL,
};
pub use roster::{
    archetype_id, expand_occupant_instances, number_display_labels, number_names,
};
pub use rules::{match_rules, RuleHit, TurnMode};
pub use scene::{
    AmbientNpc, SceneCoordinator, SceneSnapshot, TalkFocus, TalkMiss, TalkRequest, TalkSelectKind,
    TalkSelector,
};
pub use secrets::SecretsCatalog;
pub use skills::{
    ability_mod, Ability, AbilityScores, BuildPreset, CharacterBuild, Skill, PROFICIENCY_BONUS,
    SKILL_PICKS, STANDARD_ARRAY,
};
pub use social::{detect_talk_check, is_off_book_social, is_pure_banter, wants_social_outcome};
pub use state::{Location, NpcId, PlayerState, Sex, SoftWield, TableMode, WorldState};
pub use transit::{narrate_presence_deltas, narrate_soft_transit};
pub use stealth_presence::{
    ambush_keeps_concealment, awareness_bias, break_concealment_on_move, can_enter_concealment,
    candidate_from_sheet, muffle_preserves_move, npc_notices_seat, perception_total,
    resolve_stealth_enter, roll_stealth_enter, select_aos_targets, stealth_bonus, stealth_enter_dc,
    super_hearing_adjacent_labels, AoSCandidate, ConcealDeny, Concealment, HearingOccupant,
    StealthEnterRoll,
};
pub use vigilance::{
    find_vip_archetype, pick_wine_cellar, saferoom_from_scenes, tick_after_spend,
    tick_cupbearer_npc, tick_detect_resolve, tick_protect, tick_wine, try_alarm_on_enter,
    try_fetch_bottle, try_fill_glass, VigilanceState,
};
pub use wander::{
    seed_placements_from_scenes, sheet_wanders, tick_wanderers, Wanderer,
};
pub use weapons::{weapon_damage_range, Weapon};
pub use world_doc::{is_room_survey_line, is_soft_search_line, SoftFlag, WorldDoc};
pub use worlds::{apply_canon, apply_check_success, CanonPatch, Situation, SituationKnob};
