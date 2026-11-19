use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use tracing::info;

use crate::organs::{
    authored_player_speech, bind_named_subject, build_scene_candidates,
    finalize_npc_line_with_prior, format_narrator_line, format_npc_display, format_player_display,
    generate_ambient_cast, generate_npc_line, generate_player_line, paint_committed_action,
    generate_scene_narration, generate_scene_transition, heuristic_interpret_plan, interests_at,
    parse_staged_line, propose_soft_detail, split_player_line, template_player_line, template_scene_transition, wants_abandon_grounds,
    wants_leave_command,
    ActionNarrationRequest, ActionPlan, ActionTag, DialogueRequest, PlayerLineParts,
    PlayerSpeechRequest, PurposeResult, SceneKind, SceneRequest, SceneTransitionRequest,
};
use hexbee_core::metrics;
use hexbee_provider::LlmClient;

use crate::bind::{
    act_unbound_line, detect_missing_entity, is_entity_directed_action, is_player_self_query,
    look_scene_line, look_scene_line_at, missing_entity_line, observe_depth, obvious_interactables,
    room_presence_answer, room_scene_answer, survey_location,
};
use crate::cards::{card_for, load_builtin_cards, CharacterCard};
use crate::checks::{dc_for, resolve_d20_check, CheckKind};
use crate::clarify::{self, ClarifyResolution, PendingClarify};
use crate::combat::{
    apply_redress, cast_combat_from_draft, classify_cast, resolve_alteration, resolve_conjuration,
    resolve_healing, resolve_illusion, resolve_ward, tick_hazards,
    tick_school_effects, Combatant, GearCatalog, ProficiencyRank, SpellSchool,
};
use crate::lexicon::{Lexicon, LexiconRoute, RouteContext};
use crate::moves::{apply_generic_outcome, pick_generic_outcome};
use crate::parse::PlayerAction;
use crate::progress::{
    bundled_characters_dir, try_grant, GrantRequest, PlayerCareer, ProgressPool, ProgressVerb,
};
use crate::rules::{match_rules_normalized, wants_sneak_past, TurnMode};
use crate::scene::{SceneCoordinator, TalkFocus};
use crate::secrets::{BindBlock, SecretsCatalog, TalkBind};
use crate::skills::Ability;
use crate::skills::Skill;
use crate::state::{Location, NpcId, WorldState};
use crate::state::SoftWield;
use crate::turn::{dispatch_for, RouteOutcome, TurnDispatch};
use crate::weapons::Weapon;
use crate::world_doc::{
    is_room_survey_line, is_soft_search_line, SoftKind, SoftProposal, WorldDoc,
};
use crate::worlds::{apply_check_success, note_authored_check_fail};
use std::collections::HashMap;
use std::path::PathBuf;

impl crate::turn::PlayAdapter for TavernGame {
    fn normalize(&self, input: &str) -> String {
        self.lexicon.normalize(input)
    }

    fn rule_hits(&self, normalized: &str) -> Option<PurposeResult> {
        match_rules_normalized(normalized).map(|hit| PurposeResult::from_rule(&hit))
    }

    fn lexicon_dict_hit(&self, normalized: &str) -> bool {
        self.lexicon
            .match_hits(normalized)
            .iter()
            .any(|h| h.entry.id == "command.dict")
    }

    fn lexicon_hit_count(&self, normalized: &str) -> usize {
        self.lexicon.match_hits(normalized).len()
    }

    fn lexicon_route(&self, input: &str) -> Option<LexiconRoute> {
        let ctx = RouteContext {
            world: &self.world,
            secrets: &self.secrets,
        };
        self.lexicon.route(input, &ctx)
    }

    fn missing_entity_line(&self, normalized: &str) -> Option<String> {
        let name = detect_missing_entity(
            normalized,
            &self.world,
            &self.scene,
            &self.world_doc,
            &self.soft,
        )?;
        is_entity_directed_action(normalized).then(|| missing_entity_line(&name))
    }

    async fn prepare_scene_bind(&mut self, llm: Option<&dyn LlmClient>) {
        self.ensure_soft_scene(llm).await;
    }

    fn scene_candidates(&self) -> Vec<crate::organs::SceneCandidate> {
        build_scene_candidates(&self.world, &self.scene_interests())
    }

    fn scene_interests(&self) -> Vec<hexbee_store::SoftInterest> {
        interests_at(&self.world, &self.soft)
    }

    fn present_summary(&self) -> String {
        self.present_roster_lines().join("; ")
    }

    fn memory_line(&self) -> String {
        TavernGame::memory_line(self)
    }

    fn location_label(&self) -> String {
        self.world.location.display_name().to_string()
    }
}

fn line_mentions_creature(lower: &str) -> bool {
    [
        "kitty", "kitten", "cat", "cats", "dog", "dogs", "animal", "animals", "pet", "pets", "rat",
    ]
    .iter()
    .any(|w| lower.split(|c: char| !c.is_alphanumeric()).any(|t| t == *w))
}

fn wants_creature_care(lower: &str) -> bool {
    let care = ["pet ", "stroke ", "pat ", "cuddle", "scratch ", "nuzzle", "pick up"];
    care.iter().any(|c| lower.contains(c)) && line_mentions_creature(lower)
}

fn quest_label(name: &str) -> bool {
    matches!(
        name.trim().to_lowercase().as_str(),
        "dremis" | "sally" | "groll" | "dewr" | "warlord" | "wench"
    )
}

fn mentions_creature(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "dog", "cat", "kitty", "kitten", "hound", "rat", "bird", "horse", "mule", "animal", "pet",
    ]
    .iter()
    .any(|word| {
        lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|token| token == *word)
    })
}

fn line_invites_soft_detail(input: &str) -> bool {
    let lower = input.to_lowercase();
    if is_room_survey_line(&lower) {
        return false;
    }
    is_soft_search_line(&lower)
        || lower.contains("pet")
        || lower.contains("look at")
        || lower.contains("examine")
        || lower.contains("touch")
        || lower.contains("talk to")
        || lower.contains("speak to")
        || lower.contains("speak with")
        || lower.contains("there a ")
        || lower.contains("there any")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneEnd {
    Victory,
    Death,
    BadEnding,
}

#[derive(Debug, Clone)]
pub enum GameEvent {
    Narration(String),
    /// Organ routing / accept trace — shown on the feed only when kernel debug is on.
    Debug(String),
    Ended(SceneEnd),
}

/// Playable tavern scene.
pub struct TavernGame {
    pub world: WorldState,
    pub cards: Vec<CharacterCard>,
    /// Who is here / who we're talking to — engine truth for presence.
    pub scene: SceneCoordinator,
    secrets: SecretsCatalog,
    lexicon: Lexicon,
    pending_clarify: Option<PendingClarify>,
    pub(crate) rng: StdRng,
    ended: Option<SceneEnd>,
    /// Short rolling beat memory for tiny-model context (not a transcript dump).
    memory: Vec<String>,
    /// Location at the start of the current turn (for scene-change paint).
    pub(crate) turn_start_location: Location,
    /// Canon world prose (pack). Soft scars live in `soft`, not here.
    pub(crate) world_doc: WorldDoc,
    /// Session soft scenes, entities, and dispositions.
    pub soft: hexbee_store::SoftSave,
    /// Next open module goal. The narrator may steer toward it and must not complete it.
    goal_nudge: String,
    /// Pack `intro.md` briefing (New game). Empty → built-in fallback.
    pack_intro: String,
    /// Pack `outro.md` victory prose. Empty → built-in fallback.
    pack_outro: String,
    /// The turn already described an arrival, so the shell must not paint it again.
    arrival_narrated: bool,
    /// Canon gear / spell catalog (YAML + builtins).
    pub(crate) gear: GearCatalog,
    /// Portable career sheet (separate from world session).
    pub career: PlayerCareer,
    /// Root for `characters/<id>/sheet.yaml`.
    pub characters_dir: PathBuf,
    /// Canon reference EXP pools (id → pool).
    pub(crate) progress_pools: HashMap<String, ProgressPool>,
    /// Hot-seat actor whose room is [`WorldState::location`].
    pub acting_seat: String,
    /// Optional live feed sink: (new lines, status footer) after each combat beat.
    beat_hook: Option<Box<dyn FnMut(&[String], &str) + Send>>,
}

impl TavernGame {
    pub fn new(seed: Option<u64>) -> Self {
        let seed = seed.unwrap_or_else(|| rand::thread_rng().gen());
        info!(seed, "tavern game started");
        let characters_dir = bundled_characters_dir();
        let career = PlayerCareer::load_or_default(&characters_dir, "pc");
        let mut game = Self {
            world: WorldState::default(),
            cards: load_builtin_cards(),
            scene: SceneCoordinator::new(),
            secrets: SecretsCatalog::bundled(),
            lexicon: Lexicon::bundled(),
            pending_clarify: None,
            rng: StdRng::seed_from_u64(seed),
            ended: None,
            memory: Vec::new(),
            turn_start_location: Location::Outside,
            world_doc: WorldDoc::bundled(),
            soft: hexbee_store::SoftSave::default(),
            goal_nudge: "Find the amulet".into(),
            pack_intro: String::new(),
            pack_outro: String::new(),
            arrival_narrated: false,
            gear: GearCatalog::load_dir(&crate::module::bundled_campaign_dir().join("gear")),
            career,
            characters_dir,
            progress_pools: default_tavern_progress_pools(),
            acting_seat: "pc".into(),
            beat_hook: None,
        };
        game.sync_player_from_career();
        game.world.ensure_presence();
        game.world.set_acting_seat_scene("pc", game.world.location);
        game
    }

    /// CLI / shell: flush combat beats live (Director + Narrator) with status.
    pub fn set_beat_hook(&mut self, hook: Option<Box<dyn FnMut(&[String], &str) + Send>>) {
        self.beat_hook = hook;
    }

    fn emit_beat(&mut self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        let status = self.status_line();
        if let Some(hook) = self.beat_hook.as_mut() {
            hook(lines, &status);
        }
    }

    /// Bind the hot-seat actor for presence / travel this turn.
    pub fn set_acting_seat(&mut self, seat: &str) {
        self.acting_seat = seat.to_string();
        let loc = self.world.seat_scene(seat);
        self.world.set_acting_seat_scene(seat, loc);
    }

    /// Operator: `table pve` / `table pvp`.
    pub fn try_set_table_mode(&mut self, input: &str) -> Option<String> {
        let lower = input.trim().to_lowercase();
        let mode = match lower.as_str() {
            "table pve" | "table allied" | "pve" => Some(crate::state::TableMode::Pve),
            "table pvp" | "table antagonistic" | "pvp" => Some(crate::state::TableMode::Pvp),
            _ if lower.starts_with("table ") => {
                return Some("Usage: table pve | table pvp".into());
            }
            _ => None,
        }?;
        self.world.table_mode = mode;
        Some(format!(
            "⚙️ Table mode: {}.",
            match mode {
                crate::state::TableMode::Pve => "PvE (allied — same-room feed may share)",
                crate::state::TableMode::Pvp => "PvP (antagonistic — fog every handoff)",
            }
        ))
    }

    pub fn save_career(&self) -> Result<(), String> {
        self.career.save(&self.characters_dir)
    }

    /// Pull career fields onto the live player (abilities, ranks, gold, gear, scars).
    pub fn sync_player_from_career(&mut self) {
        let c = &self.career;
        self.world.player.name = c.name.clone();
        self.world.player.sex = c.sex;
        self.world.player.look = c.look.clone();
        self.world.player.build = c.build.clone();
        self.world.player.skill_ranks = c.skill_ranks.clone();
        self.world.player.gold = c.gold;
        self.world.player.weapon = c.weapon;
        self.world.player.off_hand = c.off_hand;
        self.world.player.gear_charges = c.gear_charges.clone();
        self.world.player.injuries = c.injuries.clone();
        self.world.player.dual_wield_proficient = c.dual_wield_proficient;
        self.world.player.mounted = c.mounted;
    }

    /// Push live player mutations back into the career sheet.
    pub fn sync_career_from_player(&mut self) {
        let p = &self.world.player;
        self.career.name = p.name.clone();
        self.career.sex = p.sex;
        self.career.look = p.look.clone();
        self.career.build = p.build.clone();
        self.career.skill_ranks = p.skill_ranks.clone();
        self.career.gold = p.gold;
        self.career.weapon = p.weapon;
        self.career.off_hand = p.off_hand;
        self.career.gear_charges = p.gear_charges.clone();
        self.career.injuries = p.injuries.clone();
        self.career.dual_wield_proficient = p.dual_wield_proficient;
        self.career.mounted = p.mounted;
    }

    /// Deterministic EXP from a limited reference pool. Never from narration.
    pub fn grant_progress(
        &mut self,
        verb: ProgressVerb,
        reference_id: &str,
        success: bool,
        stakes: bool,
        skill_key: Option<&str>,
    ) -> Vec<String> {
        self.sync_career_from_player();
        let req = GrantRequest {
            verb,
            reference_id: reference_id.into(),
            success,
            stakes,
            skill_key: skill_key.map(|s| s.into()),
        };
        let result = try_grant(
            &mut self.career,
            &mut self.world.exp_spent,
            &self.progress_pools,
            &req,
        );
        self.sync_player_from_career();
        let _ = self.save_career();
        result.notes
    }

    #[allow(dead_code)]
    pub fn load_progress_pools_from_actors(
        &mut self,
        actors: &HashMap<String, hexbee_store::ActorSheet>,
    ) {
        for (id, actor) in actors {
            if let Some(p) = &actor.progress {
                self.progress_pools.insert(
                    id.clone(),
                    ProgressPool {
                        exp_pool: p.exp_pool,
                        exp_per_beat: p.exp_per_beat,
                        max_grants: p.max_grants,
                    },
                );
            }
        }
    }

    pub fn set_soft(&mut self, soft: hexbee_store::SoftSave) {
        self.soft = soft;
    }

    pub fn take_soft(&mut self) -> hexbee_store::SoftSave {
        std::mem::take(&mut self.soft)
    }

    async fn ensure_soft_scene(&mut self, llm: Option<&dyn LlmClient>) {
        let prose = format!("{}\n{}", self.world_doc.title, self.goal_line());
        // Prefer full canon body when set via set_world_doc.
        let body = if !self.world_doc.blurb.is_empty() || !self.world_doc.hard_flags.is_empty() {
            let mut parts = vec![self.world_doc.title.clone(), self.world_doc.blurb.clone()];
            parts.extend(self.world_doc.hard_flags.iter().cloned());
            for f in &self.world_doc.soft_flags {
                parts.push(f.text.clone());
            }
            parts.join("\n")
        } else {
            prose
        };
        let canon = if body.trim().is_empty() {
            include_str!("../canon/world.md").to_string()
        } else {
            // Always merge bundled canon place prose so seeds work after YAML wipe.
            format!("{body}\n{}", include_str!("../canon/world.md"))
        };
        let _ =
            crate::soft_play::ensure_scene(&mut self.soft, self.world.location, &canon, llm).await;
    }

    /// Pet / soothe a soft creature interest — writes entity + disposition.
    async fn soft_pet_beat(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        self.ensure_soft_scene(llm).await;
        let sid = crate::soft_play::scene_id(self.world.location).to_string();
        let scene = self.soft.scenes.get(&sid)?.clone();
        let lower = input.to_lowercase();
        let subject = ["kitty", "kitten", "cat", "animal", "pet", "dog", "rat"]
            .iter()
            .find(|w| lower.contains(**w))
            .unwrap_or(&"creature");
        let interest = crate::soft_play::find_interest(&scene, subject)?.clone();
        let entity = crate::soft_play::touch_entity(
            &mut self.soft,
            &sid,
            &interest,
            &["noticed", "purring"],
            &[(
                "attitude_band",
                serde_yaml::Value::String("friendly".into()),
            )],
        );
        self.soft
            .dispositions
            .apply_delta(&interest.id, "pc", 2, "petted", &["pc".into()]);
        self.soft.mark_dirty();
        let score = self.soft.dispositions.score_toward(&interest.id, "pc");
        let followed = crate::soft_play::maybe_grant_follow(&mut self.soft, &interest.id, "pc");
        let detail = if followed {
            format!(
                "{} warms to you (+2) and starts following you around",
                entity.label
            )
        } else {
            format!("{} warms to you (+2)", entity.label)
        };
        // Short paint cue — avoid feeding the raw command as an echo needle ("cuddle"/"pick up").
        let paint_cue = format!("pet {}", entity.label);
        Some(
            self.say(
                llm,
                &format!(
                    "Player pets {}. Soft world detail — enrich this beat with fresh sensory color \
(fur, purr, warmth, how the creature moves). Disposition is now {score}. \
Vary the wording each time; do not reuse a stock lean-into-hand line. \
Paint only this beat; no quoted NPC speech; do not invent loot or quest items.",
                    entity.label
                ),
                vec![
                    "soft_pet=true".into(),
                    format!("soft_entity={}", entity.id),
                    format!("disposition={score}"),
                    format!("outcome_detail={detail}"),
                    format!("follow_pc={followed}"),
                    "success=true".into(),
                ],
                Some(paint_cue.as_str()),
                if followed {
                    format!(
                        "You pet {}. It leans into your hand — and pads after you, wanting more.",
                        entity.label
                    )
                } else {
                    format!("You pet {}. It leans into your hand.", entity.label)
                },
            )
            .await,
        )
    }

    /// Write a broken-object scar without narrating (ability path already painted).
    async fn maybe_soft_object_scar(&mut self, input: &str, llm: Option<&dyn LlmClient>) {
        let lower = input.to_lowercase();
        let damaging = lower.contains("break")
            || lower.contains("smash")
            || lower.contains("splinter")
            || lower.contains("shove")
            || lower.contains("push");
        if !damaging {
            return;
        }
        let _ = self.scar_broken_interest(input, llm).await;
    }

    async fn scar_broken_interest(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<hexbee_store::SoftEntity> {
        self.ensure_soft_scene(llm).await;
        let sid = crate::soft_play::scene_id(self.world.location).to_string();
        let scene = self.soft.scenes.get(&sid)?.clone();
        let interest = crate::soft_play::find_object_in_line(&scene, input)?.clone();
        let entity = crate::soft_play::touch_entity(
            &mut self.soft,
            &sid,
            &interest,
            &["broken", "noticed"],
            &[],
        );
        if let Some(sc) = self.soft.scenes.get_mut(&sid) {
            if let Some(slot) = sc.interests.iter_mut().find(|i| i.id == interest.id) {
                if !slot.label.contains("broken") {
                    slot.label = format!("broken {}", slot.label);
                }
            }
            self.soft.mark_dirty();
        }
        Some(entity)
    }

    /// Drop room soft weapon when leaving (prop stays; clear wielded flag).
    fn drop_soft_wield(&mut self) {
        let Some(wield) = self.world.player.soft_wield.take() else {
            return;
        };
        if let Some(entity) = self.soft.get_entity(&wield.scene, &wield.interest_id).cloned() {
            let mut entity = entity;
            entity.flags.retain(|f| f != "wielded");
            self.soft.upsert_entity(entity);
            self.soft.mark_dirty();
        }
    }

    fn soft_wield_in_current_scene(&self) -> Option<&SoftWield> {
        let w = self.world.player.soft_wield.as_ref()?;
        let sid = crate::soft_play::scene_id(self.world.location);
        if w.scene == sid {
            Some(w)
        } else {
            None
        }
    }

    /// Grab / pick up / wield a soft object as a room-only weapon.
    async fn soft_wield_beat(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let lower = input.to_lowercase();
        if !crate::soft_play::wants_wield_soft(&lower)
            && !crate::soft_play::wants_attack_with_soft(&lower)
        {
            return None;
        }
        self.ensure_soft_scene(llm).await;
        let sid = crate::soft_play::scene_id(self.world.location).to_string();
        let scene = self.soft.scenes.get(&sid)?.clone();
        let interest = crate::soft_play::find_object_in_line(&scene, input)?.clone();
        if !crate::soft_play::can_wield(&self.soft, &sid, &interest) {
            return Some(
                self.say(
                    llm,
                    &format!(
                        "Player tries to grab broken {}. It will not serve as a weapon.",
                        interest.label
                    ),
                    vec![
                        format!("soft_entity={}", interest.id),
                        "wield_denied=true".into(),
                        "broken=true".into(),
                    ],
                    Some(input),
                    format!("The {} is ruined — useless as a weapon.", interest.label),
                )
                .await,
            );
        }
        // Drop previous soft wield in this or another room.
        self.drop_soft_wield();
        let weapon = crate::soft_play::classify_improvised(&interest.label, &interest.id);
        let uses = crate::soft_play::ensure_improvised_uses(&mut self.soft, &sid, &interest, weapon);
        if uses == 0 {
            return Some(
                self.say(
                    llm,
                    &format!("Player grabs spent {}. No uses left.", interest.label),
                    vec![
                        format!("soft_entity={}", interest.id),
                        "wield_denied=true".into(),
                    ],
                    Some(input),
                    format!("The {} won't hold up as a weapon.", interest.label),
                )
                .await,
            );
        }
        crate::soft_play::touch_entity(
            &mut self.soft,
            &sid,
            &interest,
            &["noticed", "wielded"],
            &[],
        );
        self.world.player.soft_wield = Some(SoftWield {
            scene: sid.clone(),
            interest_id: interest.id.clone(),
            label: interest.label.clone(),
            weapon,
        });
        let kind = weapon.improvised_kind_tag();
        let label = interest.label.clone();
        Some(
            self.say(
                llm,
                &format!(
                    "Player grabs {label} as an improvised {kind} weapon in this room only. \
No inventory. Paint the grab; no quoted speech."
                ),
                vec![
                    format!("soft_entity={}", interest.id),
                    format!("improvised={label}"),
                    format!("improvised_weapon={kind}"),
                    format!("improvised_uses={uses}"),
                    "success=true".into(),
                ],
                Some(input),
                format!(
                    "You snatch up the {label} — handy for a fight, but it stays in this room."
                ),
            )
            .await,
        )
    }

    /// Soft props stay in the room — never grant inventory.
    async fn deny_take_soft_object(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let lower = input.to_lowercase();
        if !crate::soft_play::wants_take_soft_object(&lower) {
            return None;
        }
        self.ensure_soft_scene(llm).await;
        let sid = crate::soft_play::scene_id(self.world.location).to_string();
        let scene = self.soft.scenes.get(&sid)?;
        let interest = crate::soft_play::find_object_in_line(scene, input)?;
        let label = interest.label.clone();
        let id = interest.id.clone();
        Some(
            self.say(
                llm,
                &format!(
                    "Player tries to take or pocket ({label}). It stays in this room. \
No inventory grant. Paint refusal with sensory detail; no quoted speech."
                ),
                vec![
                    format!("soft_entity={id}"),
                    "take_denied=true".into(),
                    "success=false".into(),
                ],
                Some(input),
                format!("The {label} stays put — you leave it where it is."),
            )
            .await,
        )
    }

    /// Open / read / examine a painted soft object — flavor + flags, still no loot.
    async fn soft_object_use_beat(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let lower = input.to_lowercase();
        let opening = lower.contains("open ")
            || lower.contains("read ")
            || lower.contains("look at")
            || lower.contains("examine ")
            || lower.contains("inspect ");
        if !opening {
            return None;
        }
        self.ensure_soft_scene(llm).await;
        let sid = crate::soft_play::scene_id(self.world.location).to_string();
        let scene = self.soft.scenes.get(&sid)?.clone();
        let interest = crate::soft_play::find_object_in_line(&scene, input)?.clone();
        let mut flags = vec!["noticed"];
        if lower.contains("open") {
            flags.push("opened");
        }
        if lower.contains("read") {
            flags.push("read");
        }
        let entity = crate::soft_play::touch_entity(&mut self.soft, &sid, &interest, &flags, &[]);
        Some(
            self.say(
                llm,
                &format!(
                    "Player examines {}. Stay in this room; invent short sensory flavor only. \
No loot, no inventory, no quoted speech.",
                    entity.label
                ),
                vec![
                    format!("soft_entity={}", entity.id),
                    "soft_examine=true".into(),
                    "success=true".into(),
                ],
                Some(input),
                format!("You look over the {} more closely.", entity.label),
            )
            .await,
        )
    }

    /// Break or smash a soft object — lasting scar in the save.
    async fn soft_break_beat(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let entity = self.scar_broken_interest(input, llm).await?;
        Some(
            self.say(
                llm,
                &format!(
                    "Player breaks {}. It stays broken in this room. Paint the impact; no quoted speech.",
                    entity.label
                ),
                vec![
                    format!("soft_entity={}", entity.id),
                    "broken=true".into(),
                    "success=true".into(),
                ],
                Some(input),
                format!("The {} splinters and stays ruined.", entity.label),
            )
            .await,
        )
    }

    /// True once per arrival. The shell uses this to skip a second scene paragraph.
    pub fn take_arrival_narrated(&mut self) -> bool {
        let told = self.arrival_narrated;
        self.arrival_narrated = false;
        told
    }

    pub fn set_world_doc(&mut self, doc: WorldDoc) {
        self.world_doc = doc;
    }

    pub fn set_goal_nudge(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !text.trim().is_empty() {
            self.goal_nudge = text;
        }
    }

    /// Authored New-game briefing and victory outro from the pack.
    pub fn set_pack_bookends(&mut self, intro: impl Into<String>, outro: impl Into<String>) {
        self.pack_intro = intro.into();
        self.pack_outro = outro.into();
    }

    /// Victory outro text for CLI pagination (pack file or fallback).
    pub fn victory_outro_text(&self) -> String {
        let t = self.pack_outro.trim();
        if t.is_empty() {
            "🌅 You leave the tavern grounds. A maiden on a horse greets you beneath open sky.\n\
🏆 Victory! The scene ends here."
                .into()
        } else {
            t.to_string()
        }
    }

    pub fn load_secrets_from(&mut self, path: &std::path::Path) {
        if let Some(catalog) = crate::secrets::SecretsCatalog::load_path(path) {
            self.secrets = catalog;
        }
    }

    fn goal_line(&self) -> String {
        self.goal_nudge.clone()
    }

    /// Goal for the narrator, plus the one detail it should linger on.
    fn narration_goal(&self) -> String {
        format!(
            "{}\nSpotlight: {}",
            self.goal_line(),
            SceneCoordinator::spotlight(&self.world)
        )
    }

    /// YAML body when soft details changed this turn. Clears the dirty flag.
    pub fn take_world_yaml(&mut self) -> Option<String> {
        if self.world_doc.take_dirty() {
            Some(self.world_doc.to_yaml())
        } else {
            None
        }
    }

    /// Look / watch / search — reveal one matching soft flag and paint it (LLM or fallback).
    async fn discover_soft_beat(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let flag = self
            .world_doc
            .match_undiscovered_search(&self.world, &self.scene, input)?;
        let id = flag.id.clone();
        let text = flag.text.clone();
        self.world_doc.discover(&mut self.world, &id);
        Some(
            self.say(
                llm,
                &format!(
                    "Player searches or observes. Reveal this in one short narrator beat (no dialogue): {text}"
                ),
                vec![format!("soft_discovered={id}")],
                Some(input),
                text,
            )
            .await,
        )
    }

    /// Act on a soft detail the player already noticed — dynamic narrator beat.
    async fn interact_soft_beat(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let flag = self
            .world_doc
            .match_discovered_interaction(&self.world, input)?
            .clone();
        let id = flag.id.clone();
        let text = flag.text.clone();
        let mut locked = vec![format!("soft_interact={id}")];
        if let Some(stake) = flag.stake.clone() {
            if let Some(price) = stake.price {
                locked.push(format!("local_price={price}"));
            }
            if let Some(dc) = stake.dc {
                if !self.world.soft_resolved.iter().any(|seen| seen == &id) {
                    let bonus = self
                        .world
                        .player
                        .skill_bonus(crate::skills::Skill::Persuasion);
                    let roll = self.rng.gen_range(1..=20);
                    let total = roll + bonus;
                    let success = total >= dc;
                    locked.push(format!("roll={roll}"));
                    locked.push(format!("total={total}"));
                    locked.push(format!("dc={dc}"));
                    locked.push(format!("success={success}"));
                    if success {
                        let npc = flag.name.clone().unwrap_or_else(|| flag.id.clone());
                        if let Some(delta) = stake.attitude {
                            self.world
                                .situation
                                .apply(crate::worlds::SituationKnob::Attitude {
                                    npc: npc.clone(),
                                    delta,
                                });
                            if let Some(id) = NpcId::parse(&npc) {
                                let _ =
                                    crate::activity::maybe_grant_quest_follow(&mut self.world, id);
                            }
                        }
                        if let Some(delta) = stake.heat {
                            self.world
                                .situation
                                .apply(crate::worlds::SituationKnob::SceneHeatDelta(delta));
                        }
                        self.world.soft_resolved.push(id.clone());
                    }
                }
            }
        }
        Some(
            self.say(
                llm,
                &format!(
                    "Player interacts with something they already noticed ({text}). \
Describe the attempt in two or three sentences: the motion, how it responds, and who or what is nearby. \
Actions and atmosphere only — no quoted speech."
                ),
                locked,
                Some(input),
                text,
            )
            .await,
        )
    }

    /// Changes when location or who/what is visible changes — CLI header sync.
    pub fn scene_fingerprint(&self) -> u64 {
        self.scene.fingerprint(&self.world)
    }

    pub fn scene_paint_fingerprint(&self) -> u64 {
        self.scene.paint_fingerprint(&self.world, &self.soft)
    }

    fn memory_line(&self) -> String {
        self.memory.join(" | ")
    }

    /// Actor memory — drop other NPC dialogue beats to prevent cross-character bleed.
    fn memory_line_for_actor(&self, actor_name: &str) -> String {
        let actor = actor_name.trim().to_lowercase();
        let others: Vec<String> = SceneCoordinator::visible_npcs(&self.world)
            .iter()
            .map(|id| id.display_name().to_lowercase())
            .filter(|n| n != &actor && !actor.contains(n) && !n.contains(&actor))
            .collect();
        let filtered: Vec<&str> = self
            .memory
            .iter()
            .filter(|beat| {
                let b = beat.to_lowercase();
                !others
                    .iter()
                    .any(|other| b.contains(other) && (b.contains('💬') || b.contains(" said ")))
            })
            .map(String::as_str)
            .collect();
        if filtered.is_empty() {
            "(nothing yet)".into()
        } else {
            filtered.join(" | ")
        }
    }

    fn line_should_use_talk(&self, input: &str, purpose: &PurposeResult) -> bool {
        if matches!(
            crate::rules::player_path_mark(input),
            Some(crate::rules::PathMark::Action)
        ) {
            return false;
        }
        if purpose.mode == TurnMode::Talk || purpose.action_hint.as_deref() == Some("talk") {
            return true;
        }
        let normalized = self.lexicon.normalize(input);
        crate::rules::is_talk_routing_line(&normalized)
    }

    fn push_memory(&mut self, beat: impl Into<String>) {
        let beat = beat.into();
        if beat.is_empty() {
            return;
        }
        let lower = beat.to_lowercase();
        if lower.starts_with("💬 you:")
            || lower.starts_with("🎬 you:")
            || lower.contains("that could mean a few things")
            || lower.contains("(nothing yet)")
            || lower.contains("❌ failure")
            || lower.contains("❌ blocked")
        {
            return;
        }
        let short: String = beat.chars().take(120).collect();
        self.memory.push(short);
        while self.memory.len() > 3 {
            self.memory.remove(0);
        }
    }

    /// Dump merged kernel + hex lexicon for `dict` / options.
    pub fn lexicon_dump(&self) -> String {
        self.lexicon.dump_text()
    }

    /// `alias add hat prop.ugly_hat` — runtime synonym for an existing id only.
    pub fn try_operator_alias(&mut self, input: &str) -> Option<String> {
        let trimmed = input.trim();
        let lower = trimmed.to_lowercase();
        if !lower.starts_with("alias ") {
            return None;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 4 || !parts[1].eq_ignore_ascii_case("add") {
            return Some(
                "Usage: alias add <word> <kind>.<id>  — e.g. alias add hat prop.ugly_hat".into(),
            );
        }
        let alias = parts[2];
        let target = parts[3];
        let (kind_str, id) = target.split_once('.')?;
        let kind = crate::lexicon::LexiconKind::parse(kind_str)?;
        let canonical = format!("{kind_str}.{id}");
        match self.lexicon.add_runtime_alias(alias, kind, &canonical) {
            Ok(()) => Some(format!("✅ Alias `{alias}` → `{canonical}` (runtime).")),
            Err(e) => Some(format!("❌ {e}")),
        }
    }

    pub fn is_over(&self) -> bool {
        self.ended.is_some()
    }

    pub fn ending(&self) -> Option<SceneEnd> {
        self.ended
    }

    /// Commit a scene ending to memory and persisted world.
    pub fn set_scene_end(&mut self, end: SceneEnd) {
        self.ended = Some(end);
        self.world.scene_end = Some(match end {
            SceneEnd::Victory => "victory".into(),
            SceneEnd::Death => "death".into(),
            SceneEnd::BadEnding => "bad_ending".into(),
        });
    }

    /// True when the PC cannot keep playing (dead, or ended defeat).
    pub fn player_is_out(&self) -> bool {
        player_is_out(&self.world)
    }

    /// After load: restore `ended` from world, fix Healthy zombies from legacy vitality.
    pub fn reconcile_loaded_end(&mut self) {
        if let Some(end) = scene_end_from_world(&self.world) {
            self.ended = Some(end);
        }
        // Legacy: vitality zero with empty/healthy sheet → mark Dead.
        if self.world.player.hp <= 0 && !self.world.player.injuries.is_dead() {
            if !self.world.player.injuries.unconscious {
                self.world
                    .player
                    .injuries
                    .set_death_switch("wounds");
            } else if self.world.player.injuries.death_switch.is_none() {
                // Unconscious with no death switch — treat as bad ending faint if ended missing.
                if self.ended.is_none() {
                    self.set_scene_end(SceneEnd::BadEnding);
                }
            }
        }
        if self.world.player.injuries.is_dead() && self.ended.is_none() {
            self.set_scene_end(SceneEnd::Death);
        }
        if matches!(self.ended, Some(SceneEnd::Death | SceneEnd::BadEnding))
            && self.world.scene_end.is_none()
        {
            if let Some(e) = self.ended {
                self.set_scene_end(e);
            }
        }
        // Keep career injuries in sync so status stays Dead after load.
        self.sync_career_from_player();
    }

    /// Static (and optional Narrator) death/defeat recap — no HP wording.
    pub async fn death_recap_lines(&mut self, llm: Option<&dyn LlmClient>) -> Vec<String> {
        let cause = self
            .world
            .player
            .injuries
            .death_switch
            .clone()
            .or_else(|| {
                self.world
                    .player
                    .injuries
                    .injuries
                    .iter()
                    .find(|w| w.bleed.is_some())
                    .map(|w| format!("bleed:{}", w.location))
            })
            .unwrap_or_else(|| match self.ended {
                Some(SceneEnd::BadEnding) => "defeat".into(),
                Some(SceneEnd::Victory) => "victory".into(),
                _ => "wounds".into(),
            });
        let condition = self.world.player.injuries.summary_line();
        let end_label = match self.ended {
            Some(SceneEnd::Death) => "death",
            Some(SceneEnd::BadEnding) => "bad_ending",
            Some(SceneEnd::Victory) => "victory",
            None => "over",
        };
        let fallback = match self.ended {
            Some(SceneEnd::Victory) => {
                "You already left in triumph. Restart for a new game.".to_string()
            }
            Some(SceneEnd::BadEnding) => format!(
                "💀 Last time ended badly ({cause}). {condition} Restart for a new game."
            ),
            _ => format!(
                "💀 You died here ({cause}). {condition} Restart for a new game."
            ),
        };
        let events = self
            .say(
                llm,
                "The traveler is already finished — dead or defeated last session. \
Describe how they fell or how it ended, second person, brief. No hit points. Honor locked cause and condition. Prompt them that only a restart continues.",
                vec![
                    format!("scene_end={end_label}"),
                    format!("cause={cause}"),
                    format!("condition={condition}"),
                    "restart_required=true".into(),
                    "no_hp=true".into(),
                ],
                None,
                fallback,
            )
            .await;
        events
            .into_iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    pub fn player_look(&self) -> &str {
        self.world.player.look.trim()
    }

    pub fn look_is_blank(&self) -> bool {
        let t = self.world.player.look.trim();
        t.is_empty() || t.eq_ignore_ascii_case("an ordinary traveler")
    }

    pub fn set_player_look(&mut self, look: &str) {
        let trimmed = look.trim();
        if !trimmed.is_empty() {
            self.world.player.look = trimmed.to_string();
            self.sync_career_from_player();
            let _ = self.save_career();
        }
    }

    pub fn intro(&self) -> String {
        let t = self.pack_intro.trim();
        if t.is_empty() {
            "🌙 Muddy street. Lantern light spills from a crooked tavern door.\n\
A goblin blocks the way, knife at his belt, eyes on your coin purse.\n\
✨ You've heard a rumor: somewhere here is an amulet worth finding."
                .into()
        } else {
            t.to_string()
        }
    }

    /// Display name for the traveler (POV / status).
    /// A look, a price, a sheet, or a clarify question does not spend the seat.
    pub fn line_spends_turn(&self, input: &str) -> bool {
        let normalized = self.lexicon.normalize(input);
        crate::rounds::spends_turn(&normalized, self.pending_clarify.is_some())
    }

    pub fn player_display_name(&self) -> &str {
        let n = self.world.player.name.trim();
        if n.is_empty() {
            "You"
        } else {
            n
        }
    }

    pub fn set_player_name(&mut self, name: &str) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            self.world.player.name = trimmed.to_string();
        }
    }

    pub fn set_character_build(&mut self, build: crate::skills::CharacterBuild) {
        self.world.player.build = build;
    }

    /// Sparse, non-spoiling facts for the current location (engine truth).
    pub fn look_facts(&self) -> Vec<String> {
        let mut facts = self.scene.snapshot(&self.world).facts;
        facts.extend(self.world_doc.discovered_facts(&self.world));
        facts
    }

    fn visible_npc_ids(&self) -> Vec<NpcId> {
        SceneCoordinator::visible_npcs(&self.world)
    }

    pub fn look_text(&self) -> String {
        format!(
            "{}\n{}",
            self.scene.look_prose(&self.world),
            self.status_line()
        )
    }

    /// Fill ambient cast once per location (AI invents; coordinator owns cards).
    async fn ensure_ambient_cast(&mut self, llm: Option<&dyn LlmClient>) {
        let loc = self.world.location;
        if self.scene.has_ambient_seeded(loc) {
            return;
        }
        // Storage stays sparse — dread / Dremis only.
        if loc == Location::StorageRoom {
            self.scene.mark_ambient_seeded(loc);
            return;
        }
        if self.register_file_cast(loc) {
            return;
        }
        let present = self.scene.snapshot(&self.world).present_csv();
        let entries = if let Some(llm) = llm {
            generate_ambient_cast(llm, loc.display_name(), &present).await
        } else {
            Vec::new()
        };
        let generated: Vec<CharacterCard> = if entries.is_empty() {
            SceneCoordinator::fallback_ambient(loc)
        } else {
            entries
                .into_iter()
                .map(|e| {
                    CharacterCard::ambient(
                        e.id,
                        e.name,
                        e.sex,
                        e.temperament,
                        e.description,
                        e.voice,
                    )
                })
                .collect()
        };
        let cards = self.remember_cast(loc, generated);
        if cards.is_empty() {
            self.scene.mark_ambient_seeded(loc);
        } else {
            info!(location = ?loc, count = cards.len(), "ambient cast registered");
            self.scene.register_ambient(loc, cards);
        }
    }

    /// Write room cast into soft details, skipping anything that would move the plot.
    fn remember_cast(&mut self, loc: Location, cards: Vec<CharacterCard>) -> Vec<CharacterCard> {
        let mut kept = Vec::new();
        for card in cards {
            let kind = if mentions_creature(&card.name) || mentions_creature(&card.description) {
                SoftKind::Animal
            } else {
                SoftKind::Person
            };
            let proposal = SoftProposal {
                kind,
                name: card.name.clone(),
                text: card.description.clone(),
                voice: card.voice.clone(),
                sex: Some(card.sex),
                stake: crate::world_doc::SoftStake::default(),
            };
            if self.world_doc.accept_proposal(loc, proposal).is_ok() {
                kept.push(card);
            }
        }
        kept
    }

    fn register_file_cast(&mut self, loc: Location) -> bool {
        let cast: Vec<CharacterCard> = self
            .world_doc
            .cast_at(loc)
            .into_iter()
            .map(|flag| {
                CharacterCard::ambient(
                    flag.id.clone(),
                    flag.name.clone().unwrap_or_else(|| flag.short_label()),
                    flag.sex.unwrap_or(crate::state::Sex::Male),
                    flag.voice.clone().unwrap_or_else(|| "ordinary".into()),
                    flag.text.clone(),
                    flag.voice.clone().unwrap_or_else(|| "plain".into()),
                )
            })
            .collect();
        if cast.is_empty() {
            return false;
        }
        self.scene.register_ambient(loc, cast);
        true
    }

    /// Commit one champion soft detail, then paint it. `None` keeps today's miss.
    async fn author_soft_detail(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let llm = llm?;
        if !line_invites_soft_detail(input) {
            return None;
        }
        self.ensure_ambient_cast(Some(llm)).await;
        let present = self.scene.snapshot(&self.world).present_csv();
        let proposal = propose_soft_detail(
            llm,
            self.world.location.display_name(),
            input,
            &self.goal_line(),
            &present,
        )
        .await?;
        let loc = self.world.location;
        let flag = self.world_doc.accept_proposal(loc, proposal).ok()?;
        let id = flag.id.clone();
        self.world_doc.discover(&mut self.world, &id);
        if matches!(flag.kind, Some(SoftKind::Person | SoftKind::Animal)) {
            let card = CharacterCard::ambient(
                flag.id.clone(),
                flag.name.clone().unwrap_or_else(|| flag.short_label()),
                flag.sex.unwrap_or(crate::state::Sex::Male),
                flag.voice.clone().unwrap_or_else(|| "ordinary".into()),
                flag.text.clone(),
                flag.voice.clone().unwrap_or_else(|| "plain".into()),
            );
            self.scene.register_ambient(loc, vec![card]);
        }
        let text = flag.text.clone();
        let mut locked = vec![format!("soft_added={id}"), text.clone()];
        if let Some(stake) = &flag.stake {
            if let Some(price) = stake.price {
                locked.push(format!("local_price={price}"));
            }
            self.apply_soft_stake(&flag);
        }
        Some(
            self.say(
                Some(llm),
                "A new soft detail is now true. Paint the discovery with sensory detail. Do not add anyone else.",
                locked,
                Some(input),
                text,
            )
            .await,
        )
    }

    fn apply_soft_stake(&mut self, flag: &crate::world_doc::SoftFlag) {
        let Some(stake) = &flag.stake else {
            return;
        };
        if stake.dc.is_some() || self.world.soft_resolved.iter().any(|id| id == &flag.id) {
            return;
        }
        let npc = flag.name.clone().unwrap_or_else(|| flag.id.clone());
        if let Some(delta) = stake.attitude {
            self.world
                .situation
                .apply(crate::worlds::SituationKnob::Attitude {
                    npc: npc.clone(),
                    delta,
                });
            if let Some(id) = NpcId::parse(&npc) {
                let _ = crate::activity::maybe_grant_quest_follow(&mut self.world, id);
            }
        }
        if let Some(delta) = stake.heat {
            self.world
                .situation
                .apply(crate::worlds::SituationKnob::SceneHeatDelta(delta));
        }
        self.world.soft_resolved.push(flag.id.clone());
    }

    /// Engine-owned roster for the CLI header (not LLM text).
    pub fn present_roster_lines(&self) -> Vec<String> {
        let mut lines = vec!["Present:".to_string()];
        let mut any = false;
        for id in self.visible_npc_ids() {
            if let Some(card) = card_for(&self.cards, id) {
                lines.push(card.present_line());
                any = true;
            }
        }
        for a in self.scene.ambient_here(self.world.location) {
            lines.push(a.card.present_line());
            any = true;
        }
        for line in self.world_doc.discovered_present_lines(&self.world) {
            lines.push(line);
            any = true;
        }
        for interest in crate::soft_play::creature_interests_at(&self.soft, self.world.location) {
            let already = lines.iter().any(|l| {
                l.to_lowercase()
                    .contains(&interest.id.to_lowercase())
                    || l.to_lowercase()
                        .contains(&interest.label.to_lowercase())
            });
            if already {
                continue;
            }
            let icon = crate::organs::npc_display_icon(&interest.label);
            lines.push(format!("· {icon} {}", interest.label));
            any = true;
        }
        let props = obvious_interactables(&self.world);
        if !props.is_empty() {
            lines.push("Here:".to_string());
            for p in props {
                lines.push(format!("  {p}"));
            }
            any = true;
        }
        if !any {
            lines.push("  (nothing notable)".into());
        }
        lines
    }

    pub async fn narrate_here(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
    ) -> String {
        self.ensure_ambient_cast(llm).await;
        let cards = self.visible_description_tags();
        let req = SceneRequest {
            location: self.world.location.display_name().into(),
            known_goal: self.narration_goal(),
            visible_cards: cards,
            visible_facts: self.look_facts(),
            player_line: player_line.map(str::to_string),
            memory: self.memory_line(),
            player_name: self.player_display_name().into(),
            setting: self.world_doc.setting_summary(),
            player_card: self.pc_flavor_card(),
        };
        let (line, noticed) = if let Some(llm) = llm {
            let paint = generate_scene_narration(llm, &req).await;
            (paint.line, paint.noticed)
        } else {
            (self.scene.look_prose(&self.world), Vec::new())
        };
        self.commit_paint_noticed(&noticed);
        format_narrator_line(&line)
    }

    /// Seed ambient cast without producing display prose (Present roster is enough).
    pub async fn prepare_scene(&mut self, llm: Option<&dyn LlmClient>) {
        self.ensure_ambient_cast(llm).await;
        self.ensure_soft_scene(llm).await;
    }

    /// Arrival description for the current location (resume / load).
    pub async fn describe_scene_arrival(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
    ) -> Vec<String> {
        vec![self.scene_arrival_line(llm, player_line).await]
    }

    async fn scene_arrival_line(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
    ) -> String {
        let sid = crate::soft_play::scene_id(self.world.location).to_string();
        let key = crate::scene::arrival_cache_key(&self.world, &self.scene, &self.soft);
        if let Some(hit) = self.soft.arrival_paint(&sid) {
            if hit.key == key && !hit.line.trim().is_empty() {
                let cached = hit.line.clone();
                return format_narrator_line(&cached);
            }
        }

        let to_name = self.world.location.display_name().to_string();
        let mut facts = self.look_facts();
        let exits = crate::bind::ways_out(&self.world);
        if !exits.is_empty() {
            facts.push(format!("Ways out: {}", exits.join(", ")));
        }
        facts.push("Arrived. Describe this room. Do not move them again.".into());
        // No turn memory — prior room paints here make the model re-describe the last place.
        let arrival_req = SceneRequest {
            location: to_name,
            known_goal: self.narration_goal(),
            visible_cards: self.visible_description_tags(),
            visible_facts: facts,
            player_line: player_line.map(str::to_string),
            memory: String::new(),
            player_name: self.player_display_name().into(),
            setting: self.world_doc.setting_summary(),
            player_card: self.pc_flavor_card(),
        };
        let (arrival, noticed) = if let Some(llm) = llm {
            let paint = generate_scene_narration(llm, &arrival_req).await;
            (paint.line, paint.noticed)
        } else {
            (self.scene.look_prose(&self.world), Vec::new())
        };
        self.commit_paint_noticed(&noticed);
        let line = format_narrator_line(&arrival);
        // Recompute after noticed merge — soft interests may have changed the key.
        let key = crate::scene::arrival_cache_key(&self.world, &self.scene, &self.soft);
        self.soft.put_arrival_paint(sid, key, line.clone());
        line
    }

    /// Transition sentence + arrival description when the scene fingerprint moves.
    pub async fn describe_scene_change(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
        from_location: Location,
    ) -> Vec<String> {
        let to = self.world.location;
        let from_name = from_location.display_name().to_string();
        let to_name = to.display_name().to_string();

        // Crossing only — prior room memory belongs to the last beat, not this doorway.
        let transition_req = SceneTransitionRequest {
            from_place: from_name,
            to_place: to_name.clone(),
            known_goal: self.narration_goal(),
            player_line: player_line.map(str::to_string),
            memory: String::new(),
            player_name: self.player_display_name().into(),
            setting: self.world_doc.setting_summary(),
            player_card: self.pc_flavor_card(),
        };
        let transition = if let Some(llm) = llm {
            generate_scene_transition(llm, &transition_req).await.line
        } else {
            template_scene_transition(&transition_req)
        };

        let arrival = self.scene_arrival_line(llm, player_line).await;
        vec![format_narrator_line(&transition), arrival]
    }

    /// Description tags for quest + ambient faces here.
    fn visible_description_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self
            .visible_npc_ids()
            .iter()
            .filter_map(|id| card_for(&self.cards, *id).map(|c| c.description_tag()))
            .collect();
        for a in self.scene.ambient_here(self.world.location) {
            tags.push(a.card.description_tag());
        }
        tags
    }

    /// Resolve talk target from plan npc tag and/or names mentioned in the line.
    fn talk_request_from_input(
        &self,
        npc: Option<&str>,
        player_line: &str,
    ) -> Option<crate::scene::TalkRequest> {
        if let Some(req) = SceneCoordinator::parse_talk_request(npc) {
            return Some(req);
        }
        let lower = crate::slang::normalize(player_line);
        for a in self.scene.ambient_here(self.world.location) {
            let name = a.card.name.to_lowercase();
            if lower.contains(&a.id) || (!name.is_empty() && lower.contains(&name)) {
                return Some(crate::scene::TalkRequest::Name(a.id.clone()));
            }
            // Match a distinctive word from multi-word ambient names ("tired carter").
            for word in name.split_whitespace() {
                if word.len() >= 4 && lower.contains(word) {
                    return Some(crate::scene::TalkRequest::Name(a.id.clone()));
                }
            }
        }
        for id in SceneCoordinator::visible_npcs(&self.world) {
            let n = id.display_name().to_lowercase();
            if lower.contains(&n) {
                return Some(crate::scene::TalkRequest::Quest(id));
            }
        }
        // Aliases + soft-interest epithets (dragon newt, cloaked figure, …).
        let interests = self
            .soft
            .scenes
            .get(crate::soft_play::scene_id(self.world.location))
            .map(|s| s.interests.as_slice())
            .unwrap_or(&[]);
        if let Some((id, _)) = crate::npc_bind::bind_npc_mention(&lower, interests) {
            if SceneCoordinator::visible_npcs(&self.world).contains(&id) {
                return Some(crate::scene::TalkRequest::Quest(id));
            }
        }
        if crate::slang::mentions_npc(&lower, "goblin") {
            return Some(crate::scene::TalkRequest::Quest(NpcId::Goblin));
        }
        // Sticky subject: last TalkSelector when still present (pronouns, questions,
        // and other unnamed follow-ups — not bare undirected greetings).
        if let Some(focus) = self.scene.selector_focus_if_present(&self.world) {
            if line_has_address_pronoun(&lower) || line_uses_sticky_subject(&lower) {
                return Some(match focus {
                    TalkFocus::Quest(id) => crate::scene::TalkRequest::Quest(id),
                    TalkFocus::Ambient(id) => crate::scene::TalkRequest::Name(id),
                });
            }
        }
        None
    }

    fn talk_bind_debug(&self, npc: Option<&str>, player_line: &str) -> GameEvent {
        let lower = crate::slang::normalize(player_line);
        let interests = self
            .soft
            .scenes
            .get(crate::soft_play::scene_id(self.world.location))
            .map(|s| s.interests.as_slice())
            .unwrap_or(&[]);
        if let Some(tag) = npc {
            if SceneCoordinator::parse_talk_request(Some(tag)).is_some() {
                return GameEvent::Debug(format!("Talk bind {tag} (tag)"));
            }
        }
        if let Some((id, reason)) = crate::npc_bind::bind_npc_mention(&lower, interests) {
            return GameEvent::Debug(format!(
                "Talk bind {} ({})",
                id.slug(),
                reason.debug_label()
            ));
        }
        GameEvent::Debug("Talk bind miss → Ambiguous".into())
    }

    fn focus_card_dialog(&self, focus: &TalkFocus) -> String {
        match focus {
            TalkFocus::Quest(id) => card_for(&self.cards, *id)
                .map(|c| c.dialog_digest())
                .unwrap_or_else(|| id.display_name().into()),
            TalkFocus::Ambient(aid) => self
                .scene
                .ambient_card(aid)
                .map(|c| c.dialog_digest())
                .unwrap_or_else(|| aid.clone()),
        }
    }

    /// Short situation slice for Actor (location, check, 2–4 NPC-relevant flags).
    fn dialogue_situation(
        &self,
        focus: &TalkFocus,
        check_label: Option<&str>,
        check_success: Option<bool>,
    ) -> String {
        let mut parts = vec![format!("at {}", self.world.location.display_name())];
        if let Some(label) = check_label {
            parts.push(format!("check={label}"));
        }
        if let Some(ok) = check_success {
            parts.push(if ok {
                "outcome=success".into()
            } else {
                "outcome=fail".into()
            });
        }
        let flags = match focus {
            TalkFocus::Quest(NpcId::Dewr) => {
                let mut f = vec![
                    format!("dewr_scam_cleared={}", self.world.player.dewr_scam_cleared),
                    format!("dewr_backed_down={}", self.world.player.dewr_backed_down),
                ];
                if check_success == Some(true) {
                    f.push(
                        "Dewr is a coward — he panics and scurries away from the doorway".into(),
                    );
                }
                f
            }
            TalkFocus::Quest(NpcId::Sally) => vec![
                format!("sally_charmed={}", self.world.player.sally_charmed),
                format!("tip_discount={}", self.world.player.sally_tip_discount),
            ],
            TalkFocus::Quest(NpcId::Groll) => {
                vec![
                    format!("has_password={}", self.world.player.has_password),
                    format!(
                        "noticed_storage_seal={}",
                        self.world.player.noticed_storage_seal
                    ),
                    format!("groll_rebuffed={}", self.world.player.groll_rebuffed),
                ]
            }
            TalkFocus::Quest(NpcId::Dremis) => vec![
                format!("aura_cleared={}", self.world.player.aura_cleared),
                format!("has_amulet={}", self.world.player.has_amulet),
            ],
            _ => vec![],
        };
        for f in flags.into_iter().take(4) {
            parts.push(f);
        }
        parts.join("; ")
    }

    /// Short PC presence tag for cast lists (name + condition gist).
    fn pc_narration_tag(&self) -> String {
        format!(
            "{} — traveler ({})",
            self.player_display_name(),
            self.pc_condition_short()
        )
    }

    /// Compact injury/bleed status for prompts and the status bar (not HP).
    fn pc_condition_short(&self) -> String {
        let raw = self.world.player.injuries.summary_line();
        let t = raw.trim();
        let stripped = t
            .strip_prefix("You're ")
            .or_else(|| t.strip_prefix("You are "))
            .unwrap_or(t);
        stripped.trim_end_matches('.').to_string()
    }

    /// Flavor card for dialog / narration (~180 chars). No sheet dump, no HP.
    pub fn pc_flavor_card(&self) -> String {
        let p = &self.world.player;
        let mut parts = vec![self.player_display_name().to_string()];
        parts.push(format!("sex={}", p.sex.as_str()));
        let look = p.look.trim();
        if !look.is_empty() {
            parts.push(look.to_string());
        }
        let mut gear = p.weapon.display_name().to_string();
        if let Some(off) = &p.off_hand {
            gear = format!("{gear} / {}", off.display_name());
        }
        parts.push(format!("armed with {gear}"));
        if let Some(preset) = p
            .build
            .preset
            .as_ref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            parts.push(preset.to_string());
        }
        parts.push(self.pc_condition_short());
        let joined = parts.join(" — ");
        if joined.chars().count() > 180 {
            joined.chars().take(179).collect::<String>() + "…"
        } else {
            joined
        }
    }

    /// Operator `view card <subject>` dump — PC or NPC/creature card fields.
    pub fn view_card_dump(&self, subject: &str) -> String {
        let key = subject.trim();
        if key.is_empty() {
            return "Usage: view card <subject>  (player | npc name/id)".into();
        }
        let lower = key.to_lowercase();
        let pc_name = self.player_display_name().to_lowercase();
        if matches!(lower.as_str(), "player" | "pc" | "me" | "you") || lower == pc_name {
            return self.pc_debug_dump();
        }
        if let Some(card) = self.find_card_for_view(key) {
            return card.debug_dump();
        }
        format!("No card for \"{key}\".")
    }

    fn pc_debug_dump(&self) -> String {
        let p = &self.world.player;
        let mut gear = p.weapon.display_name().to_string();
        if let Some(off) = &p.off_hand {
            gear = format!("{gear} / {}", off.display_name());
        }
        let mut lines = vec![
            format!("name: {}", self.player_display_name()),
            format!("sex: {}", p.sex.as_str()),
            format!("look: {}", p.look),
            format!("weapon: {gear}"),
            format!("condition: {}", self.pc_condition_short()),
        ];
        if let Some(preset) = p
            .build
            .preset
            .as_ref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("preset: {preset}"));
        }
        lines.join("\n")
    }

    fn find_card_for_view(&self, subject: &str) -> Option<&CharacterCard> {
        let lower = subject.trim().to_lowercase();
        let match_card = |c: &CharacterCard| {
            c.id.eq_ignore_ascii_case(&lower)
                || c.name.to_lowercase() == lower
                || c.name.eq_ignore_ascii_case(subject.trim())
        };
        // Present ambient first, then builtins, then any ambient.
        if let Some(a) = self
            .scene
            .ambient_here(self.world.location)
            .into_iter()
            .find(|a| match_card(&a.card))
        {
            return Some(&a.card);
        }
        if let Some(card) = self.cards.iter().find(|c| match_card(c)) {
            return Some(card);
        }
        self.scene
            .ambient
            .iter()
            .find(|a| match_card(&a.card))
            .map(|a| &a.card)
    }

    /// Commit Narrator `noticed` fixtures into the soft scene save.
    fn commit_paint_noticed(&mut self, noticed: &[crate::soft_play::PaintedNotice]) {
        if noticed.is_empty() {
            return;
        }
        let added =
            crate::soft_play::merge_painted_notices(&mut self.soft, self.world.location, noticed);
        if added > 0 {
            info!(
                location = ?self.world.location,
                added,
                "soft fixtures from paint"
            );
        }
    }

    /// Narrator paints a close look at one subject. Program owns locked facts; no outcome banner.
    pub(crate) async fn examine_paint(
        &mut self,
        llm: Option<&dyn LlmClient>,
        subject_label: &str,
        locked_facts: Vec<String>,
        player_line: Option<&str>,
        fallback: String,
        involved_cards: &[String],
    ) -> Vec<GameEvent> {
        let cue = format!(
            "Player examines {subject_label} closely. Paint only that subject: sensory detail. \
Stay in this room; no room tour; no quest coaching; do not invent loot, gold, password, or amulet. \
No quoted NPC speech."
        );
        self.say_with_involved(
            llm,
            &cue,
            locked_facts,
            player_line,
            fallback,
            involved_cards,
        )
        .await
    }

    /// AI describes a rules-resolved beat. Outcomes are locked; model only paints.
    /// When locked outcomes encode success/failure, prepends an explicit outcome line.
    pub(crate) async fn say(
        &mut self,
        llm: Option<&dyn LlmClient>,
        action_card: &str,
        locked_outcome: Vec<String>,
        player_line: Option<&str>,
        fallback: String,
    ) -> Vec<GameEvent> {
        self.say_with_involved(llm, action_card, locked_outcome, player_line, fallback, &[])
            .await
    }

    /// Like [`say`], with extra involved cards (foe, subject NPC) first in the cast list.
    pub(crate) async fn say_with_involved(
        &mut self,
        llm: Option<&dyn LlmClient>,
        action_card: &str,
        locked_outcome: Vec<String>,
        player_line: Option<&str>,
        fallback: String,
        involved_cards: &[String],
    ) -> Vec<GameEvent> {
        let scene_bits: Vec<String> = self.look_facts().into_iter().take(6).collect();
        let (line, noticed) = if let Some(llm) = llm {
            let mut visible_cards = Vec::new();
            visible_cards.push(self.pc_narration_tag());
            for c in involved_cards {
                if !visible_cards.iter().any(|x| x == c) {
                    visible_cards.push(c.clone());
                }
            }
            for c in self.visible_description_tags() {
                if !visible_cards.iter().any(|x| x == &c) {
                    visible_cards.push(c);
                }
            }
            let req = ActionNarrationRequest {
                action_card: format!(
                    "{action_card}\n\
PC card: {}\n\
Scene ({loc}): {scene}\n\
Open goal (do not complete it or grant its reward): {goal}\n\
Spotlight (already in the room — place it in this picture in your own words; do not paste this phrase): {spot}",
                    self.pc_narration_tag(),
                    loc = self.world.location.display_name(),
                    scene = if scene_bits.is_empty() {
                        "(quiet room)".into()
                    } else {
                        scene_bits.join(" · ")
                    },
                    goal = self.goal_line(),
                    spot = SceneCoordinator::spotlight(&self.world),
                ),
                locked_outcome: locked_outcome.clone(),
                location: self.world.location.display_name().into(),
                visible_cards,
                visible_facts: scene_bits,
                player_line: player_line.map(str::to_string),
                fallback: fallback.clone(),
                memory: self.memory_line(),
                player_name: self.player_display_name().into(),
                setting: self.world_doc.setting_summary(),
                player_card: self.pc_flavor_card(),
            };
            paint_committed_action(Some(llm), &req).await
        } else {
            paint_committed_action(
                None,
                &ActionNarrationRequest {
                    action_card: action_card.into(),
                    locked_outcome: locked_outcome.clone(),
                    location: self.world.location.display_name().into(),
                    visible_cards: vec![],
                    visible_facts: scene_bits,
                    player_line: player_line.map(str::to_string),
                    fallback: fallback.clone(),
                    memory: String::new(),
                    player_name: self.player_display_name().into(),
                    setting: self.world_doc.setting_summary(),
                    player_card: String::new(),
                },
            )
            .await
        };
        self.commit_paint_noticed(&noticed);

        let mut events = Vec::new();
        if let Some((success, detail)) = infer_action_outcome(&locked_outcome, &fallback) {
            events.push(GameEvent::Narration(format_action_outcome(
                success, &detail,
            )));
        }
        // `line` is already narrator-prefixed by paint_committed_action.
        events.push(GameEvent::Narration(line));
        events
    }

    pub fn status_line(&self) -> String {
        self.status_line_for(self.player_display_name())
    }

    /// Status bar with an explicit acting character name (hot-seat aware).
    pub fn status_line_for(&self, actor_name: &str) -> String {
        let name = actor_name.trim();
        let name = if name.is_empty() {
            self.player_display_name()
        } else {
            name
        };
        format!(
            "🎭 {}  |  🩹 {}  |  🪙 {} gold  |  🗡️ {}{}",
            name,
            self.pc_condition_short(),
            self.world.player.gold,
            self.world.player.weapon.display_name(),
            if self.world.player.has_amulet {
                "  |  ✨ amulet"
            } else {
                ""
            }
        )
    }

    pub fn help_text() -> &'static str {
        "Say what you do in plain language. Look around. Talk to whoever is here.\n\
You've heard of an amulet worth finding. The rest you discover by playing.\n\
Shortcuts: look · inventory · help · leave (walk away from this place)"
    }

    /// Handle one player line: rules → Purpose → Query/Talk/Act → legality → Check → Apply → paint.
    pub async fn handle_line(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        if self.ended.is_some() {
            return vec![GameEvent::Narration(
                "The scene has ended. Start again with Play Tavern.".into(),
            )];
        }

        metrics::inc_rpg_turn();
        if let Some(msg) = self.try_operator_alias(input) {
            return vec![GameEvent::Narration(msg)];
        }
        if let Some(msg) = self.try_set_table_mode(input) {
            return vec![GameEvent::Narration(msg)];
        }

        self.turn_start_location = self.world.location;
        self.arrival_narrated = false;

        let normalized = self.lexicon.normalize(input);
        // Soft props never leave the room — intercept before Talk/Act misbind.
        if crate::soft_play::wants_take_soft_object(&normalized) {
            if let Some(events) = self.deny_take_soft_object(input, llm).await {
                return events;
            }
        }
        // Grab / pick up soft object as room weapon (before talk misbind).
        if crate::soft_play::wants_wield_soft(&normalized)
            && !crate::soft_play::wants_attack_with_soft(&normalized)
        {
            if let Some(events) = self.soft_wield_beat(input, llm).await {
                return events;
            }
        }
        // Seed soft creatures before missing-entity / pet gates so Present matches interact.
        if line_mentions_creature(&normalized) {
            self.ensure_soft_scene(llm).await;
            if wants_creature_care(&normalized) {
                if let Some(events) = self.soft_pet_beat(input, llm).await {
                    return events;
                }
            }
        }
        if let Some(name) = detect_missing_entity(
            &normalized,
            &self.world,
            &self.scene,
            &self.world_doc,
            &self.soft,
        ) {
            if is_entity_directed_action(&normalized) && !quest_label(&name) {
                if let Some(events) = self.author_soft_detail(input, llm).await {
                    return events;
                }
            }
        }

        if let Some(pending) = self.pending_clarify.take() {
            return self.resolve_clarify_answer(input, pending, llm).await;
        }

        let route = crate::turn::route_line(self, input, llm).await;
        let mut events = match route {
            RouteOutcome::Store(line) => {
                let mut ev = Vec::new();
                if line.contains("doesn't understand") {
                    ev.push(GameEvent::Debug("Purpose opaque unknown".into()));
                } else if line.contains("one command per turn") {
                    ev.push(GameEvent::Debug("Multi-move rejected".into()));
                } else {
                    ev.push(GameEvent::Debug("Route store".into()));
                }
                ev.push(GameEvent::Narration(line));
                ev
            }
            RouteOutcome::Clarify(need) => {
                let prompt = clarify::prompt_for(need, &self.world);
                let display = prompt.display();
                self.pending_clarify = Some(PendingClarify {
                    original_line: input.to_string(),
                    prompt,
                });
                vec![
                    GameEvent::Debug("Clarify gate".into()),
                    GameEvent::Narration(display),
                ]
            }
            RouteOutcome::FlavorTalk(targets) => {
                self.handle_flavor_talk(input, &targets, llm).await
            }
            RouteOutcome::Purpose(purpose) => {
                let mut ev = Vec::new();
                if purpose
                    .summary
                    .as_deref()
                    .is_some_and(|s| s.starts_with("SceneBind "))
                {
                    ev.push(GameEvent::Debug(
                        purpose.summary.clone().unwrap_or_default(),
                    ));
                }
                ev.extend(self.dispatch_purpose(input, &purpose, llm).await);
                ev
            }
        };

        info!(
            %input,
            clarified = self.pending_clarify.is_some(),
            "rpg turn routed"
        );

        if events.is_empty() {
            events.push(GameEvent::Narration(
                "❌ Failure — nothing came of that. Try something that fits what's in front of you."
                    .into(),
            ));
        }

        // Injury / scene_end are truth — never gate on HP prose.
        if self.ended.is_none() && player_is_out(&self.world) {
            if self.world.player.injuries.is_dead()
                || (self.world.player.hp <= 0 && !self.world.player.injuries.unconscious)
            {
                if !self.world.player.injuries.is_dead() {
                    self.world.player.injuries.set_death_switch("wounds");
                }
                self.set_scene_end(SceneEnd::Death);
                metrics::inc_rpg_death();
                info!("scene end: death");
                let cause = self
                    .world
                    .player
                    .injuries
                    .death_switch
                    .as_deref()
                    .unwrap_or("wounds");
                let condition = self.world.player.injuries.summary_line();
                events.push(GameEvent::Narration(format!(
                    "💀 You fall — {cause}. {condition} The scene ends. Type `reset` to restart."
                )));
                events.push(GameEvent::Ended(SceneEnd::Death));
            } else if self.world.player.injuries.unconscious {
                self.set_scene_end(SceneEnd::BadEnding);
                metrics::inc_rpg_bad_ending();
                info!("scene end: bad ending (unconscious)");
                let condition = self.world.player.injuries.summary_line();
                events.push(GameEvent::Narration(format!(
                    "💀 You are out cold. {condition} The scene ends. Type `reset` to restart."
                )));
                events.push(GameEvent::Ended(SceneEnd::BadEnding));
            }
        }

        if let Some(GameEvent::Narration(first)) = events
            .iter()
            .find(|e| matches!(e, GameEvent::Narration(s) if !s.contains("HP ") && s.len() > 8))
        {
            let summary: String = first.chars().take(100).collect();
            self.push_memory(summary);
        }

        events
    }

    async fn dispatch_purpose(
        &mut self,
        input: &str,
        purpose: &PurposeResult,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        info!(
            %input,
            mode = purpose.mode.as_str(),
            social = purpose.social_act,
            hint = ?purpose.action_hint,
            confidence = ?purpose.confidence,
            "rpg purpose"
        );
        match dispatch_for(purpose) {
            TurnDispatch::Talk => self.handle_talk(input, purpose, llm).await,
            kind => {
                let mode = purpose.mode;
                let mut events = vec![GameEvent::Debug(format!(
                    "Purpose {mode:?} targets=[{}]",
                    purpose.targets.join(",")
                ))];
                let rest = match kind {
                    TurnDispatch::Query => self.handle_query(input, purpose, llm).await,
                    TurnDispatch::Act => self.handle_act(input, purpose, llm).await,
                    TurnDispatch::Observe => {
                        let mut look = purpose.clone();
                        look.action_hint = Some("look".into());
                        self.handle_act(input, &look, llm).await
                    }
                    TurnDispatch::Ambiguous => {
                        vec![GameEvent::Narration(Self::purpose_refusal_line().into())]
                    }
                    TurnDispatch::Talk => unreachable!(),
                };
                events.extend(rest);
                events
            }
        }
    }

    async fn handle_flavor_talk(
        &mut self,
        input: &str,
        targets: &[String],
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let purpose = PurposeResult {
            mode: TurnMode::Talk,
            targets: targets.to_vec(),
            summary: Some("flavor".into()),
            action_hint: Some("talk".into()),
            social_act: false,
            confidence: Some(1.0),
        };
        self.handle_talk(input, &purpose, llm).await
    }

    async fn resolve_clarify_answer(
        &mut self,
        answer: &str,
        pending: PendingClarify,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let original = pending.original_line;
        let resolution = pending
            .prompt
            .parse_answer(answer)
            .unwrap_or(ClarifyResolution::YieldFlavor);

        match resolution {
            ClarifyResolution::KernelHint { word } => vec![GameEvent::Narration(format!(
                "Type `{word}` at the prompt for that command — not in character."
            ))],
            ClarifyResolution::TalkSocial {
                action_hint,
                targets,
            } => {
                let purpose = PurposeResult {
                    mode: TurnMode::Talk,
                    targets,
                    summary: Some("social".into()),
                    action_hint: Some(action_hint),
                    social_act: false,
                    confidence: Some(1.0),
                };
                self.dispatch_purpose(&original, &purpose, llm).await
            }
            ClarifyResolution::TalkFlavor { targets } => {
                self.handle_flavor_talk(&original, &targets, llm).await
            }
            ClarifyResolution::TopicChoice { targets } => {
                self.handle_flavor_talk(&original, &targets, llm).await
            }
            ClarifyResolution::YieldFlavor => self.handle_flavor_talk(&original, &[], llm).await,
        }
    }

    async fn handle_query(
        &mut self,
        input: &str,
        purpose: &PurposeResult,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let lower = crate::slang::normalize(input);
        // Store price board (food / drink / rooms) — optionally spoken by the vendor.
        if purpose.action_hint.as_deref() == Some("price")
            || crate::prices::match_price_query(&lower).is_some()
        {
            return self.deliver_price_quote(input, purpose, llm).await;
        }
        // Non-price speech aimed at someone must not land on room/sheet Query.
        if crate::rules::is_npc_addressed_social(&lower)
            && crate::prices::match_price_query(&lower).is_none()
            && (!crate::rules::extract_npc_targets(&lower).is_empty()
                && (lower.contains('?') || lower.contains("hello") || lower.contains("thanks")))
        {
            let talk_purpose = PurposeResult {
                mode: TurnMode::Talk,
                targets: crate::rules::extract_npc_targets(&lower),
                summary: Some("talk".into()),
                action_hint: Some("talk".into()),
                social_act: false,
                confidence: purpose.confidence.or(Some(0.9)),
            };
            return self.handle_talk(input, &talk_purpose, llm).await;
        }
        // Sticky conversation: nameless questions keep Talk with the last subject.
        if self.scene.selector_focus_if_present(&self.world).is_some()
            && !crate::organs::is_presence_survey(&lower)
            && line_uses_sticky_subject(&lower)
            && crate::prices::match_price_query(&lower).is_none()
        {
            let talk_purpose = PurposeResult {
                mode: TurnMode::Talk,
                targets: vec![],
                summary: Some("talk".into()),
                action_hint: Some("talk".into()),
                social_act: false,
                confidence: purpose.confidence.or(Some(0.9)),
            };
            return self.handle_talk(input, &talk_purpose, llm).await;
        }
        if let Some(events) = crate::direction::try_specific(self, input, llm).await {
            return events;
        }
        if let Some(ans) =
            room_presence_answer(&lower, &self.world, &self.scene, &self.world_doc, &self.soft)
        {
            return vec![GameEvent::Narration(ans)];
        }
        if purpose.action_hint.as_deref() == Some("dict") {
            return vec![GameEvent::Narration(self.lexicon.dump_text())];
        }
        if purpose.action_hint.as_deref() == Some("inventory")
            || lower.contains("inventory")
            || lower.contains("do i have")
            || lower.contains("what do i have")
        {
            return self.apply_action(PlayerAction::Inventory, input, llm).await;
        }
        if is_player_self_query(&lower)
            || purpose.action_hint.as_deref() == Some("sheet")
            || purpose.action_hint.as_deref() == Some("skills")
            || lower == "status"
            || lower == "sheet"
            || lower == "skills"
        {
            let p = &self.world.player;
            return vec![GameEvent::Narration(format!(
                "You check yourself:\n{}\n{}",
                p.build.sheet_summary(),
                self.status_line()
            ))];
        }
        if let Some(ans) = room_scene_answer(&lower, &self.world, &self.scene) {
            return vec![GameEvent::Narration(ans)];
        }
        let p = &self.world.player;
        vec![GameEvent::Narration(format!(
            "You check yourself:\n{}\n{}",
            p.build.sheet_summary(),
            self.status_line()
        ))]
    }

    /// Store price quote — vendor speaks when present; otherwise say there is no vendor.
    async fn deliver_price_quote(
        &mut self,
        input: &str,
        purpose: &PurposeResult,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let lower = crate::slang::normalize(input);
        let Some(quote) = crate::prices::match_price_query(&lower) else {
            return vec![GameEvent::Narration(
                "There's no vendor here for that.".into(),
            )];
        };

        let mut targets = purpose.targets.clone();
        if targets.is_empty() {
            targets = crate::rules::extract_npc_targets(&lower);
        }

        // Named someone who isn't the seller.
        if let Some(raw) = targets.first() {
            if let Some(named) = NpcId::parse(raw) {
                let named = SceneCoordinator::canonicalize_npc(&self.world, named);
                let present = SceneCoordinator::visible_npcs(&self.world).contains(&named);
                if !present {
                    return vec![Self::talk_miss(format!(
                        "{} isn't here.",
                        named.display_name()
                    ))];
                }
                if quote.vendor != Some(named) {
                    return vec![GameEvent::Narration(crate::prices::wrong_vendor_line(
                        named.display_name(),
                        &quote,
                    ))];
                }
            }
        }

        let Some(vendor) = quote.vendor else {
            return vec![GameEvent::Narration(crate::prices::no_vendor_line(&quote))];
        };
        if !SceneCoordinator::visible_npcs(&self.world).contains(&vendor) {
            return vec![GameEvent::Narration(crate::prices::no_vendor_line(&quote))];
        }

        self.scene.clear_focus_if_absent(&self.world);
        let request = self.talk_request_from_input(Some(vendor.display_name()), input);
        match self.scene.resolve_talk_target(&self.world, request) {
            Ok(focus) => {
                self.scene.note_talk(&focus);
                let locked = crate::prices::locked_facts(&quote);
                let fallback = crate::prices::spoken_fallback(&quote, vendor.display_name());
                self.npc_reply(&focus, input, locked, None, &fallback, llm)
                    .await
            }
            Err(_) => vec![GameEvent::Narration(crate::prices::no_vendor_line(&quote))],
        }
    }

    /// Static block narration — no Actor, Director, or Narrator organs.
    fn reject_yield(msg: impl Into<String>) -> Vec<GameEvent> {
        let msg = msg.into();
        let line = if msg.starts_with('❌') {
            msg
        } else {
            format!("❌ Blocked — {msg}")
        };
        vec![GameEvent::Narration(line)]
    }

    /// Talk miss — not a skill-check failure; the Actor never ran.
    fn talk_miss(msg: impl Into<String>) -> GameEvent {
        GameEvent::Narration(format!("💬 Talk — {}", msg.into()))
    }

    fn act_miss(msg: impl Into<String>) -> GameEvent {
        GameEvent::Narration(format!("🎬 Act — {}", msg.into()))
    }

    async fn handle_talk(
        &mut self,
        input: &str,
        purpose: &PurposeResult,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        // Quotes are dialog even when the words name a prop or a physical verb.
        if !matches!(
            crate::rules::player_path_mark(input),
            Some(crate::rules::PathMark::Dialog)
        ) {
            if let Some(events) =
                crate::direction::try_specific_skip_character_presence(self, input, llm).await
            {
                // Only keep non-person Talk / creature-object results from direction.
                // Character Ask/Look already skipped; Character Talk returns None.
                return events;
            }
        }
        let normalized = self.lexicon.normalize(input);
        if is_soft_search_line(&normalized) {
            if let Some(events) = self.discover_soft_beat(input, llm).await {
                return events;
            }
        }

        self.scene.clear_focus_if_absent(&self.world);
        // Soft scene so epithet bind (cloaked figure → groll) and kitty can see interests.
        self.ensure_soft_scene(llm).await;

        let interests = interests_at(&self.world, &self.soft);
        let mut candidates = build_scene_candidates(&self.world, &interests);
        // Ambient cast is scene-coordinator owned — fold into the closed bind list.
        for a in self.scene.ambient_here(self.world.location) {
            if candidates.iter().any(|c| c.id == a.id) {
                continue;
            }
            candidates.push(crate::organs::scene_bind::SceneCandidate {
                id: a.id.clone(),
                kind: SceneKind::Character,
                label: a.card.name.clone(),
            });
        }
        // Independent subject bind — do not trust purpose.targets until verified.
        let named = bind_named_subject(input, &candidates, &interests);

        let mut events = vec![GameEvent::Debug(format!(
            "Purpose {:?} targets=[{}] subject={}",
            purpose.mode,
            purpose.targets.join(","),
            named
                .as_ref()
                .map(|(id, k)| format!("{id}/{}", k.as_str()))
                .unwrap_or_else(|| "(none)".into())
        ))];

        if let Some((id, kind)) = named {
            match kind {
                SceneKind::Creature | SceneKind::Object | SceneKind::Place => {
                    events.push(GameEvent::Debug(format!(
                        "Talk subject {id} ({})",
                        kind.as_str()
                    )));
                    let pile = match kind {
                        SceneKind::Creature => crate::direction::Kind::Creature,
                        SceneKind::Object => crate::direction::Kind::Object,
                        SceneKind::Place => crate::direction::Kind::Place,
                        SceneKind::Character => unreachable!(),
                    };
                    events.extend(
                        crate::direction::resolve_talk_to_subject(self, &id, pile, input, llm)
                            .await,
                    );
                    return events;
                }
                SceneKind::Character => {
                    let tag = ActionTag {
                        action: "talk".into(),
                        npc: Some(id.clone()),
                        location: None,
                        confidence: Some(3),
                        reason: Some("verified subject".into()),
                    };
                    if !self.action_possible(&tag) {
                        events.push(Self::talk_miss(
                            "That isn't possible right now — not with what's in front of you.",
                        ));
                        return events;
                    }
                    events.push(self.talk_bind_debug(Some(id.as_str()), input));
                    let request = self.talk_request_from_input(Some(id.as_str()), input);
                    if let Err(miss) = self.scene.resolve_talk_target(&self.world, request) {
                        events.push(Self::talk_miss(miss.message()));
                        return events;
                    }
                    events.extend(self.talk(Some(id), input, llm).await);
                    return events;
                }
            }
        }

        // A name in the line that missed the candidate pile (absent NPC, alias).
        // Do not trust purpose.targets here — the classifier often fills the greeter
        // (Sally) when the line never says her name.
        let lower = crate::slang::normalize(input);
        if let Some((id, _)) = crate::npc_bind::bind_npc_mention(&lower, &interests) {
            let request = Some(crate::scene::TalkRequest::Quest(id));
            match self.scene.resolve_talk_target(&self.world, request) {
                Ok(focus) => {
                    let npc = match focus {
                        TalkFocus::Quest(qid) => Some(qid.slug().to_string()),
                        TalkFocus::Ambient(aid) => Some(aid),
                    };
                    events.push(self.talk_bind_debug(npc.as_deref(), input));
                    events.extend(self.talk(npc, input, llm).await);
                    return events;
                }
                Err(miss) => {
                    events.push(Self::talk_miss(miss.message()));
                    return events;
                }
            }
        }
        if let Some(request) = self.talk_request_from_input(None, input) {
            match self.scene.resolve_talk_target(&self.world, Some(request)) {
                Ok(focus) => {
                    let npc = match &focus {
                        TalkFocus::Quest(id) => Some(id.slug().to_string()),
                        TalkFocus::Ambient(id) => Some(id.clone()),
                    };
                    events.push(self.talk_bind_debug(npc.as_deref(), input));
                    events.extend(self.talk(npc, input, llm).await);
                    return events;
                }
                Err(miss) => {
                    events.push(Self::talk_miss(miss.message()));
                    return events;
                }
            }
        }

        if addresses_unbound_name(input) {
            // Named someone we could not bind — miss, do not invent a speaker or steal sticky.
            events.push(Self::talk_miss("No one by that name is here to talk to."));
            return events;
        }

        // Unnamed line: previous character outweighs the scene greeter (Sally in the hall).
        if let Some(focus) = self.scene.selector_focus_if_present(&self.world) {
            let npc = match &focus {
                TalkFocus::Quest(id) => Some(id.slug().to_string()),
                TalkFocus::Ambient(id) => Some(id.clone()),
            };
            events.push(GameEvent::Debug("Talk bind previous".into()));
            events.extend(self.talk(npc, input, llm).await);
            return events;
        }

        // No prior focus: scene main greeter, sole face, self-talk, or ignore.
        if let Some(focus) = SceneCoordinator::scene_main(&self.world) {
            let npc = match &focus {
                TalkFocus::Quest(id) => Some(id.slug().to_string()),
                TalkFocus::Ambient(id) => Some(id.clone()),
            };
            events.push(GameEvent::Debug("Talk bind scene main".into()));
            events.extend(self.talk(npc, input, llm).await);
            return events;
        }
        let quest = SceneCoordinator::visible_npcs(&self.world);
        let amb = self.scene.ambient_here(self.world.location);
        if quest.is_empty() && amb.is_empty() {
            events.extend(self.handle_self_talk(input, llm).await);
            return events;
        }
        if quest.len() + amb.len() == 1 {
            let npc = if let Some(id) = quest.first() {
                Some(id.slug().to_string())
            } else {
                amb.first().map(|a| a.id.clone())
            };
            events.push(GameEvent::Debug("Talk bind sole face".into()));
            events.extend(self.talk(npc, input, llm).await);
            return events;
        }
        events.push(GameEvent::Narration(ignore_talk_beat(
            self.world.location.display_name(),
        )));
        events
    }

    /// Empty / address-less Talk — PC speaks to themselves; no invented NPC.
    async fn handle_self_talk(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let (utterance, invented) = self.resolve_player_utterance("yourself", input, llm).await;
        let parts = PlayerLineParts {
            action: String::new(),
            speech: utterance.clone(),
        };
        let mut events = vec![
            GameEvent::Debug(if invented {
                "PC self-talk invent".into()
            } else {
                "PC self-talk authored".into()
            }),
            GameEvent::Narration(format_player_display(self.player_display_name(), &parts)),
        ];
        let place = self.world.location.display_name();
        let fallback = format!(
            "You speak into the quiet of the {place}. Nothing answers but the room."
        );
        let req = ActionNarrationRequest {
            player_name: self.player_display_name().into(),
            location: place.into(),
            action_card: "Self-talk in an empty place. No one answers.".into(),
            visible_cards: vec![self.pc_narration_tag()],
            visible_facts: vec![],
            locked_outcome: vec![
                "self_talk=true".into(),
                "no_listener=true".into(),
                "success=true".into(),
            ],
            memory: self.memory_line(),
            player_line: Some(input.into()),
            fallback: fallback.clone(),
            setting: self.world_doc.setting_summary(),
            player_card: self.pc_flavor_card(),
        };
        let (beat, noticed) = paint_committed_action(llm, &req).await;
        self.commit_paint_noticed(&noticed);
        events.push(GameEvent::Narration(beat));
        events
    }

    async fn handle_act(
        &mut self,
        input: &str,
        purpose: &PurposeResult,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        if self.line_should_use_talk(input, purpose) {
            return self.handle_talk(input, purpose, llm).await;
        }
        let normalized_act = self.lexicon.normalize(input);
        if crate::rules::is_hands_on_object(&normalized_act)
            && self.world.location == Location::MainHall
            && ["panel", "seam", "wall"]
                .iter()
                .any(|w| normalized_act.contains(w))
        {
            self.world.player.noticed_storage_seal = true;
            if self.world.player.has_password {
                // Word known — panel yields; seal breaks; enter storage.
                self.world.player.storage_seal_broken = true;
                return self.go_to(Location::StorageRoom, input, llm).await;
            }
            let (fallback, locked) =
                crate::direction::storage_panel_examine(&self.world.player);
            return self
                .examine_paint(
                    llm,
                    "the proud wall panel",
                    locked,
                    Some(input),
                    fallback,
                    &[],
                )
                .await;
        }
        if let Some(events) = self.combat_utility_act(input, llm).await {
            return events;
        }
        let lower = input.to_lowercase();
        if let Some(events) = self.deny_take_soft_object(input, llm).await {
            return events;
        }
        if let Some(events) = crate::direction::try_specific(self, input, llm).await {
            // Ability path painted the beat; still leave a soft scar when furniture breaks.
            self.maybe_soft_object_scar(input, llm).await;
            return events;
        }
        if !crate::soft_play::wants_attack_with_soft(&lower)
            && (lower.contains("break")
                || lower.contains("smash")
                || lower.contains("splinter")
                || lower.contains("shove")
                || lower.contains("kick"))
        {
            if let Some(events) = self.soft_break_beat(input, llm).await {
                return events;
            }
        }
        if let Some(events) = self.soft_object_use_beat(input, llm).await {
            return events;
        }
        let plan = self.purpose_to_plan(input, purpose);
        let had_steps = !plan.steps.is_empty();
        let plan = self.sanitize_plan(plan, input);
        info!(
            steps = plan.steps.len(),
            summary = ?plan.summary,
            "rpg act plan"
        );

        if plan.steps.is_empty() && had_steps {
            return Self::reject_yield(
                "That isn't possible right now — not with what's in front of you.",
            );
        }

        if plan.steps.is_empty() {
            let normalized = self.lexicon.normalize(input);
            if is_soft_search_line(&normalized)
                || purpose.action_hint.as_deref() == Some("look")
                || normalized.contains("look for")
                || normalized.contains("search for")
            {
                if let Some(events) = self.discover_soft_beat(input, llm).await {
                    return events;
                }
                // Full room look must survey + apply Look, not the soft-search miss path.
                if purpose.action_hint.as_deref() == Some("look")
                    && (is_room_survey_line(&normalized)
                        || (!is_soft_search_line(&normalized)
                            && !normalized.contains("look for")
                            && !normalized.contains("search for")))
                {
                    return self.apply_action(PlayerAction::Look, input, llm).await;
                }
                if purpose.action_hint.as_deref() == Some("look")
                    || normalized.contains("look for")
                    || normalized.contains("search for")
                    || is_soft_search_line(&normalized)
                {
                    if let Some(events) = self.author_soft_detail(input, llm).await {
                        return events;
                    }
                    return vec![GameEvent::Narration(format_narrator_line(
                        &look_scene_line(&self.world, &self.scene),
                    ))];
                }
            }
            if let Some(name) = detect_missing_entity(
                &normalized,
                &self.world,
                &self.scene,
                &self.world_doc,
                &self.soft,
            ) {
                if !quest_label(&name) {
                    if let Some(events) = self.author_soft_detail(input, llm).await {
                        return events;
                    }
                }
                return vec![GameEvent::Narration(missing_entity_line(&name))];
            }
            if let Some(events) = self.author_soft_detail(input, llm).await {
                return events;
            }
            return vec![Self::act_miss(act_unbound_line(&self.world))];
        }

        let mut events = Vec::new();
        for tag in &plan.steps {
            if self.ended.is_some() {
                break;
            }
            if !self.action_possible(tag) {
                info!(action = %tag.action, "legality reject");
                return Self::reject_yield(
                    "That isn't possible right now — not with what's in front of you.",
                );
            }
            let action = self.materialize_action(tag);
            if matches!(
                &action,
                PlayerAction::Unknown(id) if id != "pet" && id != "sit" && id != "go"
            ) {
                continue;
            }
            events.extend(self.apply_action(action, input, llm).await);
        }
        events
    }

    fn purpose_to_plan(&self, input: &str, purpose: &PurposeResult) -> ActionPlan {
        let lower = input.to_lowercase();
        // Compound tip → charm remains a thin rule expansion (not catalog LLM).
        if lower.contains("tip")
            && lower.contains("sally")
            && (lower.contains("charm") || lower.contains("flirt"))
        {
            return ActionPlan {
                steps: vec![
                    ActionTag {
                        action: "tip_sally".into(),
                        npc: Some("sally".into()),
                        location: None,
                        confidence: Some(3),
                        reason: Some("compound tip".into()),
                    },
                    ActionTag {
                        action: "charm_sally".into(),
                        npc: Some("sally".into()),
                        location: None,
                        confidence: Some(3),
                        reason: Some("compound charm".into()),
                    },
                ],
                summary: purpose.summary.clone(),
            };
        }
        let bound = purpose
            .action_hint
            .as_deref()
            .filter(|hint| crate::rules::hint_subject_ok(hint, &purpose.targets, input));
        let rebound = if bound.is_none() {
            crate::rules::social_pressure_hint(&crate::slang::normalize(input))
        } else {
            None
        };
        if let Some(hint) = bound.or(rebound) {
            let dest = if hint == "go" {
                resolve_travel(&self.world, input).map(|l| l.plan_tag().to_string())
            } else {
                None
            };
            let mut tag = ActionTag {
                action: hint.to_string(),
                npc: purpose.targets.first().cloned(),
                location: dest,
                confidence: Some(3),
                reason: Some("purpose/rules".into()),
            };
            self.clamp_tag_npc(&mut tag);
            return ActionPlan {
                steps: vec![tag],
                summary: purpose.summary.clone(),
            };
        }
        // Missed hint: thin heuristic fallback. Drop any step whose catalog id
        // belongs to someone the line did not name.
        let plan = heuristic_interpret_plan(input, self.world.location.display_name());
        let steps = plan
            .steps
            .into_iter()
            .filter(|tag| crate::rules::hint_subject_ok(&tag.action, &purpose.targets, input))
            .collect();
        ActionPlan {
            steps,
            summary: plan.summary,
        }
    }

    fn purpose_refusal_line() -> &'static str {
        "That doesn't connect to anyone or anything here."
    }

    /// Drop impossible / junk steps (e.g. impress+pay after a door intimidation).
    fn sanitize_plan(&self, plan: ActionPlan, player_text: &str) -> ActionPlan {
        let lower = player_text.to_lowercase();
        let intimidate = lower.contains("intimidate")
            || lower.contains("creep out")
            || lower.contains("threaten")
            || lower.contains("step aside")
            || lower.contains("move aside")
            || lower.contains("unless you move")
            || lower.contains("stabbing")
            || lower.contains("scram")
            || lower.contains("loom")
            || lower.contains("your blood")
            || lower.contains("paint the floor")
            || lower.contains("pint size")
            || (lower.contains("draw") && lower.contains("knife") && !lower.contains("attack"));
        let pay_intent = (has_pay_intent(&lower))
            && !lower.contains("not pay")
            && !lower.contains("won't pay")
            && !lower.contains("wont pay")
            && !lower.contains("don't pay");

        let mut steps: Vec<ActionTag> = Vec::new();
        for mut tag in plan.steps {
            if intimidate
                && self.world.location == Location::Outside
                && matches!(
                    tag.action.as_str(),
                    "fight"
                        | "impress_dremis"
                        | "pay_scam"
                        | "give_password"
                        | "persuade_groll"
                        | "look"
                )
            {
                tag = ActionTag {
                    action: "challenge_dewr".into(),
                    npc: Some("dewr".into()),
                    location: None,
                    confidence: tag.confidence,
                    reason: Some("sanitized: intimidate→challenge".into()),
                };
            }
            self.clamp_tag_npc(&mut tag);
            // Never pay unless the player clearly intends to pay.
            if tag.action == "pay_scam" && !pay_intent {
                info!("dropped pay_scam without pay intent");
                continue;
            }
            // leave/ambush only when the player clearly abandons the scene.
            if tag.action == "leave" && !wants_leave_command(&lower) {
                info!("dropped leave without clear leave intent");
                // Asking why someone won't let you in → try the door, not ambush.
                if lower.contains("let") && (lower.contains("in") || lower.contains("pass")) {
                    tag = ActionTag {
                        action: "go".into(),
                        npc: None,
                        location: Some("hall".into()),
                        confidence: tag.confidence,
                        reason: Some("sanitized: let-me-in→go".into()),
                    };
                } else {
                    continue;
                }
            }
            if !self.action_possible(&tag) {
                info!(action = %tag.action, "dropped impossible plan step");
                continue;
            }
            // Collapse junk multi-step intimidation plans into one check.
            if intimidate
                && tag.action == "challenge_dewr"
                && steps.iter().any(|s| s.action == "challenge_dewr")
            {
                continue;
            }
            steps.push(tag);
            if steps.len() >= 2 {
                break;
            }
        }
        if steps.is_empty() {
            let fallback =
                heuristic_interpret_plan(player_text, self.world.location.display_name());
            for tag in fallback.steps {
                if tag.action == "pay_scam" && !pay_intent {
                    continue;
                }
                if self.action_possible(&tag) {
                    steps.push(tag);
                    break;
                }
            }
        }
        ActionPlan {
            steps,
            summary: plan.summary,
        }
    }

    fn action_possible(&self, tag: &ActionTag) -> bool {
        let loc = self.world.location;
        match tag.action.as_str() {
            "look" | "inventory" | "help" | "leave" | "talk" | "pet" | "sit" => true,
            "pay_scam" => {
                !self.world.player.dewr_scam_cleared
                    && self.world.dewr.alive
                    && matches!(loc, Location::Outside | Location::MainHall)
            }
            "call_out_scam" | "challenge_dewr" => {
                self.world.dewr.alive
                    && !self.world.player.dewr_scam_cleared
                    && matches!(loc, Location::Outside | Location::MainHall)
            }
            "fight" => {
                let npc = tag.npc.as_deref().unwrap_or("");
                if npc == "dewr" || npc == "goblin" || (npc.is_empty() && loc == Location::Outside)
                {
                    self.world.dewr.alive && matches!(loc, Location::Outside | Location::MainHall)
                } else if npc == "groll" {
                    self.world.groll.alive && loc == Location::MainHall
                } else if npc == "dremis" {
                    self.world.dremis.alive
                        && loc == Location::StorageRoom
                        && self.world.player.aura_cleared
                } else {
                    loc == Location::MainHall
                }
            }
            "go" => true,
            "buy_food" => matches!(loc, Location::Kitchen | Location::MainHall),
            "sleep" => loc == Location::Upstairs,
            "tip_sally" | "charm_sally" => loc == Location::MainHall && self.world.sally.alive,
            "persuade_groll" => loc == Location::MainHall && self.world.groll.alive,
            "accept_sword" => {
                loc == Location::MainHall
                    && self.world.sword_offer_available
                    && !self.world.sword_offer_taken
            }
            "give_password" => loc == Location::StorageRoom && self.world.player.has_password,
            "impress_dremis" => {
                loc == Location::StorageRoom
                    && self.world.player.aura_cleared
                    && self.world.dremis.alive
            }
            _ => false,
        }
    }

    /// Keep LLM npc tags tied to who is actually in the room (quest or ambient).
    fn clamp_tag_npc(&self, tag: &mut ActionTag) {
        let Some(raw) = tag.npc.as_deref() else {
            return;
        };
        let key = raw.trim().to_lowercase();
        if self.scene.find_ambient(self.world.location, &key).is_some() {
            // Ambient: keep for talk only.
            if tag.action != "talk" {
                info!(npc = %raw, "dropped ambient npc from non-talk action");
                tag.npc = None;
            } else {
                tag.npc = Some(key);
            }
            return;
        }
        let Some(id) = NpcId::parse(&key) else {
            // Unknown name — keep on talk so resolve can miss cleanly; drop otherwise.
            if tag.action != "talk" {
                tag.npc = None;
            }
            return;
        };
        let id = SceneCoordinator::canonicalize_npc(&self.world, id);
        let visible = SceneCoordinator::visible_npcs(&self.world);
        if visible.contains(&id) {
            tag.npc = Some(id.display_name().to_lowercase());
            return;
        }
        if matches!(id, NpcId::Patron | NpcId::Goblin) {
            tag.npc = None;
            return;
        }
        info!(npc = %raw, "clamped absent npc from plan tag");
        tag.npc = None;
    }

    fn materialize_action(&self, tag: &ActionTag) -> PlayerAction {
        let mut action = PlayerAction::from_action_tag(tag);
        if let PlayerAction::Fight(npc) = &action {
            let resolved = match npc {
                Some(id) => Some(SceneCoordinator::canonicalize_npc(&self.world, *id)),
                None if self.world.location == Location::Outside && self.world.dewr.alive => {
                    Some(NpcId::Dewr)
                }
                None => None,
            };
            if let Some(id) = resolved {
                action = PlayerAction::Fight(Some(id));
            }
        }
        if let PlayerAction::Talk(Some(name)) = &action {
            if let Some(id) = NpcId::parse(name) {
                let id = SceneCoordinator::canonicalize_npc(&self.world, id);
                action = PlayerAction::Talk(Some(id.display_name().to_lowercase()));
            }
        }
        action
    }

    async fn apply_action(
        &mut self,
        action: PlayerAction,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        match action {
            PlayerAction::Help => vec![GameEvent::Narration(Self::help_text().into())],
            PlayerAction::Look => {
                let normalized = self.lexicon.normalize(input);
                let depth = observe_depth(&normalized);
                let searching = depth == crate::bind::ObserveDepth::Hidden
                    || (!is_room_survey_line(&normalized)
                        && (normalized.contains("look for")
                            || normalized.contains("search for")
                            || is_soft_search_line(&normalized)));
                if searching {
                    if let Some(events) = self.discover_soft_beat(input, llm).await {
                        return events;
                    }
                    let found = crate::bind::try_discover_hidden(&mut self.world, &normalized);
                    if !found.is_empty() {
                        return vec![GameEvent::Narration(format_narrator_line(
                            &found.join(" · "),
                        ))];
                    }
                    if let Some(name) = detect_missing_entity(
                        &normalized,
                        &self.world,
                        &self.scene,
                        &self.world_doc,
                        &self.soft,
                    ) {
                        if !quest_label(&name) {
                            if let Some(events) = self.author_soft_detail(input, llm).await {
                                return events;
                            }
                        }
                        return vec![GameEvent::Narration(missing_entity_line(&name))];
                    }
                    if let Some(events) = self.author_soft_detail(input, llm).await {
                        return events;
                    }
                    return vec![GameEvent::Narration(format_narrator_line(&look_scene_line_at(
                        &self.world,
                        depth,
                    )))];
                }
                survey_location(&mut self.world);
                let store = look_scene_line_at(&self.world, depth);
                let prose = self.narrate_here(llm, Some(input)).await;
                vec![GameEvent::Narration(format!("{prose}\n{store}"))]
            }
            PlayerAction::Inventory => {
                self.say(
                        llm,
                        "Inventory glance — list only what the player carries right now. No quest spoilers. No hit points.",
                        vec![
                            format!("condition={}", self.world.player.injuries.summary_line()),
                            format!("gold={}", self.world.player.gold),
                            format!("weapon={}", self.world.player.weapon.display_name()),
                            format!("has_amulet={}", self.world.player.has_amulet),
                        ],
                        Some(input),
                        self.inventory_text(),
                    )
                    .await
            }
            PlayerAction::Go(loc) => self.go_to(loc, input, llm).await,
            PlayerAction::Talk(npc) => self.talk(npc, input, llm).await,
            PlayerAction::BuyFood => self.buy_food(input, llm).await,
            PlayerAction::Sleep => self.sleep(input, llm).await,
            PlayerAction::TipSally => self.tip_sally(input, llm).await,
            PlayerAction::CharmSally => {
                self.contested(CheckKind::CharmSally, input, llm, false, None, None)
                    .await
            }
            PlayerAction::PersuadeGroll => {
                self.contested(
                    CheckKind::PersuadeGrollPassword,
                    input,
                    llm,
                    false,
                    None,
                    None,
                )
                .await
            }
            PlayerAction::ChallengeDewr => {
                self.contested(CheckKind::ChallengeDewr, input, llm, false, None, None)
                    .await
            }
            PlayerAction::ImpressDremis => {
                self.contested(CheckKind::ImpressDremis, input, llm, false, None, None)
                    .await
            }
            PlayerAction::GivePassword => self.give_password(input, llm).await,
            PlayerAction::Fight(npc) => self.fight(npc, input, llm).await,
            PlayerAction::AcceptSwordTrade => self.accept_sword_trade(input, llm).await,
            PlayerAction::PayScam => self.pay_scam(input, llm).await,
            PlayerAction::CallOutScam => {
                self.contested(CheckKind::SeeThroughScam, input, llm, false, None, None)
                    .await
            }
            PlayerAction::Leave => {
                // Interior bare leave/exit → porch travel. Ambush only from Outside
                // or clear grounds abandon ("leave the tavern", …). Amulet leave wins.
                if self.world.player.has_amulet
                    || !self.world.location.is_interior()
                    || wants_abandon_grounds(input)
                {
                    self.leave(input, llm).await
                } else {
                    self.go_to(Location::Outside, input, llm).await
                }
            }
            PlayerAction::Unknown(ref id) if id == "go" => {
                // Tag lacked a destination — resolve from the line before staying put.
                if let Some(loc) = resolve_travel(&self.world, input) {
                    self.go_to(loc, input, llm).await
                } else {
                    self.stay_put(input, llm).await
                }
            }
            PlayerAction::Unknown(ref id) if id == "sit" => {
                self.say(
                    llm,
                    "Player sits down in this scene. Use the PC card and scene facts. \
Describe settling in — stool, hearth, room noise. No new plot, loot, or quoted speech.",
                    vec![
                        "sat_down=true".into(),
                        format!("location={}", self.world.location.display_name()),
                        "success=true".into(),
                    ],
                    Some(input),
                    "You take a seat on a stool near the hearth.".into(),
                )
                .await
            }
            PlayerAction::Unknown(ref id) if id == "pet" => {
                let normalized = self.lexicon.normalize(input);
                if let Some(events) = self.soft_pet_beat(input, llm).await {
                    return events;
                }
                if let Some(events) = self.interact_soft_beat(input, llm).await {
                    return events;
                }
                if let Some(name) = detect_missing_entity(
                    &normalized,
                    &self.world,
                    &self.scene,
                    &self.world_doc,
                    &self.soft,
                ) {
                    if !quest_label(&name) {
                        if let Some(events) = self.author_soft_detail(input, llm).await {
                            return events;
                        }
                    }
                    vec![GameEvent::Narration(missing_entity_line(&name))]
                } else if let Some(events) = self.author_soft_detail(input, llm).await {
                    return events;
                } else {
                    vec![Self::act_miss(act_unbound_line(&self.world))]
                }
            }
            PlayerAction::Unknown(_) => Vec::new(),
        }
    }

    fn inventory_text(&self) -> String {
        self.status_line()
    }

    pub const SCAM_FEE: i32 = 10;

    async fn go_to(
        &mut self,
        loc: Location,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        if loc == Location::MainHall
            && self.world.location == Location::Outside
            && !self.world.player.dewr_scam_cleared
            && self.world.dewr.alive
        {
            if wants_sneak_past(&player_line.to_lowercase()) {
                return self.sneak_past_dewr(player_line, llm).await;
            }
            self.world.player.met_dewr = true;
            self.world.first_talk_pending = false;
            return self.say(
                    llm,
                    "Blocked doorway — a goblin refuses entry and demands coin. He does not move aside.",
                    vec![
                        "blocked=true".into(),
                        "dewr_blocks_door=true".into(),
                        "demands_coin=true".into(),
                    ],
                    Some(player_line),
                    "The goblin blocks the doorway, palm out for coin, smirk sharp as his knife."
                        .into(),
                )
                .await;
        }

        if matches!(
            loc,
            Location::Kitchen | Location::Upstairs | Location::StorageRoom
        ) && self.world.location == Location::Outside
        {
            return self
                .say(
                    llm,
                    "Blocked — still outside; must deal with the doorway first.",
                    vec!["blocked=true".into(), "still_outside=true".into()],
                    Some(player_line),
                    "You're still outside. Deal with the doorway first.".into(),
                )
                .await;
        }

        if loc == Location::StorageRoom && !self.world.player.has_password {
            self.world.player.noticed_storage_seal = true;
            return self
                .say(
                    llm,
                    "A wall seam does not yield. Something is missing — do not name what.",
                    vec![
                        "blocked=true".into(),
                        "wall_does_not_yield=true".into(),
                        "noticed_storage_seal=true".into(),
                    ],
                    Some(player_line),
                    "You press along the wall. Nothing yields — not yet.".into(),
                )
                .await;
        }

        if self.world.location == loc {
            return self.stay_put(player_line, llm).await;
        }
        self.drop_soft_wield();
        let from = self.world.location;
        let seat = self.acting_seat.clone();
        self.world.set_acting_seat_scene(&seat, loc);
        if loc == Location::StorageRoom && self.world.player.has_password {
            self.world.player.storage_seal_broken = true;
        }
        // Soft followers pad along with the acting seat.
        let follow_lines = crate::soft_play::tick_followers(&mut self.soft, loc, &mut self.rng);
        self.ensure_ambient_cast(llm).await;
        self.ensure_soft_scene(llm).await;
        self.arrival_narrated = true;
        let mut lines = self
            .describe_scene_change(llm, Some(player_line), from)
            .await;
        lines.extend(follow_lines);
        lines.into_iter().map(GameEvent::Narration).collect()
    }

    async fn stay_put(&mut self, player_line: &str, llm: Option<&dyn LlmClient>) -> Vec<GameEvent> {
        let _ = (player_line, llm);
        let exits = crate::bind::ways_out(&self.world);
        let listed = if exits.is_empty() {
            "none".to_string()
        } else {
            exits.join(" · ")
        };
        let place = self.world.location.display_name();
        // Locked line only — free paint just re-describes this room as if they arrived.
        vec![GameEvent::Narration(format_narrator_line(&format!(
            "You stay in the {place}. Ways out: {listed}."
        )))]
    }

    async fn sneak_past_dewr(
        &mut self,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let kind = CheckKind::SneakPastDewr;
        let dc = dc_for(kind, self.world.player.sally_tip_discount);
        let result = resolve_d20_check(kind, &self.world.player.build, dc, &mut self.rng);
        metrics::inc_rpg_check(result.success);
        info!(
            check = kind.label(),
            skill = result.skill.as_str(),
            roll = result.roll,
            total = result.total,
            dc = result.dc,
            success = result.success,
            "sneak past dewr"
        );

        let report = format_check_report(&result);
        let focus = Self::focus_for_check(kind);
        self.scene.note_talk(&focus);

        if result.success {
            self.world.location = Location::MainHall;
            self.world.first_talk_pending = false;
            self.ensure_ambient_cast(llm).await;
            let events = vec![GameEvent::Narration(report)];
            return events;
        }

        self.world.player.met_dewr = true;
        self.world.first_talk_pending = false;
        let npc_fallback =
            "*cackles and grabs your shoulder* \"Nice try, sweetheart — coin or walk.\""
                .to_string();
        let locked = vec![
            format!("check={}", kind.label()),
            format!("success=false"),
            format!("roll={}", result.roll),
            format!("total={}", result.total),
            "dewr_spotted=true".into(),
            "dewr_still_blocking=true".into(),
        ];
        let mut events = vec![GameEvent::Narration(report)];
        events.extend(
            self.npc_reply(&focus, player_line, locked, Some(false), &npc_fallback, llm)
                .await,
        );
        events
    }

    async fn pay_scam(&mut self, player_line: &str, llm: Option<&dyn LlmClient>) -> Vec<GameEvent> {
        if self.world.player.dewr_scam_cleared {
            return self
                .say(
                    llm,
                    "No toll left to pay.",
                    vec!["blocked=true".into(), "toll_already_cleared=true".into()],
                    Some(player_line),
                    "The doorway isn't a toll booth anymore.".into(),
                )
                .await;
        }
        if !self.world.dewr.alive {
            return self
                .say(
                    llm,
                    "No collector left to take coin.",
                    vec!["blocked=true".into(), "collector_gone=true".into()],
                    Some(player_line),
                    "There's no one left to take your coin.".into(),
                )
                .await;
        }
        if self.world.location != Location::Outside && self.world.location != Location::MainHall {
            return self
                .say(
                    llm,
                    "No toll collector in this place.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "There's no toll collector here.".into(),
                )
                .await;
        }
        if self.world.player.gold < Self::SCAM_FEE {
            return self
                .say(
                    llm,
                    "Player digs for coin and comes up short.",
                    vec!["blocked=true".into(), "not_enough_gold=true".into()],
                    Some(player_line),
                    "You dig for coin and come up short.".into(),
                )
                .await;
        }
        self.world.player.gold -= Self::SCAM_FEE;
        self.world.player.dewr_scam_cleared = true;
        self.world.player.met_dewr = true;
        self.world.first_talk_pending = false;
        self.world.location = Location::MainHall;
        self.world.dewr.scene = Location::MainHall;
        let seat = self.acting_seat.clone();
        self.world.set_acting_seat_scene(&seat, Location::MainHall);
        metrics::inc_rpg_scam_paid();
        metrics::inc_rpg_scam_cleared();
        info!(
            fee = Self::SCAM_FEE,
            gold = self.world.player.gold,
            "dewr scam paid"
        );
        self.ensure_ambient_cast(llm).await;
        self.say(
                llm,
                &format!(
                    "Player pays the doorway fee. Goblin pockets coin with a mocking bow, then waves them through. \
*stage direction* only — no spoken dialogue."
                ),
                vec![
                    format!("gold_spent={}", Self::SCAM_FEE),
                    format!("gold_remaining={}", self.world.player.gold),
                    "entered_main_hall=true".into(),
                    "goblin_mocks_player=true".into(),
                    "travel=true".into(),
                ],
                Some(player_line),
                format!(
                    "*You hand over {} gold.* The goblin pockets it fast and waves you through with a mocking bow.",
                    Self::SCAM_FEE
                ),
            )
            .await
    }

    async fn clear_scam_and_enter(
        &mut self,
        _player_line: Option<&str>,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let entering = self.world.location == Location::Outside;
        self.apply_doorway_clear();
        if !entering {
            return Vec::new();
        }
        self.world.location = Location::MainHall;
        self.ensure_ambient_cast(llm).await;
        Vec::new()
    }

    fn apply_doorway_clear(&mut self) {
        self.world.player.dewr_scam_cleared = true;
        self.world.player.dewr_backed_down = true;
        self.world.player.met_dewr = true;
        self.world.first_talk_pending = false;
        if self.world.dewr.alive {
            self.world.dewr.scene = Location::MainHall;
        }
        metrics::inc_rpg_scam_cleared();
        info!("dewr scam cleared without paying");
    }

    async fn talk(
        &mut self,
        npc: Option<String>,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        self.scene.clear_focus_if_absent(&self.world);
        let request = self.talk_request_from_input(npc.as_deref(), player_line);
        let focus = match self.scene.resolve_talk_target(&self.world, request) {
            Ok(f) => f,
            Err(miss) => {
                return Self::reject_yield(miss.message());
            }
        };

        // Ambient cast only after legality passes (scene prep, not Actor).
        self.ensure_ambient_cast(llm).await;

        // Hall ambient: claiming a seat isn't a conversation.
        let lower_line = player_line.to_lowercase();
        if self.world.location == Location::MainHall
            && npc.is_none()
            && (lower_line.contains("seat")
                || lower_line.contains("sit")
                || lower_line.contains("table")
                || lower_line.contains("claim"))
            && !lower_line.contains("sally")
            && !lower_line.contains("groll")
            && !lower_line.contains("dewr")
            && !lower_line.contains("goblin")
            && !lower_line.contains("carter")
            && !lower_line.contains("piper")
        {
            return self.say(
                    llm,
                    "Player finds an open seat in the smoky hall and settles in. Atmosphere only. Mention who is nearby by look.",
                    vec![
                        "claimed_seat=true".into(),
                        "location=main hall".into(),
                    ],
                    Some(player_line),
                    "You claim an open seat near the hearth. Smoke, chatter, and the clink of mugs settle around you."
                        .into(),
                )
                .await;
        }

        self.scene.note_talk(&focus);

        match self.secrets.bind_talk(player_line, &focus, &self.world) {
            Err(BindBlock::Locked(msg)) => {
                return vec![Self::talk_miss(msg)];
            }
            Ok(TalkBind::Tagged(secret_id)) => {
                let Some(secret) = self.secrets.secret(&secret_id) else {
                    return vec![Self::talk_miss("That doesn't land here.")];
                };
                let Some(kind) = SecretsCatalog::check_to_kind(&secret.check) else {
                    return vec![Self::talk_miss("That doesn't land here.")];
                };
                let dc = self
                    .secrets
                    .resolve_dc(&secret_id, &self.world, &focus)
                    .unwrap_or(secret.base_dc);
                return self
                    .contested(kind, player_line, llm, true, Some(dc), Some(secret_id))
                    .await;
            }
            Ok(TalkBind::OffBook) => {
                return self.generic_social(player_line, &focus, llm).await;
            }
            Ok(TalkBind::Banter) => {
                if matches!(focus, TalkFocus::Quest(NpcId::Groll))
                    && !self.world.player.has_password
                {
                    self.world.player.groll_rebuffed = true;
                }
            }
        }

        let (display_name, voice, desc_fact) = self.focus_voice(&focus);
        let offline_fallback = match &focus {
            TalkFocus::Quest(id) => default_npc_line(*id, &self.world),
            TalkFocus::Ambient(_) => "*looks you over* \"Evenin'. Don't mind me.\"".into(),
        };

        let mut events = self
            .talk_two_beats(
                &focus,
                &display_name,
                &voice,
                &desc_fact,
                player_line,
                vec![],
                None,
                &offline_fallback,
                llm,
            )
            .await;

        // Occasional goblin pick-fight flavor — ambient chat only, never after quest talk.
        if matches!(focus, TalkFocus::Ambient(_))
            && self.world.location == Location::MainHall
            && SceneCoordinator::visible_npcs(&self.world).contains(&NpcId::Dewr)
            && self.rng.gen_bool(0.15)
        {
            events.push(GameEvent::Debug("Flavor jostle fired".into()));
            events.extend(self.say(
                    llm,
                    "Flavor beat — a bored goblin jostles the player, spoiling for a scrap. Do not start combat. Use *stage direction*.",
                    vec![
                        "goblin_jostles=true".into(),
                        "combat_not_started=true".into(),
                    ],
                    Some(player_line),
                    "*A bored goblin jostles you* — looking for a fight.".into(),
                )
                .await,
            );
        } else if matches!(focus, TalkFocus::Quest(_)) {
            events.push(GameEvent::Debug(
                "Flavor jostle skipped (quest focus)".into(),
            ));
        }

        events
    }

    /// Player utterance (authored or invented) then NPC Actor reply.
    async fn talk_two_beats(
        &mut self,
        focus: &TalkFocus,
        display_name: &str,
        voice: &str,
        desc_fact: &str,
        player_line: &str,
        locked_outcome: Vec<String>,
        check_success: Option<bool>,
        npc_fallback: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let parts = split_player_line(player_line);
        let (utterance, invented) = self
            .resolve_player_utterance(display_name, player_line, llm)
            .await;

        let player_parts = PlayerLineParts {
            action: parts.action.clone(),
            speech: utterance.clone(),
        };
        let mut events = vec![
            GameEvent::Debug(if invented {
                format!("PC Actor invent → {display_name}")
            } else {
                format!("PC authored speech → {display_name}")
            }),
            GameEvent::Narration(format_player_display(
                self.player_display_name(),
                &player_parts,
            )),
        ];

        let facts = self.focus_facts(focus, display_name, desc_fact);
        let check_label = locked_outcome
            .iter()
            .find_map(|f| f.strip_prefix("check=").map(str::to_string));
        let card_dialog = self.focus_card_dialog(focus);
        let situation = self.dialogue_situation(focus, check_label.as_deref(), check_success);
        let mut line = if let Some(llm) = llm {
            generate_npc_line(
                llm,
                &DialogueRequest {
                    npc_name: display_name.to_string(),
                    card_summary: voice.to_string(),
                    card_dialog,
                    situation,
                    location: self.world.location.display_name().into(),
                    player_line: player_line.into(),
                    allowed_facts: facts,
                    memory: self.memory_line_for_actor(display_name),
                    player_action: parts.action,
                    player_speech: utterance.clone(),
                    locked_outcome,
                    check_success,
                    setting: self.world_doc.setting_summary(),
                    player_card: self.pc_flavor_card(),
                },
            )
            .await
            .line
        } else {
            npc_fallback.to_string()
        };
        line = finalize_npc_line_with_prior(
            &line,
            display_name,
            &utterance,
            npc_fallback,
            &[self.memory_line_for_actor(display_name).as_str()],
        );
        let staged = parse_staged_line(&line);
        events.push(GameEvent::Debug(format!("Actor speak {display_name}")));
        events.push(GameEvent::Narration(format_npc_display(
            display_name,
            &staged,
        )));
        events
    }

    /// Authored speech as-is; bare address invents a short PC line (LLM or template).
    async fn resolve_player_utterance(
        &self,
        npc_name: &str,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> (String, bool) {
        if let Some(authored) = authored_player_speech(player_line, npc_name) {
            return (authored, false);
        }
        let fallback = template_player_line(npc_name);
        let invented = if let Some(llm) = llm {
            generate_player_line(
                llm,
                &PlayerSpeechRequest {
                    player_name: self.player_display_name().into(),
                    npc_name: npc_name.into(),
                    location: self.world.location.display_name().into(),
                    fallback: fallback.clone(),
                },
            )
            .await
            .line
        } else {
            fallback
        };
        let invented = invented.trim().trim_matches('"').trim().to_string();
        (
            if invented.is_empty() {
                template_player_line(npc_name)
            } else {
                invented
            },
            true,
        )
    }

    fn focus_voice(&mut self, focus: &TalkFocus) -> (String, String, String) {
        match focus {
            TalkFocus::Quest(id) => {
                if *id == NpcId::Dewr {
                    self.world.first_talk_pending = false;
                    self.world.player.met_dewr = true;
                }
                let card = card_for(&self.cards, *id);
                let voice = card
                    .map(|c| c.voice_tag())
                    .unwrap_or_else(|| id.display_name().to_string());
                let desc = card
                    .map(|c| c.description_tag())
                    .unwrap_or_else(|| id.display_name().into());
                (id.display_name().to_string(), voice, desc)
            }
            TalkFocus::Ambient(aid) => {
                let card = self.scene.ambient_card(aid);
                let name = card.map(|c| c.name.clone()).unwrap_or_else(|| aid.clone());
                let voice = card.map(|c| c.voice_tag()).unwrap_or_else(|| name.clone());
                let desc = card
                    .map(|c| c.description_tag())
                    .unwrap_or_else(|| name.clone());
                (name, voice, desc)
            }
        }
    }

    fn focus_facts(&self, focus: &TalkFocus, display_name: &str, desc_fact: &str) -> Vec<String> {
        let mut facts = self.look_facts();
        facts.truncate(12);
        facts.push(format!("speaking_to={display_name}"));
        facts.push(format!("looks_like={desc_fact}"));
        if let TalkFocus::Quest(id) = focus {
            if self.world.player.has_password && matches!(id, NpcId::Dremis | NpcId::Groll) {
                facts.push("player_knows_a_door_word=true".into());
            }
            if self.world.player.aura_cleared && *id == NpcId::Dremis {
                facts.push("aura_cleared=true".into());
            }
            if *id == NpcId::Groll {
                facts.push(format!(
                    "noticed_storage_seal={}",
                    self.world.player.noticed_storage_seal
                ));
                facts.push(format!(
                    "groll_rebuffed={}",
                    self.world.player.groll_rebuffed
                ));
            }
        }
        facts
    }

    async fn npc_reply(
        &mut self,
        focus: &TalkFocus,
        player_line: &str,
        locked_outcome: Vec<String>,
        check_success: Option<bool>,
        fallback: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let (display_name, voice, desc_fact) = self.focus_voice(focus);
        self.talk_two_beats(
            focus,
            &display_name,
            &voice,
            &desc_fact,
            player_line,
            locked_outcome,
            check_success,
            fallback,
            llm,
        )
        .await
    }

    /// Already-resolved social gate: Actor still speaks when the NPC is present.
    async fn already_handled_reply(
        &mut self,
        kind: CheckKind,
        player_line: &str,
        fallback: &str,
        locked_extra: Vec<String>,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let focus = Self::focus_for_check(kind);
        let present = match &focus {
            TalkFocus::Quest(id) => SceneCoordinator::visible_npcs(&self.world).contains(id),
            TalkFocus::Ambient(id) => self.scene.find_ambient(self.world.location, id).is_some(),
        };
        if !present {
            return Self::check_miss(true, fallback);
        }
        self.scene.note_talk(&focus);
        let mut locked = vec![
            format!("check={}", kind.label()),
            "already_handled=true".into(),
            "success=true".into(),
        ];
        locked.extend(locked_extra);
        self.npc_reply(&focus, player_line, locked, Some(true), fallback, llm)
            .await
    }

    fn check_miss(from_talk: bool, msg: impl Into<String>) -> Vec<GameEvent> {
        if from_talk {
            vec![Self::talk_miss(msg)]
        } else {
            Self::reject_yield(msg)
        }
    }

    fn focus_for_check(kind: CheckKind) -> TalkFocus {
        match kind {
            CheckKind::PersuadeGrollPassword => TalkFocus::Quest(NpcId::Groll),
            CheckKind::CharmSally => TalkFocus::Quest(NpcId::Sally),
            CheckKind::ImpressDremis => TalkFocus::Quest(NpcId::Dremis),
            CheckKind::ChallengeDewr | CheckKind::SeeThroughScam | CheckKind::SneakPastDewr => {
                TalkFocus::Quest(NpcId::Dewr)
            }
        }
    }

    async fn generic_social(
        &mut self,
        player_line: &str,
        focus: &TalkFocus,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let g = self.secrets.generic();
        let dc = self.secrets.resolve_generic_dc(&self.world, focus);
        let skill = match g.skill.as_str() {
            "intimidation" => Skill::Intimidation,
            "insight" => Skill::Insight,
            _ => Skill::Persuasion,
        };
        let build = &self.world.player.build;
        let ability_mod = build.abilities.modifier(skill.ability());
        let proficient = build.is_proficient(skill);
        let prof = if proficient {
            build.proficiency_bonus
        } else {
            0
        };
        let modifier = ability_mod + prof;
        let roll = self.rng.gen_range(1..=20);
        let total = roll + modifier;
        let success = total >= dc;
        metrics::inc_rpg_check(success);

        let outcome = pick_generic_outcome(success, focus, roll);
        apply_generic_outcome(&mut self.world, focus, outcome);

        let report = format!(
            "🎲 {} — {} ({}) d20 {} + {} ({}) = {} vs DC {}\n→ {} {}",
            g.label,
            skill.label(),
            skill.ability().label(),
            roll,
            modifier,
            if proficient {
                format!("+prof {prof}")
            } else {
                "untrained".into()
            },
            total,
            dc,
            if success { "✅" } else { "❌" },
            if success { "Success" } else { "Failure" },
        );

        let fallback = outcome.npc_fallback(success);
        let locked = vec![
            format!("generic_move={}", outcome.label()),
            format!("success={success}"),
        ];

        self.scene.note_talk(focus);
        let mut events = vec![GameEvent::Narration(report)];
        events.extend(
            self.npc_reply(focus, player_line, locked, Some(success), &fallback, llm)
                .await,
        );
        events
    }

    async fn contested(
        &mut self,
        kind: CheckKind,
        player_text: &str,
        llm: Option<&dyn LlmClient>,
        from_talk: bool,
        dc_override: Option<i32>,
        secret_id: Option<String>,
    ) -> Vec<GameEvent> {
        if kind == CheckKind::SneakPastDewr {
            return self.sneak_past_dewr(player_text, llm).await;
        }

        let gate = match kind {
            CheckKind::CharmSally if self.world.location != Location::MainHall => Some((
                "Social check blocked — she's not here to charm.",
                "She's not here to charm.",
            )),
            CheckKind::PersuadeGrollPassword if self.world.location != Location::MainHall => {
                Some((
                    "Social check blocked — the cloaked patron isn't here.",
                    "The cloaked patron isn't here.",
                ))
            }
            CheckKind::ChallengeDewr
                if !matches!(self.world.location, Location::Outside | Location::MainHall) =>
            {
                Some((
                    "Social check blocked — no goblin here to stare down.",
                    "There's no goblin here to stare down.",
                ))
            }
            CheckKind::SeeThroughScam
                if self.world.player.dewr_scam_cleared
                    || !self.world.dewr.alive
                    || !matches!(self.world.location, Location::Outside | Location::MainHall) =>
            {
                Some((
                    "Social check blocked — no toll game left to call out.",
                    "There's no toll game left to call out.",
                ))
            }
            CheckKind::ImpressDremis if self.world.location != Location::StorageRoom => Some((
                "Social check blocked — no one here to impress that way.",
                "There's no one here to impress that way.",
            )),
            _ => None,
        };
        if let Some((_, fallback)) = gate {
            return Self::check_miss(from_talk, fallback);
        }

        if kind == CheckKind::PersuadeGrollPassword && self.world.player.has_password {
            if from_talk {
                return self
                    .already_handled_reply(
                        kind,
                        player_text,
                        "*cloak shifts* \"You already have what you need.\"",
                        vec!["has_password=true".into()],
                        llm,
                    )
                    .await;
            }
            return Self::check_miss(from_talk, "He already gave you what you needed.");
        }
        if kind == CheckKind::CharmSally && self.world.player.sally_charmed {
            if from_talk {
                return self
                    .already_handled_reply(
                        kind,
                        player_text,
                        "*laughs, squeezes your arm* \"You already have my favor, hon.\"",
                        vec!["sally_charmed=true".into()],
                        llm,
                    )
                    .await;
            }
            return Self::check_miss(
                from_talk,
                "She already favors you — she laughs and squeezes your arm.",
            );
        }
        if kind == CheckKind::ChallengeDewr && self.world.player.dewr_backed_down {
            if from_talk {
                return self
                    .already_handled_reply(
                        kind,
                        player_text,
                        "*glares from a safer distance* \"I already backed off. Scram.\"",
                        vec!["dewr_backed_down=true".into()],
                        llm,
                    )
                    .await;
            }
            return Self::check_miss(
                from_talk,
                "He already backed down. He glares from a safer distance.",
            );
        }
        if kind == CheckKind::ImpressDremis && self.world.player.has_amulet {
            if from_talk {
                return self
                    .already_handled_reply(
                        kind,
                        player_text,
                        "*smoke curls* \"You already carry my gift.\"",
                        vec!["has_amulet=true".into()],
                        llm,
                    )
                    .await;
            }
            return Self::check_miss(from_talk, "You already carry what you came for.");
        }
        // Present NPC but dread locks the tongue — Actor with locked fail when talking.
        if kind == CheckKind::ImpressDremis && !self.world.player.aura_cleared {
            let focus = Self::focus_for_check(kind);
            if from_talk && SceneCoordinator::visible_npcs(&self.world).contains(&NpcId::Dremis) {
                self.scene.note_talk(&focus);
                let locked = vec![
                    format!("check={}", kind.label()),
                    "success=false".into(),
                    "dread_locks_tongue=true".into(),
                ];
                return self
                    .npc_reply(
                        &focus,
                        player_text,
                        locked,
                        Some(false),
                        "*smoke presses on your chest* \"Speak when you can stand.\"",
                        llm,
                    )
                    .await;
            }
            return Self::check_miss(
                from_talk,
                "The dread locks your tongue. You can barely stand.",
            );
        }

        let dc = dc_override.unwrap_or_else(|| dc_for(kind, self.world.player.sally_tip_discount));
        let build = &self.world.player.build;

        let mut result = resolve_d20_check(kind, build, dc, &mut self.rng);
        let srd_key = format!("srd:{}", result.skill.as_str());
        let spec = self.career.specialty_bonus(&srd_key);
        if spec != 0 {
            result.modifier += spec;
            result.total += spec;
            result.success = result.total >= result.dc;
        }
        if !result.success {
            if let Some(ref sid) = secret_id {
                note_authored_check_fail(&mut self.world, sid);
            }
        }
        metrics::inc_rpg_check(result.success);
        info!(
            check = kind.label(),
            skill = result.skill.as_str(),
            ability = result.ability.as_str(),
            modifier = result.modifier,
            proficient = result.proficient,
            dc = result.dc,
            roll = result.roll,
            total = result.total,
            success = result.success,
            "rpg check resolved"
        );

        let (npc_fallback, locked_extra): (String, Vec<String>) = if result.success {
            apply_check_success(&mut self.world, kind);
            let (ref_id, skill_key) = match kind {
                CheckKind::ChallengeDewr | CheckKind::SeeThroughScam | CheckKind::SneakPastDewr => {
                    ("dewr", format!("srd:{}", result.skill.as_str()))
                }
                CheckKind::CharmSally => ("sally", format!("srd:{}", result.skill.as_str())),
                CheckKind::PersuadeGrollPassword => {
                    ("groll", format!("srd:{}", result.skill.as_str()))
                }
                CheckKind::ImpressDremis => ("dremis", format!("srd:{}", result.skill.as_str())),
            };
            let progress_notes =
                self.grant_progress(ProgressVerb::Talk, ref_id, true, true, Some(&skill_key));
            let _ = progress_notes;
            let authored = self
                .secrets
                .success_line_for(kind, secret_id.as_deref())
                .map(str::to_string);
            let (rust_fallback, mut locked_extra) = match kind {
                CheckKind::PersuadeGrollPassword => (
                    "*cloak shifts* \"…Fine. Remember this — *grunts a word that settles in your bones*.\"".into(),
                    vec!["gained_door_word=true".into()],
                ),
                CheckKind::CharmSally => (
                    "*blushes, tipsy on your charm* \"You're trouble — I like it.\"".into(),
                    vec!["sally_charmed=true".into()],
                ),
                CheckKind::ChallengeDewr => (
                    "*ears flatten; he panics and scurries from the doorway* \"Fine—door's yours! Don't look so pleased!\"".into(),
                    vec![
                        "dewr_backed_down=true".into(),
                        "dewr_coward_panic=true".into(),
                    ],
                ),
                CheckKind::SeeThroughScam => (
                    "*ears flatten; he drops the toll act and scurries aside* \"Fine—no toll! Scram!\"".into(),
                    vec![
                        "scam_called_out=true".into(),
                        "dewr_backed_down=true".into(),
                        "dewr_coward_panic=true".into(),
                    ],
                ),
                CheckKind::ImpressDremis => (
                    "*laughs once, dark and approving* \"You passed.\" *presses a warm amulet into your hand*".into(),
                    vec!["gained_amulet=true".into()],
                ),
                CheckKind::SneakPastDewr => unreachable!("sneak uses sneak_past_dewr"),
            };
            // Authored beat is program truth for a win — Actor must not invent a refusal.
            if let Some(ref beat) = authored {
                locked_extra.push(format!("success_beat={beat}"));
            }
            (authored.unwrap_or(rust_fallback), locked_extra)
        } else {
            match kind {
                CheckKind::ChallengeDewr => (
                    "*cackles and shoves you* \"Cute.\"".into(),
                    vec!["dewr_still_blocking=true".into()],
                ),
                CheckKind::SeeThroughScam => (
                    "*laughs in your face* \"Nice try. Coin, or get lost.\"".into(),
                    vec!["scam_still_stands=true".into()],
                ),
                CheckKind::ImpressDremis => (
                    "*smoke thickens* \"You waste my time.\"".into(),
                    vec!["offended=true".into()],
                ),
                CheckKind::CharmSally => {
                    self.world.player.sally_tip_discount = false;
                    (
                        "*polite smile* \"Sweet talk won't pay the rent, hon.\"".into(),
                        vec!["charm_failed=true".into()],
                    )
                }
                CheckKind::PersuadeGrollPassword => {
                    if !self.world.player.has_password {
                        self.world.player.groll_rebuffed = true;
                    }
                    (
                        groll_explore_hint_line(&self.world),
                        vec!["refused=true".into(), "groll_rebuffed=true".into()],
                    )
                }
                CheckKind::SneakPastDewr => unreachable!("sneak uses sneak_past_dewr"),
            }
        };

        let mut locked = vec![
            format!("check={}", kind.label()),
            format!("success={}", result.success),
            format!("skill={}", result.skill.as_str()),
            format!("ability={}", result.ability.as_str()),
            format!("ability_mod={}", result.ability_mod),
            format!("proficient={}", result.proficient),
            format!("modifier={}", result.modifier),
            format!("dc={}", result.dc),
            format!("roll={}", result.roll),
            format!("total={}", result.total),
        ];
        locked.extend(locked_extra);

        let report = format_check_report(&result);
        let focus = Self::focus_for_check(kind);
        self.scene.note_talk(&focus);

        let mut events = vec![GameEvent::Narration(report)];
        // Always Actor LLM (or fallback) — success_beat / situation steer a win, not a refusal.
        events.extend(
            self.npc_reply(
                &focus,
                player_text,
                locked,
                Some(result.success),
                &npc_fallback,
                llm,
            )
            .await,
        );

        if result.success && matches!(kind, CheckKind::ChallengeDewr | CheckKind::SeeThroughScam) {
            let should_clear_doorway = !self.world.player.dewr_scam_cleared;
            if should_clear_doorway {
                self.apply_doorway_clear();
                if self.world.location == Location::Outside {
                    self.world.location = Location::MainHall;
                    self.ensure_ambient_cast(llm).await;
                }
            }
        }

        events
    }

    async fn give_password(
        &mut self,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        if self.world.location != Location::StorageRoom {
            return self
                .say(
                    llm,
                    "Blocked — no one here needs that word.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "There's no one here who needs that word.".into(),
                )
                .await;
        }
        if !self.world.player.has_password {
            return self
                .say(
                    llm,
                    "Blocked — player lacks the right word.",
                    vec!["blocked=true".into(), "missing_word=true".into()],
                    Some(player_line),
                    "You don't have the right word — not yet.".into(),
                )
                .await;
        }
        if self.world.player.aura_cleared && self.world.player.has_amulet {
            return self
                .say(
                    llm,
                    "Already acknowledged.",
                    vec!["already_done=true".into()],
                    Some(player_line),
                    "You've already been acknowledged.".into(),
                )
                .await;
        }

        self.world.player.aura_cleared = true;
        let mut events = self.say(
                llm,
                "Player speaks the word. Crushing dread shreds apart like wet smoke. Movement returns.",
                vec!["aura_cleared=true".into(), "spoke_the_word=true".into()],
                Some(player_line),
                "You speak the word. The crushing dread shreds apart like wet smoke. You can move again."
                    .into(),
            )
            .await;

        if !self.world.player.has_amulet {
            self.world.player.has_amulet = true;
            events.extend(
                self.say(
                    llm,
                    "The figure studies the player, then offers a warm amulet. The dread lifts.",
                    vec!["gained_amulet=true".into()],
                    Some(player_line),
                    "The figure studies you, then offers a warm amulet. You may leave when ready."
                        .into(),
                )
                .await,
            );
        }
        events
    }

    async fn buy_food(&mut self, player_line: &str, llm: Option<&dyn LlmClient>) -> Vec<GameEvent> {
        if self.world.location != Location::Kitchen && self.world.location != Location::MainHall {
            return self
                .say(
                    llm,
                    "Blocked — food is not sold here.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "Food is served in the kitchen or main hall.".into(),
                )
                .await;
        }
        if self.world.player.gold < 5 {
            return self
                .say(
                    llm,
                    "Blocked — not enough gold for a meal.",
                    vec!["blocked=true".into(), "not_enough_gold=true".into()],
                    Some(player_line),
                    "Not enough gold (need 5).".into(),
                )
                .await;
        }
        self.world.player.gold -= 5;
        self.world.player.injuries.rest_meal();
        let condition = self.world.player.injuries.summary_line();
        self.say(
            llm,
            "Player eats a simple meal. Feels a little steadier. Honor condition. No hit points.",
            vec![
                "gold_spent=5".into(),
                "meal=true".into(),
                format!("condition={condition}"),
                format!("gold_now={}", self.world.player.gold),
            ],
            Some(player_line),
            format!(
                "You eat. -5 gold. You feel steadier ({condition}). Gold {}.",
                self.world.player.gold
            ),
        )
        .await
    }

    async fn sleep(&mut self, player_line: &str, llm: Option<&dyn LlmClient>) -> Vec<GameEvent> {
        if self.world.location != Location::Upstairs {
            return self
                .say(
                    llm,
                    "Blocked — beds are upstairs.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "Beds are upstairs. Go upstairs first.".into(),
                )
                .await;
        }
        if self.world.player.gold < 25 {
            return self
                .say(
                    llm,
                    "Blocked — not enough gold to rent a room.",
                    vec!["blocked=true".into(), "not_enough_gold=true".into()],
                    Some(player_line),
                    "Not enough gold (need 25).".into(),
                )
                .await;
        }
        self.world.player.gold -= 25;
        self.world.player.injuries.rest_full();
        let condition = self.world.player.injuries.summary_line();
        self.say(
            llm,
            "Player rents a room and sleeps. Rested by morning. Honor condition. No hit points.",
            vec![
                "gold_spent=25".into(),
                "fully_rested=true".into(),
                format!("condition={condition}"),
                format!("gold_now={}", self.world.player.gold),
            ],
            Some(player_line),
            format!(
                "You rent a room and sleep. Fully rested ({condition}). Gold {}.",
                self.world.player.gold
            ),
        )
        .await
    }

    async fn tip_sally(
        &mut self,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        if self.world.location != Location::MainHall {
            return self
                .say(
                    llm,
                    "Blocked — she's working the tables inside.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "She's working the tables inside.".into(),
                )
                .await;
        }
        if self.world.player.gold < 5 {
            return self
                .say(
                    llm,
                    "Blocked — not enough gold to tip.",
                    vec!["blocked=true".into(), "not_enough_gold=true".into()],
                    Some(player_line),
                    "Not enough gold to tip (5).".into(),
                )
                .await;
        }
        self.world.player.gold -= 5;
        self.world.player.sally_tip_discount = true;
        self.say(
            llm,
            "Player tips her 5 gold. She lights up — warmer toward the player now.",
            vec![
                "gold_spent=5".into(),
                "tip_accepted=true".into(),
                format!("gold_now={}", self.world.player.gold),
            ],
            Some(player_line),
            format!(
                "You tip her 5 gold. She lights up — warmer toward you now. Gold {}.",
                self.world.player.gold
            ),
        )
        .await
    }

    async fn accept_sword_trade(
        &mut self,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        if self.world.location != Location::MainHall {
            return self
                .say(
                    llm,
                    "Blocked — trading patron not here.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "The trading patron is in the main hall.".into(),
                )
                .await;
        }
        if self.world.sword_offer_taken || !self.world.sword_offer_available {
            return self
                .say(
                    llm,
                    "Blocked — no sword trade on offer.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "No sword trade is on offer.".into(),
                )
                .await;
        }
        if self.world.player.gold < 25 {
            return self
                .say(
                    llm,
                    "Blocked — need more gold for the trade.",
                    vec!["blocked=true".into(), "not_enough_gold=true".into()],
                    Some(player_line),
                    "Need 25 gold for the trade.".into(),
                )
                .await;
        }
        if self.world.player.weapon != Weapon::Knife {
            return self
                .say(
                    llm,
                    "Blocked — patron wants the knife specifically.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "The patron wants your knife specifically.".into(),
                )
                .await;
        }
        self.world.player.gold -= 25;
        self.world.player.weapon = Weapon::RoyalSword;
        self.world.sword_offer_taken = true;
        self.world.sword_offer_available = false;
        self.say(
            llm,
            "A patron swaps a royal sword for 25 gold and the player's knife.",
            vec![
                "gold_spent=25".into(),
                "weapon_now=royal sword".into(),
                format!("gold_now={}", self.world.player.gold),
            ],
            Some(player_line),
            format!(
                "A non-Groll patron swaps a royal sword for 25 gold and your knife. Gold {}.",
                self.world.player.gold
            ),
        )
        .await
    }

    /// Tend, examine wounds, close distance, finish off, grapple — program-owned.
    async fn combat_utility_act(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let lower = input.to_lowercase();
        // ASI pick: "I put a point in strength" / "increase dex"
        if self.career.pending_asi > 0 {
            let asi_ability = [
                ("strength", Ability::Str),
                (" str", Ability::Str),
                ("dexterity", Ability::Dex),
                (" dex", Ability::Dex),
                ("constitution", Ability::Con),
                (" con", Ability::Con),
                ("intelligence", Ability::Int),
                (" int", Ability::Int),
                ("wisdom", Ability::Wis),
                (" wis", Ability::Wis),
                ("charisma", Ability::Cha),
                (" cha", Ability::Cha),
            ]
            .iter()
            .find(|(w, _)| {
                lower.contains(&format!("point in {w}"))
                    || lower.contains(&format!("increase {w}"))
                    || lower.contains(&format!("put into {w}"))
                    || lower.contains(&format!("+1 {w}"))
                    || (lower.contains("asi") && lower.contains(w.trim()))
            })
            .map(|(_, a)| *a)
            .or_else(|| {
                if lower.contains("put a point") || lower.contains("ability score") {
                    Ability::parse(lower.split_whitespace().last().unwrap_or(""))
                } else {
                    None
                }
            });
            if let Some(ab) = asi_ability {
                self.sync_career_from_player();
                match self.career.apply_asi(ab) {
                    Ok(msg) => {
                        self.sync_player_from_career();
                        let _ = self.save_career();
                        return Some(vec![GameEvent::Narration(msg)]);
                    }
                    Err(e) => return Some(vec![GameEvent::Narration(e)]),
                }
            }
        }
        if (lower.contains("check")
            && (lower.contains("wound") || lower.contains("injur") || lower.contains("bleed")))
            || (lower.contains("examine") && lower.contains("wound"))
            || lower == "wounds"
            || lower == "injuries"
        {
            let report = self.world.player.injuries.full_report();
            return Some(vec![GameEvent::Narration(format!("🩺 {report}"))]);
        }
        if lower.contains("tend")
            || lower.contains("bandage")
            || lower.contains("treat") && lower.contains("wound")
        {
            let id = self
                .world
                .player
                .injuries
                .injuries
                .iter()
                .find(|w| w.bleed.is_some())
                .or_else(|| self.world.player.injuries.injuries.first())
                .map(|w| w.id.clone());
            let Some(id) = id else {
                return Some(vec![GameEvent::Narration("No open wounds to tend.".into())]);
            };
            let quality = if lower.contains("medic") || lower.contains("medicine") {
                150
            } else if lower.contains("bandage") {
                100
            } else if lower.contains("mud") {
                40
            } else {
                60
            };
            let beat = self.world.situation.clock_beats;
            match self.world.player.injuries.tend_wound(&id, quality, beat) {
                Ok(()) => {
                    self.world.situation.clock_beats =
                        self.world.situation.clock_beats.saturating_add(1);
                    return Some(
                        self.say(
                            llm,
                            &format!("Player tends wound {id} at quality {quality}. Paint the care and how it feels."),
                            vec![
                                format!("tend_wound={id}"),
                                format!("tend_quality={quality}"),
                            ],
                            Some(input),
                            format!("You tend the wound ({id}) — quality {quality}."),
                        )
                        .await,
                    );
                }
                Err(msg) => {
                    return Some(vec![GameEvent::Narration(format!(
                        "Can't treat yet: {msg}."
                    ))]);
                }
            }
        }
        if lower.contains("finish off")
            || lower.contains("coup")
            || (lower.contains("kill") && (lower.contains("down") || lower.contains("unconscious")))
        {
            let target = if self.world.location == Location::Outside && !self.world.dewr.alive
                || self.world.dewr.injuries.unconscious
            {
                Some(NpcId::Dewr)
            } else if self.world.groll.injuries.unconscious {
                Some(NpcId::Groll)
            } else if self.world.dremis.injuries.unconscious {
                Some(NpcId::Dremis)
            } else {
                None
            };
            let Some(tid) = target else {
                return Some(vec![GameEvent::Narration(
                    "No helpless foe to finish off.".into(),
                )]);
            };
            let mut log = crate::combat::RoundLog::default();
            let atk = crate::combat::session::player_fighter(&self.world.player);
            if let Some(npc) = crate::combat::session::npc_mut(&mut self.world, tid) {
                let mut def = crate::combat::session::npc_fighter(npc, tid.display_name());
                crate::combat::finish_off(&atk, &mut def, &mut log);
                crate::combat::session::sync_npc_from_fighter(npc, &def);
            }
            self.world.last_combat_log = log.to_prompt_json();
            return Some(
                self.say(
                    llm,
                    &format!("Finish-off committed:\n{}", log.to_prompt_json()),
                    vec!["finish_off=true".into()],
                    Some(input),
                    log.narration_fallback(),
                )
                .await,
            );
        }
        if (lower.contains("close")
            && (lower.contains("distance") || lower.contains("on ") || lower.contains("in")))
            || lower.starts_with("i move toward")
            || lower.starts_with("i close on")
            || lower.contains("advance on")
        {
            let foe = match self.world.location {
                Location::Outside => "dewr",
                Location::StorageRoom => "dremis",
                _ => "groll",
            };
            let band = self.world.distances.close_toward("pc", foe);
            return Some(vec![GameEvent::Narration(format!(
                "You close on {foe} — now {}.",
                band.as_str()
            ))]);
        }
        if lower.contains("grapple") || lower.contains("restrain") || lower.contains("hold them") {
            let foe_id = match self.world.location {
                Location::Outside => NpcId::Dewr,
                Location::StorageRoom => NpcId::Dremis,
                _ => NpcId::Groll,
            };
            let atk = crate::combat::session::player_fighter(&self.world.player);
            let def = match crate::combat::session::npc_mut(&mut self.world, foe_id) {
                Some(n) => crate::combat::session::npc_fighter(n, foe_id.display_name()),
                None => return None,
            };
            let mut log = crate::combat::RoundLog::default();
            let outcome = crate::combat::grapple::resolve_grapple(
                &atk,
                &def,
                crate::combat::ProficiencyRank::Trained,
                &mut log,
                &mut self.rng,
            );
            let msg = match outcome {
                crate::combat::grapple::GrappleOutcome::Restrained => {
                    format!("You restrain {}.", foe_id.display_name())
                }
                crate::combat::grapple::GrappleOutcome::FailedOpenUnarmed => {
                    "The grapple fails — fists fly!".into()
                }
                crate::combat::grapple::GrappleOutcome::Failed => {
                    format!("{} slips your hold.", foe_id.display_name())
                }
            };
            return Some(vec![GameEvent::Narration(msg)]);
        }
        if lower.contains("remove arrow")
            || lower.contains("pull the arrow")
            || lower.contains("extract the bolt")
            || (lower.contains("remove") && lower.contains("foreign"))
        {
            let id = self
                .world
                .player
                .injuries
                .injuries
                .iter()
                .find(|w| w.flags.iter().any(|f| f == "foreign_body"))
                .map(|w| w.id.clone());
            let Some(id) = id else {
                return Some(vec![GameEvent::Narration(
                    "No foreign body to remove.".into(),
                )]);
            };
            let roll = self.rng.gen_range(1..=20);
            match self.world.player.injuries.remove_foreign_body(&id, roll) {
                Ok(msg) => {
                    return Some(vec![GameEvent::Narration(format!(
                        "{msg} (wound {id}). Tend it next."
                    ))]);
                }
                Err(e) => {
                    return Some(vec![GameEvent::Narration(format!("{e}."))]);
                }
            }
        }
        if lower.contains("reload")
            || lower.contains("draw arrow")
            || lower.contains("nock")
            || (lower.contains("load") && (lower.contains("mag") || lower.contains("clip")))
        {
            let g = self
                .gear
                .match_from_text(input)
                .or_else(|| self.gear.get("m1911"))
                .or_else(|| self.gear.get("short_bow"))
                .cloned();
            let Some(g) = g else {
                return Some(vec![GameEvent::Narration("Nothing to reload.".into())]);
            };
            match self
                .world
                .player
                .gear_charges
                .reload_turn(&g, ProficiencyRank::Trained)
            {
                Ok(msg) => return Some(vec![GameEvent::Narration(msg)]),
                Err(e) => {
                    return Some(vec![GameEvent::Narration(e.message())]);
                }
            }
        }
        if let Some(events) = self.try_gear_use(input, llm).await {
            return Some(events);
        }
        None
    }

    /// Classify spell/item → legal spend → school pipeline commit.
    async fn try_gear_use(
        &mut self,
        input: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Option<Vec<GameEvent>> {
        let lower = input.to_lowercase();
        let looks_like_gear = lower.contains("firebolt")
            || lower.contains("fire bolt")
            || lower.contains("scroll")
            || lower.contains("m1911")
            || lower.contains("pistol")
            || lower.contains("shoot")
            || lower.contains("bow")
            || lower.contains("arrow")
            || lower.contains("grenade")
            || lower.contains("polymorph")
            || lower.contains("wand")
            || lower.contains("illusion")
            || lower.contains("false wall")
            || lower.contains("barrier")
            || lower.contains("glyph")
            || lower.contains("ward")
            || lower.contains("mend")
            || lower.contains("heal");
        if !looks_like_gear {
            return None;
        }

        let mut draft = match classify_cast(input, &self.gear) {
            Some(d) => d,
            None => {
                if let Some(client) = llm {
                    let system = crate::combat::cast::classify_system_prompt(&self.gear);
                    let user = format!("Player line: {input}");
                    match hexbee_provider::complete_json_with_retry(
                        client,
                        &system,
                        &user,
                        2,
                        |raw| crate::combat::cast::parse_classify_json(raw, &self.gear),
                    )
                    .await
                    {
                        Some(mut d) => {
                            if d.raw_line.is_empty() {
                                d.raw_line = input.to_string();
                            }
                            d
                        }
                        None => return None,
                    }
                } else {
                    return None;
                }
            }
        };
        draft.raw_line = input.to_string();
        apply_redress(&mut draft, String::new());

        let gear = self.gear.get(&draft.spell_or_item_id)?.clone();
        self.world.player.gear_charges.ensure(&gear);

        let primary = match self.world.location {
            Location::Outside => "dewr",
            Location::StorageRoom => "dremis",
            _ if draft.target_ids.iter().any(|t| t == "groll") => "groll",
            _ => "dewr",
        };
        if draft.target_ids.is_empty() {
            draft.target_ids.push(primary.into());
        }
        let target = draft
            .target_ids
            .first()
            .cloned()
            .unwrap_or_else(|| primary.into());

        let mut log = crate::combat::RoundLog::default();
        let next_id = (self.world.school_effects.len() + self.world.hazards.len()) as u32 + 1;

        let result: Result<String, String> = match gear.school {
            SpellSchool::Destruction => {
                let atk = crate::combat::session::player_fighter(&self.world.player);
                let mut defenders = Vec::new();
                for (id, nid) in [
                    ("dewr", NpcId::Dewr),
                    ("groll", NpcId::Groll),
                    ("dremis", NpcId::Dremis),
                ] {
                    if let Some(npc) = crate::combat::session::npc_mut(&mut self.world, nid) {
                        if npc.alive || !npc.injuries.is_dead() {
                            defenders.push((
                                id.to_string(),
                                crate::combat::session::npc_fighter(npc, nid.display_name()),
                            ));
                        }
                    }
                }
                if defenders.is_empty() {
                    return Some(vec![GameEvent::Narration("No targets here.".into())]);
                }
                let ranks = self.world.player.skill_ranks.clone();
                let spec = self.career.specialty_bonus(&gear.skill.as_yaml());
                match cast_combat_from_draft(
                    &draft,
                    &self.gear,
                    &mut self.world.player.gear_charges,
                    &mut self.world.distances,
                    &atk,
                    &mut defenders,
                    &ranks,
                    spec,
                    &mut log,
                    &mut self.rng,
                ) {
                    Ok(()) => {
                        for (id, f) in &defenders {
                            let nid = match id.as_str() {
                                "dewr" => NpcId::Dewr,
                                "groll" => NpcId::Groll,
                                "dremis" => NpcId::Dremis,
                                _ => continue,
                            };
                            if let Some(npc) = crate::combat::session::npc_mut(&mut self.world, nid)
                            {
                                crate::combat::session::sync_npc_from_fighter(npc, f);
                            }
                        }
                        Ok(log.narration_fallback())
                    }
                    Err(e) => Err(e),
                }
            }
            SpellSchool::Ward => {
                let physical = matches!(gear.skill, crate::combat::SkillKey::Trap);
                match resolve_ward(
                    &gear,
                    &mut self.world.player.gear_charges,
                    &mut self.world.distances,
                    "pc",
                    &target,
                    next_id,
                    physical,
                    &mut log,
                ) {
                    Ok(h) => {
                        let summary = format!(
                            "Ward/trap {} at {} for {} turns.",
                            h.id, h.epicenter, h.remaining_turns
                        );
                        self.world.hazards.push(h);
                        Ok(summary)
                    }
                    Err(e) => Err(e.message()),
                }
            }
            SpellSchool::Illusion => {
                match resolve_illusion(
                    &gear,
                    &mut self.world.player.gear_charges,
                    &target,
                    next_id,
                    &mut log,
                ) {
                    Ok(e) => {
                        let summary = format!(
                            "Illusion {} on {} (blocks={}).",
                            e.form_id, e.target_id, e.blocks_passage
                        );
                        self.world.school_effects.push(e);
                        Ok(summary)
                    }
                    Err(e) => Err(e.message()),
                }
            }
            SpellSchool::Conjuration => {
                match resolve_conjuration(
                    &gear,
                    &mut self.world.player.gear_charges,
                    &target,
                    next_id,
                    &mut log,
                ) {
                    Ok(e) => {
                        let summary = format!(
                            "Conjuration {} blocks={} turns={:?}.",
                            e.form_id, e.blocks_passage, e.remaining_turns
                        );
                        self.world.school_effects.push(e);
                        Ok(summary)
                    }
                    Err(e) => Err(e.message()),
                }
            }
            SpellSchool::Alteration => {
                match resolve_alteration(
                    &gear,
                    &mut self.world.player.gear_charges,
                    &target,
                    next_id,
                    &mut log,
                ) {
                    Ok(e) => {
                        let summary = format!(
                            "Alteration: {} → {} (turns={:?}, permanent={}).",
                            e.target_id, e.form_id, e.remaining_turns, e.permanent
                        );
                        self.world.school_effects.push(e);
                        Ok(summary)
                    }
                    Err(e) => Err(e.message()),
                }
            }
            SpellSchool::Healing => {
                let beat = self.world.situation.clock_beats;
                match resolve_healing(
                    &gear,
                    &mut self.world.player.gear_charges,
                    &mut self.world.player.injuries,
                    true,
                    beat,
                    &mut log,
                ) {
                    Ok(msg) => Ok(msg),
                    Err(e) => Err(e.message()),
                }
            }
        };

        match result {
            Ok(fallback) => {
                self.tick_school_state();
                self.sync_career_from_player();
                let skill_key = gear.skill.as_yaml();
                let ref_id = target.as_str();
                let notes =
                    self.grant_progress(ProgressVerb::Act, ref_id, true, true, Some(&skill_key));
                self.world.last_combat_log = log.to_prompt_json();
                let mut out = self
                    .say(
                        llm,
                        &format!(
                            "School {} committed (describe only):\n{}\nRaw: {}",
                            gear.school.as_str(),
                            log.to_prompt_json(),
                            draft.raw_line
                        ),
                        vec![
                            format!("gear={}", gear.id),
                            format!("school={}", gear.school.as_str()),
                        ],
                        Some(input),
                        fallback,
                    )
                    .await;
                for n in notes {
                    out.push(GameEvent::Narration(format!("📈 {n}")));
                }
                Some(out)
            }
            Err(e) => Some(vec![GameEvent::Narration(e)]),
        }
    }

    fn tick_school_state(&mut self) {
        tick_school_effects(&mut self.world.school_effects);
        tick_hazards(&mut self.world.hazards);
    }

    /// If the fight line names a soft prop, auto-wield it first (room only).
    async fn maybe_auto_wield_for_fight(
        &mut self,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let lower = player_line.to_lowercase();
        if !crate::soft_play::wants_attack_with_soft(&lower)
            && !crate::soft_play::wants_wield_soft(&lower)
        {
            return Vec::new();
        }
        // Already wielding that object — skip re-grab paint.
        if let Some(w) = self.soft_wield_in_current_scene() {
            let sid = crate::soft_play::scene_id(self.world.location);
            if let Some(scene) = self.soft.scenes.get(sid) {
                if let Some(interest) = crate::soft_play::find_object_in_line(scene, player_line) {
                    if interest.id == w.interest_id {
                        return Vec::new();
                    }
                }
            }
        }
        self.soft_wield_beat(player_line, llm)
            .await
            .unwrap_or_default()
    }

    /// Spend one improvised use after the PC fights with a soft weapon.
    fn spend_soft_wield_after_attack(&mut self) -> Option<(String, bool, u32)> {
        let wield = self.soft_wield_in_current_scene()?.clone();
        let sid = wield.scene.clone();
        let scene = self.soft.scenes.get(&sid)?;
        let interest = scene
            .interests
            .iter()
            .find(|i| i.id == wield.interest_id)?
            .clone();
        let (left, broke) =
            crate::soft_play::spend_improvised_use(&mut self.soft, &sid, &interest);
        if broke {
            self.world.player.soft_wield = None;
        }
        Some((wield.label, broke, left))
    }

    async fn fight(
        &mut self,
        npc: Option<NpcId>,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<GameEvent> {
        let mut events = self.maybe_auto_wield_for_fight(player_line, llm).await;

        let target = npc.unwrap_or(match self.world.location {
            Location::StorageRoom => NpcId::Dremis,
            Location::Outside => NpcId::Dewr,
            _ => NpcId::Goblin,
        });

        if target == NpcId::Sally {
            events.extend(
                self.say(
                    llm,
                    "Blocked — she has no weapon and won't fight.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "She has no weapon and won't fight you.".into(),
                )
                .await,
            );
            return events;
        }
        if target == NpcId::Dewr
            && !matches!(self.world.location, Location::Outside | Location::MainHall)
        {
            events.extend(
                self.say(
                    llm,
                    "Blocked — no goblin here to fight.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "There's no goblin here to fight.".into(),
                )
                .await,
            );
            return events;
        }
        if target == NpcId::Dremis && self.world.location != Location::StorageRoom {
            events.extend(
                self.say(
                    llm,
                    "Blocked — no one here to fight.",
                    vec!["blocked=true".into()],
                    Some(player_line),
                    "There's no one here to fight.".into(),
                )
                .await,
            );
            return events;
        }
        if target == NpcId::Dremis && !self.world.player.aura_cleared {
            events.extend(
                self.say(
                    llm,
                    "Blocked — dread freezes the player mid-step; cannot fight.",
                    vec!["blocked=true".into(), "aura_pins=true".into()],
                    Some(player_line),
                    "The dread freezes you mid-step. You cannot fight like this.".into(),
                )
                .await,
            );
            return events;
        }

        let (enemy_hp, enemy_max, enemy_weapon, enemy_name) = match target {
            NpcId::Dewr => (
                self.world.dewr.hp,
                self.world.dewr.max_hp,
                self.world.dewr.weapon,
                "Dewr",
            ),
            NpcId::Groll => (
                self.world.groll.hp,
                self.world.groll.max_hp,
                self.world.groll.weapon,
                "Groll",
            ),
            NpcId::Dremis => (
                self.world.dremis.hp,
                self.world.dremis.max_hp,
                self.world.dremis.weapon,
                "Dremis",
            ),
            NpcId::Goblin | NpcId::Patron => (8, 8, Weapon::Knife, "Goblin"),
            NpcId::Sally => unreachable!(),
        };

        let foe_card = card_for(&self.cards, target)
            .map(|c| c.description_tag())
            .unwrap_or_else(|| format!("{enemy_name} — foe in this clash"));
        let combat_cast = [foe_card.clone()];

        let soft = self.soft_wield_in_current_scene().cloned();
        let mut open_locked = vec![
            format!("foe={}", enemy_name),
            "combat_started=true".into(),
            format!("foe_hp={enemy_hp}/{enemy_max}"),
        ];
        let open_card = if let Some(ref w) = soft {
            open_locked.push(format!("improvised={}", w.label));
            open_locked.push(format!(
                "improvised_weapon={}",
                w.weapon.improvised_kind_tag()
            ));
            if let Some(entity) = self.soft.get_entity(&w.scene, &w.interest_id) {
                if let Some(u) = crate::soft_play::entity_uses(entity) {
                    open_locked.push(format!("improvised_uses={u}"));
                }
            }
            format!(
                "Combat begins — PC swings the improvised {} at {enemy_name}. \
Opening clash only; do not resolve the whole fight. Use both character cards.",
                w.label
            )
        } else {
            format!(
                "Combat begins — steel flashes between the PC and {enemy_name}. \
Opening clash only; do not resolve the whole fight. Use both character cards."
            )
        };
        events.extend(
            self.say_with_involved(
                llm,
                &open_card,
                open_locked,
                Some(player_line),
                if let Some(ref w) = soft {
                    format!("You lunge with the {}. Combat with {enemy_name} begins!", w.label)
                } else {
                    format!("Steel flashes. Combat with {enemy_name} begins!")
                },
                &combat_cast,
            )
            .await,
        );

        let foe_slug = target.slug();
        crate::combat::session::ensure_combat_distance(&mut self.world, foe_slug);
        let mut player_f = crate::combat::session::player_fighter_with_weapon(
            &self.world.player,
            soft.as_ref().map(|w| w.weapon),
        );
        let mut enemy_f = match crate::combat::session::npc_mut(&mut self.world, target) {
            Some(npc) => crate::combat::session::npc_fighter(npc, enemy_name),
            None => {
                let mut c = Combatant::from_weapon(enemy_name, enemy_weapon, false);
                c.hp = enemy_hp;
                c.max_hp = enemy_max;
                c.fighter
            }
        };

        let mut round_log = crate::combat::RoundLog {
            round: self.world.situation.clock_beats.max(1),
            events: vec![],
        };
        let mut init =
            crate::combat::InitiativeState::start(&[&player_f], &[&enemy_f], &mut self.rng);
        metrics::inc_rpg_combat_round();
        let distance = self.world.distances.get("pc", foe_slug);
        let fortress = matches!(self.world.location, Location::StorageRoom);
        let _ = crate::combat::session::try_silent_swing(
            player_f.weapon,
            player_f.proficiency,
            fortress,
            &mut round_log,
        );

        // One spending turn: opening side by initiative, then the other replies.
        let player_first = matches!(
            init.phase,
            crate::combat::CombatPhase::PlayersOpening | crate::combat::CombatPhase::PlayerBlock
        );
        if player_first {
            crate::combat::resolve_attacker_turn(
                &player_f,
                &mut enemy_f,
                distance,
                &mut round_log,
                &mut self.rng,
            );
            init.advance_after_side();
            if enemy_f.is_alive() && player_f.is_alive() {
                crate::combat::resolve_attacker_turn(
                    &enemy_f,
                    &mut player_f,
                    distance,
                    &mut round_log,
                    &mut self.rng,
                );
            }
        } else {
            crate::combat::resolve_attacker_turn(
                &enemy_f,
                &mut player_f,
                distance,
                &mut round_log,
                &mut self.rng,
            );
            init.advance_after_side();
            if enemy_f.is_alive() && player_f.is_alive() {
                crate::combat::resolve_attacker_turn(
                    &player_f,
                    &mut enemy_f,
                    distance,
                    &mut round_log,
                    &mut self.rng,
                );
            }
        }

        let _ = player_f.injuries.tick_bleeds();
        let _ = enemy_f.injuries.tick_bleeds();

        // Crushing hits can scar the floor under the open soft save.
        let env_hits: Vec<(Weapon, i32)> = round_log
            .events
            .iter()
            .filter_map(|e| match e {
                crate::combat::CombatEvent::Attack {
                    hit: true,
                    margin,
                    weapon,
                    ..
                } => {
                    let w = match weapon.as_str() {
                        "warpick" => Some(Weapon::WarPick),
                        "battle axe" => Some(Weapon::BattleAxe),
                        "mace" => Some(Weapon::Mace),
                        _ => None,
                    }?;
                    Some((w, *margin))
                }
                _ => None,
            })
            .collect();
        for (w, margin) in env_hits {
            crate::combat::env::maybe_scar_structure(
                &mut self.soft,
                crate::soft_play::scene_id(self.world.location),
                "floor",
                w,
                margin,
                &mut round_log,
            );
        }

        crate::combat::session::sync_player_from_fighter(&mut self.world.player, &player_f);
        if let Some(npc) = crate::combat::session::npc_mut(&mut self.world, target) {
            crate::combat::session::sync_npc_from_fighter(npc, &enemy_f);
        }
        crate::combat::session::apply_round_aftermath(&mut self.world, foe_slug, &round_log);
        self.world.last_combat_log = round_log.to_prompt_json();
        let hit = round_log.events.iter().any(|e| {
            matches!(
                e,
                crate::combat::CombatEvent::Attack {
                    hit: true,
                    attacker,
                    ..
                } if attacker == "You" || attacker == self.world.player.name.as_str()
            )
        });
        if hit {
            let used = soft
                .as_ref()
                .map(|w| w.weapon)
                .unwrap_or(self.world.player.weapon);
            let wkey = format!(
                "weapon:{}",
                used.display_name().to_lowercase().replace(' ', "_")
            );
            let notes = self.grant_progress(ProgressVerb::Act, foe_slug, true, true, Some(&wkey));
            for n in notes {
                events.push(GameEvent::Narration(format!("📈 {n}")));
            }
        }

        // Soft improvised weapon spends a use whenever the PC attacked this beat.
        let player_swung = round_log.events.iter().any(|e| {
            matches!(
                e,
                crate::combat::CombatEvent::Attack { attacker, .. }
                    if attacker == "You" || attacker == self.world.player.name.as_str()
            )
        });
        let soft_spend = if player_swung && soft.is_some() {
            self.spend_soft_wield_after_attack()
        } else {
            None
        };

        let mut swing_locks: Vec<String> = Vec::new();
        swing_locks.push(round_log.to_prompt_json());
        if let Some((label, broke, left)) = &soft_spend {
            if *broke {
                swing_locks.push(format!("improvised_broke={label}"));
            } else {
                swing_locks.push(format!("improvised_uses={left}"));
            }
        }

        // Director rolls + Narrator feather for the committed exchange.
        let painted = self
            .paint_combat_log_beat(
                llm,
                player_line,
                &round_log,
                &format!("Combat exchange with {enemy_name}."),
            )
            .await;
        events.extend(painted);
        events.push(GameEvent::Narration(format!(
            "🩺 {}",
            self.world.player.injuries.summary_line()
        )));
        if let Some((label, broke, left)) = &soft_spend {
            if *broke {
                events.push(GameEvent::Narration(format!(
                    "The {label} shatters and is useless."
                )));
            } else {
                events.push(GameEvent::Narration(format!(
                    "The {label} strains ({left} use(s) left)."
                )));
            }
        }

        let enemy_down = enemy_f.injuries.is_dead() || !enemy_f.is_alive();
        let player_fainted = player_f.injuries.unconscious && !player_f.injuries.is_dead();
        let player_down = player_f.injuries.is_dead() || player_fainted;

        if enemy_down {
            let fallback = format!(
                "☠️ {enemy_name} falls. You stand wounded ({}).",
                self.pc_condition_short()
            );
            let mut locked = vec![
                format!("foe_defeated={}", enemy_name),
                format!("condition={}", self.world.player.injuries.summary_line()),
                "round_log_follows=true".into(),
                "success=true".into(),
            ];
            locked.extend(swing_locks.clone());
            let result = self
                .say_with_involved(
                    llm,
                    &format!(
                        "Combat exchange ends — {enemy_name} falls. \
Describe the result. Honor condition and bleed timers. No new loot.\n{}",
                        round_log.to_prompt_json()
                    ),
                    locked,
                    Some(player_line),
                    fallback,
                    &combat_cast,
                )
                .await;
            self.emit_beat(
                &result
                    .iter()
                    .filter_map(|e| match e {
                        GameEvent::Narration(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            );
            events.extend(result);
            if target == NpcId::Dewr && !self.world.player.dewr_scam_cleared {
                events.extend(
                    self.say_with_involved(
                        llm,
                        "The doorway toll dies with him. No one left to collect.",
                        vec!["toll_dies_with_him=true".into()],
                        Some(player_line),
                        "The doorway toll dies with him. No one is left to collect.".into(),
                        &combat_cast,
                    )
                    .await,
                );
                events.extend(self.clear_scam_and_enter(Some(player_line), llm).await);
            }
        } else if player_down {
            let (card, fallback, mut locked) = if player_fainted {
                (
                    "Player faints from wounds / blood loss. Honor unconscious. Do not invent a clean kill if they only fainted.",
                    "💀 You faint under the assault — blood loss takes you down.".into(),
                    vec![
                        "player_down=true".into(),
                        "player_unconscious=true".into(),
                        "success=false".into(),
                        format!("condition={}", self.world.player.injuries.summary_line()),
                    ],
                )
            } else {
                (
                    "Player is struck down. Honor death switch / defeat.",
                    "💀 You collapse under the assault.".into(),
                    vec![
                        "player_down=true".into(),
                        "player_dead=true".into(),
                        "success=false".into(),
                    ],
                )
            };
            locked.extend(swing_locks.clone());
            let result = self
                .say_with_involved(llm, card, locked, Some(player_line), fallback, &combat_cast)
                .await;
            self.emit_beat(
                &result
                    .iter()
                    .filter_map(|e| match e {
                        GameEvent::Narration(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            );
            events.extend(result);
        } else if self.world.morale.get_mut(foe_slug).fleeing {
            let band = self.world.distances.open_from(foe_slug, "pc");
            let mut locked = vec![
                format!("foe_fleeing={}", enemy_name),
                format!("band={}", band.as_str()),
            ];
            locked.extend(swing_locks.clone());
            events.extend(
                self.say_with_involved(
                    llm,
                    &format!(
                        "{enemy_name} breaks and flees. Use PC and foe cards. Honor the locked band."
                    ),
                    locked,
                    Some(player_line),
                    format!("🏃 {enemy_name} breaks and flees ({}).", band.as_str()),
                    &combat_cast,
                )
                .await,
            );
            if band == crate::combat::DistanceBand::Out {
                events.push(GameEvent::Narration(format!(
                    "{enemy_name} leaves toward the next scene."
                )));
            }
        }
        // Ongoing clash: Director+Narrator already painted the exchange above.

        events
    }

    async fn leave(&mut self, player_line: &str, llm: Option<&dyn LlmClient>) -> Vec<GameEvent> {
        self.drop_soft_wield();
        if self.world.player.has_amulet {
            self.set_scene_end(SceneEnd::Victory);
            metrics::inc_rpg_victory();
            info!("scene end: victory");
            let outro = self.victory_outro_text();
            let mut events = self.say(
                llm,
                "Victory leave — honor the authored outro. Scene ends in triumph. No new loot.",
                vec![
                    "victory=true".into(),
                    "has_amulet=true".into(),
                    format!("outro={outro}"),
                ],
                Some(player_line),
                outro,
            )
            .await;
            events.push(GameEvent::Ended(SceneEnd::Victory));
            return events;
        }

        // Last chance — do not ambush on the first abandon without the amulet.
        if !self.world.player.leave_warned {
            self.world.player.leave_warned = true;
            let events = self
                .say(
                    llm,
                    "Player starts to leave the grounds without what they came for. \
Give a feeling they left something unfinished behind — a tug, unease, unfinished business. \
Do not name a password or an amulet. Do not start a fight.",
                    vec![
                        "leave_warned=true".into(),
                        "scene_changed=false".into(),
                        "ambush=false".into(),
                    ],
                    Some(player_line),
                    "You pause at the edge of the grounds. Something unfinished pulls at you — leave again only if you mean it.".into(),
                )
                .await;
            self.emit_beat(
                &events
                    .iter()
                    .filter_map(|e| match e {
                        GameEvent::Narration(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            );
            return events;
        }

        let mut events = self.say(
                llm,
                "Bad leave — player leaves without what they came for. Six knives melt from the alley — ambush begins.",
                vec![
                    "ambush_starts=true".into(),
                    "goblin_count=6".into(),
                    "has_amulet=false".into(),
                ],
                Some(player_line),
                "You leave without what you came for. Six knives melt out of the alley — an ambush!"
                    .into(),
            )
            .await;
        self.emit_beat(
            &events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::Narration(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        );

        let mut player = Combatant::from_weapon(
            self.world.player.name.clone(),
            self.world.player.weapon,
            true,
        );
        // Carry injury sheet into ambush so neck/bleed stay coherent.
        player.fighter.injuries = self.world.player.injuries.clone();
        player.sync_hp_public();

        let goblin_labels = crate::roster::number_names(&vec!["Goblin".to_string(); 6]);
        for (i, goblin_name) in goblin_labels.into_iter().enumerate() {
            let round = (i + 1) as u32;
            if !player.is_alive() {
                break;
            }
            let mut goblin = Combatant::from_weapon(goblin_name, Weapon::Knife, false);
            // Goblin swing
            let mut log = crate::combat::RoundLog {
                round,
                events: vec![],
            };
            crate::combat::resolve_attacker_turn(
                &goblin.fighter,
                &mut player.fighter,
                crate::combat::DistanceBand::Near,
                &mut log,
                &mut self.rng,
            );
            player.sync_hp_public();
            let beat = self
                .paint_combat_log_beat(llm, player_line, &log, "Ambush — goblin strikes.")
                .await;
            events.extend(beat);
            if !player.is_alive() {
                break;
            }
            // Player reply
            let mut reply_log = crate::combat::RoundLog {
                round,
                events: vec![],
            };
            crate::combat::resolve_attacker_turn(
                &player.fighter,
                &mut goblin.fighter,
                crate::combat::DistanceBand::Near,
                &mut reply_log,
                &mut self.rng,
            );
            goblin.sync_hp_public();
            let beat = self
                .paint_combat_log_beat(llm, player_line, &reply_log, "Ambush — you strike back.")
                .await;
            events.extend(beat);
            let _ = player.fighter.injuries.tick_bleeds();
            player.sync_hp_public();
            if player.fighter.injuries.is_dead() || player.fighter.injuries.unconscious {
                break;
            }
        }

        crate::combat::session::sync_player_from_fighter(&mut self.world.player, &player.fighter);

        let faint = player.fighter.injuries.unconscious && !player.fighter.injuries.is_dead();
        let bleed_cause = player
            .fighter
            .injuries
            .death_switch
            .clone()
            .or_else(|| {
                player
                    .fighter
                    .injuries
                    .injuries
                    .iter()
                    .find(|w| w.bleed.is_some())
                    .map(|w| format!("bleed:{}", w.location))
            });

        self.set_scene_end(SceneEnd::BadEnding);
        metrics::inc_rpg_bad_ending();
        info!(faint, ?bleed_cause, "scene end: bad ending (ambush)");

        let (card, locked, fallback) = if faint {
            (
                "Player faints from blood loss in the mud after the ambush. Honor unconscious + bleed. Do not invent a clean death if they only fainted.",
                vec![
                    "bad_ending=true".into(),
                    "player_unconscious=true".into(),
                    format!("cause={}", bleed_cause.as_deref().unwrap_or("blood_loss")),
                    format!("condition={}", self.world.player.injuries.summary_line()),
                ],
                "💀 You faint from blood loss in the mud outside the tavern. Bad ending.".into(),
            )
        } else if player.fighter.injuries.is_dead() {
            (
                "Player dies in the mud outside the tavern after the ambush. Honor the death switch.",
                vec![
                    "bad_ending=true".into(),
                    "player_dead=true".into(),
                    format!(
                        "cause={}",
                        player
                            .fighter
                            .injuries
                            .death_switch
                            .as_deref()
                            .unwrap_or("ambush")
                    ),
                ],
                "💀 You die in the mud outside the tavern. Bad ending.".into(),
            )
        } else {
            // Survived the six but still abandon = failure; collapse from exhaustion/wounds.
            self.world.player.injuries.unconscious = true;
            (
                "Ambush ends — player collapses wounded without what they came for. Faint, do not invent loot.",
                vec![
                    "bad_ending=true".into(),
                    "player_unconscious=true".into(),
                    "ambush_complete=true".into(),
                ],
                "💀 You collapse in the mud outside the tavern — unfinished, and finished. Bad ending."
                    .into(),
            )
        };

        let end_beat = self
            .say(llm, card, locked, Some(player_line), fallback)
            .await;
        self.emit_beat(
            &end_beat
                .iter()
                .filter_map(|e| match e {
                    GameEvent::Narration(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        );
        events.extend(end_beat);
        events.push(GameEvent::Ended(SceneEnd::BadEnding));
        events
    }

    /// Director (`♟️`) lines then Narrator feather for one committed combat log.
    async fn paint_combat_log_beat(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: &str,
        log: &crate::combat::RoundLog,
        action_card: &str,
    ) -> Vec<GameEvent> {
        let director = log.director_lines();
        let mut events: Vec<GameEvent> = director
            .iter()
            .cloned()
            .map(GameEvent::Narration)
            .collect();
        let mut locked: Vec<String> = vec!["combat_swing=true".into()];
        for line in &director {
            locked.push(format!("director={line}"));
        }
        locked.push(log.to_prompt_json());
        let fallback = director
            .last()
            .cloned()
            .unwrap_or_else(|| "The exchange lands.".into());
        let paint = self
            .say(
                llm,
                &format!(
                    "{action_card}\nHonor ONLY this Director log — describe the swing in second person. No new wounds or loot.\n{}",
                    director.join("\n")
                ),
                locked,
                Some(player_line),
                fallback,
            )
            .await;
        events.extend(paint);
        let out_lines: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        self.emit_beat(&out_lines);
        events
    }
}

fn scene_end_from_world(world: &crate::state::WorldState) -> Option<SceneEnd> {
    match world.scene_end.as_deref() {
        Some("victory") => Some(SceneEnd::Victory),
        Some("death") => Some(SceneEnd::Death),
        Some("bad_ending") => Some(SceneEnd::BadEnding),
        _ => None,
    }
}

fn player_is_out(world: &crate::state::WorldState) -> bool {
    if world.player.injuries.is_dead() {
        return true;
    }
    if matches!(
        world.scene_end.as_deref(),
        Some("death") | Some("bad_ending")
    ) {
        return true;
    }
    // Legacy vitality: out but sheet not yet marked.
    if world.player.hp <= 0 {
        return true;
    }
    if world.player.injuries.unconscious
        && matches!(world.scene_end.as_deref(), Some("bad_ending") | Some("death"))
    {
        return true;
    }
    false
}

fn resolve_travel(world: &crate::state::WorldState, input: &str) -> Option<crate::state::Location> {
    // "Leave the kitchen" while in the kitchen → hall, not stay-put on Kitchen.
    if let Some(dest) = leave_current_room_destination(world, input) {
        return Some(dest);
    }
    if let Some(loc) = crate::state::Location::parse_from_text(input) {
        // Don't treat "leave the kitchen" (from elsewhere) as go-to-kitchen via bare name.
        if crate::organs::interpret::leave_names_a_room(input) && loc == world.location {
            return primary_exit_from(world.location);
        }
        if !crate::organs::interpret::leave_names_a_room(input) {
            return Some(loc);
        }
        // Leave a named room that is not here — try exits / ignore.
    }
    if let Some(loc) = crate::bind::travel_exit(world, input) {
        return Some(loc);
    }
    if crate::rules::is_bare_entry(&input.to_lowercase()) {
        return Some(crate::state::Location::MainHall);
    }
    None
}

/// Exit the room named in a leave line when it matches the current location.
fn leave_current_room_destination(
    world: &crate::state::WorldState,
    input: &str,
) -> Option<crate::state::Location> {
    if !crate::organs::interpret::leave_names_a_room(input) {
        return None;
    }
    let lower = input.to_lowercase();
    let named = if lower.contains("kitchen") {
        Location::Kitchen
    } else if lower.contains("upstairs") || lower.contains("bedroom") {
        Location::Upstairs
    } else if lower.contains("storage") || lower.contains("cellar") {
        Location::StorageRoom
    } else if lower.contains("outside") || lower.contains("street") || lower.contains("porch") {
        Location::Outside
    } else if lower.contains("main hall") || lower.contains("hall") {
        Location::MainHall
    } else {
        return None;
    };
    if named != world.location {
        return None;
    }
    primary_exit_from(world.location)
}

fn primary_exit_from(here: Location) -> Option<Location> {
    match here {
        Location::Kitchen | Location::Upstairs | Location::StorageRoom => Some(Location::MainHall),
        Location::MainHall => Some(Location::Outside),
        Location::Outside => None,
    }
}

fn has_pay_intent(lower: &str) -> bool {
    lower.trim() == "pay"
        || lower.starts_with("pay ")
        || lower.contains("pay him")
        || lower.contains("pay the")
        || lower.contains("pay dewr")
        || lower.contains("hand over")
        || lower.contains("give him")
        || (lower.contains("pay")
            && (lower.contains("gold")
                || lower.contains("coin")
                || lower.contains("fee")
                || lower.contains("tax")
                || lower.contains("toll")))
}

fn default_tavern_progress_pools() -> HashMap<String, ProgressPool> {
    let mut m = HashMap::new();
    for (id, pool, per, max) in [
        ("dewr", 40, 2, 20),
        ("sally", 30, 2, 15),
        ("groll", 35, 2, 15),
        ("dremis", 50, 3, 15),
    ] {
        m.insert(
            id.into(),
            ProgressPool {
                exp_pool: pool,
                exp_per_beat: per,
                max_grants: max,
            },
        );
    }
    m
}

fn format_action_outcome(success: bool, detail: &str) -> String {
    if success {
        format!("✅ Success — {detail}")
    } else {
        format!("❌ Failure — {detail}")
    }
}

/// Pronouns that resolve against [`TalkSelector`].
fn line_has_address_pronoun(lower: &str) -> bool {
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    words.iter().any(|w| {
        matches!(
            *w,
            "he" | "him"
                | "his"
                | "she"
                | "her"
                | "hers"
                | "they"
                | "them"
                | "their"
                | "theirs"
                | "it"
                | "its"
        )
    })
}

/// Unnamed follow-up that should keep the sticky talk subject (not bare hello).
fn line_uses_sticky_subject(lower: &str) -> bool {
    let trimmed = lower
        .trim()
        .trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
    if matches!(trimmed, "hello" | "hi" | "hey") {
        return false;
    }
    lower.contains('?')
        || lower.starts_with("what ")
        || lower.starts_with("why ")
        || lower.starts_with("how ")
        || lower.starts_with("where ")
        || lower.starts_with("when ")
        || lower.starts_with("can you")
        || lower.starts_with("could you")
        || lower.starts_with("would you")
        || lower.starts_with("please ")
        || lower.starts_with("tell me")
        || lower.starts_with("do you")
}

/// "talk to <name>" where the name is not a known NPC or a pronoun.
/// "you" follow-ups are not this — those stay with the previous character.
fn addresses_unbound_name(input: &str) -> bool {
    let lower = crate::slang::normalize(input);
    const LEADS: &[&str] = &[
        "talk to ",
        "speak to ",
        "speak with ",
        "say to ",
        "tell ",
        "ask ",
    ];
    let Some(rest) = LEADS.iter().find_map(|lead| {
        lower
            .strip_prefix(lead)
            .or_else(|| lower.find(lead).map(|i| &lower[i + lead.len()..]))
    }) else {
        return false;
    };
    let rest = rest.split(':').next().unwrap_or(rest);
    const SKIP: &[&str] = &[
        "the", "a", "an", "that", "this", "my", "your", "you", "me", "him", "her", "them",
        "someone", "somebody", "anyone", "please", "about", "for", "with",
    ];
    rest.split(|c: char| !c.is_alphanumeric())
        .any(|w| w.len() >= 3 && !SKIP.contains(&w))
}

fn ignore_talk_beat(location: &str) -> String {
    let place = location.to_lowercase();
    if place.contains("hall") {
        "Nobody answers — the hall keeps moving.".into()
    } else if place.contains("kitchen") {
        "Nobody answers — pots keep clattering.".into()
    } else if place.contains("outside") {
        "Nobody answers — the street keeps moving.".into()
    } else {
        format!("Nobody answers — {location} keeps moving.")
    }
}

fn first_sentence(text: &str) -> String {
    text.split(|c| c == '.' || c == '\n')
        .next()
        .unwrap_or(text)
        .trim()
        .to_string()
}

/// Derive a short outcome banner from locked rule facts (when present).
fn infer_action_outcome(locked: &[String], fallback: &str) -> Option<(bool, String)> {
    if locked
        .iter()
        .any(|o| o.starts_with("blocked=") || o.starts_with("blocked —"))
    {
        return Some((false, first_sentence(fallback)));
    }
    if let Some(raw) = locked.iter().find(|o| o.starts_with("success=")) {
        let ok = raw.strip_prefix("success=") == Some("true");
        let detail = locked
            .iter()
            .find_map(|o| o.strip_prefix("outcome_detail=").map(str::to_string))
            .or_else(|| {
                locked
                    .iter()
                    .find_map(|o| o.strip_prefix("check=").map(|c| format!("{c} check")))
            })
            .unwrap_or_else(|| "action check".into());
        return Some((ok, detail));
    }
    if locked
        .iter()
        .any(|o| o == "player_down=true" || o == "bad_ending=true")
    {
        return Some((false, first_sentence(fallback)));
    }
    if locked.iter().any(|o| {
        o.starts_with("arrived=")
            || o.starts_with("gained_")
            || o.contains("cleared=true")
            || o.contains("fully_healed=true")
            || o.contains("hp_gained=")
            || o.contains("foe_defeated=")
            || o.contains("entered_main_hall=true")
            || o.contains("claimed_seat=true")
            || o.contains("spoke_the_word=true")
            || o.contains("toll_cleared_without_pay=true")
            || o.contains("gold_spent=")
            || o.contains("victory=true")
    }) {
        return Some((true, first_sentence(fallback)));
    }
    None
}

fn format_check_report(result: &crate::checks::CheckResult) -> String {
    let mark = if result.success { "✅" } else { "❌" };
    let outcome = if result.success { "Success" } else { "Failure" };
    let prof = if result.proficient {
        format!("+prof {}", result.proficiency_bonus)
    } else {
        "untrained".into()
    };
    format!(
        "🎲 {} — {} ({}) d20 {} + {} ({prof}) = {} vs DC {}\n→ {mark} {outcome}",
        result.kind.label(),
        result.skill.label(),
        result.ability.label(),
        result.roll,
        result.modifier,
        result.total,
        result.dc,
    )
}

/// Offline / fail banter when Groll will not discuss the word yet.
fn groll_explore_hint_line(world: &WorldState) -> String {
    if world.player.noticed_storage_seal {
        "*cloak shifts* \"You found the seam. Ask about that — carefully.\"".into()
    } else {
        "*cloak shifts, voice low* \"Come back when you've got something worth my ears.\"".into()
    }
}

fn default_npc_line(npc: NpcId, world: &WorldState) -> String {
    match npc {
        NpcId::Dewr => {
            if world.player.dewr_scam_cleared {
                if world.player.dewr_backed_down {
                    "Yeah, yeah. I'm busy. Go bother the cloak in the corner.".into()
                } else {
                    "Heh. Softskin got lucky. Don't expect a refund.".into()
                }
            } else {
                "Door tax. Ten gold. Official-like. Pay, or keep dreaming about that warm ale."
                    .into()
            }
        }
        NpcId::Sally => {
            if world.player.sally_charmed {
                "Saved you a smile, traveler. Don't spend it all at once.".into()
            } else {
                "Welcome in. Tips keep the ale flowing — and my patience.".into()
            }
        }
        NpcId::Groll => {
            if world.player.has_password {
                "You got what you came for. Leave me to my drink.".into()
            } else {
                groll_explore_hint_line(world)
            }
        }
        NpcId::Dremis => {
            if world.player.has_amulet {
                "Go. What you carry is enough — do not waste it.".into()
            } else if !world.player.aura_cleared {
                if world.player.has_password {
                    "You feel a word burning on your tongue. He waits.".into()
                } else {
                    "The dread thickens. He waits for something you do not have.".into()
                }
            } else {
                "Prove you belong — or leave empty-handed.".into()
            }
        }
        NpcId::Patron => "Another round? Or are you here for trouble?".into(),
        NpcId::Goblin => "What you lookin' at?".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::organs::PurposeResult;
    use crate::rules::TurnMode;
    use hexbee_provider::FakeLlm;

    #[tokio::test]
    async fn tip_then_charm_compound_is_one_command_gate() {
        let mut game = TavernGame::new(Some(5));
        game.world.player.dewr_scam_cleared = true;
        game.world.location = Location::MainHall;
        let gold_before = game.world.player.gold;
        let events = game
            .handle_line("I tip Sally some gold then try to charm her", None)
            .await;
        assert_eq!(game.world.player.gold, gold_before, "compound must not tip");
        assert!(
            !game.world.player.sally_tip_discount && !game.world.player.sally_charmed,
            "compound must not resolve tip/charm, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("one command per turn")
            )),
            "expected one-command gate, got {events:?}"
        );
    }

    #[tokio::test]
    async fn chat_refuse_scam_is_not_just_talk() {
        let mut game = TavernGame::new(Some(1));
        assert_eq!(game.world.location, Location::Outside);
        let gold_before = game.world.player.gold;
        let events = game
            .handle_line(
                "I'm not paying your fake door tax, you little scam artist",
                None,
            )
            .await;
        // Must attempt the contested call-out — not mere talk, not paying.
        assert_eq!(game.world.player.gold, gold_before, "refuse must not pay");
        assert!(
            events.iter().any(|e| matches!(e, GameEvent::Narration(s) if
                s.contains("🎲")
                    || s.contains("push the moment")
                    || s.contains("bluff")
                    || s.contains("laughs")
                    || s.contains("way is clear")
                    || s.contains("flatten"))),
            "expected scam check narration, got {events:?}"
        );
    }

    #[tokio::test]
    async fn intimidate_is_challenge_not_combat_or_pay() {
        let mut game = TavernGame::new(Some(1));
        let gold_before = game.world.player.gold;
        let events = game
            .handle_line(
                "I draw my knife to intimidate the goblin — move aside or else",
                None,
            )
            .await;
        assert_eq!(
            game.world.player.gold, gold_before,
            "intimidate must not pay"
        );
        assert!(game.world.dewr.alive, "intimidate must not auto-kill Dewr");
        assert!(
            events.iter().any(|e| matches!(e, GameEvent::Narration(s) if
                s.contains("🎲")
                    || s.contains("push the moment")
                    || s.contains("backs down")
                    || s.contains("flatten")
                    || s.contains("cackles")
                    || s.contains("way is clear"))),
            "expected challenge check, got {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::Narration(s) if s.contains("Combat"))),
            "intimidate must not start combat, got {events:?}"
        );
    }

    #[tokio::test]
    async fn contested_emits_dice_report() {
        let mut game = TavernGame::new(Some(1));
        let events = game
            .handle_line(
                "I draw my knife to intimidate the goblin — move aside or else",
                None,
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🎲") && (s.contains("d20") || s.contains("rolled") || s.contains("vs DC"))
            )),
            "expected dice report, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("✅ Success") || s.contains("❌ Failure")
            )),
            "expected explicit outcome banner, got {events:?}"
        );
    }

    #[tokio::test]
    async fn contested_success_uses_authored_secret_line() {
        let mut game = TavernGame::new(Some(1));
        assert!(!game.world.player.dewr_backed_down);
        let events = game
            .contested(
                CheckKind::ChallengeDewr,
                "intimidate the goblin — move aside",
                None,
                false,
                Some(1),
                Some("dewr_intimidate".into()),
            )
            .await;
        assert!(
            game.world.player.dewr_backed_down,
            "success must still grant the canon flag"
        );
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains('🎲') && text.contains("✅"),
            "expected success dice report, got {text}"
        );
        assert!(
            text.to_lowercase().contains("scurr")
                || text.to_lowercase().contains("panic")
                || text.to_lowercase().contains("coward")
                || text.to_lowercase().contains("door"),
            "expected Dewr coward/panic success beat (LLM or fallback), got {text}"
        );
    }

    #[tokio::test]
    async fn contested_groll_success_uses_authored_panel_line() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .contested(
                CheckKind::PersuadeGrollPassword,
                "tell me the password",
                None,
                false,
                Some(1),
                Some("groll_storage_password".into()),
            )
            .await;
        assert!(game.world.player.has_password);
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(
            text.contains("panel"),
            "authored password win should name the panel, got {text}"
        );
        assert!(
            !text.contains("password is "),
            "must not invent a typeable password, got {text}"
        );
    }

    #[tokio::test]
    async fn act_and_talk_do_not_double_echo_player_line() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let talk = game.handle_line("hello", None).await;
        assert!(
            !talk.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 You:")
            )),
            "talk must not echo player line, got {talk:?}"
        );
        let act = game.handle_line("look around", None).await;
        assert!(
            !act.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🎬 You:")
            )),
            "act must not echo player line, got {act:?}"
        );
        assert!(
            act.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶")
            )),
            "look should narrate scene, got {act:?}"
        );
    }

    #[tokio::test]
    async fn sneak_past_shows_stealth_roll() {
        let mut game = TavernGame::new(Some(1));
        let events = game.handle_line("Sneak past the Goblin", None).await;
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🎬 You:")
            )),
            "must not echo player line, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🎲")
                    && s.contains("Stealth")
                    && s.contains("d20")
                    && s.contains("vs DC")
            )),
            "expected stealth roll report, got {events:?}"
        );
    }

    #[tokio::test]
    async fn blocked_go_shows_failure_outcome() {
        let mut game = TavernGame::new(Some(1));
        let events = game.handle_line("enter the hall", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("❌ Failure") || s.contains("❌ Blocked")
            )),
            "expected failure outcome, got {events:?}"
        );
    }

    #[tokio::test]
    async fn combat_swings_are_ai_narrated_with_locked_outcomes() {
        let mut game = TavernGame::new(Some(7));
        // Opening + post-round Narrator (defeat / ongoing / flee) + optional toll/enter.
        let llm = FakeLlm::new([
            r#"{"line":"OPENING_CLASH with the goblin."}"#,
            r#"{"line":"CLOSING_BEAT — he drops."}"#,
            r#"{"line":"Toll dies with him."}"#,
            r#"{"line":"You step inside."}"#,
            r#"{"line":"EXTRA_PAINT if needed."}"#,
        ]);
        let events = game
            .fight(
                Some(NpcId::Dewr),
                "I attack the goblin",
                Some(&llm as &dyn LlmClient),
            )
            .await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::Narration(s) if s.contains("OPENING_CLASH"))),
            "expected AI opening combat narration, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, GameEvent::Narration(s) if
                s.contains("hit") || s.contains("miss") || s.contains("CLOSING")
                    || s.starts_with("🪶"))),
            "expected combat exchanges or Narrator paint, got {events:?}"
        );
    }

    #[tokio::test]
    async fn sit_fakellm_gets_narrator_paint() {
        let llm = FakeLlm::new([
            r#"{"line":"You settle onto a stool; hearth smoke and mug-clatter fold around you."}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("Take a seat.", Some(&llm as &dyn LlmClient))
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶")
                    && (s.contains("stool") || s.contains("hearth") || s.contains("settle"))
            )),
            "expected Narrator sit paint, got {events:?}"
        );
    }

    #[test]
    fn groll_accusation_cannot_schedule_dewrs_challenge() {
        let game = TavernGame::new(Some(1));
        let purpose = PurposeResult {
            mode: TurnMode::Act,
            targets: vec!["groll".into()],
            summary: None,
            action_hint: Some("challenge_dewr".into()),
            social_act: true,
            confidence: Some(1.0),
        };
        let plan = game.purpose_to_plan("tell Groll his fee is a scam", &purpose);
        assert!(
            plan.steps
                .iter()
                .all(|s| s.action != "challenge_dewr" && s.action != "call_out_scam"),
            "got {:?}",
            plan.steps
                .iter()
                .map(|s| s.action.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn organ_ambiguous_stays_a_refusal() {
        let llm = FakeLlm::new([
            "not json",
            "not json",
            "not json",
            r#"{"mode":"ambiguous","targets":["Bleem"],"summary":"a dragon","action_hint":"challenge_dewr","social_act":true,"confidence":4}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("qzx bleem the flarp", Some(&llm as &dyn LlmClient))
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("doesn't connect"),
            "organ refusal should stay a program line, got {text}"
        );
        assert!(
            !text.contains("Sally:"),
            "refusal must not become dialog, got {text}"
        );
    }

    #[tokio::test]
    async fn junk_intimidate_plan_cannot_pay_after_fight() {
        let game = TavernGame::new(Some(1));
        // Simulate a bad LLM plan: impress → fight → pay while player only intimidated.
        let plan = ActionPlan {
            steps: vec![
                ActionTag {
                    action: "impress_dremis".into(),
                    npc: Some("dremis".into()),
                    location: None,
                    confidence: Some(2),
                    reason: Some("junk".into()),
                },
                ActionTag {
                    action: "fight".into(),
                    npc: Some("dewr".into()),
                    location: None,
                    confidence: Some(2),
                    reason: Some("junk".into()),
                },
                ActionTag {
                    action: "pay_scam".into(),
                    npc: Some("dewr".into()),
                    location: None,
                    confidence: Some(2),
                    reason: Some("junk".into()),
                },
            ],
            summary: Some("junk".into()),
        };
        let cleaned = game.sanitize_plan(plan, "I pull out my knife to intimidate the goblin");
        assert_eq!(cleaned.steps.len(), 1);
        assert_eq!(cleaned.steps[0].action, "challenge_dewr");
    }

    #[tokio::test]
    async fn killing_dewr_clears_scam_without_pay() {
        let mut game = TavernGame::new(Some(7));
        let gold_before = game.world.player.gold;
        // Force a fight that will eventually kill Dewr (8 HP, knife 1-3).
        let mut finished = false;
        for _ in 0..30 {
            if !game.world.dewr.alive {
                finished = true;
                break;
            }
            if game.ended.is_some() {
                break;
            }
            // Reset player vitality so we can keep fighting Dewr down.
            game.world.player.hp = game.world.player.max_hp;
            game.world.player.injuries = crate::combat::InjurySheet::default();
            game.world.location = Location::Outside;
            game.handle_line("I attack the goblin with my knife", None)
                .await;
        }
        assert!(finished || !game.world.dewr.alive, "expected Dewr to die");
        assert!(game.world.player.dewr_scam_cleared);
        assert_eq!(
            game.world.player.gold, gold_before,
            "Dewr must not be paid after death"
        );
    }

    #[tokio::test]
    async fn describe_scene_arrival_is_single_line() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        let lines = game.describe_scene_arrival(None, None).await;
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("🪶 "));
        assert!(lines[0].to_lowercase().contains("hall") || lines[0].contains("smoky"));
    }

    #[tokio::test]
    async fn arrival_paint_reuses_cached_line_without_second_llm() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.scene.mark_ambient_seeded(Location::MainHall);
        let llm = FakeLlm::new([
            r#"{"line":"Cached smoke curls under the rafters.","noticed":[]}"#,
        ]);
        let first = game
            .describe_scene_arrival(Some(&llm as &dyn LlmClient), None)
            .await;
        assert!(
            first[0].contains("Cached smoke"),
            "expected painted arrival, got {:?}",
            first[0]
        );
        // Leave and return with unchanged room state — empty FakeLlm must not be asked.
        game.world.location = Location::Outside;
        game.world.location = Location::MainHall;
        let empty = FakeLlm::new(Vec::<String>::new());
        let second = game
            .describe_scene_arrival(Some(&empty as &dyn LlmClient), None)
            .await;
        assert_eq!(first, second);
    }

    #[tokio::test]
    async fn arrival_paint_misses_when_room_mark_changes() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.scene.mark_ambient_seeded(Location::MainHall);
        let llm = FakeLlm::new([
            r#"{"line":"Quiet hall under the rafters.","noticed":[]}"#,
        ]);
        let first = game
            .describe_scene_arrival(Some(&llm as &dyn LlmClient), None)
            .await;
        game.world.add_mark(Location::MainHall, "blood_on_floor");
        let llm2 = FakeLlm::new([
            r#"{"line":"Fresh blood darkens the floorboards.","noticed":[]}"#,
        ]);
        let second = game
            .describe_scene_arrival(Some(&llm2 as &dyn LlmClient), None)
            .await;
        assert!(
            second[0].contains("Fresh blood"),
            "expected new paint after mark, got {:?}",
            second[0]
        );
        assert_ne!(first, second);
    }

    #[tokio::test]
    async fn narrate_here_does_not_reuse_arrival_cache() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.scene.mark_ambient_seeded(Location::MainHall);
        let llm = FakeLlm::new([
            r#"{"line":"Arrival smoke under the rafters.","noticed":[]}"#,
        ]);
        let arrival = game
            .describe_scene_arrival(Some(&llm as &dyn LlmClient), None)
            .await;
        let look_llm = FakeLlm::new([
            r#"{"line":"A fresh glance finds the hearth still smoldering.","noticed":[]}"#,
        ]);
        let look = game
            .narrate_here(Some(&look_llm as &dyn LlmClient), Some("look"))
            .await;
        assert!(look.contains("fresh glance"), "got {look}");
        assert_ne!(arrival[0], look);
        // Cache still serves the arrival paint.
        let empty = FakeLlm::new(Vec::<String>::new());
        let again = game
            .describe_scene_arrival(Some(&empty as &dyn LlmClient), None)
            .await;
        assert_eq!(arrival, again);
    }

    #[tokio::test]
    async fn describe_scene_change_has_transition_and_arrival() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        let lines = game
            .describe_scene_change(None, Some("enter"), Location::Outside)
            .await;
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("🪶 "));
        assert!(lines[1].starts_with("🪶 "));
        assert!(
            lines[0].to_lowercase().contains("door") || lines[0].to_lowercase().contains("tavern"),
            "expected transition, got {:?}",
            lines[0]
        );
        assert!(
            lines[1].to_lowercase().contains("hall") || lines[1].contains("smoky"),
            "expected arrival, got {:?}",
            lines[1]
        );
    }

    #[tokio::test]
    async fn pay_scam_enters_tavern() {
        let mut game = TavernGame::new(Some(1));
        assert_eq!(game.world.location, Location::Outside);
        let blocked = game.handle_line("enter", None).await;
        assert!(blocked
            .iter()
            .any(|e| matches!(e, GameEvent::Narration(s) if s.contains("blocks"))));
        assert_eq!(game.world.location, Location::Outside);
        game.handle_line("pay", None).await;
        assert!(game.world.player.dewr_scam_cleared);
        assert_eq!(game.world.location, Location::MainHall);
        assert_eq!(game.world.player.gold, 90);
    }

    #[test]
    fn pack_bookends_override_intro_and_victory_outro() {
        let mut game = TavernGame::new(Some(1));
        game.set_pack_bookends("CUSTOM INTRO LINE", "CUSTOM OUTRO LINE");
        assert!(game.intro().contains("CUSTOM INTRO"));
        assert!(game.victory_outro_text().contains("CUSTOM OUTRO"));
    }

    #[tokio::test]
    async fn password_path_victory() {
        let mut game = TavernGame::new(Some(1));
        game.world.player.has_password = true;
        game.world.location = Location::StorageRoom;
        let events = game.handle_line("give password", None).await;
        assert!(game.world.player.has_amulet);
        assert!(game.world.player.aura_cleared);
        assert!(events.iter().any(|e| matches!(e, GameEvent::Narration(_))));

        let events = game.handle_line("leave", None).await;
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::Ended(SceneEnd::Victory))));
    }

    #[tokio::test]
    async fn leave_without_amulet_warns_then_ambush() {
        let mut game = TavernGame::new(Some(2));
        let warn = game.handle_line("leave", None).await;
        assert!(
            !warn
                .iter()
                .any(|e| matches!(e, GameEvent::Ended(SceneEnd::BadEnding))),
            "first leave must not end the scene: {warn:?}"
        );
        assert!(game.world.player.leave_warned);
        assert!(
            warn.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.to_lowercase().contains("unfinished")
                    || s.to_lowercase().contains("pull")
                    || s.to_lowercase().contains("pause")
            )),
            "expected unease warn, got {warn:?}"
        );
        let ambush = game.handle_line("leave", None).await;
        assert!(ambush
            .iter()
            .any(|e| matches!(e, GameEvent::Ended(SceneEnd::BadEnding))));
        assert!(
            ambush.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("♟️") || s.contains("ambush")
                    || s.to_lowercase().contains("faint")
                    || s.to_lowercase().contains("mud")
                    || s.to_lowercase().contains("knife")
            )),
            "expected ambush / combat beats, got {ambush:?}"
        );
    }

    #[tokio::test]
    async fn leave_the_kitchen_travels_not_ambush() {
        let mut game = TavernGame::new(Some(2));
        game.world.location = Location::Kitchen;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("Leave the Kitchen.", None).await;
        assert_eq!(game.world.location, Location::MainHall);
        assert!(!game.world.player.leave_warned);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::Ended(_))),
            "room leave must not end scene: {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.to_lowercase().contains("ambush")
            )),
            "must not start ambush: {events:?}"
        );
    }

    #[tokio::test]
    async fn leave_from_hall_steps_to_porch_without_ambush() {
        let mut game = TavernGame::new(Some(4));
        game.world.player.dewr_scam_cleared = true;
        game.world.location = Location::MainHall;
        game.world.dewr.scene = Location::MainHall;
        let events = game.handle_line("leave", None).await;
        assert_eq!(game.world.location, Location::Outside);
        assert!(!game.world.player.leave_warned);
        assert!(
            !events.iter().any(|e| matches!(e, GameEvent::Ended(_))),
            "porch step must not end the scene: {events:?}"
        );
    }

    #[tokio::test]
    async fn leave_the_tavern_from_hall_still_warns() {
        let mut game = TavernGame::new(Some(5));
        game.world.player.dewr_scam_cleared = true;
        game.world.location = Location::MainHall;
        let warn = game.handle_line("leave the tavern", None).await;
        assert_eq!(game.world.location, Location::MainHall);
        assert!(game.world.player.leave_warned);
        assert!(
            !warn
                .iter()
                .any(|e| matches!(e, GameEvent::Ended(SceneEnd::BadEnding))),
            "first grounds leave warns only: {warn:?}"
        );
    }

    #[test]
    fn injury_summary_shows_bleed_countdown() {
        use crate::combat::injury::{make_wound, BleedState, InjurySheet};
        use crate::combat::mechanism::{DamageMechanism, WoundSeverity};
        let mut sheet = InjurySheet::default();
        let mut w = make_wound("w1", "neck", DamageMechanism::Cut, WoundSeverity::Deep, false);
        w.bleed = Some(BleedState {
            rate: 2,
            elapsed: 3,
            faint_at: None,
            lethal_at: 12,
        });
        sheet.apply_wound(w, 8);
        let line = sheet.summary_line();
        assert!(
            line.contains("3/12") && line.to_lowercase().contains("neck"),
            "got {line}"
        );
        sheet.unconscious = true;
        let faint = sheet.summary_line();
        assert!(
            faint.to_lowercase().contains("unconscious") && faint.contains("3/12"),
            "got {faint}"
        );
    }

    #[test]
    fn director_lines_include_rolls_and_pawn() {
        use crate::combat::{CombatEvent, RoundLog};
        let mut log = RoundLog {
            round: 1,
            events: vec![CombatEvent::Attack {
                attacker: "Goblin 1".into(),
                defender: "You".into(),
                weapon: "Knife".into(),
                hit: true,
                margin: 4,
                roll_d20: Some(14),
                attack_total: Some(16),
                defense_tn: Some(12),
                damage_roll: Some(5),
                damage_effective: Some(4),
                location: Some("Neck".into()),
                mechanism: Some("cut".into()),
                severity: Some("deep".into()),
                bleed_started: true,
                bleed_elapsed: Some(0),
                bleed_lethal_at: Some(12),
                silent: false,
                dual_wield_penalty: false,
            }],
        };
        let lines = log.director_lines();
        assert!(lines.iter().any(|l| l.starts_with("♟️") && l.contains("d20 14")));
        assert!(lines.iter().any(|l| l.contains("Bleed started")));
        assert!(lines.iter().any(|l| l.contains("Neck") || l.contains("neck")));
        let _ = &mut log;
    }

    #[tokio::test]
    async fn ambush_faint_wording_when_unconscious_bleed() {
        let mut game = TavernGame::new(Some(2));
        game.world.player.leave_warned = true;
        // Force a neck bleed faint path without relying on dice: seed injuries mid-leave via hook.
        // Pre-seed so first goblin swing + existing sheet can end unconscious.
        use crate::combat::injury::{make_wound, BleedState};
        use crate::combat::mechanism::{DamageMechanism, WoundSeverity};
        let mut w = make_wound("w_neck", "neck", DamageMechanism::Cut, WoundSeverity::Deep, false);
        w.bleed = Some(BleedState {
            rate: 3,
            elapsed: 11,
            faint_at: None,
            lethal_at: 12,
        });
        game.world.player.injuries.apply_wound(w, 4);
        game.world.player.injuries.unconscious = true;
        let events = game.handle_line("leave", None).await;
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::Ended(SceneEnd::BadEnding))));
        let joined = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(
            joined.contains("faint") || joined.contains("blood"),
            "expected faint/blood-loss wording, got {joined}"
        );
        assert!(
            !joined.contains("you die in the mud")
                || joined.contains("faint"),
            "must not prefer plain mud death when fainted: {joined}"
        );
    }

    #[tokio::test]
    async fn combat_director_then_narrator_order_with_fake_llm() {
        use hexbee_provider::FakeLlm;
        let mut game = TavernGame::new(Some(7));
        game.world.location = Location::Outside;
        game.world.player.dewr_scam_cleared = false;
        // Dewr fight path uses paint_combat_log_beat.
        let llm = FakeLlm::new([
            r#"{"line":"The knife flashes toward your ribs."}"#,
            r#"{"line":"You answer with a hard cut."}"#,
            r#"{"line":"The clash continues."}"#,
            r#"{"line":"Dust settles."}"#,
            r#"{"line":"More steel."}"#,
            r#"{"line":"Breath and blood."}"#,
            r#"{"line":"Another exchange."}"#,
            r#"{"line":"Still standing."}"#,
        ]);
        let events = game
            .handle_line("I attack Dewr", Some(&llm as &dyn hexbee_provider::LlmClient))
            .await;
        let narr: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        let first_pawn = narr.iter().position(|s| s.contains("♟️"));
        assert!(
            first_pawn.is_some(),
            "expected Director pawn lines in fight: {narr:?}"
        );
        let pawn = first_pawn.unwrap();
        // After the first Director line, the next Narrator feather must follow (paint_combat_log_beat).
        let paint_after = narr[pawn + 1..]
            .iter()
            .position(|s| s.starts_with("🪶") || s.contains("hard cut") || s.contains("answer"));
        assert!(
            paint_after.is_some(),
            "Narrator paint should follow Director in the exchange: {narr:?}"
        );
        assert!(
            narr[pawn].contains("d20") || narr[pawn].contains("attacks") || narr[pawn].contains("attack"),
            "Director line should surface rolls/attack: {}",
            narr[pawn]
        );
    }

    #[tokio::test]
    async fn impress_with_high_attr_and_seed() {
        let mut game = TavernGame::new(Some(99));
        game.world.location = Location::StorageRoom;
        game.world.player.aura_cleared = true;
        // Face build: Persuasion proficient, boost CHA for reliable success vs DC 16.
        game.world.player.build =
            crate::skills::CharacterBuild::from_preset(crate::skills::BuildPreset::Face);
        game.world.player.build.abilities.cha = 20; // +5 +2 prof = +7
        let mut won = false;
        for _ in 0..30 {
            game.handle_line(
                "impress dremis — I honor your wings and offer courage without insult",
                None,
            )
            .await;
            if game.world.player.has_amulet {
                won = true;
                break;
            }
        }
        assert!(won);
    }

    #[tokio::test]
    async fn food_and_sleep() {
        let mut game = TavernGame::new(Some(3));
        game.world.location = Location::Kitchen;
        let meal_ev = game.handle_line("buy food", None).await;
        assert_eq!(game.world.player.gold, 95);
        let meal = meal_ev
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !meal.to_lowercase().contains("hp") && !meal.to_lowercase().contains("hit point"),
            "meal must not mention HP: {meal}"
        );
        game.world.location = Location::Upstairs;
        let sleep_ev = game.handle_line("sleep", None).await;
        assert_eq!(game.world.player.gold, 70);
        let sleep = sleep_ev
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !sleep.to_lowercase().contains("hp") && !sleep.to_lowercase().contains("hit point"),
            "sleep must not mention HP: {sleep}"
        );
        assert!(
            game.world.player.injuries.is_healthy()
                || game.world.player.injuries.summary_line().contains("Scar")
                || game.world.player.injuries.summary_line().contains("Healthy"),
            "rest should leave condition stable: {}",
            game.world.player.injuries.summary_line()
        );
    }

    #[test]
    fn reconcile_legacy_hp_zero_marks_dead_and_over() {
        let mut game = TavernGame::new(Some(1));
        game.world.player.hp = 0;
        game.world.player.injuries = crate::combat::InjurySheet::default();
        game.world.scene_end = None;
        game.ended = None;
        game.reconcile_loaded_end();
        assert!(game.is_over(), "must be over before any turn");
        assert_eq!(game.ending(), Some(SceneEnd::Death));
        assert_eq!(game.world.scene_end.as_deref(), Some("death"));
        let cond = game.world.player.injuries.summary_line();
        assert!(
            cond.to_lowercase().contains("dead"),
            "footer condition must show Dead, got {cond}"
        );
    }

    #[test]
    fn reconcile_scene_end_bad_ending_unconscious() {
        let mut game = TavernGame::new(Some(1));
        game.world.scene_end = Some("bad_ending".into());
        game.world.player.injuries.unconscious = true;
        game.ended = None;
        game.reconcile_loaded_end();
        assert!(game.is_over());
        assert_eq!(game.ending(), Some(SceneEnd::BadEnding));
    }

    #[tokio::test]
    async fn epilogue_death_has_no_hp_string() {
        let mut game = TavernGame::new(Some(2));
        game.world.player.hp = 0;
        game.world.player.injuries = crate::combat::InjurySheet::default();
        // Don't reconcile — exercise handle_line epilogue path.
        let events = game.handle_line("look", None).await;
        let joined = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(
            !joined.contains("hit point") && !joined.contains("hit points"),
            "no HP prose: {joined}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::Ended(SceneEnd::Death))),
            "expected death end: {events:?}"
        );
        assert!(game.world.scene_end.as_deref() == Some("death"));
    }

    #[test]
    fn set_player_look_rejects_blank_keeps_nonempty() {
        let mut game = TavernGame::new(Some(1));
        // Career soft-save may carry a prior look — start from the blank sentinel.
        game.world.player.look = "an ordinary traveler".into();
        assert!(game.look_is_blank());
        game.set_player_look("a scarred dwarf with a crooked grin");
        assert!(!game.look_is_blank());
        assert!(game.player_look().contains("scarred dwarf"));
        game.set_player_look("   ");
        assert!(game.player_look().contains("scarred dwarf"));
    }

    #[tokio::test]
    async fn untargeted_hall_hello_is_sally() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("hello", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind scene main")
            )),
            "expected scene-main bind, got {events:?}"
        );
        assert!(
            text.contains("Sally") || text.contains("sally"),
            "hall hello should greet Sally, got {text}"
        );
        assert!(
            !text.contains("Nobody answers"),
            "must not ignore when Sally is main, got {text}"
        );
        assert_eq!(game.scene.last_talk, Some(NpcId::Sally));
    }

    #[tokio::test]
    async fn talk_groll_in_hall_sticks_focus() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("talk to groll", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Groll")
            )),
            "expected Groll dialogue, got {events:?}"
        );
        assert_eq!(game.scene.last_talk, Some(NpcId::Groll));
        // Untargeted follow-up should stick to Groll.
        let events = game.handle_line("what do you know", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Groll")
            )),
            "expected sticky Groll talk, got {events:?}"
        );
    }

    #[tokio::test]
    async fn outside_goblin_talk_is_dewr() {
        let mut game = TavernGame::new(Some(1));
        let events = game.handle_line("talk to the goblin", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Dewr")
            )),
            "goblin should canonicalize to Dewr, got {events:?}"
        );
        assert_eq!(game.scene.last_talk, Some(NpcId::Dewr));
    }

    #[tokio::test]
    async fn gobbo_slang_talk_is_dewr() {
        let mut game = TavernGame::new(Some(1));
        let events = game.handle_line("hey gobbo, what do you want?", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Dewr")
            )),
            "gobbo should resolve to Dewr, got {events:?}"
        );
        assert_eq!(game.scene.last_talk, Some(NpcId::Dewr));
    }

    #[test]
    fn scene_fingerprint_changes_when_dewr_dies() {
        let mut game = TavernGame::new(Some(1));
        let before = game.scene_fingerprint();
        game.world.dewr.alive = false;
        assert_ne!(before, game.scene_fingerprint());
    }

    #[test]
    fn status_line_includes_player_name() {
        let mut game = TavernGame::new(Some(1));
        game.set_player_name("Mira");
        let line = game.status_line();
        assert!(line.contains("Mira"), "got {line}");
        assert!(line.contains("Healthy") || line.contains("🩹"), "got {line}");
        assert!(!line.contains("HP"), "status must not show HP numbers: {line}");
        assert!(!line.contains("No injuries"), "got {line}");
        assert_eq!(
            game.status_line_for("Sally").contains("Sally"),
            true,
            "hot-seat name"
        );
    }

    #[test]
    fn pc_flavor_card_uses_condition_not_hp() {
        let mut game = TavernGame::new(Some(1));
        game.set_player_name("Mira");
        game.world.player.look = "a pretty elf with bright eyes".into();
        game.world.player.sex = crate::state::Sex::Female;
        let card = game.pc_flavor_card();
        assert!(card.contains("Mira"), "got {card}");
        assert!(card.contains("sex=female"), "got {card}");
        assert!(card.contains("pretty elf"), "got {card}");
        assert!(
            card.contains("Healthy")
                || card.to_lowercase().contains("wound")
                || card.to_lowercase().contains("bleed")
                || card.to_lowercase().contains("unconscious"),
            "got {card}"
        );
        assert!(!card.contains("HP"), "got {card}");
        assert!(!card.contains("STR "), "no ability dump: {card}");
    }

    #[test]
    fn view_card_player_and_sally() {
        let mut game = TavernGame::new(Some(1));
        game.set_player_name("Mira");
        game.world.player.look = "an intimidating orc".into();
        game.world.player.sex = crate::state::Sex::Male;
        let pc = game.view_card_dump("player");
        assert!(pc.contains("sex: male"), "got {pc}");
        assert!(pc.contains("intimidating orc"), "got {pc}");
        let sally = game.view_card_dump("sally");
        assert!(sally.contains("sex: female"), "got {sally}");
        assert!(sally.contains("description:"), "got {sally}");
        let miss = game.view_card_dump("nobody");
        assert!(miss.contains("No card"), "got {miss}");
    }

    #[tokio::test]
    async fn ambient_carter_is_talkable_in_hall() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.scene.register_ambient(
            Location::MainHall,
            vec![CharacterCard::ambient(
                "carter",
                "a tired carter",
                crate::state::Sex::Male,
                "weary",
                "A road-dusted carter nurses a mug.",
                "plain",
            )],
        );
        let events = game.handle_line("talk to the carter", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.to_lowercase().contains("carter") || text.contains("💬"),
            "expected ambient carter talk, got {text}"
        );
        assert_eq!(game.scene.last_talk_ambient.as_deref(), Some("carter"));
    }

    #[tokio::test]
    async fn look_seeds_ambient_without_llm() {
        let mut game = TavernGame::new(Some(2));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.handle_line("look", None).await;
        assert!(game.scene.has_ambient_seeded(Location::MainHall));
        assert!(!game.scene.ambient_here(Location::MainHall).is_empty());
    }

    #[tokio::test]
    async fn how_much_for_room_sally_is_store_voiced_by_sally() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("How much for a room, Sally?", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("25") || text.to_lowercase().contains("room"),
            "expected store room price, got {text}"
        );
        assert!(
            text.contains("💬") && (text.contains("Sally") || text.contains("🍺")),
            "vendor should voice the store quote, got {text}"
        );
        assert!(
            !text.contains("You check yourself") && !text.contains("Ways out"),
            "must not be sheet/exits, got {text}"
        );
    }

    #[tokio::test]
    async fn how_much_for_room_without_vendor_says_so() {
        let mut game = TavernGame::new(Some(1));
        assert_eq!(game.world.location, Location::Outside);
        let events = game.handle_line("How much for a room?", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.to_lowercase().contains("no vendor"),
            "expected no-vendor message, got {text}"
        );
    }

    #[tokio::test]
    async fn how_much_for_room_from_wrong_npc() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("How much for a room, Dewr?", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("isn't selling") || text.to_lowercase().contains("not selling"),
            "expected wrong-vendor message, got {text}"
        );
    }

    #[tokio::test]
    async fn query_inventory_reads_store() {
        let mut game = TavernGame::new(Some(1));
        let events = game.handle_line("inventory", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.to_lowercase().contains("knife")
                    || s.to_lowercase().contains("gold")
                    || s.to_lowercase().contains("carry")
            )),
            "expected inventory read, got {events:?}"
        );
    }

    #[tokio::test]
    async fn query_obvious_exits_reads_scene_not_sheet() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("What exits are obvious?", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("STR ") && !text.contains("You check yourself"),
            "expected scene read, got {text}"
        );
        assert!(
            text.contains("ways out") && text.contains("kitchen door"),
            "expected exit info, got {text}"
        );
    }

    #[tokio::test]
    async fn look_around_observe_surveys_and_lists_exits() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("Look around, observe the room.", None)
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("hearth") || text.contains("woodsmoke") || text.contains("clatter"),
            "look around lists noticeable, got {text}"
        );
        assert!(
            !text.contains("kitchen door"),
            "look around must not dump furniture/exits, got {text}"
        );
    }

    #[tokio::test]
    async fn anyone_around_is_query_not_talk_miss() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("Anyone around in this hall?", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Yes —") && s.contains("Sally")
            )),
            "expected presence answer, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 Talk —")
            )),
            "must not ask who for a room presence question, got {events:?}"
        );
    }

    #[tokio::test]
    async fn petting_the_kitty_writes_disposition() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.set_world_doc(WorldDoc::bundled());
        let _ = game.handle_line("I look for pets.", None).await;
        let events = game.handle_line("I pet the sleeping kitty.", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            game.soft.dispositions.score_toward("kitty", "pc") > 0
                || game.soft.get_entity("main_hall", "kitty").is_some(),
            "pet should leave a soft scar, soft={:?} text={text}",
            game.soft.dispositions.entries.keys().collect::<Vec<_>>()
        );
        assert!(
            text.contains("Success") && text.contains("warms to you"),
            "expected disposition Success banner, got {text}"
        );
        assert!(
            !text.contains("action check"),
            "soft pet must not look like a skill check, got {text}"
        );
        assert!(
            text.to_lowercase().contains("pet") || text.to_lowercase().contains("lean"),
            "expected creature reaction narration, got {text}"
        );
    }

    #[test]
    fn infer_action_outcome_prefers_outcome_detail() {
        let locked = vec![
            "soft_entity=kitty".into(),
            "disposition=2".into(),
            "outcome_detail=sleeping kitty warms to you (+2)".into(),
            "success=true".into(),
        ];
        let (ok, detail) = infer_action_outcome(&locked, "fallback").unwrap();
        assert!(ok);
        assert_eq!(detail, "sleeping kitty warms to you (+2)");
    }

    #[tokio::test]
    async fn breaking_a_stool_scars_the_save() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("I smash the stool.", None).await;
        let entity = game.soft.get_entity("main_hall", "stool_near_hearth");
        assert!(
            entity.is_some_and(|e| e.flags.iter().any(|f| f == "broken")),
            "expected broken stool entity, events={events:?}"
        );
        let label = game
            .soft
            .scenes
            .get("main_hall")
            .and_then(|s| s.interests.iter().find(|i| i.id == "stool_near_hearth"))
            .map(|i| i.label.clone())
            .unwrap_or_default();
        assert!(
            label.contains("broken"),
            "later looks should still see the scar via scene interest, label={label}"
        );
    }

    #[tokio::test]
    async fn look_at_broken_stool_paints_broken() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let _ = game.handle_line("I smash the stool.", None).await;
        let events = game.handle_line("look at the stool", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(
            text.contains("broken"),
            "examine after soft scar should paint broken state, got {text}"
        );
    }

    #[tokio::test]
    async fn paint_noticed_merges_and_rebinding_works() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::Upstairs;
        game.world.player.dewr_scam_cleared = true;
        game.ensure_soft_scene(None).await;
        // Simulate Narrator paint commit (ambient cast would consume FakeLlm first).
        crate::soft_play::merge_painted_notices(
            &mut game.soft,
            Location::Upstairs,
            &[
                crate::soft_play::PaintedNotice {
                    id: "nightstand".into(),
                    kind: hexbee_store::SoftInterestKind::Object,
                    label: "wooden nightstand".into(),
                },
                crate::soft_play::PaintedNotice {
                    id: "journal".into(),
                    kind: hexbee_store::SoftInterestKind::Object,
                    label: "leather journal".into(),
                },
            ],
        );
        let scene = game.soft.scenes.get("upstairs").expect("upstairs soft");
        assert!(
            crate::soft_play::find_interest(scene, "journal").is_some(),
            "journal must persist after paint, interests={:?}",
            scene.interests
        );
        let inv_before = game.world.player.gold;
        let career_inv_before = game.career.inventory.len();
        let events = game.handle_line("take the journal", None).await;
        assert_eq!(game.world.player.gold, inv_before, "no loot from soft take");
        assert_eq!(
            game.career.inventory.len(),
            career_inv_before,
            "soft take must not add inventory"
        );
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.to_lowercase().contains("stay")
                || text.to_lowercase().contains("leave")
                || text.to_lowercase().contains("put"),
            "expected take deny flavor, got {text}"
        );
        let break_events = game.handle_line("smash the nightstand", None).await;
        assert!(
            game.soft
                .get_entity("upstairs", "nightstand")
                .is_some_and(|e| e.flags.iter().any(|f| f == "broken")),
            "expected broken nightstand, events={break_events:?}"
        );
    }

    #[tokio::test]
    async fn grab_stool_wields_without_inventory() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.ensure_soft_scene(None).await;
        let gold = game.world.player.gold;
        let inv = game.career.inventory.len();
        let events = game.handle_line("grab the stool", None).await;
        let wield = game.world.player.soft_wield.as_ref().expect("soft_wield");
        assert_eq!(wield.weapon, Weapon::ImprovisedBlunt);
        assert!(wield.interest_id.contains("stool") || wield.label.contains("stool"));
        assert_eq!(game.world.player.gold, gold);
        assert_eq!(game.career.inventory.len(), inv);
        let uses = game
            .soft
            .get_entity(&wield.scene, &wield.interest_id)
            .and_then(crate::soft_play::entity_uses);
        assert_eq!(uses, Some(2), "blunt starts with 2 uses, events={events:?}");
    }

    #[tokio::test]
    async fn leave_room_drops_soft_wield_keeps_uses() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.ensure_soft_scene(None).await;
        let _ = game.handle_line("grab the stool", None).await;
        let wield = game.world.player.soft_wield.clone().expect("wield");
        let uses_before = crate::soft_play::entity_uses(
            game.soft
                .get_entity(&wield.scene, &wield.interest_id)
                .unwrap(),
        );
        let _ = game.go_to(Location::Kitchen, "go to kitchen", None).await;
        assert!(game.world.player.soft_wield.is_none(), "dropped on leave");
        let entity = game
            .soft
            .get_entity(&wield.scene, &wield.interest_id)
            .expect("entity remains in hall");
        assert!(!entity.flags.iter().any(|f| f == "wielded"));
        assert_eq!(crate::soft_play::entity_uses(entity), uses_before);
    }

    #[tokio::test]
    async fn soft_wield_fight_spends_uses_then_breaks() {
        let mut game = TavernGame::new(Some(42));
        game.world.location = Location::Outside;
        game.ensure_soft_scene(None).await;
        // Seed a stool outside for improvised use.
        crate::soft_play::merge_painted_notices(
            &mut game.soft,
            Location::Outside,
            &[crate::soft_play::PaintedNotice {
                id: "street_stool".into(),
                kind: hexbee_store::SoftInterestKind::Object,
                label: "wooden stool".into(),
            }],
        );
        let _ = game.handle_line("grab the stool", None).await;
        assert!(game.world.player.soft_wield.is_some());
        let _ = game
            .fight(Some(NpcId::Dewr), "I smash Dewr with the stool", None)
            .await;
        let uses = game
            .soft
            .get_entity("outside", "street_stool")
            .and_then(crate::soft_play::entity_uses);
        assert_eq!(uses, Some(1), "one use spent");
        assert!(game.world.player.soft_wield.is_some(), "still wielding");
        let _ = game
            .fight(Some(NpcId::Dewr), "I hit Dewr with the stool again", None)
            .await;
        let entity = game.soft.get_entity("outside", "street_stool").unwrap();
        assert!(
            crate::soft_play::entity_is_broken(entity),
            "broke on second use"
        );
        assert!(game.world.player.soft_wield.is_none());
        // Cannot re-wield broken.
        let events = game.handle_line("grab the stool", None).await;
        assert!(game.world.player.soft_wield.is_none());
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            text.to_lowercase().contains("ruin")
                || text.to_lowercase().contains("useless")
                || text.to_lowercase().contains("broken")
                || text.to_lowercase().contains("won't"),
            "expected wield deny, got {text}"
        );
    }

    #[tokio::test]
    async fn narrate_here_commits_noticed_from_paint() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::Upstairs;
        game.world.player.dewr_scam_cleared = true;
        game.ensure_soft_scene(None).await;
        game.scene.mark_ambient_seeded(Location::Upstairs);
        let llm = FakeLlm::new([
            r#"{"line":"Dust motes hang over a wooden nightstand topped by a leather journal.","noticed":[{"id":"nightstand","kind":"object","label":"wooden nightstand"},{"id":"journal","kind":"object","label":"leather journal"}]}"#,
        ]);
        let _ = game
            .narrate_here(Some(&llm as &dyn LlmClient), Some("look around"))
            .await;
        let scene = game.soft.scenes.get("upstairs").expect("upstairs soft");
        assert!(
            crate::soft_play::find_interest(scene, "journal").is_some(),
            "paint noticed must merge, interests={:?}",
            scene.interests
        );
    }

    #[tokio::test]
    async fn stairs_from_the_hall_arrive_upstairs() {
        for line in ["Go up the stairs", "Move up the stairs"] {
            let mut game = TavernGame::new(Some(1));
            game.world.location = Location::MainHall;
            game.world.player.dewr_scam_cleared = true;
            let events = game.handle_line(line, None).await;
            assert_eq!(game.world.location, Location::Upstairs, "{line}");
            let text = events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::Narration(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("stairs") || text.to_lowercase().contains("upstairs"),
                "arrival should describe the climb, got {text}"
            );
            assert!(
                game.take_arrival_narrated(),
                "{line} should mark the arrival told"
            );
        }
    }

    #[tokio::test]
    async fn stairs_from_upstairs_arrive_in_hall() {
        for line in ["Go down stairs.", "go down the stairs"] {
            let mut game = TavernGame::new(Some(1));
            game.world.location = Location::Upstairs;
            game.world.player.dewr_scam_cleared = true;
            let _events = game.handle_line(line, None).await;
            assert_eq!(game.world.location, Location::MainHall, "{line}");
            assert!(
                game.take_arrival_narrated(),
                "{line} should mark the arrival told"
            );
        }
    }

    #[tokio::test]
    async fn unknown_destination_stays_and_lists_exits() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("Go to the moon", None).await;
        assert_eq!(game.world.location, Location::MainHall);
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("stairs up"), "got {text}");
        assert!(text.contains("kitchen door"), "got {text}");
        assert!(!game.take_arrival_narrated());
    }

    #[tokio::test]
    async fn go_kitchen_from_hall_works() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let _ = game.handle_line("go to the kitchen", None).await;
        assert_eq!(game.world.location, Location::Kitchen);
    }

    #[tokio::test]
    async fn go_without_location_tag_still_resolves_travel() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::Upstairs;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .apply_action(
                PlayerAction::Unknown("go".into()),
                "Go down stairs.",
                None,
            )
            .await;
        assert_eq!(game.world.location, Location::MainHall);
        assert!(game.take_arrival_narrated());
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(
            !text.contains("chambermaid") && !text.contains("you stay"),
            "unresolved go must travel, not re-paint the old room: {text}"
        );
        assert!(
            text.contains("hall") || text.contains("stairs") || text.contains("descend"),
            "expected hall arrival, got {text}"
        );
    }

    #[tokio::test]
    async fn go_marks_arrival_so_shell_does_not_repaint() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let first = game.handle_line("go to the kitchen", None).await;
        assert_eq!(game.world.location, Location::Kitchen);
        assert!(
            game.arrival_narrated,
            "go_to must claim the arrival before the shell runs"
        );
        let told = game.take_arrival_narrated();
        assert!(told);
        assert!(!game.arrival_narrated);
        let first_text = first
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            first_text.to_lowercase().contains("kitchen"),
            "turn must already paint the destination, got {first_text}"
        );
    }

    #[tokio::test]
    async fn stay_put_does_not_repaint_the_room() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::Upstairs;
        game.world.player.dewr_scam_cleared = true;
        let llm = FakeLlm::new([
            r#"{"line":"The chambermaid pauses by the linen closet in the upstairs hall."}"#,
        ]);
        let events = game
            .stay_put("Go to the moon", Some(&llm as &dyn LlmClient))
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("You stay"), "got {text}");
        assert!(
            !text.to_lowercase().contains("chambermaid"),
            "failed travel must not re-paint ambient: {text}"
        );
    }

    #[tokio::test]
    async fn impossible_charm_outside_is_talk_miss_not_act() {
        let mut game = TavernGame::new(Some(1));
        assert_eq!(game.world.location, Location::Outside);
        let gold = game.world.player.gold;
        let events = game.handle_line("charm sally", None).await;
        assert_eq!(game.world.player.gold, gold);
        assert!(!game.world.player.sally_charmed);
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 Talk —") && s.contains("isn't here")
            )),
            "expected talk miss, got {events:?}"
        );
    }

    #[tokio::test]
    async fn natural_persuasion_runs_check_then_npc_reply() {
        let llm = hexbee_provider::FakeLlm::new([r#"{"line":"*sighs* \"…remember this word.\""}"#]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line(
                "say to groll: surely you know a word for the hidden door?",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::Narration(s) if s.contains("🎲"))),
            "expected skill roll, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🐉 Groll:") || s.contains("🐉 groll:") || s.contains("Groll:")
            )),
            "expected NPC reply after check, got {events:?}"
        );
    }

    #[tokio::test]
    async fn blue_pants_is_banter_only() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("say to groll: my pants are blue", None)
            .await;
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::Narration(s) if s.contains("🎲"))),
            "banter must not roll, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🐉 Groll:") || s.contains("🐉 groll:") || s.contains("Groll:")
            )),
            "expected NPC banter, got {events:?}"
        );
    }

    #[tokio::test]
    async fn talk_npc_replies_without_player_echo() {
        let llm = hexbee_provider::FakeLlm::new([
            r#"{"line":"*grins* \"Well hello there, traveler.\""}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line(
                "say to sally: I like your apron",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 You:")
            )),
            "must not echo player line, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🍺 Sally:") || s.contains("🍺 sally:") || (s.contains("Sally:") && s.contains("💬"))
            )),
            "expected NPC reply, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("❌ Failure") || s.contains("❌ Blocked")
            )),
            "talk must not show failure/blocked, got {events:?}"
        );
    }

    #[tokio::test]
    async fn clarify_kernel_word_asks_before_command() {
        let mut game = TavernGame::new(Some(1));
        let events = game.handle_line("I yell options at the goblin", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("❓") && s.contains('1')
            )),
            "expected numbered clarify, got {events:?}"
        );
        assert!(game.pending_clarify.is_some());
    }

    #[tokio::test]
    async fn shrug_after_clarify_commits_flavor_not_second_ask() {
        let mut game = TavernGame::new(Some(1));
        game.handle_line("I yell options at the goblin", None).await;
        let events = game.handle_line("whatever", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("👺 Dewr:") || s.contains("💬 Talk —")
            )),
            "expected flavor talk after shrug, got {events:?}"
        );
        assert!(game.pending_clarify.is_none());
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("❓")
            )),
            "must not chain clarify prompts"
        );
    }

    #[tokio::test]
    async fn talk_crowded_hello_binds_scene_main() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("hello", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind scene main")
            )),
            "crowded hello binds scene main, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Sally") || s.contains("sally")
            )),
            "expected Sally talk, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Who are you speaking to")
            )),
            "undirected hello must not quiz for a name, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Nobody answers")
            )),
            "must not ignore when main is present, got {events:?}"
        );
    }

    #[tokio::test]
    async fn opaque_command_says_does_not_understand() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        for cmd in ["ls", "cash"] {
            let events = game.handle_line(cmd, None).await;
            let text = events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::Narration(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("doesn't understand"),
                "expected unknown reply for {cmd}, got {text}"
            );
            assert!(
                !text.contains("Nobody answers"),
                "opaque must not be ignore beat, got {text}"
            );
            assert!(
                !text.contains("— round —"),
                "opaque must not spend/close round, got {text}"
            );
            assert!(
                !text.contains('💬'),
                "opaque must not summon NPC speech, got {text}"
            );
            assert!(!game.line_spends_turn(cmd), "{cmd} must not spend the seat");
        }
    }

    #[tokio::test]
    async fn multi_move_asks_one_command_per_turn() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("look at groll and talk to sally", None)
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("one command per turn"),
            "expected one-command reply, got {text}"
        );
        assert!(
            !text.contains("doesn't understand"),
            "multi-move must not reuse opaque wording, got {text}"
        );
        assert!(
            !text.contains('💬') && !text.contains("Sally:") && !text.contains("Groll"),
            "must not run either clause, got {text}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::Debug(s) if s.contains("Multi-move"))),
            "expected multi-move debug, got {events:?}"
        );
        assert!(!game.line_spends_turn("look at groll and talk to sally"));
    }

    #[tokio::test]
    async fn single_moves_still_run_after_multi_move_gate() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let look = game.handle_line("look", None).await;
        let look_text = look
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !look_text.contains("one command per turn"),
            "bare look must pass, got {look_text}"
        );
        let talk = game.handle_line("talk to the cloaked figure", None).await;
        let talk_text = talk
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            talk_text.contains("Groll") || talk_text.contains('🐉'),
            "single epithet talk must still bind, got {talk_text}"
        );
        assert!(!talk_text.contains("one command per turn"));
    }

    #[tokio::test]
    async fn spending_talk_round_is_narrator_not_groll_speech() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.player.has_password = false;
        // Exercise paint via module-shaped spend: handle_line alone does not close rounds.
        let events = game.handle_line("say to sally: nice apron", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Sally:") || s.contains("sally:")
            )),
            "expected Sally Actor line, got {events:?}"
        );
        assert!(
            events.iter().all(|e| match e {
                GameEvent::Narration(s) => !s.contains("— round —"),
                _ => true,
            }),
            "game.handle_line does not close rounds; module does"
        );
    }

    #[tokio::test]
    async fn contested_fail_still_emits_npc_line() {
        let llm = hexbee_provider::FakeLlm::new([
            r#"{"line":"*polite smile* \"Sweet talk won't pay the rent.\""}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        // Dump CHA and drop Persuasion so charm fails even on a high roll.
        game.world.player.build.abilities.cha = 1;
        game.world.player.build.skills.clear();
        let events = game
            .handle_line(
                "charm sally with my winning smile",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🎲") && s.contains("❌")
            )),
            "expected failed check report, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🍺 Sally:") || s.contains("Sally:")
            )),
            "fail must still get Actor line, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 Talk —")
            )),
            "rolled fail is not a talk miss, got {events:?}"
        );
    }

    #[tokio::test]
    async fn pronoun_selector_sticks_after_sally() {
        let llm = hexbee_provider::FakeLlm::new([
            r#"{"line":"*winks* \"Thanks, traveler.\""}"#,
            r#"{"line":"*grins* \"Glad the stew hits the spot.\""}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let _ = game
            .handle_line(
                "say to sally: nice apron",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            matches!(
                game.scene.talk_selector.as_ref().map(|s| &s.focus),
                Some(TalkFocus::Quest(NpcId::Sally))
            ),
            "selector should be Sally, got {:?}",
            game.scene.talk_selector
        );
        let events = game
            .handle_line(
                "tell her the stew's good",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🍺 Sally:") || s.contains("Sally:")
            )),
            "pronoun should keep Sally, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Nobody answers") || s.contains("Who are you")
            )),
            "must not ignore or quiz, got {events:?}"
        );
    }

    #[tokio::test]
    async fn talk_mode_with_social_flag_still_gets_npc_reply() {
        let llm = hexbee_provider::FakeLlm::new([r#"{"line":"*nods* \"Sure thing, hon.\""}"#]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let purpose = crate::organs::PurposeResult {
            mode: crate::rules::TurnMode::Talk,
            targets: vec!["sally".into()],
            summary: Some("chat".into()),
            action_hint: Some("talk".into()),
            social_act: true,
            confidence: None,
        };
        let events = game
            .handle_talk(
                "hey sally, nice night",
                &purpose,
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🍺 Sally:") || s.contains("🍺 sally:") || (s.contains("Sally:") && s.contains("💬"))
            )),
            "talk mode should still invoke Actor, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🎲") || s.contains("❌ Failure")
            )),
            "plain talk must not roll or fail, got {events:?}"
        );
    }

    #[tokio::test]
    async fn talk_keeps_targeted_npc_reply() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let line = "say to sally: I like your apron";
        let events = game.handle_line(line, None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🍺 Sally:") || s.contains("🍺 sally:") || (s.contains("Sally:") && s.contains("💬"))
            )),
            "expected Sally reply, got {events:?}"
        );
    }

    #[tokio::test]
    async fn check_report_is_d20_plus_attr() {
        let mut game = TavernGame::new(Some(1));
        let events = game
            .handle_line(
                "I draw my knife to intimidate the goblin — move aside or else",
                None,
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🎲") && s.contains("d20") && s.contains("Intimidation")
            )),
            "expected d20+skill report, got {events:?}"
        );
    }

    #[tokio::test]
    async fn query_sheet_shows_fivee_abilities() {
        let mut game = TavernGame::new(Some(1));
        game.world.player.build =
            crate::skills::CharacterBuild::from_preset(crate::skills::BuildPreset::Face);
        let events = game.handle_line("sheet", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("STR"), "got {text}");
        assert!(text.contains("CHA"), "got {text}");
        assert!(
            text.contains("Persuasion") || text.contains("Proficient"),
            "got {text}"
        );
    }

    #[tokio::test]
    async fn talk_miss_without_actor_reply() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("talk to dremis", None).await;
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 You:")
            )),
            "must not echo player line, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 Talk —") && s.contains("isn't here")
            )),
            "expected talk miss (not a skill failure), got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("💬 Dremis:") || s.contains("🎲")
            )),
            "Actor must not run when target absent, got {events:?}"
        );
    }

    #[tokio::test]
    async fn contested_block_is_static_no_dice() {
        let mut game = TavernGame::new(Some(1));
        assert_eq!(game.world.location, Location::Outside);
        let events = game.handle_line("charm sally", None).await;
        assert!(
            events.iter().all(|e| match e {
                GameEvent::Narration(s) => !s.contains("🎲"),
                _ => true,
            }),
            "blocked check must not roll, got {events:?}"
        );
    }

    #[tokio::test]
    async fn screenshot_bind_failures_in_main_hall() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;

        let sit = game.handle_line("Take a seat.", None).await;
        assert!(
            sit.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶") && s.contains("seat")
            )),
            "sit should narrate, not talk bind, got {sit:?}"
        );
        assert!(
            !sit.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Who are you speaking to")
            )),
            "sit must not hit talk bind, got {sit:?}"
        );

        let roster_before = game.present_roster_lines().join("\n");
        assert!(
            roster_before.contains("kitty"),
            "soft scene creatures belong on Present once the room is seeded, got {roster_before}"
        );
        assert!(
            !roster_before.contains("kitchen door"),
            "furniture stays off sticky Present, got {roster_before}"
        );

        let animals = game
            .handle_line("Are there any animals in the Tavern?", None)
            .await;
        let animal_text = animals
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            animal_text.to_lowercase().contains("kitty"),
            "asking about animals should answer from the creature note, got {animal_text}"
        );
        assert!(
            !animal_text.contains("Ways out"),
            "a creature question must not dump the room, got {animal_text}"
        );

        let pet_kitty = game.handle_line("I pet the sleeping kitty.", None).await;
        assert!(
            pet_kitty.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶")
            )),
            "Present kitty must be pettable, got {pet_kitty:?}"
        );
        assert!(
            !pet_kitty.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("There is no")
            )),
            "must not miss a Present creature, got {pet_kitty:?}"
        );
    }

    #[tokio::test]
    async fn soft_flag_sally_hum_on_watch() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;

        let roster_before = game.present_roster_lines().join("\n");
        assert!(
            !roster_before.to_lowercase().contains("hum"),
            "Sally's hum stays hidden until observed, got {roster_before}"
        );

        let watch = game.handle_line("I watch Sally.", None).await;
        assert!(
            watch.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶")
                    && s.to_lowercase().contains("hum")
            )),
            "watch should discover Sally's soft detail, got {watch:?}"
        );

        let roster = game.present_roster_lines().join("\n");
        assert!(
            roster.to_lowercase().contains("hum"),
            "observed soft detail may appear in Present, got {roster}"
        );
    }

    #[tokio::test]
    async fn soft_flag_kitchen_cook_on_look_for() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::Kitchen;

        let roster_before = game.present_roster_lines().join("\n");
        assert!(
            !roster_before.to_lowercase().contains("cook"),
            "kitchen cook stays hidden until observed, got {roster_before}"
        );

        let look = game.handle_line("I look for the cook.", None).await;
        assert!(
            look.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶")
                    && s.to_lowercase().contains("goblin")
            )),
            "look-for should discover kitchen cook soft flag, got {look:?}"
        );

        let roster = game.present_roster_lines().join("\n");
        assert!(
            roster.to_lowercase().contains("cook"),
            "observed soft detail may appear in Present, got {roster}"
        );
    }

    #[test]
    fn look_grants_no_exp_talk_drains_pool() {
        let mut game = TavernGame::new(Some(1));
        game.characters_dir =
            std::env::temp_dir().join(format!("hexbee_prog_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&game.characters_dir);
        game.career = crate::progress::PlayerCareer::default();
        game.world.exp_spent = crate::progress::ExpSpentLedger::default();
        game.sync_player_from_career();
        let notes = game.grant_progress(
            crate::progress::ProgressVerb::Look,
            "dewr",
            true,
            true,
            Some("srd:intimidation"),
        );
        assert!(notes.is_empty());
        assert_eq!(game.career.xp, 0);
        let notes = game.grant_progress(
            crate::progress::ProgressVerb::Talk,
            "dewr",
            true,
            true,
            Some("srd:intimidation"),
        );
        assert_eq!(game.career.xp, 2);
        assert!(game.world.exp_spent.spent.get("dewr").copied().unwrap_or(0) >= 2);
        let _ = notes;
        // Portable: reload career from disk.
        let loaded = crate::progress::PlayerCareer::load_or_default(&game.characters_dir, "pc");
        assert_eq!(loaded.xp, 2);
    }

    #[tokio::test]
    async fn talk_to_dragon_newt_reaches_groll() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("talk to the dragon newt", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Groll") || text.contains('🐉'),
            "expected Groll to speak, got {text}"
        );
        assert!(
            !text.contains("🍺 Sally:") && !text.contains("Sally:"),
            "must not pick Sally, got {text}"
        );
        assert!(
            !text.to_lowercase().contains("bored goblin"),
            "quest talk must not jostle, got {text}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind groll")
                    || s.contains("SceneBind talk → groll")
            )),
            "expected talk/SceneBind debug, got {events:?}"
        );
    }

    #[tokio::test]
    async fn scene_bind_fakellm_talk_cloaked_figure() {
        let llm = FakeLlm::new([
            r#"{"action":"talk","target":"groll","confidence":0.95}"#,
            r#"{"line":"*hood shifts* \"…\""}"#,
            r#"{"line":"*hood shifts* \"…\""}"#,
            r#"{"line":"*hood shifts* \"…\""}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("talk to the cloaked figure", Some(&llm))
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("SceneBind talk → groll")
            )),
            "expected SceneBind debug, got {events:?}"
        );
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Groll") || text.contains('🐉'),
            "expected Groll, got {text}"
        );
    }

    #[tokio::test]
    async fn scene_bind_fakellm_look_dragon_newt() {
        let llm = FakeLlm::new([
            r#"{"action":"look","target":"groll","confidence":0.9}"#,
            r#"{"action":"look","target":"groll","confidence":0.9}"#,
            r#"{"action":"look","target":"groll","confidence":0.9}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("look at the dragon newt", Some(&llm))
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("SceneBind look → groll")
            )),
            "expected SceneBind look debug, got {events:?}"
        );
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Groll") || text.to_lowercase().contains("dragon-newt"),
            "expected Groll card, got {text}"
        );
        assert!(
            !text.contains("Ways out"),
            "must not dump room survey, got {text}"
        );
    }

    #[tokio::test]
    async fn bare_look_skips_scene_bind() {
        // Empty FakeLlm: SceneBind would fail if called.
        let llm = FakeLlm::new(Vec::<String>::new());
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("look", Some(&llm)).await;
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.starts_with("SceneBind ")
            )),
            "bare look must not call SceneBind, got {events:?}"
        );
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Ways out") || text.to_lowercase().contains("hall"),
            "expected room survey, got {text}"
        );
    }

    #[tokio::test]
    async fn talk_to_cloaked_figure_reaches_groll() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("talk to the cloaked figure", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Groll") || text.contains('🐉'),
            "expected Groll via epithet, got {text}"
        );
        assert!(
            text.contains('🎭') && text.contains('💬'),
            "bare talk should show player then NPC beats, got {text}"
        );
    }

    #[tokio::test]
    async fn say_to_uses_authored_speech_no_pc_invent() {
        let llm = FakeLlm::new([
            // NPC only — must not invent PC speech.
            r#"{"line":"*hood tilts* \"…\""}"#,
            r#"{"line":"*hood tilts* \"…\""}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line(
                "say to groll: please talk to me",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("PC authored speech")
            )),
            "expected authored PC debug, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("PC Actor invent")
            )),
            "must not invent PC speech when authored, got {events:?}"
        );
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("please talk to me"),
            "player beat must use typed speech, got {text}"
        );
        // Groll must not simply echo the player line as his only speech.
        let groll_bits: Vec<_> = text
            .lines()
            .filter(|l| l.contains('🐉') || l.contains("Groll:"))
            .collect();
        assert!(!groll_bits.is_empty(), "expected Groll reply, got {text}");
        assert!(
            groll_bits.iter().all(|l| !l.contains("please talk to me")),
            "Groll must not echo player speech, got {text}"
        );
    }

    #[tokio::test]
    async fn bare_talk_invents_pc_then_npc() {
        let llm = FakeLlm::new([
            r#"{"line":"Got a second?"}"#,
            r#"{"line":"*cloak shifts* \"What.\""}"#,
            r#"{"line":"*cloak shifts* \"What.\""}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line(
                "talk to groll",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("PC Actor invent")
            )),
            "bare talk invents PC line, got {events:?}"
        );
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains('🎭') && (text.contains('🐉') || text.contains("Groll")),
            "expected player then Groll beats, got {text}"
        );
        assert!(
            !text
                .lines()
                .any(|l| (l.contains('🐉') || l.contains("Groll:"))
                    && l.to_lowercase().contains("talk to groll")),
            "NPC must not speak the raw command, got {text}"
        );
    }

    #[tokio::test]
    async fn directed_unknown_epithet_is_talk_miss() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("talk to the purple emperor", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Talk —") || text.to_lowercase().contains("no one"),
            "expected talk miss, got {text}"
        );
        assert!(
            !text.contains('💬') || text.contains("Talk —"),
            "must not invent Director speaker dialogue alone, got {text}"
        );
        assert!(
            !text.to_lowercase().contains("bored goblin"),
            "miss must not jostle, got {text}"
        );
    }

    #[tokio::test]
    async fn question_to_npc_is_talk_not_presence() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("say to groll: please talk to me?", None)
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("is here."),
            "question to NPC must not become presence Ask, got {text}"
        );
        assert!(
            text.contains("Groll") || text.contains('🐉'),
            "expected Groll talk, got {text}"
        );
        assert!(
            text.contains('🎭') || text.contains("please talk to me"),
            "expected talk beats, got {text}"
        );
    }

    #[tokio::test]
    async fn nameless_question_sticks_to_last_subject() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let _ = game.handle_line("talk to groll", None).await;
        assert_eq!(game.scene.last_talk, Some(NpcId::Groll));
        let events = game
            .handle_line("can you tell me about the door?", None)
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("Sally is here"),
            "sticky follow-up must not become Sally presence, got {text}"
        );
        assert!(
            !text.contains("is here."),
            "sticky question must stay Talk, got {text}"
        );
        assert!(
            text.contains("Groll") || text.contains('🐉'),
            "expected sticky Groll talk, got {text}"
        );
        assert_eq!(game.scene.last_talk, Some(NpcId::Groll));
    }

    #[tokio::test]
    async fn unnamed_followup_stays_with_groll_not_sally() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let _ = game.handle_line("talk to groll", None).await;
        assert_eq!(game.scene.last_talk, Some(NpcId::Groll));
        let events = game.handle_line("hello", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind previous")
            )),
            "unnamed follow-up should stay on the previous character, got {events:?}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind scene main")
            )),
            "must not fall through to Sally the greeter, got {events:?}"
        );
        assert!(
            text.contains("Groll") || text.contains('🐉'),
            "expected Groll, got {text}"
        );
        assert_eq!(game.scene.last_talk, Some(NpcId::Groll));
    }

    #[tokio::test]
    async fn groll_banter_hints_explore_and_rebuffs() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("talk to groll", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.to_lowercase().contains("worth my ears")
                || text.to_lowercase().contains("something worth"),
            "expected explore hint, got {text}"
        );
        assert!(
            !text.contains("Move along"),
            "bare Move along is retired, got {text}"
        );
        assert!(
            game.world.player.groll_rebuffed,
            "banter should rebuff Groll for spotlight lead"
        );
        assert!(
            crate::scene::SceneCoordinator::spotlight(&game.world).contains("panel"),
            "after rebuff, spotlight should point at the panel"
        );
    }

    #[tokio::test]
    async fn go_storage_sets_noticed_storage_seal() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let _ = game.handle_line("go storage", None).await;
        assert!(
            game.world.player.noticed_storage_seal,
            "blocked storage travel should notice the seal"
        );
        assert_eq!(game.world.location, Location::MainHall);
    }

    #[tokio::test]
    async fn look_at_panel_sets_noticed_storage_seal() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("look at the panel", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            game.world.player.noticed_storage_seal,
            "looking at the panel should notice the seal, got {text}"
        );
        assert!(
            text.to_lowercase().contains("seal"),
            "look should name the seal, got {text}"
        );
        assert!(
            text.to_lowercase().contains("unbroken"),
            "sealed look should say unbroken, got {text}"
        );
        assert!(
            !game.world.player.storage_seal_broken,
            "look alone must not break the seal"
        );
        assert!(
            !text.to_lowercase().contains("something you do not have"),
            "look should not coach the quest, got {text}"
        );
        assert!(
            text.contains('🪶') || text.starts_with("🪶"),
            "offline examine uses Narrator fallback feather, got {text}"
        );
    }

    #[tokio::test]
    async fn look_at_panel_after_seal_broken_names_open_seam() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.player.has_password = true;
        game.world.player.storage_seal_broken = true;
        let events = game.handle_line("look at the panel", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(
            text.contains("broken") || text.contains("ajar"),
            "open seal look should name broken/ajar state, got {text}"
        );
        assert!(
            !text.contains("unbroken"),
            "open seal must not still say unbroken, got {text}"
        );
    }

    #[tokio::test]
    async fn press_panel_with_password_opens_storage() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.player.has_password = true;
        let _ = game
            .handle_line("I press on the panel on the wall.", None)
            .await;
        assert!(
            game.world.player.storage_seal_broken,
            "password press should break the seal"
        );
        assert_eq!(
            game.world.location,
            Location::StorageRoom,
            "password press should yield into storage"
        );
    }

    #[tokio::test]
    async fn go_storage_with_password_breaks_seal() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.player.has_password = true;
        let _ = game.handle_line("go storage", None).await;
        assert_eq!(game.world.location, Location::StorageRoom);
        assert!(
            game.world.player.storage_seal_broken,
            "entering storage with the word should break the seal"
        );
    }

    #[tokio::test]
    async fn look_at_panel_uses_narrator_paint_when_llm_present() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.scene.mark_ambient_seeded(Location::MainHall);
        let llm = FakeLlm::new([
            r#"{"line":"Wax and iron catch the light — a seal pressed into the proud panel seam.","noticed":[]}"#,
        ]);
        let events = game
            .handle_line("look at the panel", Some(&llm as &dyn LlmClient))
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            game.world.player.noticed_storage_seal,
            "LLM look still notices the seal, got {text}"
        );
        assert!(
            text.to_lowercase().contains("seal") || text.to_lowercase().contains("wax"),
            "expected painted panel detail, got {text}"
        );
    }

    #[tokio::test]
    async fn press_panel_is_act_not_talk_to_sally() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.scene.note_talk(&TalkFocus::Quest(NpcId::Sally));
        let events = game
            .handle_line("I press on the panel on the wall.", None)
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            game.world.player.noticed_storage_seal,
            "pressing the panel should notice the seal, got {text}"
        );
        assert!(
            text.to_lowercase().contains("seal"),
            "expected the panel seal, got {text}"
        );
        assert!(
            !text.contains("Sally:") && !text.contains("Welcome in"),
            "press must not become talk to Sally, got {text}"
        );
    }

    #[tokio::test]
    async fn star_press_is_action_and_quotes_are_dialog() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let starred = game
            .handle_line("*press on the panel on the wall*", None)
            .await;
        let star_text = starred
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            game.world.player.noticed_storage_seal,
            "starred press is an action, got {star_text}"
        );
        assert!(
            !star_text.contains("Sally:"),
            "starred press must not become dialog, got {star_text}"
        );

        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let quoted = game
            .handle_line("\"I press on the panel on the wall.\"", None)
            .await;
        let quote_text = quoted
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !game.world.player.noticed_storage_seal,
            "quoted press is dialog, not the panel action, got {quote_text}"
        );
        assert!(
            quote_text.contains("Sally") || quote_text.contains('🍺'),
            "quoted line should be spoken, got {quote_text}"
        );
    }

    #[tokio::test]
    async fn talk_to_kitty_stays_creature_not_sally() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        // Prior Sally sticky must not steal.
        game.scene.note_talk(&TalkFocus::Quest(NpcId::Sally));
        let events = game.handle_line("talk to the kitty", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let joined = events
            .iter()
            .map(|e| match e {
                GameEvent::Narration(s) | GameEvent::Debug(s) => s.as_str(),
                _ => "",
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.to_lowercase().contains("sally")
                || text.to_lowercase().contains("stirs")
                || text.to_lowercase().contains("kitty"),
            "kitty talk must not become Sally banter, got {text}"
        );
        assert!(
            joined.contains("kitty")
                || text.to_lowercase().contains("stirs")
                || text.to_lowercase().contains("doesn't speak")
                || text.to_lowercase().contains("does not speak"),
            "expected creature talk path, got {joined}"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind sally")
            )),
            "must not bind Sally, got {events:?}"
        );
    }

    #[tokio::test]
    async fn after_sally_talk_kitty_does_not_stick() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let _ = game.handle_line("talk to sally", None).await;
        assert_eq!(game.scene.last_talk, Some(NpcId::Sally));
        let events = game.handle_line("talk to the kitty", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(
            text.contains("stirs")
                || text.contains("doesn't speak")
                || text.contains("does not speak")
                || text.contains("kitty")
                || text.contains("silent"),
            "expected kitty creature path after Sally, got {text}"
        );
        assert!(
            !text.contains("welcome in") && !text.contains("tips keep"),
            "must not paint Sally banter, got {text}"
        );
    }

    #[tokio::test]
    async fn empty_scene_talk_is_self_talk() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::StorageRoom;
        game.world.dremis.alive = false;
        game.scene.ambient.clear();
        game.scene.last_talk = None;
        game.scene.talk_selector = None;
        // Undirected talk in an empty room — not Act, not a named miss.
        let events = game.handle_line("hello", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("self-talk")
            )),
            "expected self-talk debug, got {events:?}"
        );
        assert!(
            text.contains('🎭') || text.to_lowercase().contains("quiet") || text.contains('🪶'),
            "expected PC and/or narrator self-talk beat, got {text}"
        );
        assert!(
            !text.to_lowercase().contains("dremis"),
            "must not invent Dremis, got {text}"
        );
    }

    #[tokio::test]
    async fn outside_hello_is_dewr() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::Outside;
        let events = game.handle_line("hello", None).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind scene main")
            )),
            "expected scene-main bind, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("Dewr")
            )),
            "outside hello should greet Dewr, got {events:?}"
        );
        assert_eq!(game.scene.last_talk, Some(NpcId::Dewr));
    }

    #[tokio::test]
    async fn hall_hello_with_sally_dead_is_ignore_not_invented() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.sally.alive = false;
        game.scene.ambient.clear();
        game.scene.last_talk = None;
        game.scene.talk_selector = None;
        let events = game.handle_line("hello", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::Debug(s) if s.contains("Talk bind scene main")
            )),
            "dead Sally must not be scene main, got {events:?}"
        );
        assert!(
            text.contains("Nobody answers")
                || events.iter().any(|e| matches!(
                    e,
                    GameEvent::Debug(s) if s.contains("Talk bind sole face")
                )),
            "crowd without main → ignore or sole, got {events:?}"
        );
        assert!(
            !text.contains("welcome in") && !text.contains("tips keep"),
            "must not invent Sally banter, got {text}"
        );
        assert_ne!(game.scene.last_talk, Some(NpcId::Sally));
    }

    #[tokio::test]
    async fn seam_ask_after_notice_binds_password_check() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.player.noticed_storage_seal = true;
        // High seed / high Cha path not guaranteed — assert check or grant path, not banter-only.
        let events = game
            .handle_line("ask groll about the wall seam", None)
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let granted = game.world.player.has_password;
        assert!(
            text.contains('🎲') || granted,
            "seam ask should hit password check (roll or grant), got {text}"
        );
        assert!(
            !text.to_lowercase().contains("worth my ears") || text.contains('🎲'),
            "must not stay on bare banter after seam ask, got {text}"
        );
    }
}
