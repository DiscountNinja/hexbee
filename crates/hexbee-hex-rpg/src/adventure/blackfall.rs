//! Blackfall Citadel adventure — YAML place graph + party modes on the shared RPG ruleset.
//!
//! Talk/fight/bind/fog come from crate-level rules (`presence_bind`, `fighter_sheet`,
//! `fog`, organs). This module supplies Campaign scenes, cast, and victory flags.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use hexbee_kernel::{HexContext, HexModule, HexOutput, Intent, IntentKind};
use hexbee_provider::LlmClient;
use hexbee_store::{Campaign, ExitDef, LockDef, SceneDef, StorePatch};
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::combat::InjurySheet;
use crate::detect::sheet_can_detect;
use crate::duty::sheet_cupbearer;
use crate::exit_labels::{exit_display_labels, location_display, match_exit_label, ExitLabel};
use crate::faction::{is_aos_attacker, sheet_faction};
use crate::fighter_sheet::{
    fighter_from_actor_sheet, resolve_one_swing, resolve_one_swing_mode,
};
use crate::checks::{
    build_from_sheet, check_seed, format_skill_report, resolve_spec, SkillCheckRoll,
    SkillCheckSpec,
};
use crate::fog::{fog_gate_prompt, needs_fog_gate_scenes};
use crate::locks::{
    find_secret_exit_revealed_by, resolve_lockpick, try_key_unlock, UnlockOutcome,
};
use crate::organs::dialogue::{
    generate_npc_line, generate_scene_narration, ActionNarrationRequest, DialogueRequest,
    SceneRequest,
};
use crate::organs::format_narrator_line;
use crate::organs::paint_committed_action_blocking;
use crate::presence_bind::{bind_presence_line, PresenceTarget};
use crate::roster::number_display_labels;
use crate::secrets::SecretsCatalog;
use crate::state::TableMode;
use crate::stealth_presence::{
    ambush_keeps_concealment, awareness_bias, break_concealment_on_move, can_enter_concealment,
    candidate_from_sheet, resolve_stealth_enter, select_aos_targets, stealth_bonus,
    stealth_enter_dc, super_hearing_adjacent_labels, Concealment, HearingOccupant,
};
use crate::vigilance::{
    find_vip_archetype, pick_wine_cellar, saferoom_from_scenes, tick_after_spend, try_alarm_on_enter,
    try_fetch_bottle, try_fill_glass, VigilanceState,
};
use crate::wander::{
    seed_placements_from_scenes, sheet_wanders, tick_wanderers, Wanderer,
};

mod play;

const START_SCENE: &str = "S";
const PLAYER1: &str = "player1";
const PLAYER1_B: &str = "player1_b";
const PLAYER2: &str = "player2";

/// How seats are arranged for a Blackfall session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PartyMode {
    #[default]
    Solo,
    Coop,
    Antagonist,
}

impl PartyMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "1" | "solo" | "s" | "player1" | "p1" => Some(Self::Solo),
            "2" | "coop" | "co-op" | "cooperative" | "c" => Some(Self::Coop),
            "3" | "antagonist" | "antag" | "pvp" | "warden" | "a" => Some(Self::Antagonist),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Solo => "solo (Dewrik only)",
            Self::Coop => "co-op (two Dewrik seats)",
            Self::Antagonist => "antagonist (Dewrik vs Warden)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CitadelRuntime {
    scene_id: String,
    #[serde(default)]
    seat_scenes: HashMap<String, String>,
    #[serde(default)]
    party_mode: PartyMode,
    #[serde(default)]
    table_mode: String,
    #[serde(default)]
    seats_acted: Vec<String>,
    #[serde(default)]
    ending: Option<String>,
    #[serde(default)]
    queen_slain: bool,
    #[serde(default)]
    warden_victory: bool,
    #[serde(default)]
    started: bool,
    /// Presence instances removed from the room after defeat.
    #[serde(default)]
    dead_instances: Vec<String>,
    /// Per-instance injury sheets (program-owned).
    #[serde(default)]
    injuries: HashMap<String, InjurySheet>,
    /// Spent seat actions (wander ticks every 3).
    #[serde(default)]
    spend_count: u32,
    /// Live cast positions (YAML occupants are the seed only).
    #[serde(default)]
    placements: HashMap<String, Wanderer>,
    /// Per-seat concealment posture.
    #[serde(default)]
    seat_concealment: HashMap<String, Concealment>,
    /// Per-instance flag overrides (e.g. woken from asleep).
    #[serde(default)]
    instance_flags: HashMap<String, Vec<String>>,
    /// Unlocked exit/prop keys (`exit:S>CB1`, `prop:CB1:Iron chest`).
    #[serde(default)]
    unlocked: HashSet<String>,
    /// Revealed secret exits (`secret:Hall>Laundry`) — table-wide.
    #[serde(default)]
    revealed_secrets: HashSet<String>,
    /// Shared alarm / Detect / wine duty clocks (flat keys for save compat).
    #[serde(flatten, default)]
    vigilance: VigilanceState,
}

impl Default for CitadelRuntime {
    fn default() -> Self {
        Self {
            scene_id: START_SCENE.into(),
            seat_scenes: HashMap::new(),
            party_mode: PartyMode::Solo,
            table_mode: "pve".into(),
            seats_acted: Vec::new(),
            ending: None,
            queen_slain: false,
            warden_victory: false,
            started: true,
            dead_instances: Vec::new(),
            injuries: HashMap::new(),
            spend_count: 0,
            placements: HashMap::new(),
            seat_concealment: HashMap::new(),
            instance_flags: HashMap::new(),
            unlocked: HashSet::new(),
            revealed_secrets: HashSet::new(),
            vigilance: VigilanceState::default(),
        }
    }
}

/// One talk beat: bound target, program banners (dice), the model request, and the plain fallback.
struct TalkBeat {
    label: String,
    banners: Vec<String>,
    req: DialogueRequest,
    fallback: String,
}

pub struct CitadelHex {
    intro: String,
    outro: String,
    scenes: HashMap<String, SceneDef>,
    runtime: CitadelRuntime,
    intro_shown: bool,
    /// Turn already painted arrival; CLI must not call scene_change/arrival again.
    arrival_narrated: bool,
    player_name: String,
    /// Pack `secrets.yaml` (generic pressure DC + any authored secrets). `None` → no talk rolls.
    secrets: Option<SecretsCatalog>,
}

impl CitadelHex {
    pub fn workspace_dir() -> PathBuf {
        PathBuf::from("adventures").join("Blackfall Citadel")
    }

    pub fn open_bundled() -> Result<(Self, Campaign), String> {
        let campaign =
            Campaign::load(Self::workspace_dir()).map_err(|e| format!("load blackfall: {e}"))?;
        Ok((Self::from_campaign(&campaign), campaign))
    }

    pub fn open_at(path: impl AsRef<Path>) -> Result<(Self, Campaign), String> {
        let campaign = Campaign::load(path.as_ref()).map_err(|e| format!("load blackfall: {e}"))?;
        Ok((Self::from_campaign(&campaign), campaign))
    }

    pub fn from_campaign(campaign: &Campaign) -> Self {
        let mut runtime: CitadelRuntime =
            serde_json::from_value(campaign.state.runtime.clone()).unwrap_or_default();
        if runtime.scene_id.is_empty() || !campaign.scenes.contains_key(&runtime.scene_id) {
            runtime.scene_id = START_SCENE.into();
        }
        if runtime.seat_scenes.is_empty() {
            runtime.seat_scenes.insert(PLAYER1.into(), runtime.scene_id.clone());
        }
        let player_name = campaign
            .actors
            .get(PLAYER1)
            .map(|a| a.name.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "Dewrik".into());
        let mut hex = Self {
            intro: campaign.intro_md.clone(),
            outro: campaign.outro_md.clone(),
            scenes: campaign.scenes.clone(),
            runtime,
            intro_shown: false,
            arrival_narrated: false,
            player_name,
            secrets: SecretsCatalog::load_path(&campaign.secrets_path()),
        };
        hex.ensure_placements();
        hex
    }

    fn ensure_placements(&mut self) {
        if !self.runtime.placements.is_empty() {
            return;
        }
        let mut scenes: Vec<(String, Vec<String>)> = self
            .scenes
            .iter()
            .map(|(id, sc)| (id.clone(), sc.presence_ids()))
            .collect();
        scenes.sort_by(|a, b| a.0.cmp(&b.0));
        self.runtime.placements = seed_placements_from_scenes(&scenes);
    }

    fn exit_unlock_id(from: &str, to: &str) -> String {
        format!("exit:{from}>{to}")
    }

    fn prop_unlock_id(scene: &str, name: &str) -> String {
        format!("prop:{scene}:{name}")
    }

    fn secret_id(from: &str, to: &str) -> String {
        format!("secret:{from}>{to}")
    }

    fn seat_concealment(&self, seat: &str) -> Concealment {
        self.runtime
            .seat_concealment
            .get(seat)
            .copied()
            .unwrap_or(Concealment::Clear)
    }

    fn setting_blurb() -> &'static str {
        "Dark fantasy citadel infiltration — no modern tech."
    }

    /// Commit-then-paint: program banners stay honest; model only colors the beat.
    ///
    /// `before` (e.g. Director `♟️` lines) prints first; then Narrator; then `after`
    /// (status). `involved_cards` are extra cast snippets (foe, subject) for the model.
    fn paint_beat(
        &self,
        campaign: &Campaign,
        llm: Option<&dyn LlmClient>,
        action_card: &str,
        locked: Vec<String>,
        player_line: Option<&str>,
        fallback: &str,
        before: Vec<String>,
        after: Vec<String>,
        involved_cards: &[String],
    ) -> Vec<String> {
        let seat = campaign.state.current_actor.as_str();
        let here = self.seat_scene(seat);
        let location = self
            .scenes
            .get(&here)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| here.clone());
        let mut visible_cards = Vec::new();
        for c in involved_cards {
            if !c.trim().is_empty() {
                visible_cards.push(c.clone());
            }
        }
        if let Some(a) = campaign.actors.get(seat) {
            let desc: String = a.description.chars().take(72).collect();
            let tag = format!("{} — {desc}", a.name);
            if !visible_cards.iter().any(|x| x == &tag) {
                visible_cards.push(tag);
            }
        }
        let visible_facts: Vec<String> = {
            let scene = self.scenes.get(&here);
            let mut f = Vec::new();
            if let Some(sc) = scene {
                if !sc.description.trim().is_empty() {
                    f.push(sc.description.clone());
                }
                let props = sc.prop_names();
                if !props.is_empty() {
                    f.push(format!("props={}", props.join(", ")));
                }
                // Same room picture as scene_request — living + corpses for the Narrator.
                for (t, dead) in self.room_presence(campaign, sc).into_iter().take(8) {
                    if dead {
                        f.push(format!("body={} (dead)", t.label));
                    } else {
                        f.push(format!("present={}", t.label));
                    }
                    // Seed cards when the caller did not pass combat/talk subjects.
                    if involved_cards.is_empty() && visible_cards.len() < 6 {
                        if dead {
                            visible_cards.push(format!("{} (dead)", t.label));
                        } else if let Some(sheet) = campaign.actors.get(&t.archetype_id) {
                            visible_cards.push(Self::narration_card(sheet, &t.label));
                        } else {
                            visible_cards.push(t.label);
                        }
                    }
                }
            }
            f
        };
        let player_name = campaign
            .actors
            .get(seat)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| self.player_name.clone());
        let player_card = campaign
            .actors
            .get(seat)
            .map(|a| a.description.clone())
            .unwrap_or_default();
        let req = ActionNarrationRequest {
            action_card: action_card.into(),
            locked_outcome: locked,
            location,
            visible_cards,
            visible_facts,
            player_line: player_line.map(str::to_string),
            fallback: fallback.into(),
            memory: String::new(),
            player_name,
            setting: Self::setting_blurb().into(),
            player_card,
        };
        let (line, _) = paint_committed_action_blocking(llm, &req);
        // Offline / rejected paint uses `fallback` as the 🪶 line. Callers often pass that
        // same string in banners — keep one copy so the feed is not doubled.
        let painted_plain = strip_narrator_prefix(&line).to_string();
        let mut out = Vec::new();
        for b in before {
            let t = b.trim();
            if t.is_empty() {
                continue;
            }
            out.push(b);
        }
        out.push(line);
        for b in after {
            let t = b.trim();
            if t.is_empty() {
                continue;
            }
            if strip_narrator_prefix(t).eq_ignore_ascii_case(&painted_plain) {
                continue;
            }
            out.push(b);
        }
        out
    }

    /// Short card line for Narrator (name, weapon, truncated description).
    fn narration_card(sheet: &hexbee_store::ActorSheet, label: &str) -> String {
        let desc: String = sheet.description.chars().take(96).collect();
        let weapon = sheet.weapon.trim();
        if weapon.is_empty() {
            format!("{label} — {desc}")
        } else if desc.is_empty() {
            format!("{label} (weapon: {weapon})")
        } else {
            format!("{label} (weapon: {weapon}) — {desc}")
        }
    }

    /// Paint with program banners after the Narrator line (no Director-before block).
    fn paint_banners(
        &self,
        campaign: &Campaign,
        llm: Option<&dyn LlmClient>,
        action_card: &str,
        locked: Vec<String>,
        player_line: Option<&str>,
        fallback: &str,
        banners: Vec<String>,
    ) -> Vec<String> {
        self.paint_beat(
            campaign,
            llm,
            action_card,
            locked,
            player_line,
            fallback,
            Vec::new(),
            banners,
            &[],
        )
    }

    fn set_seat_concealment(&mut self, seat: &str, c: Concealment) {
        if matches!(c, Concealment::Clear) {
            self.runtime.seat_concealment.remove(seat);
        } else {
            self.runtime.seat_concealment.insert(seat.to_string(), c);
        }
    }

    fn exit_is_revealed(&self, from: &str, exit: &ExitDef) -> bool {
        if !exit.is_secret() {
            return true;
        }
        self.runtime
            .revealed_secrets
            .contains(&Self::secret_id(from, exit.target()))
    }

    /// Visible exits with maze aliases numbered local to this room.
    fn visible_exit_labels(&self, scene: &SceneDef) -> Vec<ExitLabel> {
        exit_display_labels(scene, &self.scenes, true)
            .into_iter()
            .filter(|e| {
                scene
                    .exit_by_target(&e.target_id)
                    .is_some_and(|ex| self.exit_is_revealed(&scene.id, ex))
            })
            .collect()
    }

    fn visible_exit_targets(&self, scene: &SceneDef) -> Vec<String> {
        self.visible_exit_labels(scene)
            .into_iter()
            .map(|e| e.target_id)
            .collect()
    }

    fn ways_out_display(&self, scene: &SceneDef) -> Vec<String> {
        self.visible_exit_labels(scene)
            .into_iter()
            .map(|e| {
                let mut label = e.label;
                if let Some(ex) = scene.exit_by_target(&e.target_id) {
                    if ex.lock().is_some()
                        && !self.exit_is_unlocked(&scene.id, &e.target_id, ex.lock())
                    {
                        label.push_str(" (locked)");
                    }
                }
                label
            })
            .collect()
    }

    /// Resolve player dest (alias label or wire id) to a target scene id.
    fn resolve_exit_dest(&self, scene: &SceneDef, dest: &str) -> Option<String> {
        match_exit_label(&self.visible_exit_labels(scene), dest)
    }

    fn exit_is_unlocked(&self, from: &str, to: &str, lock: Option<&LockDef>) -> bool {
        lock.is_none() || self.runtime.unlocked.contains(&Self::exit_unlock_id(from, to))
    }

    /// Apply party mode: controllability, seats, fog table, start rooms.
    pub fn apply_party_mode(&mut self, campaign: &mut Campaign, mode: PartyMode) {
        self.runtime.party_mode = mode;
        self.runtime.seats_acted.clear();
        self.runtime.started = true;

        // Reset controllability from canon defaults, then adjust.
        for (id, actor) in campaign.actors.iter_mut() {
            actor.player_controllable = id == PLAYER1 || id == PLAYER2;
        }
        // Drop prior coop clone.
        campaign.actors.remove(PLAYER1_B);

        match mode {
            PartyMode::Solo => {
                if let Some(a) = campaign.actors.get_mut(PLAYER2) {
                    a.player_controllable = false;
                }
                self.runtime.table_mode = "pve".into();
                self.runtime.scene_id = START_SCENE.into();
                self.runtime.seat_scenes.clear();
                self.runtime.seat_scenes.insert(PLAYER1.into(), START_SCENE.into());
                campaign.state.current_actor = PLAYER1.into();
                campaign.state.current_scene = START_SCENE.into();
            }
            PartyMode::Coop => {
                if let Some(a) = campaign.actors.get_mut(PLAYER2) {
                    a.player_controllable = false;
                }
                if let Some(base) = campaign.actors.get(PLAYER1).cloned() {
                    let mut clone = base;
                    clone.id = PLAYER1_B.into();
                    clone.name = format!("{} (B)", clone.name);
                    clone.player_controllable = true;
                    campaign.actors.insert(PLAYER1_B.into(), clone);
                }
                self.runtime.table_mode = "pve".into();
                self.runtime.scene_id = START_SCENE.into();
                self.runtime.seat_scenes.clear();
                self.runtime
                    .seat_scenes
                    .insert(PLAYER1.into(), START_SCENE.into());
                self.runtime
                    .seat_scenes
                    .insert(PLAYER1_B.into(), START_SCENE.into());
                campaign.state.current_actor = PLAYER1.into();
                campaign.state.current_scene = START_SCENE.into();
            }
            PartyMode::Antagonist => {
                if let Some(a) = campaign.actors.get_mut(PLAYER1) {
                    a.player_controllable = true;
                }
                if let Some(a) = campaign.actors.get_mut(PLAYER2) {
                    a.player_controllable = true;
                }
                self.runtime.table_mode = "pvp".into();
                self.runtime.scene_id = START_SCENE.into();
                self.runtime.seat_scenes.clear();
                self.runtime
                    .seat_scenes
                    .insert(PLAYER1.into(), START_SCENE.into());
                // Warden starts in the royal kitchen.
                let warden_start = "Royal_Kitchen".to_string();
                self.runtime
                    .seat_scenes
                    .insert(PLAYER2.into(), warden_start.clone());
                campaign.state.current_actor = PLAYER1.into();
                campaign.state.current_scene = START_SCENE.into();
                let _ = warden_start;
            }
        }
        self.persist_runtime(campaign);
        campaign.dirty = true;
    }

    fn table_mode(&self) -> TableMode {
        match self.runtime.table_mode.as_str() {
            "pvp" => TableMode::Pvp,
            _ => TableMode::Pve,
        }
    }

    fn persist_runtime(&self, campaign: &mut Campaign) {
        campaign.state.runtime = serde_json::to_value(&self.runtime).unwrap_or(json!({}));
        campaign.state.current_scene = self.runtime.scene_id.clone();
        campaign.dirty = true;
    }

    fn seat_scene(&self, actor: &str) -> String {
        self.runtime
            .seat_scenes
            .get(actor)
            .cloned()
            .unwrap_or_else(|| self.runtime.scene_id.clone())
    }

    fn set_seat_scene(&mut self, actor: &str, scene: &str) {
        self.runtime
            .seat_scenes
            .insert(actor.to_string(), scene.to_string());
    }

    /// Compact sticky layout (location · ways · Present) — matches the tavern board shape.
    fn sticky_present_lines(&self, campaign: &Campaign) -> Vec<String> {
        let sid = campaign.state.current_actor.as_str();
        let scene_id = self.seat_scene(sid);
        let Some(scene) = self.scenes.get(&scene_id) else {
            return vec![format!("📍 Unknown place `{scene_id}`.")];
        };
        let mut lines = vec![location_display(scene), String::new()];
        let posture = self.seat_concealment(sid);
        if posture.blocks_auto_notice() {
            lines.push(format!("({})", posture.as_str()));
        }
        let ways = self.ways_out_display(scene);
        if !ways.is_empty() {
            // Maze paths are destination room ids (H3, H7) — not anonymous HM1 slots.
            lines.push(format!("Paths: {}", ways.join(", ")));
        }
        let parts = self.present_roster_parts(campaign, scene);
        if parts.is_empty() {
            lines.push("Present: (empty)".into());
        } else {
            lines.push(format!(
                "Present: {}{}",
                parts.join("; "),
                self.greeter_note(campaign, scene)
            ));
        }
        lines
    }

    fn look_lines(&self, campaign: &Campaign) -> Vec<String> {
        let sid = campaign.state.current_actor.as_str();
        let scene_id = self.seat_scene(sid);
        let Some(scene) = self.scenes.get(&scene_id) else {
            return vec![format!("📍 Unknown place `{scene_id}`.")];
        };
        let mut lines = vec![location_display(scene), scene.description.clone()];
        let posture = self.seat_concealment(sid);
        if posture.blocks_auto_notice() {
            lines.push(format!("({})", posture.as_str()));
        }
        let ways = self.ways_out_display(scene);
        if !ways.is_empty() {
            lines.push(format!("Paths: {}", ways.join(", ")));
        }
        let props: Vec<String> = scene
            .props
            .iter()
            .map(|p| {
                let mut label = p.name().to_string();
                if let Some(lock) = p.lock() {
                    let id = Self::prop_unlock_id(&scene.id, p.name());
                    if !self.runtime.unlocked.contains(&id) && lock.is_locked() {
                        label.push_str(" (locked)");
                    }
                }
                label
            })
            .collect();
        if !props.is_empty() {
            lines.push(format!("You notice: {}", props.join("; ")));
        }
        let parts = self.present_roster_parts(campaign, scene);
        if !parts.is_empty() {
            lines.push(format!(
                "Present: {}{}",
                parts.join("; "),
                self.greeter_note(campaign, scene)
            ));
        }
        if let Some(sheet) = campaign.actors.get(sid) {
            let mut heard: Vec<String> = Vec::new();
            for exit in scene.exit_targets() {
                let Some(adj) = self.scenes.get(&exit) else {
                    continue;
                };
                // Adjacent cast from placements.
                let mut occ: Vec<HearingOccupant<'_>> = Vec::new();
                let names: Vec<(String, String)> = self
                    .runtime
                    .placements
                    .values()
                    .filter(|p| {
                        p.scene_id == exit
                            && !self.runtime.dead_instances.iter().any(|d| d == &p.instance_id)
                    })
                    .map(|p| {
                        let name = campaign
                            .actors
                            .get(&p.archetype_id)
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| p.archetype_id.clone());
                        (p.instance_id.clone(), name)
                    })
                    .collect();
                // Intentionally hiding: seat_concealment for controllable ids only; NPCs use traits.
                for (_id, name) in &names {
                    let hiding = false;
                    occ.push(HearingOccupant {
                        display_name: name.as_str(),
                        intentionally_hiding: hiding,
                    });
                }
                let _ = adj;
                heard.extend(super_hearing_adjacent_labels(&sheet.traits, &occ));
            }
            heard.sort();
            heard.dedup();
            if !heard.is_empty() {
                lines.push(format!("👂 You hear: {}.", heard.join(", ")));
            }
        }
        lines
    }

    /// Living + dead in this room. Dead stay visible so look / Present / arrival paint
    /// still show the body; fight/talk/AoS use [`room_cast`] (living only).
    fn room_presence(
        &self,
        campaign: &Campaign,
        scene: &SceneDef,
    ) -> Vec<(PresenceTarget, bool)> {
        let scene_id = &scene.id;
        let mut entries: Vec<(String, String, bool)> = self
            .runtime
            .placements
            .values()
            .filter(|p| p.scene_id == *scene_id)
            .map(|p| {
                let name = campaign
                    .actors
                    .get(&p.archetype_id)
                    .map(|a| a.name.clone())
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| p.archetype_id.clone());
                let dead = self
                    .runtime
                    .dead_instances
                    .iter()
                    .any(|d| d == &p.instance_id);
                (p.instance_id.clone(), name, dead)
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let for_labels: Vec<(String, String)> = entries
            .iter()
            .map(|(id, name, _)| (id.clone(), name.clone()))
            .collect();
        let labeled = number_display_labels(&for_labels);
        labeled
            .into_iter()
            .zip(entries.into_iter().map(|(_, _, dead)| dead))
            .map(|((instance_id, label), dead)| {
                let archetype_id = self
                    .runtime
                    .placements
                    .get(&instance_id)
                    .map(|p| p.archetype_id.clone())
                    .unwrap_or_else(|| crate::roster::archetype_id(&instance_id).to_string());
                (
                    PresenceTarget {
                        instance_id,
                        archetype_id,
                        label,
                    },
                    dead,
                )
            })
            .collect()
    }

    /// Living occupants only (talk / fight / attack-on-sight / hearing).
    fn room_cast(
        &self,
        campaign: &Campaign,
        scene: &SceneDef,
    ) -> Vec<PresenceTarget> {
        self.room_presence(campaign, scene)
            .into_iter()
            .filter_map(|(t, dead)| if dead { None } else { Some(t) })
            .collect()
    }

    /// Sticky / look roster: living plus corpses marked `(dead)`.
    fn present_roster_parts(&self, campaign: &Campaign, scene: &SceneDef) -> Vec<String> {
        self.room_presence(campaign, scene)
            .into_iter()
            .map(|(t, dead)| {
                if dead {
                    format!("{} [{}] (dead)", t.label, t.instance_id)
                } else {
                    format!("{} [{}]", t.label, t.instance_id)
                }
            })
            .collect()
    }

    /// Greeter footnote only while that archetype still has a living occupant here.
    fn greeter_note(&self, campaign: &Campaign, scene: &SceneDef) -> String {
        let Some(m) = scene.main.as_ref().filter(|m| !m.is_empty()) else {
            return String::new();
        };
        if self
            .room_cast(campaign, scene)
            .iter()
            .any(|t| t.archetype_id.eq_ignore_ascii_case(m))
        {
            format!(" (greeter: {m})")
        } else {
            String::new()
        }
    }

    fn exits_map(&self) -> HashMap<String, Vec<String>> {
        self.scenes
            .iter()
            .map(|(id, sc)| (id.clone(), sc.exit_targets()))
            .collect()
    }

    fn saferoom_id(&self) -> Option<String> {
        let scenes: Vec<(String, serde_json::Value)> = self
            .scenes
            .iter()
            .map(|(id, sc)| (id.clone(), sc.flags.clone()))
            .collect();
        saferoom_from_scenes(&scenes)
    }

    fn wine_cellar_id(&self) -> Option<String> {
        let scenes: Vec<(String, serde_json::Value, Vec<String>)> = self
            .scenes
            .iter()
            .map(|(id, sc)| (id.clone(), sc.flags.clone(), sc.prop_names()))
            .collect();
        pick_wine_cellar(&scenes)
    }

    fn ensure_bottle(&mut self, campaign: &Campaign) {
        let seed = campaign.state.rng_seed.unwrap_or(1) ^ 0xB07E;
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        self.runtime.vigilance.ensure_bottle(&mut rng);
    }

    fn cancel_detect_for(&mut self, actor: &str, reason: &str) -> Option<String> {
        self.runtime.vigilance.cancel_detect(actor, reason)
    }

    fn mark_body_scene(&mut self, scene: &str) {
        self.runtime.vigilance.mark_body(scene);
    }

    fn mark_noise_scene(&mut self, scene: &str) {
        self.runtime.vigilance.mark_noise(scene);
    }

    fn try_alarm_in_scene(
        &mut self,
        campaign: &Campaign,
        scene_id: &str,
        instance_id: &str,
        watcher_arch: &str,
        rng: &mut impl Rng,
    ) -> Vec<String> {
        let Some(sheet) = campaign.actors.get(watcher_arch) else {
            return Vec::new();
        };
        let Some(vip) = find_vip_archetype(&campaign.actors) else {
            return Vec::new();
        };
        let Some(saferoom) = self.saferoom_id() else {
            return Vec::new();
        };
        let runtime = self.runtime.instance_flags.get(instance_id);
        try_alarm_on_enter(
            &mut self.runtime.vigilance,
            scene_id,
            sheet,
            runtime.map(|v| v.as_slice()),
            &vip,
            &saferoom,
            rng,
        )
    }

    fn clear_concealment_in(&mut self, scene: &str) {
        let seats: Vec<String> = self
            .runtime
            .seat_scenes
            .iter()
            .filter(|(_, sid)| *sid == scene)
            .map(|(seat, _)| seat.clone())
            .collect();
        for seat in seats {
            self.set_seat_concealment(&seat, Concealment::Clear);
        }
    }

    /// Advance clocks after a spent action; returns short on-screen notes.
    fn after_spent_action(&mut self, campaign: &mut Campaign, player_scene: &str) -> Vec<String> {
        self.ensure_placements();
        self.ensure_bottle(campaign);
        self.runtime.spend_count = self.runtime.spend_count.saturating_add(1);
        let exits = self.exits_map();
        let dead: HashSet<String> = self.runtime.dead_instances.iter().cloned().collect();
        let saferoom = self.saferoom_id();
        let cellar = self.wine_cellar_id();
        let seed = campaign.state.rng_seed.unwrap_or(1) ^ u64::from(self.runtime.spend_count);
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        let cupbearer = campaign
            .actors
            .get(PLAYER2)
            .filter(|a| sheet_cupbearer(&a.traits, &a.flags))
            .map(|_| PLAYER2);
        let (mut notes, clear) = tick_after_spend(
            &mut self.runtime.vigilance,
            self.runtime.spend_count,
            &mut self.runtime.placements,
            &dead,
            &campaign.actors,
            &exits,
            &mut self.runtime.seat_scenes,
            player_scene,
            cupbearer,
            saferoom.as_deref(),
            cellar.as_deref(),
            &mut rng,
        );
        if let Some(scene) = clear {
            self.clear_concealment_in(&scene);
        }

        if self.runtime.spend_count % 3 == 0 {
            notes.extend(self.tick_wander_and_alarm(campaign, player_scene));
        }
        self.runtime.vigilance.clear_noise();
        notes
    }

    fn tick_wander_and_alarm(
        &mut self,
        campaign: &mut Campaign,
        player_scene: &str,
    ) -> Vec<String> {
        let mut wanderers: Vec<Wanderer> = self
            .runtime
            .placements
            .values()
            .filter(|p| {
                !self
                    .runtime
                    .dead_instances
                    .iter()
                    .any(|d| d == &p.instance_id)
                    && campaign
                        .actors
                        .get(&p.archetype_id)
                        .is_some_and(|a| sheet_wanders(&a.traits, &a.flags))
            })
            .cloned()
            .collect();
        if wanderers.is_empty() {
            return Vec::new();
        }
        let seed = campaign.state.rng_seed.unwrap_or(1) ^ u64::from(self.runtime.spend_count);
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        let exits_map = self.exits_map();
        let moves = tick_wanderers(
            &mut wanderers,
            |sid| exits_map.get(sid).cloned().unwrap_or_default(),
            &mut rng,
        );
        let mut arrived = false;
        for w in &wanderers {
            if let Some(slot) = self.runtime.placements.get_mut(&w.instance_id) {
                slot.scene_id = w.scene_id.clone();
            }
        }
        let mut notes = Vec::new();
        for (id, from, to) in &moves {
            let arch = self
                .runtime
                .placements
                .get(id)
                .map(|p| p.archetype_id.clone())
                .unwrap_or_default();
            let label = campaign
                .actors
                .get(&arch)
                .map(|a| a.name.as_str())
                .unwrap_or("Someone");
            if from == player_scene && to != player_scene {
                notes.push(format!("👣 {label} leaves toward {to}."));
            } else if to == player_scene && from != player_scene {
                notes.push(format!("👣 {label} arrives from {from}."));
                arrived = true;
            }
            notes.extend(self.try_alarm_in_scene(campaign, to, id, &arch, &mut rng));
        }
        if arrived {
            notes.extend(self.attack_on_sight(campaign));
        }
        notes
    }

    fn try_go(
        &mut self,
        campaign: &mut Campaign,
        dest: &str,
        llm: Option<&dyn LlmClient>,
        player_line: &str,
    ) -> Vec<String> {
        let actor = campaign.state.current_actor.clone();
        let here = self.seat_scene(&actor);
        let Some(scene) = self.scenes.get(&here).cloned() else {
            return vec!["You are nowhere.".into()];
        };
        let labels = self.visible_exit_labels(&scene);
        let Some(target) = match_exit_label(&labels, dest) else {
            let ways: Vec<_> = labels.iter().map(|e| e.label.as_str()).collect();
            return vec![format!(
                "No way to `{dest}` from here. Paths: {}",
                ways.join(", ")
            )];
        };
        let go_label = labels
            .iter()
            .find(|e| e.target_id == target)
            .map(|e| e.label.as_str())
            .unwrap_or(target.as_str())
            .to_string();
        let exit = scene.exit_by_target(&target);
        if let Some(ex) = exit {
            if let Some(lock) = ex.lock() {
                let uid = Self::exit_unlock_id(&here, &target);
                if !self.runtime.unlocked.contains(&uid) {
                    let inv = campaign
                        .actors
                        .get(&actor)
                        .map(|a| a.inventory.clone())
                        .unwrap_or_default();
                    match try_key_unlock(&inv, lock) {
                        UnlockOutcome::Opened => {
                            self.runtime.unlocked.insert(uid);
                        }
                        UnlockOutcome::Denied { reason } => {
                            return vec![format!("🔒 Locked. {reason} Try unlock/lockpick.")];
                        }
                        UnlockOutcome::AlreadyOpen => {}
                    }
                }
            }
        }
        let sheet = campaign.actors.get(&actor).cloned();
        let mut banners = Vec::new();
        if let Some(msg) = self.cancel_detect_for(&actor, "you moved") {
            banners.push(msg);
        }
        let posture = self.seat_concealment(&actor);
        if posture.blocks_auto_notice() {
            let traits = sheet.as_ref().map(|s| s.traits.as_slice()).unwrap_or(&[]);
            if break_concealment_on_move(traits) {
                self.set_seat_concealment(&actor, Concealment::Clear);
                banners.push("Your movement breaks concealment.".into());
                self.wake_asleep_in(campaign, &target);
            }
        }
        self.set_seat_scene(&actor, &target);
        self.runtime.scene_id = self.seat_scene(&actor);
        campaign.state.current_scene = self.runtime.scene_id.clone();
        self.persist_runtime(campaign);
        let fallback = format!("You go to {go_label}.");
        // Sticky already owns 📍 / Ways / Present. Do not dump look_lines here or the
        // board shows two Present rosters for one room.
        banners.extend(self.attack_on_sight(campaign));
        // Program transition + scene arrival paint (not action-narration). The old
        // action-paint path called the LLM then often left the CLI room page empty
        // because arrival hooks returned nothing.
        let transition = format_narrator_line(&fallback);
        let arrival = self.paint_arrival(campaign, llm, Some(player_line));
        self.arrival_narrated = true;
        let mut out = vec![transition];
        let arrival_plain = strip_narrator_prefix(&arrival);
        let fall_plain = strip_narrator_prefix(&fallback);
        if !arrival_plain.is_empty() && !arrival_plain.eq_ignore_ascii_case(fall_plain) {
            out.push(arrival);
        }
        out.extend(banners.into_iter().filter(|b| !b.trim().is_empty()));
        out
    }

    /// Build a scene-narration request for the seat's current room.
    fn scene_request(&self, campaign: &Campaign, player_line: Option<&str>) -> SceneRequest {
        let seat = campaign.state.current_actor.as_str();
        let here = self.seat_scene(seat);
        let scene = self.scenes.get(&here);
        let location = scene
            .map(|s| s.name.clone())
            .unwrap_or_else(|| here.clone());
        let mut visible_cards = Vec::new();
        let mut visible_facts = Vec::new();
        if let Some(sc) = scene {
            if !sc.description.trim().is_empty() {
                visible_facts.push(sc.description.clone());
            }
            let props: Vec<String> = sc.prop_names();
            if !props.is_empty() {
                visible_facts.push(format!("props={}", props.join(", ")));
            }
            // Corpses stay in the room — look / arrival paint must see them.
            for (t, dead) in self.room_presence(campaign, sc).into_iter().take(8) {
                if dead {
                    visible_cards.push(format!("{} (dead)", t.label));
                    visible_facts.push(format!("body={} (dead)", t.label));
                } else if let Some(sheet) = campaign.actors.get(&t.archetype_id) {
                    visible_cards.push(Self::narration_card(sheet, &t.label));
                } else {
                    visible_cards.push(t.label);
                }
            }
        }
        let player_name = campaign
            .actors
            .get(seat)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| self.player_name.clone());
        let player_card = campaign
            .actors
            .get(seat)
            .map(|a| a.description.clone())
            .unwrap_or_default();
        SceneRequest {
            location,
            known_goal: "Infiltrate the citadel. Do not invent quest loot.".into(),
            visible_cards,
            visible_facts,
            player_line: player_line.map(str::to_string),
            memory: String::new(),
            player_name,
            setting: Self::setting_blurb().into(),
            player_card,
        }
    }

    /// Narrator arrival prose for the seat's room (LLM when online).
    fn paint_arrival(
        &self,
        campaign: &Campaign,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
    ) -> String {
        let req = self.scene_request(campaign, player_line);
        let fallback = {
            let here = self.seat_scene(campaign.state.current_actor.as_str());
            self.scenes
                .get(&here)
                .map(|s| s.description.trim().to_string())
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| format!("You arrive at {}.", req.location))
        };
        let raw = match llm {
            Some(client) => {
                let painted = play::block_on_turn(generate_scene_narration(client, &req));
                let t = painted.line.trim();
                if t.is_empty() {
                    fallback
                } else {
                    painted.line
                }
            }
            None => fallback,
        };
        format_narrator_line(&raw)
    }

    fn wake_asleep_in(&mut self, campaign: &Campaign, scene_id: &str) {
        let ids: Vec<(String, String)> = self
            .runtime
            .placements
            .values()
            .filter(|p| p.scene_id == scene_id)
            .map(|p| (p.instance_id.clone(), p.archetype_id.clone()))
            .collect();
        for (iid, arch) in ids {
            let base = campaign
                .actors
                .get(&arch)
                .map(|a| a.flags.clone())
                .unwrap_or_default();
            let woken: Vec<String> = base
                .into_iter()
                .filter(|f| {
                    let l = f.to_lowercase();
                    l != "asleep" && l != "sleeping"
                })
                .collect();
            self.runtime.instance_flags.insert(iid, woken);
        }
    }

    fn attack_on_sight(&mut self, campaign: &mut Campaign) -> Vec<String> {
        self.ensure_placements();
        let seat = campaign.state.current_actor.clone();
        let Some(seat_sheet) = campaign.actors.get(&seat).cloned() else {
            return Vec::new();
        };
        let here = self.seat_scene(&seat);
        let Some(scene) = self.scenes.get(&here).cloned() else {
            return Vec::new();
        };
        let cast = self.room_cast(campaign, &scene);
        let seat_faction = sheet_faction(&seat_sheet);
        let concealment = self.seat_concealment(&seat);
        let mut rng = rand::rngs::StdRng::seed_from_u64(
            campaign.state.rng_seed.unwrap_or(1)
                ^ u64::from(self.runtime.spend_count)
                ^ here.len() as u64,
        );
        let stealth_total = if concealment.blocks_auto_notice() {
            let bonus = stealth_bonus(&seat_sheet.traits, &seat_sheet.stats);
            rng.gen_range(1..=20) + bonus
        } else {
            0
        };
        let mut room = Vec::new();
        for t in &cast {
            let Some(sheet) = campaign.actors.get(&t.archetype_id) else {
                continue;
            };
            if !is_aos_attacker(sheet) {
                continue;
            }
            let runtime = self.runtime.instance_flags.get(&t.instance_id).cloned();
            let mut cand = candidate_from_sheet(t.instance_id.clone(), sheet, runtime.clone());
            if runtime.as_ref().is_some_and(|f| {
                f.iter().any(|x| x.eq_ignore_ascii_case("woken"))
            }) {
                cand.traits.retain(|tr| {
                    let l = tr.to_lowercase();
                    l != "asleep" && l != "sleeping"
                });
            }
            room.push(cand);
        }
        let targets = select_aos_targets(
            seat_faction,
            concealment,
            stealth_total,
            &room,
            &mut rng,
        );
        if targets.is_empty() {
            return Vec::new();
        }
        self.set_seat_concealment(&seat, Concealment::Clear);
        let mut lines = Vec::new();
        for tid in targets {
            let Some(target) = cast.iter().find(|t| t.instance_id == tid).cloned() else {
                continue;
            };
            let Some(foe_sheet) = campaign.actors.get(&target.archetype_id).cloned() else {
                continue;
            };
            lines.push(format!("⚠ Spotted — {} attacks!", target.label));
            let pc_inj = self
                .runtime
                .injuries
                .get(&seat)
                .cloned()
                .unwrap_or_default();
            let foe_inj = self
                .runtime
                .injuries
                .get(&target.instance_id)
                .cloned()
                .unwrap_or_default();
            let mut defender = fighter_from_actor_sheet(
                &seat_sheet,
                &seat,
                &seat_sheet.name,
                pc_inj,
                true,
            );
            let attacker = fighter_from_actor_sheet(
                &foe_sheet,
                &target.instance_id,
                &target.label,
                foe_inj,
                false,
            );
            let seed = campaign.state.rng_seed.unwrap_or(1) ^ tid.len() as u64;
            let swing = resolve_one_swing(&attacker, &mut defender, seed);
            lines.extend(swing.soft_lines);
            self.runtime
                .injuries
                .insert(seat.clone(), defender.injuries.clone());
            if defender.injuries.is_dead() || !defender.is_alive() {
                lines.push(format!("💀 {} falls.", seat_sheet.name));
                break;
            }
        }
        lines
    }

    fn inventory_lines(&self, campaign: &Campaign) -> Vec<String> {
        let id = campaign.state.current_actor.as_str();
        let Some(actor) = campaign.actors.get(id) else {
            return vec!["No sheet for this seat.".into()];
        };
        if actor.inventory.is_empty() {
            return vec![format!("{} carries nothing notable.", actor.name)];
        }
        let mut line = format!(
            "{} inventory: {}",
            actor.name,
            actor.inventory.join(", ")
        );
        if sheet_cupbearer(&actor.traits, &actor.flags) && self.runtime.vigilance.bottle_seeded {
            line.push_str(&format!(
                " (wine bottle: {} pours)",
                self.runtime.vigilance.cupbearer_bottle_pours
            ));
        }
        vec![line]
    }

    fn controllable_ids(campaign: &Campaign) -> Vec<String> {
        let mut ids: Vec<_> = campaign
            .actors
            .values()
            .filter(|a| a.player_controllable)
            .map(|a| a.id.clone())
            .collect();
        ids.sort();
        ids
    }

    fn advance_seat(&mut self, campaign: &mut Campaign) -> (String, bool) {
        let seats = Self::controllable_ids(campaign);
        if seats.is_empty() {
            return (campaign.state.current_actor.clone(), false);
        }
        let cur = campaign.state.current_actor.clone();
        if !self.runtime.seats_acted.iter().any(|s| s == &cur) {
            self.runtime.seats_acted.push(cur.clone());
        }
        let next = if let Some(pos) = seats.iter().position(|s| s == &cur) {
            seats[(pos + 1) % seats.len()].clone()
        } else {
            seats[0].clone()
        };
        let closed = self.runtime.seats_acted.len() >= seats.len();
        if closed {
            self.runtime.seats_acted.clear();
        }
        let prev_scene = self.seat_scene(&cur);
        let next_scene = self.seat_scene(&next);
        campaign.state.current_actor = next.clone();
        self.runtime.scene_id = next_scene.clone();
        campaign.state.current_scene = next_scene.clone();
        let fog = needs_fog_gate_scenes(
            self.table_mode(),
            &cur,
            &next,
            &prev_scene,
            &next_scene,
        );
        self.persist_runtime(campaign);
        (next, fog)
    }

    fn spends_turn(raw: &str) -> bool {
        let t = raw.trim().to_lowercase();
        if t.is_empty() {
            return false;
        }
        !matches!(
            t.as_str(),
            "look"
                | "l"
                | "inventory"
                | "i"
                | "inv"
                | "sheet"
                | "help"
                | "status"
                | "?"
                | "unhide"
                | "reveal"
        ) && !t.starts_with("look ")
            && !t.starts_with("examine ")
    }

    /// Returns (lines, ended, spends_turn). Routing lives in `play`.
    fn handle_line(
        &mut self,
        campaign: &mut Campaign,
        raw: &str,
        llm: Option<&dyn LlmClient>,
    ) -> (Vec<String>, bool, bool) {
        self.play_line(campaign, raw, llm)
    }

    fn try_detect(
        &mut self,
        campaign: &Campaign,
        llm: Option<&dyn LlmClient>,
        player_line: &str,
    ) -> Vec<String> {
        self.ensure_bottle(campaign);
        let seat = campaign.state.current_actor.clone();
        let Some(sheet) = campaign.actors.get(&seat) else {
            return vec!["No sheet.".into()];
        };
        if !sheet_can_detect(&sheet.traits, &sheet.flags) {
            return vec!["You have no Detect training.".into()];
        }
        let here = self.seat_scene(&seat);
        match self.runtime.vigilance.cast_detect(&seat, &here) {
            Ok(msg) => self.paint_banners(
                campaign,
                llm,
                "Begin Detect",
                vec![
                    "success=true".into(),
                    "detect_cast=true".into(),
                    format!("scene={here}"),
                ],
                Some(player_line),
                &msg,
                vec![msg.clone()],
            ),
            Err(msg) => vec![msg],
        }
    }

    fn try_fill_glass(
        &mut self,
        campaign: &mut Campaign,
        llm: Option<&dyn LlmClient>,
        player_line: &str,
    ) -> Vec<String> {
        self.ensure_bottle(campaign);
        let seat = campaign.state.current_actor.clone();
        let Some(sheet) = campaign.actors.get(&seat).cloned() else {
            return vec!["No sheet.".into()];
        };
        let Some(vip) = find_vip_archetype(&campaign.actors) else {
            return vec!["No VIP to serve.".into()];
        };
        let vip_scene = self
            .runtime
            .placements
            .values()
            .find(|p| p.archetype_id == vip)
            .map(|p| p.scene_id.clone());
        let Some(vip_scene) = vip_scene else {
            return vec!["The VIP is not placed.".into()];
        };
        let here = self.seat_scene(&seat);
        let name = campaign
            .actors
            .get(&vip)
            .map(|a| a.name.as_str())
            .unwrap_or("VIP");
        match try_fill_glass(
            &mut self.runtime.vigilance,
            &sheet,
            &here,
            &vip_scene,
            name,
        ) {
            Ok(msg) => self.paint_banners(
                campaign,
                llm,
                "Fill the VIP glass",
                vec![
                    "success=true".into(),
                    "filled_glass=true".into(),
                    format!(
                        "pours_left={}",
                        self.runtime.vigilance.cupbearer_bottle_pours
                    ),
                ],
                Some(player_line),
                &msg,
                vec![msg.clone()],
            ),
            Err(msg) => vec![msg],
        }
    }

    fn try_fetch_bottle(
        &mut self,
        campaign: &mut Campaign,
        llm: Option<&dyn LlmClient>,
        player_line: &str,
    ) -> Vec<String> {
        self.ensure_bottle(campaign);
        let seat = campaign.state.current_actor.clone();
        let Some(sheet) = campaign.actors.get(&seat).cloned() else {
            return vec!["No sheet.".into()];
        };
        let here = self.seat_scene(&seat);
        let Some(cellar) = self.wine_cellar_id() else {
            return vec!["No wine cellar on this map.".into()];
        };
        let props = self
            .scenes
            .get(&here)
            .map(|s| s.prop_names())
            .unwrap_or_default();
        let seed = campaign.state.rng_seed.unwrap_or(1)
            ^ u64::from(self.runtime.spend_count)
            ^ here.len() as u64
            ^ 0xB071;
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        match try_fetch_bottle(
            &mut self.runtime.vigilance,
            &sheet,
            &here,
            &cellar,
            &props,
            &mut rng,
        ) {
            Ok(msg) => {
                if let Some(a) = campaign.actors.get_mut(&seat) {
                    if !a.inventory.iter().any(|i| {
                        i.to_lowercase().contains("wine") && i.to_lowercase().contains("bottle")
                    }) {
                        a.inventory.push("wine bottle".into());
                    }
                }
                self.paint_banners(
                    campaign,
                    llm,
                    "Take a wine bottle from the cellar",
                    vec![
                        "success=true".into(),
                        "fetched_bottle=true".into(),
                        format!(
                            "pours={}",
                            self.runtime.vigilance.cupbearer_bottle_pours
                        ),
                    ],
                    Some(player_line),
                    &msg,
                    vec![msg.clone()],
                )
            }
            Err(msg) => vec![msg],
        }
    }

    fn try_conceal(
        &mut self,
        campaign: &Campaign,
        posture: Concealment,
        llm: Option<&dyn LlmClient>,
        player_line: &str,
    ) -> Vec<String> {
        let seat = campaign.state.current_actor.clone();
        let Some(sheet) = campaign.actors.get(&seat) else {
            return vec!["No sheet.".into()];
        };
        let here = self.seat_scene(&seat);
        let props_ok = self
            .scenes
            .get(&here)
            .is_some_and(|s| !s.props.is_empty());
        if let Err(deny) =
            can_enter_concealment(posture, &sheet.traits, &sheet.inventory, props_ok)
        {
            return vec![deny.reason];
        }
        let bias = self
            .scenes
            .get(&here)
            .map(|scene| {
                self.room_cast(campaign, scene)
                    .iter()
                    .filter_map(|t| campaign.actors.get(&t.archetype_id))
                    .map(|a| awareness_bias(&a.traits, &a.flags))
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        let dc = stealth_enter_dc(bias);
        let bonus = stealth_bonus(&sheet.traits, &sheet.stats);
        // Vary with spend clock so retries are not the same roll forever.
        let mut rng = rand::rngs::StdRng::seed_from_u64(
            campaign.state.rng_seed.unwrap_or(1)
                ^ u64::from(self.runtime.spend_count).wrapping_mul(0x9E37)
                ^ here.len() as u64
                ^ dc as u64
                ^ (bonus as u64).wrapping_shl(8),
        );
        let outcome = resolve_stealth_enter(bonus, dc, &mut rng);
        if outcome.success {
            self.set_seat_concealment(&seat, posture);
        } else {
            self.set_seat_concealment(&seat, Concealment::Clear);
        }
        let report = outcome.report(posture.as_str());
        let locked = vec![
            format!("success={}", outcome.success),
            format!("posture={}", posture.as_str()),
            format!("stealth_total={}", outcome.total),
            format!("stealth_dc={}", outcome.dc),
        ];
        self.paint_banners(
            campaign,
            llm,
            &format!("Enter {}", posture.as_str()),
            locked,
            Some(player_line),
            &report,
            vec![report.clone()],
        )
    }

    fn try_reveal_secret(&mut self, campaign: &Campaign, raw: &str) -> Option<Vec<String>> {
        let seat = campaign.state.current_actor.clone();
        let here = self.seat_scene(&seat);
        let scene = self.scenes.get(&here)?;
        let exit = find_secret_exit_revealed_by(raw, &scene.exits)?;
        let sid = Self::secret_id(&here, exit.target());
        if self.runtime.revealed_secrets.contains(&sid) {
            return Some(vec![format!(
                "You already know the way to {}.",
                exit.target()
            )]);
        }
        self.runtime.revealed_secrets.insert(sid);
        Some(vec![format!(
            "🔍 You find a hidden way to {}.",
            exit.target()
        )])
    }

    fn try_unlock_cmd(
        &mut self,
        campaign: &Campaign,
        raw: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<String> {
        let lower = raw.trim().to_lowercase();
        let rest = lower
            .strip_prefix("unlock ")
            .or_else(|| lower.strip_prefix("lockpick "))
            .or_else(|| lower.strip_prefix("pick "))
            .unwrap_or("")
            .trim();
        if rest.is_empty() {
            return vec!["Unlock what? Name an exit or prop.".into()];
        }
        let seat = campaign.state.current_actor.clone();
        let here = self.seat_scene(&seat);
        let Some(scene) = self.scenes.get(&here).cloned() else {
            return vec!["Nowhere.".into()];
        };
        let Some(sheet) = campaign.actors.get(&seat).cloned() else {
            return vec!["No sheet.".into()];
        };
        let want_pick = lower.starts_with("lockpick") || lower.starts_with("pick ");
        // Prefer exit match among visible (alias label or wire id).
        if let Some(target) = self.resolve_exit_dest(&scene, rest) {
            let Some(ex) = scene.exit_by_target(&target) else {
                return vec!["No such exit.".into()];
            };
            if ex.is_secret() && !self.exit_is_revealed(&here, ex) {
                return vec!["No such exit.".into()];
            }
            let Some(lock) = ex.lock() else {
                return vec![format!("{target} is not locked.")];
            };
            let uid = Self::exit_unlock_id(&here, &target);
            if self.runtime.unlocked.contains(&uid) {
                return vec![format!("{target} is already open.")];
            }
            let pick_rng = || {
                rand::rngs::StdRng::seed_from_u64(
                    campaign.state.rng_seed.unwrap_or(1)
                        ^ u64::from(self.runtime.spend_count).wrapping_mul(0x9E37)
                        ^ here.len() as u64
                        ^ target.len() as u64,
                )
            };
            let finish = |this: &Self,
                          campaign: &Campaign,
                          opened: bool,
                          banners: Vec<String>,
                          fallback: String| {
                if !opened {
                    return banners;
                }
                this.paint_banners(
                    campaign,
                    llm,
                    &format!("Unlock {target}"),
                    vec![
                        "success=true".into(),
                        "opened=true".into(),
                        format!("target={target}"),
                    ],
                    Some(raw),
                    &fallback,
                    banners,
                )
            };
            return if want_pick {
                let mut rng = pick_rng();
                let pick = resolve_lockpick(&sheet.traits, &sheet.stats, lock, &mut rng);
                if pick.opened {
                    self.runtime.unlocked.insert(uid);
                    finish(
                        self,
                        campaign,
                        true,
                        vec![pick.line.clone(), format!("🔓 {target} unlocks.")],
                        pick.line,
                    )
                } else {
                    vec![pick.line]
                }
            } else {
                match try_key_unlock(&sheet.inventory, lock) {
                    UnlockOutcome::Opened => {
                        self.runtime.unlocked.insert(uid);
                        let fb = format!("🔓 {target} unlocks.");
                        finish(self, campaign, true, vec![fb.clone()], fb)
                    }
                    other => {
                        if lock.lockpick_dc.is_some() {
                            let mut rng = pick_rng();
                            let pick =
                                resolve_lockpick(&sheet.traits, &sheet.stats, lock, &mut rng);
                            if pick.opened {
                                self.runtime.unlocked.insert(uid);
                                finish(
                                    self,
                                    campaign,
                                    true,
                                    vec![pick.line.clone(), format!("🔓 {target} unlocks.")],
                                    pick.line,
                                )
                            } else {
                                vec![pick.line]
                            }
                        } else {
                            match other {
                                UnlockOutcome::Denied { reason } => vec![reason],
                                UnlockOutcome::AlreadyOpen => {
                                    vec![format!("{target} is already open.")]
                                }
                                UnlockOutcome::Opened => unreachable!(),
                            }
                        }
                    }
                }
            };
        }
        if let Some(prop) = scene.prop_by_name(rest) {
            let Some(lock) = prop.lock() else {
                return vec![format!("{} is not locked.", prop.name())];
            };
            let uid = Self::prop_unlock_id(&here, prop.name());
            if self.runtime.unlocked.contains(&uid) {
                return Self::prop_contents_lines(prop, true);
            }
            let pick_rng = || {
                rand::rngs::StdRng::seed_from_u64(
                    campaign.state.rng_seed.unwrap_or(1)
                        ^ u64::from(self.runtime.spend_count).wrapping_mul(0x9E37)
                        ^ here.len() as u64
                        ^ prop.name().len() as u64,
                )
            };
            let prop_name = prop.name().to_string();
            let paint_open = |this: &Self, campaign: &Campaign, banners: Vec<String>, fb: String| {
                this.paint_banners(
                    campaign,
                    llm,
                    &format!("Open {prop_name}"),
                    vec![
                        "success=true".into(),
                        "opened=true".into(),
                        format!("prop={prop_name}"),
                    ],
                    Some(raw),
                    &fb,
                    banners,
                )
            };
            if want_pick {
                let mut rng = pick_rng();
                let pick = resolve_lockpick(&sheet.traits, &sheet.stats, lock, &mut rng);
                return if pick.opened {
                    self.runtime.unlocked.insert(uid);
                    let mut banners = vec![pick.line.clone()];
                    banners.extend(Self::prop_contents_lines(prop, false));
                    paint_open(self, campaign, banners, pick.line)
                } else {
                    vec![pick.line]
                };
            }
            return match try_key_unlock(&sheet.inventory, lock) {
                UnlockOutcome::Opened => {
                    self.runtime.unlocked.insert(uid);
                    let banners = Self::prop_contents_lines(prop, false);
                    let fb = banners
                        .first()
                        .cloned()
                        .unwrap_or_else(|| format!("{prop_name} opens."));
                    paint_open(self, campaign, banners, fb)
                }
                _other if lock.lockpick_dc.is_some() => {
                    let mut rng = pick_rng();
                    let pick = resolve_lockpick(&sheet.traits, &sheet.stats, lock, &mut rng);
                    if pick.opened {
                        self.runtime.unlocked.insert(uid);
                        let mut banners = vec![pick.line.clone()];
                        banners.extend(Self::prop_contents_lines(prop, false));
                        paint_open(self, campaign, banners, pick.line)
                    } else {
                        vec![pick.line]
                    }
                }
                UnlockOutcome::Denied { reason } => vec![reason],
                UnlockOutcome::AlreadyOpen => Self::prop_contents_lines(prop, true),
            };
        }
        vec![format!("Nothing called `{rest}` to unlock here.")]
    }

    fn prop_contents_lines(prop: &hexbee_store::PropDef, already_open: bool) -> Vec<String> {
        let mut lines = if already_open {
            vec![format!("{} is already open.", prop.name())]
        } else {
            vec![format!("🔓 {} unlocks.", prop.name())]
        };
        let inside = prop.contains();
        if inside.is_empty() {
            lines.push("Empty.".into());
        } else {
            lines.push(format!("Inside: {}.", inside.join("; ")));
        }
        lines
    }

    fn touch_lines(&self, campaign: &Campaign, raw: &str) -> Vec<String> {
        let lower = raw.trim().to_lowercase();
        let rest = lower
            .strip_prefix("touch ")
            .or_else(|| lower.strip_prefix("identify "))
            .or_else(|| lower.strip_prefix("feel "))
            .unwrap_or("")
            .trim();
        let seat = campaign.state.current_actor.as_str();
        let Some(sheet) = campaign.actors.get(seat) else {
            return vec!["No sheet.".into()];
        };
        let here = self.seat_scene(seat);
        let scene = self.scenes.get(&here);
        let mut label = rest.to_string();
        if label.is_empty() {
            return vec!["Touch what?".into()];
        }
        // Prefer inventory / props / foe weapons.
        let inv_hit = sheet
            .inventory
            .iter()
            .find(|i| i.to_lowercase().contains(&label) || label.contains(&i.to_lowercase()));
        if let Some(item) = inv_hit {
            label = item.clone();
        } else if let Some(scene) = scene {
            if let Some(p) = scene.prop_by_name(rest) {
                label = p.name().to_string();
            } else {
                let cast = self.room_cast(campaign, scene);
                if let Some(t) = bind_presence_line(raw, &cast, scene.main.as_deref()) {
                    if let Some(foe) = campaign.actors.get(&t.archetype_id) {
                        label = foe.weapon.clone();
                    }
                }
            }
        }
        let (dmg_o, reach_o) = if sheet
            .inventory
            .iter()
            .any(|i| i.eq_ignore_ascii_case(&label))
            || sheet.weapon.to_lowercase().contains(&label.to_lowercase())
        {
            (
                sheet.weapon_damage.as_deref(),
                sheet.weapon_reach.as_deref(),
            )
        } else {
            (None, None)
        };
        match crate::identify_touch::identify_touch_report_with_overrides(
            &sheet.traits,
            &label,
            None,
            dmg_o,
            reach_o,
        ) {
            Ok(r) => vec![r.line],
            Err(d) => vec![d.reason],
        }
    }

    fn talk_lines(
        &self,
        campaign: &Campaign,
        raw: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<String> {
        self.talk_lines_with(campaign, raw, raw, llm)
    }

    /// Social pressure in `player_line` held against `holder_id`: shared skill spec + PC roll.
    /// `None` for banter, a missing pack catalog, or a sheet with no ability scores.
    /// The roll only informs the reply; talk never grants loot, flags, or victory.
    fn talk_pressure_roll(
        &self,
        campaign: &Campaign,
        holder_id: &str,
        player_line: &str,
    ) -> Option<(SkillCheckSpec, SkillCheckRoll)> {
        let spec = self
            .secrets
            .as_ref()?
            .bind_skill_pressure(player_line, holder_id)?;
        let seat = campaign.state.current_actor.as_str();
        let build = build_from_sheet(campaign.actors.get(seat)?)?;
        let seed = check_seed(
            campaign.state.rng_seed,
            u64::from(self.runtime.spend_count),
            player_line,
        );
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        let roll = resolve_spec(&spec, &build, &mut rng);
        Some((spec, roll))
    }

    /// Everything one talk beat commits before any model paints it.
    fn talk_beat(
        &self,
        campaign: &Campaign,
        bind_line: &str,
        player_line: &str,
    ) -> Result<TalkBeat, String> {
        let here = self.seat_scene(&campaign.state.current_actor);
        let Some(scene) = self.scenes.get(&here) else {
            return Err("No one to talk to here.".into());
        };
        let cast = self.room_cast(campaign, scene);
        let Some(target) = bind_presence_line(bind_line, &cast, scene.main.as_deref()) else {
            return Err("❓ Who? Name someone Present (e.g. talk to Ogre Soldier 2).".into());
        };
        let sheet = campaign.actors.get(&target.archetype_id);
        let voice = sheet.map(|s| s.voice.as_str()).unwrap_or("");
        let temper = sheet.map(|s| s.temperament.as_str()).unwrap_or("");
        let pressure = self.talk_pressure_roll(campaign, &target.archetype_id, player_line);

        let mut locked_outcome = vec![
            format!("npc={}", target.label),
            format!("scene={}", scene.name),
            "talk=true".into(),
        ];
        let mut banners = Vec::new();
        let mut check_success = None;
        if let Some((spec, roll)) = &pressure {
            banners.push(format_skill_report(roll));
            check_success = Some(roll.success);
            locked_outcome.extend([
                format!("check={}", roll.skill.as_str()),
                format!("check_label={}", spec.label),
                format!("dc={}", roll.dc),
                format!("roll={}", roll.roll),
                format!("success={}", roll.success),
                // Default-deny: a won talk check is a mood, never loot or progress.
                "grant=none".into(),
            ]);
        }
        let fallback = match &pressure {
            Some((_, roll)) if roll.success => {
                format!("💬 {} hesitates, then lets you finish.", target.label)
            }
            Some(_) => format!("💬 {} is unmoved.", target.label),
            None => format!(
                "💬 {} grunts. ({})",
                target.label,
                if voice.is_empty() { "curt" } else { voice }
            ),
        };
        let req = DialogueRequest {
            npc_name: target.label.clone(),
            card_summary: format!("{}: {voice}", target.label),
            card_dialog: format!("temper: {temper}"),
            situation: format!("at {}", scene.name),
            location: scene.name.clone(),
            player_line: player_line.to_string(),
            allowed_facts: sheet.map(|s| s.known_facts.clone()).unwrap_or_default(),
            memory: String::new(),
            player_action: String::new(),
            player_speech: player_line.to_string(),
            locked_outcome,
            check_success,
            setting: "Dark fantasy citadel infiltration — no modern tech.".into(),
            player_card: self.player_name.clone(),
        };
        Ok(TalkBeat {
            label: target.label,
            banners,
            req,
            fallback,
        })
    }

    /// `bind_line` picks the target (cast label); `player_line` is what the player actually said.
    fn talk_lines_with(
        &self,
        campaign: &Campaign,
        bind_line: &str,
        player_line: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<String> {
        let beat = match self.talk_beat(campaign, bind_line, player_line) {
            Ok(b) => b,
            Err(line) => return vec![line],
        };
        let line = match llm {
            Some(client) => {
                let painted = play::block_on_turn(generate_npc_line(client, &beat.req));
                let t = painted.line.trim();
                if t.is_empty() {
                    beat.fallback.clone()
                } else if t.starts_with('💬') {
                    t.to_string()
                } else {
                    format!("💬 {t}")
                }
            }
            None => beat.fallback.clone(),
        };
        let mut out = vec![format!("→ {}", beat.label)];
        out.extend(beat.banners);
        out.push(line);
        out
    }

    /// Returns (lines, victory_ended).
    fn fight_lines(
        &mut self,
        campaign: &mut Campaign,
        raw: &str,
        llm: Option<&dyn LlmClient>,
    ) -> (Vec<String>, bool) {
        let here = self.seat_scene(&campaign.state.current_actor);
        let Some(scene) = self.scenes.get(&here).cloned() else {
            return (vec!["No one to fight here.".into()], false);
        };
        let cast = self.room_cast(campaign, &scene);
        let Some(target) =
            bind_presence_line(raw, &cast, scene.main.as_deref())
        else {
            return (
                vec!["❓ Who? Name someone Present (e.g. fight Ogre Soldier 1).".into()],
                false,
            );
        };
        let Some(foe_sheet) = campaign.actors.get(&target.archetype_id).cloned() else {
            return (vec![format!("No sheet for {}.", target.archetype_id)], false);
        };
        let actor_id = campaign.state.current_actor.clone();
        let pc_sheet = campaign
            .actors
            .get(&actor_id)
            .cloned()
            .unwrap_or(foe_sheet.clone());
        let pc_name = campaign
            .actors
            .get(&actor_id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| self.player_name.clone());

        let pc_inj = self
            .runtime
            .injuries
            .get(&actor_id)
            .cloned()
            .unwrap_or_default();
        let foe_inj = self
            .runtime
            .injuries
            .get(&target.instance_id)
            .cloned()
            .unwrap_or_default();

        let attacker = fighter_from_actor_sheet(
            &pc_sheet,
            &actor_id,
            &pc_name,
            pc_inj,
            true,
        );
        let mut defender = fighter_from_actor_sheet(
            &foe_sheet,
            &target.instance_id,
            &target.label,
            foe_inj,
            false,
        );
        let seed = campaign.state.rng_seed.unwrap_or(1)
            ^ (self.runtime.dead_instances.len() as u64 + 1)
            ^ here.len() as u64;
        let posture = self.seat_concealment(&actor_id);
        let has_ambush = pc_sheet
            .traits
            .iter()
            .any(|t| t.eq_ignore_ascii_case("ambush"));
        let surprise = posture.blocks_auto_notice() && has_ambush;
        let swing = resolve_one_swing_mode(&attacker, &mut defender, seed, surprise);
        let dead = swing.dead;
        let hit = swing.hit;
        let weapon = pc_sheet.weapon.trim();
        let weapon = if weapon.is_empty() { "weapon" } else { weapon };

        let header = if surprise {
            format!("🗡️ Ambush on {}!", target.label)
        } else {
            self.mark_noise_scene(&here);
            format!("⚔️ You engage {}.", target.label)
        };

        let mut soft = Vec::new();
        let mut before = Vec::new();
        let mut after = Vec::new();
        if let Some(msg) = self.cancel_detect_for(&actor_id, "combat breaks your focus") {
            soft.push(msg.clone());
            after.push(msg);
        }
        soft.push(header.clone());
        soft.extend(swing.soft_lines.clone());

        // Director dice always — even when Narrator falls back or LLM is offline.
        // Ambush/engage header is omitted when Narrator paints; prepended on fallback.
        before.extend(swing.director_lines.clone());

        self.runtime
            .injuries
            .insert(target.instance_id.clone(), defender.injuries.clone());

        let mut reply_director = Vec::new();
        if posture.blocks_auto_notice() {
            if surprise
                && ambush_keeps_concealment(hit, &pc_sheet.weapon, &pc_sheet.traits)
            {
                // keep posture
            } else {
                self.set_seat_concealment(&actor_id, Concealment::Clear);
                let expose = if !surprise {
                    "The clash breaks your concealment.".to_string()
                } else if !hit {
                    "The miss gives you away.".to_string()
                } else {
                    "The strike is too loud — you are exposed.".to_string()
                };
                soft.push(expose.clone());
                after.push(expose);
                if !dead && !foe_sheet.player_controllable {
                    let mut pc_def = fighter_from_actor_sheet(
                        &pc_sheet,
                        &actor_id,
                        &pc_name,
                        self.runtime
                            .injuries
                            .get(&actor_id)
                            .cloned()
                            .unwrap_or_default(),
                        true,
                    );
                    let foe_atk = fighter_from_actor_sheet(
                        &foe_sheet,
                        &target.instance_id,
                        &target.label,
                        self.runtime
                            .injuries
                            .get(&target.instance_id)
                            .cloned()
                            .unwrap_or_default(),
                        false,
                    );
                    let reply = resolve_one_swing(&foe_atk, &mut pc_def, seed ^ 0xA11CE);
                    let back = format!("⚠ {} strikes back!", target.label);
                    soft.push(back.clone());
                    soft.extend(reply.soft_lines.clone());
                    reply_director.push(back);
                    reply_director.extend(reply.director_lines);
                    self.runtime
                        .injuries
                        .insert(actor_id.clone(), pc_def.injuries.clone());
                }
            }
        }
        before.extend(reply_director);

        let mut victory = false;
        if dead {
            if !self
                .runtime
                .dead_instances
                .iter()
                .any(|d| d == &target.instance_id)
            {
                self.runtime.dead_instances.push(target.instance_id.clone());
            }
            self.mark_body_scene(&here);
            let watchers: Vec<(String, String)> = self
                .runtime
                .placements
                .values()
                .filter(|p| {
                    p.scene_id == here
                        && p.instance_id != target.instance_id
                        && !self
                            .runtime
                            .dead_instances
                            .iter()
                            .any(|d| d == &p.instance_id)
                })
                .map(|p| (p.instance_id.clone(), p.archetype_id.clone()))
                .collect();
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed ^ 0xA1A1);
            for (iid, arch) in watchers {
                let alarm = self.try_alarm_in_scene(campaign, &here, &iid, &arch, &mut rng);
                soft.extend(alarm.clone());
                after.extend(alarm);
            }
            if target.archetype_id == "queen" {
                self.runtime.queen_slain = true;
                self.runtime.ending = Some("victory".into());
                victory = true;
                let win = "🏁 Assassin victory — the queen is dead.".to_string();
                soft.push(win.clone());
                after.push(win);
            }
        }
        self.persist_runtime(campaign);

        // Never reuse Ambush/engage as Narrator fallback when that header already
        // sits in `before` (online) — that duplicated "Ambush on …!" under 🪶.
        let is_fight_header = |l: &str| {
            l.contains("Ambush on") || l.contains("You engage")
        };
        let fallback = swing
            .soft_lines
            .iter()
            .find(|l| !is_fight_header(l))
            .cloned()
            .or_else(|| {
                soft.iter()
                    .find(|l| !is_fight_header(l))
                    .cloned()
            })
            .unwrap_or_else(|| format!("The exchange with {} lands.", target.label));

        let mut locked = vec![
            "combat_swing=true".into(),
            format!("hit={hit}"),
            format!("weapon={weapon}"),
            format!("foe={}", target.label),
            format!("dead={dead}"),
            format!("victory={victory}"),
            if surprise {
                "ambush=true".into()
            } else {
                "ambush=false".into()
            },
        ];
        for line in swing.director_lines.iter().chain(
            soft.iter().filter(|l| l.starts_with("♟️")),
        ) {
            locked.push(format!("director={line}"));
        }

        let involved = vec![
            Self::narration_card(&pc_sheet, &pc_name),
            Self::narration_card(&foe_sheet, &target.label),
        ];
        let action_card = if surprise {
            format!(
                "Ambush on {}\nHonor ONLY the locked Director outcome — describe the surprise strike \
in second person (the program will not print a separate Ambush banner). \
No new wounds, deaths, or loot beyond the lock.\n{}",
                target.label,
                swing.director_lines.join("\n")
            )
        } else {
            format!(
                "Fight {}\nHonor ONLY the locked Director outcome — describe the swing in second person. \
No new wounds, deaths, or loot beyond the lock.\n{}",
                target.label,
                swing.director_lines.join("\n")
            )
        };

        let painted = self.paint_beat(
            campaign,
            llm,
            &action_card,
            locked,
            Some(raw),
            &fallback,
            before,
            after,
            &involved,
        );
        // Live Narrator already carries the ambush/engage beat — drop the stock header.
        // Fallback / offline keeps the header so the feed still names the act.
        let used_fallback = painted.iter().any(|l| {
            strip_narrator_prefix(l).eq_ignore_ascii_case(&fallback)
        });
        if used_fallback || llm.is_none() {
            let mut out = vec![header];
            out.extend(painted);
            (out, victory)
        } else {
            (painted, victory)
        }
    }
}

/// Compare paint vs banners without the feed's Narrator prefix.
fn strip_narrator_prefix(s: &str) -> &str {
    s.trim()
        .strip_prefix('🪶')
        .map(str::trim_start)
        .unwrap_or_else(|| s.trim())
}

impl HexModule for CitadelHex {
    fn id(&self) -> &str {
        "blackfall"
    }

    fn handle_intent(
        &mut self,
        ctx: &mut HexContext<'_>,
        intent: &Intent,
    ) -> Result<HexOutput, String> {
        if intent.kind == IntentKind::Query && intent.raw.to_lowercase().contains("goal") {
            return Ok(HexOutput {
                lines: vec![
                    "Goal: slay Queen Seraphine (assassin). Antagonist: stop Dewrik and live."
                        .into(),
                ],
                ..Default::default()
            });
        }

        let (mut lines, ended, spent) =
            self.handle_line(ctx.campaign, &intent.raw, ctx.llm);
        let organ_trace = crate::turn::organ_trace_from_debug_lines(&lines);
        let mut fog_gate = false;
        if spent && !ended {
            let player_scene = self.seat_scene(&ctx.campaign.state.current_actor);
            let wander_notes = self.after_spent_action(ctx.campaign, &player_scene);
            lines.extend(wander_notes);
            let (next, fog) = self.advance_seat(ctx.campaign);
            if fog {
                fog_gate = true;
                lines.push(format!("⏸ {} — {}", next, fog_gate_prompt()));
            } else if Self::controllable_ids(ctx.campaign).len() > 1 {
                lines.push(format!("▶️ Now playing: {next}"));
            }
        }
        self.persist_runtime(ctx.campaign);
        Ok(HexOutput {
            lines,
            patches: vec![StorePatch {
                path: "runtime".into(),
                value: serde_json::to_value(&self.runtime).unwrap_or(json!({})),
            }],
            organ_trace,
            ended,
            fog_gate,
            ..Default::default()
        })
    }

    fn pass_seat(&mut self, ctx: &mut HexContext<'_>) -> Result<Option<HexOutput>, String> {
        let (next, fog) = self.advance_seat(ctx.campaign);
        let mut lines = vec![format!("▶️ Now playing: {next}")];
        if fog {
            lines.insert(0, format!("⏸ {} — {}", next, fog_gate_prompt()));
        }
        Ok(Some(HexOutput {
            lines,
            fog_gate: fog,
            ..Default::default()
        }))
    }

    fn scene_header(&self, campaign: &Campaign) -> Vec<String> {
        self.look_lines(campaign)
    }

    fn sticky_header(&self, campaign: &Campaign, include_intro: bool) -> Vec<String> {
        let mut h = Vec::new();
        if include_intro && !self.intro_shown {
            h.push(self.intro_prose());
            h.push(String::new());
        }
        h.extend(self.sticky_present_lines(campaign));
        h
    }

    fn scene_fingerprint(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.runtime.scene_id.hash(&mut hasher);
        // Seat map so co-op / antagonist handoffs also repaint Present.
        let mut seats: Vec<_> = self.runtime.seat_scenes.iter().collect();
        seats.sort_by(|a, b| a.0.cmp(b.0));
        for (seat, scene) in seats {
            seat.hash(&mut hasher);
            scene.hash(&mut hasher);
        }
        hasher.finish()
    }

    fn scene_paint_fingerprint(&self) -> u64 {
        self.scene_fingerprint()
    }

    fn scene_change_lines(
        &mut self,
        _llm: Option<&dyn LlmClient>,
        _player_line: Option<&str>,
    ) -> Vec<String> {
        // Travel already painted arrival in `try_go`; clear the latch so the CLI
        // does not spin a second empty "setting the scene" pass.
        if self.arrival_narrated {
            self.arrival_narrated = false;
        }
        Vec::new()
    }

    fn scene_arrival_lines(
        &mut self,
        _llm: Option<&dyn LlmClient>,
        _player_line: Option<&str>,
    ) -> Vec<String> {
        // Arrival prose is produced in `try_go` (has Campaign). Kernel hooks have no
        // campaign handle, so they stay empty — CLI must use this turn's 🪶 lines.
        Vec::new()
    }

    fn intro_prose(&self) -> String {
        let t = self.intro.trim();
        if t.is_empty() {
            "Blackfall Citadel — infiltrate and end the queen.".into()
        } else {
            t.to_string()
        }
    }

    fn mark_intro_shown(&mut self) {
        self.intro_shown = true;
    }

    fn status_footer(&self, campaign: &Campaign) -> String {
        let actor = campaign
            .actors
            .get(&campaign.state.current_actor)
            .map(|a| a.name.as_str())
            .unwrap_or(campaign.state.current_actor.as_str());
        let scene = self
            .scenes
            .get(&self.seat_scene(&campaign.state.current_actor))
            .map(|s| s.name.as_str())
            .unwrap_or("?");
        format!(
            "{actor} @ {scene} · {} · table {}",
            self.runtime.party_mode.label(),
            self.runtime.table_mode
        )
    }

    fn is_over(&self) -> bool {
        self.runtime.ending.is_some()
    }

    fn victory_ended(&self) -> bool {
        self.runtime.ending.as_deref() == Some("victory") || self.runtime.queen_slain
    }

    fn victory_outro_text(&self) -> String {
        let t = self.outro.trim();
        if t.is_empty() {
            "The queen is dead. You vanish into the night.".into()
        } else {
            t.to_string()
        }
    }

    fn reset(&mut self, campaign: &Campaign) {
        *self = Self::from_campaign(campaign);
        self.runtime = CitadelRuntime::default();
        self.intro_shown = false;
    }

    fn set_player_name(&mut self, name: &str) {
        let t = name.trim();
        if !t.is_empty() {
            self.player_name = t.to_string();
        }
    }

    fn player_name(&self) -> String {
        self.player_name.clone()
    }

    fn needs_chargen(&self, _campaign: &Campaign) -> bool {
        false
    }
}

/// Party-mode menu lines for the CLI prompt.
pub fn party_mode_menu_lines() -> Vec<String> {
    vec![
        "🎭 Blackfall party mode".into(),
        "  1) Solo — Dewrik (player1) only".into(),
        "  2) Co-op — duplicate Dewrik seats (table pve)".into(),
        "  3) Antagonist — Dewrik + Warden (table pvp)".into(),
        "Reply solo, coop, or antagonist.".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alarm::{sheet_is_vip, ProtectState};
    use crate::detect::sheet_can_detect;
    use crate::duty::{scene_is_wine_cellar, sheet_wine_drinker, WineGlass};
    use crate::vigilance::{tick_detect_resolve, tick_protect};

    fn match_exit(exits: &[String], dest: &str) -> Option<String> {
        let d = dest.trim();
        if d.is_empty() {
            return None;
        }
        let lower = d.to_lowercase();
        exits
            .iter()
            .find(|e| e.eq_ignore_ascii_case(d) || e.to_lowercase().contains(&lower))
            .cloned()
    }

    impl CitadelHex {
        fn tick_detect_resolve(&mut self, _campaign: &mut Campaign) -> Vec<String> {
            let (notes, clear) = tick_detect_resolve(&mut self.runtime.vigilance);
            if let Some(scene) = clear {
                self.clear_concealment_in(&scene);
            }
            notes
        }

        fn tick_protect(&mut self, campaign: &mut Campaign, player_scene: &str) -> Vec<String> {
            let exits = self.exits_map();
            let dead: HashSet<String> = self.runtime.dead_instances.iter().cloned().collect();
            tick_protect(
                &mut self.runtime.vigilance,
                &mut self.runtime.placements,
                &dead,
                &campaign.actors,
                &exits,
                player_scene,
            )
        }
    }

    /// Hall session whose PC carries ability scores (a stale save may hold only hp).
    fn social_session() -> (CitadelHex, Campaign) {
        let (hex, mut campaign) = super::tests_support::hall_session();
        let pc = campaign.actors.get_mut(PLAYER1).expect("pc sheet");
        pc.stats = json!({"hp": 10, "max_hp": 10, "str": 8, "dex": 16, "con": 12,
                          "int": 12, "wis": 14, "cha": 8});
        (hex, campaign)
    }

    #[test]
    fn sheet_without_abilities_skips_the_roll() {
        let (hex, mut campaign) = super::tests_support::hall_session();
        let pc = campaign.actors.get_mut(PLAYER1).expect("pc sheet");
        pc.stats = json!({"hp": 10, "max_hp": 10});
        let lines = hex.talk_lines_with(&campaign, BIND, PUSH, None);
        assert!(!lines.join("\n").contains('🎲'), "{lines:?}");
        assert!(lines.last().unwrap().starts_with('💬'));
    }

    const PUSH: &str = "persuade him to let me pass";
    const BIND: &str = "talk to Ogre Soldier 2";

    #[test]
    fn talk_without_llm_and_without_pressure_is_unchanged() {
        let (hex, campaign) = super::tests_support::hall_session();
        let lines = hex.talk_lines_with(&campaign, BIND, "good evening", None);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0], "→ Ogre Soldier 2");
        assert!(lines[1].starts_with('💬') && lines[1].contains("grunts"), "{lines:?}");
        assert!(!lines.join("\n").contains('🎲'));
        // Plain keyword form takes the same path.
        assert_eq!(hex.talk_lines(&campaign, BIND, None), lines);
    }

    #[test]
    fn social_pressure_rolls_shared_check_offline() {
        let (hex, campaign) = social_session();
        let lines = hex.talk_lines_with(&campaign, BIND, PUSH, None);
        let text = lines.join("\n");
        assert_eq!(lines[0], "→ Ogre Soldier 2");
        assert!(text.contains("🎲 Persuasion (CHA)"), "{text}");
        assert!(text.contains("vs DC 13"), "pack generic DC: {text}");
        assert!(lines.last().unwrap().starts_with('💬'), "{text}");
        // Same line, same turn: same roll.
        assert_eq!(lines, hex.talk_lines_with(&campaign, BIND, PUSH, None));
    }

    #[test]
    fn talk_beat_locks_check_and_grants_nothing() {
        let (hex, campaign) = social_session();
        let beat = hex.talk_beat(&campaign, BIND, PUSH).expect("bound");
        let won = beat.banners[0].contains("✅");
        assert_eq!(beat.req.check_success, Some(won));
        let locked = beat.req.locked_outcome.join(" ");
        assert!(locked.contains("check=persuasion"), "{locked}");
        assert!(locked.contains("dc=13"), "{locked}");
        assert!(locked.contains(&format!("success={won}")), "{locked}");
        assert!(locked.contains("grant=none"), "{locked}");
        assert!(!locked.contains("victory"), "{locked}");
        assert!(hex.runtime.ending.is_none());

        let intimidate = hex
            .talk_beat(&campaign, BIND, "intimidate him or else")
            .expect("bound");
        assert!(intimidate.banners[0].contains("Intimidation"));

        let banter = hex.talk_beat(&campaign, BIND, "what a lovely evening").expect("bound");
        assert!(banter.banners.is_empty());
        assert_eq!(banter.req.check_success, None);
        assert!(!banter.req.locked_outcome.join(" ").contains("grant="));
    }

    #[test]
    fn social_talk_with_fake_llm_sets_check_and_keeps_banner() {
        use hexbee_provider::FakeLlm;
        let (hex, campaign) = social_session();
        let llm = FakeLlm::new([
            r#"{"line":"Ogre Soldier 2 squints at you and says nothing more."}"#,
            r#"{"line":"Ogre Soldier 2 squints at you and says nothing more."}"#,
            r#"{"line":"Ogre Soldier 2 squints at you and says nothing more."}"#,
        ]);
        let lines = hex.talk_lines_with(&campaign, BIND, PUSH, Some(&llm));
        let text = lines.join("\n");
        assert!(text.contains("🎲 Persuasion"), "banner stays program-owned: {text}");
        assert!(lines.last().unwrap().starts_with('💬'), "{text}");
        let beat = hex.talk_beat(&campaign, BIND, PUSH).unwrap();
        assert!(beat.req.check_success.is_some());
    }

    #[test]
    fn banter_with_fake_llm_has_no_check() {
        use hexbee_provider::FakeLlm;
        let (hex, campaign) = super::tests_support::hall_session();
        let llm = FakeLlm::new([r#"{"line":"Ogre Soldier 2 grunts at the weather."}"#]);
        let lines = hex.talk_lines_with(&campaign, BIND, "what a lovely evening", Some(&llm));
        assert!(!lines.join("\n").contains('🎲'), "{lines:?}");
        assert!(lines.last().unwrap().starts_with('💬'));
    }

    #[test]
    fn social_line_through_play_line_rolls_once_and_stays_in_scene() {
        let (mut hex, mut campaign) = social_session();
        let (lines, ended, spent) =
            hex.play_line(&mut campaign, "talk to Ogre Soldier 2 persuade", None);
        assert!(!ended && spent, "{lines:?} ended={ended} spent={spent}");
        let text = lines.join("\n");
        assert_eq!(text.matches('🎲').count(), 1, "{text}");
        assert!(hex.runtime.ending.is_none());
    }

    #[test]
    fn party_mode_parse() {
        assert_eq!(PartyMode::parse("solo"), Some(PartyMode::Solo));
        assert_eq!(PartyMode::parse("2"), Some(PartyMode::Coop));
        assert_eq!(PartyMode::parse("antagonist"), Some(PartyMode::Antagonist));
    }

    #[test]
    fn match_exit_case_insensitive() {
        let exits = vec!["Hall".into(), "CB1".into()];
        assert_eq!(match_exit(&exits, "hall").as_deref(), Some("Hall"));
        assert_eq!(match_exit(&exits, "cb1").as_deref(), Some("CB1"));
    }

    #[test]
    fn load_blackfall_pack_if_present() {
        // Unit-test cwd is the crate dir; resolve pack from the workspace root.
        let root = {
            let from_cwd = CitadelHex::workspace_dir();
            if from_cwd.join("canon").join("hex.toml").is_file() {
                from_cwd
            } else {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join("adventures")
                    .join("Blackfall Citadel")
            }
        };
        if !root.join("canon").join("hex.toml").is_file() {
            panic!("Blackfall pack missing at {}", root.display());
        }
        let campaign = Campaign::load(&root).expect("blackfall load");
        assert_eq!(campaign.config.id, "blackfall");
        assert!(campaign.scenes.contains_key("S"));
        assert!(campaign.scenes.contains_key("Hall"));
        assert!(campaign.scenes.contains_key("H4"));
        let h11 = campaign.scenes.get("H11").unwrap();
        assert!(h11.exit_targets().iter().any(|e| e == "Hall"));
        let study = campaign.scenes.get("Study").unwrap();
        assert!(study.exit_targets().iter().any(|e| e == "Living"));
        assert_eq!(
            campaign.scenes.get("Dining").and_then(|s| s.main.as_deref()),
            Some("queen")
        );
        // Reach Hall from S
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec!["S".to_string()];
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur.clone()) {
                continue;
            }
            if let Some(sc) = campaign.scenes.get(&cur) {
                for e in sc.exit_targets() {
                    stack.push(e);
                }
            }
        }
        assert!(seen.contains("Hall"), "Hall unreachable: {seen:?}");
        assert_eq!(seen.len(), campaign.scenes.len());

        let hall = campaign.scenes.get("Hall").expect("Hall");
        assert_eq!(hall.presence_ids().len(), 6, "{:?}", hall.presence_ids());
        assert_eq!(
            hall.occupants.iter().filter(|id| *id == "Ogre").count(),
            2
        );
        assert_eq!(
            hall
                .occupants
                .iter()
                .filter(|id| *id == "Ogre_patrol")
                .count(),
            4
        );
        for id in hall.presence_ids() {
            assert!(
                campaign.actors.contains_key(&id),
                "missing archetype sheet for occupant {id}"
            );
        }
        let expanded = crate::roster::expand_occupant_instances(&hall.presence_ids());
        assert!(expanded.iter().any(|(i, _)| i == "Ogre#1"));
        assert!(expanded.iter().any(|(i, _)| i == "Ogre_patrol#4"));

        let mut hex = CitadelHex::from_campaign(&campaign);
        let mut campaign = campaign;
        // Ignore soft-save runtime — smoke the pack seed.
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        let look = hex.look_lines(&campaign).join("\n");
        assert!(look.contains("Present:"), "{look}");
        assert!(look.contains("Ogre Soldier 1"), "{look}");
        assert!(
            look.contains("Ogre Soldier"),
            "expected numbered ogre cast: {look}"
        );
        // Instance numbers are pack-global; Hall may not own #1 / #4.
        assert!(
            look.contains("Ogre#") && look.contains("Ogre_patrol#"),
            "expected numbered ogre instances: {look}"
        );
        assert!(look.contains("greeter: Ogre_patrol"), "{look}");
        assert!(
            !look.contains("Ogre_hall_"),
            "clone sheets should be gone: {look}"
        );

        hex.apply_party_mode(&mut campaign, PartyMode::Solo);
        assert_eq!(
            CitadelHex::controllable_ids(&campaign),
            vec![PLAYER1.to_string()],
        );
        hex.apply_party_mode(&mut campaign, PartyMode::Coop);
        let seats = CitadelHex::controllable_ids(&campaign);
        assert!(seats.contains(&PLAYER1.to_string()));
        assert!(seats.contains(&PLAYER1_B.to_string()));
        assert!(!seats.contains(&PLAYER2.to_string()));
        hex.apply_party_mode(&mut campaign, PartyMode::Antagonist);
        let seats = CitadelHex::controllable_ids(&campaign);
        assert!(seats.contains(&PLAYER1.to_string()));
        assert!(seats.contains(&PLAYER2.to_string()));
        assert_eq!(hex.runtime.table_mode, "pvp");

        // Talk uses shared presence bind + offline sheet fallback (no stub).
        hex.apply_party_mode(&mut campaign, PartyMode::Solo);
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        campaign.state.current_actor = PLAYER1.into();
        let talk = hex
            .talk_lines(&campaign, "talk to Ogre Soldier 2", None)
            .join("\n");
        assert!(
            talk.contains("Ogre Soldier 2") && talk.contains('💬'),
            "expected real talk paint, got {talk}"
        );
        assert!(!talk.to_lowercase().contains("stub"), "{talk}");

        // Fight persists injuries / may mark dead — does not set victory unless queen.
        let (fight, victory) = hex.fight_lines(&mut campaign, "fight Ogre Soldier 1", None);
        let joined = fight.join("\n");
        assert!(joined.contains('⚔') || joined.contains("engage"), "{joined}");
        assert!(!victory);
        let hit_ogre = hex
            .runtime
            .injuries
            .keys()
            .chain(hex.runtime.dead_instances.iter())
            .any(|id| id.starts_with("Ogre"));
        assert!(hit_ogre, "expected injury or death for an Ogre instance");

        // Wander: every 3 spends, patrols with wandering trait pick a random exit.
        hex.ensure_placements();
        let before: Vec<(String, String)> = hex
            .runtime
            .placements
            .values()
            .filter(|p| p.archetype_id == "Ogre_patrol")
            .map(|p| (p.instance_id.clone(), p.scene_id.clone()))
            .collect();
        assert!(!before.is_empty(), "expected seeded patrols");
        let hall_exits = campaign
            .scenes
            .get("Hall")
            .map(|s| s.exit_targets())
            .unwrap_or_default();
        assert!(!hall_exits.is_empty());
        // Put all patrols in Hall so a move must leave via Hall exits.
        for p in hex.runtime.placements.values_mut() {
            if p.archetype_id == "Ogre_patrol" {
                p.scene_id = "Hall".into();
            }
        }
        hex.runtime.spend_count = 0;
        let n1 = hex.after_spent_action(&mut campaign, "Hall");
        let n2 = hex.after_spent_action(&mut campaign, "Hall");
        assert!(n1.is_empty() && n2.is_empty(), "no move before 3rd spend");
        let n3 = hex.after_spent_action(&mut campaign, "Hall");
        let moved = hex
            .runtime
            .placements
            .values()
            .filter(|p| p.archetype_id == "Ogre_patrol" && p.scene_id != "Hall")
            .count();
        assert!(
            moved > 0,
            "expected at least one patrol to leave Hall after 3 spends; notes={n3:?}"
        );
        for p in hex.runtime.placements.values() {
            if p.archetype_id == "Ogre_patrol" && p.scene_id != "Hall" {
                assert!(
                    hall_exits.contains(&p.scene_id),
                    "patrol went to unknown exit {}",
                    p.scene_id
                );
            }
        }
        let left: Vec<String> = hex
            .runtime
            .placements
            .values()
            .filter(|p| p.archetype_id == "Ogre_patrol" && p.scene_id != "Hall")
            .map(|p| p.instance_id.clone())
            .collect();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        let look_hall = hex.look_lines(&campaign).join("\n");
        for id in &left {
            assert!(
                !look_hall.contains(id),
                "left patrol {id} still in Hall look: {look_hall}"
            );
        }
        assert!(!n3.is_empty(), "expected leave notes when patrols exit player room; {n3:?}");

        // Locks: S→CB1 needs dungeon key or lockpick.
        assert!(campaign.scenes.get("S").unwrap().exit_lock("CB1").is_some());
        hex.runtime.scene_id = "S".into();
        hex.runtime.seat_scenes.insert(PLAYER1.into(), "S".into());
        campaign.state.current_actor = PLAYER1.into();
        // Clear key from inventory temporarily.
        let had = campaign
            .actors
            .get_mut(PLAYER1)
            .map(|a| {
                let inv = a.inventory.clone();
                a.inventory.retain(|i| !i.to_lowercase().contains("key"));
                inv
            })
            .unwrap_or_default();
        let blocked = hex.try_go(&mut campaign, "CB1", None, "go CB1").join("\n");
        assert!(
            blocked.to_lowercase().contains("lock"),
            "expected locked deny, got {blocked}"
        );
        if let Some(a) = campaign.actors.get_mut(PLAYER1) {
            a.inventory = had;
            if !a.inventory.iter().any(|i| i.to_lowercase().contains("key")) {
                a.inventory.push("dungeon key".into());
            }
        }
        let opened = hex.try_go(&mut campaign, "CB1", None, "go CB1").join("\n");
        assert!(
            opened.contains("CB1") || opened.contains("Cell Block"),
            "expected key unlock travel, got {opened}"
        );

        // Secret: Hall laundry curtain.
        hex.runtime.scene_id = "Hall".into();
        hex.runtime.seat_scenes.insert(PLAYER1.into(), "Hall".into());
        let look_secret = hex.look_lines(&campaign).join("\n");
        assert!(
            !look_secret.contains("Laundry"),
            "secret exit should be hidden: {look_secret}"
        );
        let revealed = hex
            .try_reveal_secret(&campaign, "pull curtain")
            .expect("reveal");
        assert!(revealed.join(" ").contains("Laundry"));
        let look2 = hex.look_lines(&campaign).join("\n");
        assert!(look2.contains("Laundry"), "{look2}");

        // Identifying-touch on Myst Knife.
        let touch = hex.touch_lines(&campaign, "touch Myst Knife").join("\n");
        assert!(
            touch.contains("reach") || touch.contains("damage"),
            "{touch}"
        );

        // AOS: clear in Hall with hostiles.
        hex.set_seat_concealment(PLAYER1, Concealment::Clear);
        let aos = hex.attack_on_sight(&mut campaign).join("\n");
        assert!(
            aos.contains("Spotted") || aos.contains("attacks"),
            "expected AOS, got {aos}"
        );

        // Saferoom + VIP traits from pack.
        assert!(
            crate::alarm::scene_is_saferoom(&campaign.scenes.get("Throneroom").unwrap().flags),
            "Throneroom should be saferoom"
        );
        assert!(
            scene_is_wine_cellar(&campaign.scenes.get("Cellar").unwrap().flags),
            "Cellar should be wine_cellar"
        );
        let queen = campaign.actors.get("queen").unwrap();
        assert!(sheet_is_vip(&queen.traits, &queen.flags));
        assert!(sheet_wine_drinker(&queen.traits, &queen.flags));
        let warden = campaign.actors.get(PLAYER2).unwrap();
        assert!(sheet_can_detect(&warden.traits, &warden.flags));
        assert!(sheet_cupbearer(&warden.traits, &warden.flags));

        // Protect: shared tick moves VIP toward saferoom.
        hex.ensure_placements();
        if let Some(q) = hex.runtime.placements.get_mut("queen") {
            q.scene_id = "Dining".into();
        }
        hex.runtime.vigilance.mark_body("Hall");
        hex.runtime.vigilance.protect = Some(ProtectState::start("queen", "Throneroom"));
        let before = hex
            .runtime
            .placements
            .get("queen")
            .map(|p| p.scene_id.clone())
            .unwrap();
        assert_eq!(before, "Dining");
        let prot = hex.tick_protect(&mut campaign, "Hall");
        let after = hex
            .runtime
            .placements
            .get("queen")
            .map(|p| p.scene_id.clone())
            .unwrap();
        assert_ne!(after, "Dining", "VIP should step toward saferoom; notes={prot:?}");
        assert!(
            hex.saferoom_id().as_deref() == Some("Throneroom"),
            "saferoom pick"
        );

        // Detect two-turn via shared VigilanceState.
        hex.apply_party_mode(&mut campaign, PartyMode::Antagonist);
        campaign.state.current_actor = PLAYER2.into();
        hex.runtime.seat_scenes.insert(PLAYER2.into(), "Hall".into());
        hex.runtime.vigilance.detect = None;
        let cast = hex.try_detect(&campaign, None, "detect").join("\n");
        assert!(cast.to_lowercase().contains("detect"), "{cast}");
        assert!(hex
            .runtime
            .vigilance
            .detect
            .as_ref()
            .unwrap()
            .is_pending());
        hex.set_seat_concealment(PLAYER1, Concealment::Stealth);
        hex.runtime.seat_scenes.insert(PLAYER1.into(), "Hall".into());
        let skip = hex.tick_detect_resolve(&mut campaign);
        assert!(skip.is_empty(), "cast spend must not resolve: {skip:?}");
        let revealed = hex.tick_detect_resolve(&mut campaign).join("\n");
        assert!(
            revealed.to_lowercase().contains("detect") || revealed.contains("bare"),
            "{revealed}"
        );
        assert_eq!(hex.seat_concealment(PLAYER1), Concealment::Clear);

        // Wine: spend clock + fill / cellar restock through shared helpers.
        hex.ensure_bottle(&campaign);
        hex.runtime.vigilance.wine_glass = WineGlass::full();
        hex.runtime.spend_count = 3;
        let wine_notes = hex.after_spent_action(&mut campaign, "Dining");
        if hex
            .runtime
            .placements
            .get("queen")
            .map(|p| p.scene_id.as_str())
            == Some("Dining")
        {
            assert!(
                hex.runtime.vigilance.wine_glass.empty,
                "glass should empty on spend 4; notes={wine_notes:?}"
            );
        } else {
            hex.runtime.vigilance.wine_glass.mark_empty();
        }
        let pours_before = hex.runtime.vigilance.cupbearer_bottle_pours.max(3);
        hex.runtime.vigilance.cupbearer_bottle_pours = pours_before;
        let vip_here = hex
            .runtime
            .placements
            .get("queen")
            .map(|p| p.scene_id.clone())
            .unwrap_or_else(|| "Throneroom".into());
        if let Some(q) = hex.runtime.placements.get_mut("queen") {
            q.scene_id = vip_here.clone();
        }
        hex.runtime
            .seat_scenes
            .insert(PLAYER2.into(), vip_here.clone());
        campaign.state.current_actor = PLAYER2.into();
        hex.runtime.vigilance.wine_glass.mark_empty();
        let filled = hex
            .try_fill_glass(&mut campaign, None, "fill glass")
            .join("\n");
        assert!(
            filled.contains("refill") || filled.contains("🍷"),
            "{filled}"
        );
        assert_eq!(
            hex.runtime.vigilance.cupbearer_bottle_pours,
            pours_before - 1
        );
        assert!(!hex.runtime.vigilance.wine_glass.empty);
        hex.runtime.vigilance.cupbearer_bottle_pours = 0;
        hex.runtime.vigilance.wine_glass.mark_empty();
        let dry = hex
            .try_fill_glass(&mut campaign, None, "fill glass")
            .join("\n");
        assert!(
            dry.to_lowercase().contains("empty") || dry.to_lowercase().contains("cellar"),
            "{dry}"
        );
        hex.runtime
            .seat_scenes
            .insert(PLAYER2.into(), "Cellar".into());
        let fetched = hex
            .try_fetch_bottle(&mut campaign, None, "take wine")
            .join("\n");
        assert!(
            fetched.to_lowercase().contains("bottle") || fetched.contains("pours"),
            "{fetched}"
        );
        assert!(
            (3..=6).contains(&hex.runtime.vigilance.cupbearer_bottle_pours),
            "fresh bottle 3-6, got {}",
            hex.runtime.vigilance.cupbearer_bottle_pours
        );
    }

    fn blackfall_root() -> PathBuf {
        let from_cwd = CitadelHex::workspace_dir();
        if from_cwd.join("canon").join("hex.toml").is_file() {
            from_cwd
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("adventures")
                .join("Blackfall Citadel")
        }
    }

    #[test]
    fn offline_go_and_stealth_use_program_fallback() {
        let root = blackfall_root();
        assert!(root.join("canon").join("hex.toml").is_file());
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "S".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "S".into());
        let before = hex.scene_paint_fingerprint();
        let go = hex.try_go(&mut campaign, "CB2", None, "go CB2").join("\n");
        assert!(go.contains('🪶'), "{go}");
        assert!(
            go.contains("You go to CB2"),
            "{go}"
        );
        assert!(
            !go.contains("Present:"),
            "travel feed must not reprint Present; sticky owns the roster:\n{go}"
        );
        assert_ne!(
            before,
            hex.scene_paint_fingerprint(),
            "travel must change scene paint fingerprint for CLI layout"
        );
        let sticky = hex.sticky_header(&campaign, false).join("\n");
        assert!(sticky.contains('📍'), "{sticky}");
        assert!(sticky.contains("Present:"), "{sticky}");
        assert!(
            !sticky.contains("Rusty chains") && !sticky.contains("torchlight"),
            "sticky is Present layout, not full look prose: {sticky}"
        );
        let stealth = hex
            .try_conceal(&mut campaign, Concealment::Stealth, None, "stealth")
            .join("\n");
        assert!(stealth.contains('🪶'), "{stealth}");
        assert!(
            stealth.to_lowercase().contains("stealth")
                || stealth.contains("d20")
                || stealth.contains("DC"),
            "{stealth}"
        );
        assert_eq!(
            stealth.matches("vs DC").count(),
            1,
            "stealth report must not double when paint falls back:\n{stealth}"
        );
    }

    #[test]
    fn maze_paths_show_room_ids_and_sticky_names_the_cell() {
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        let mut hub = hex.scenes.get("S").unwrap().clone();
        hub.exits = vec![
            ExitDef::Simple("maze_a".into()),
            ExitDef::Simple("maze_b".into()),
            ExitDef::Simple("maze_c".into()),
        ];
        hex.scenes.insert("S".into(), hub);
        for id in ["maze_a", "maze_b", "maze_c"] {
            hex.scenes.insert(
                id.into(),
                SceneDef {
                    id: id.into(),
                    name: "Hedge Maze".into(),
                    alias: "HM".into(),
                    description: "Green walls.".into(),
                    exits: vec![ExitDef::Simple("S".into())],
                    props: vec![],
                    main: None,
                    occupants: vec![],
                    flags: serde_json::json!({}),
                },
            );
        }
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "S".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "S".into());
        let ways = hex.ways_out_display(hex.scenes.get("S").unwrap());
        assert_eq!(ways, vec!["maze_a", "maze_b", "maze_c"]);
        let go = hex
            .try_go(&mut campaign, "maze_b", None, "go maze_b")
            .join("\n");
        assert!(go.contains("You go to maze_b"), "{go}");
        assert_eq!(hex.seat_scene(PLAYER1), "maze_b");
        let sticky = hex.sticky_header(&campaign, false).join("\n");
        assert!(
            sticky.contains("Hedge Maze (maze_b)") || sticky.contains("maze_b"),
            "sticky must name the maze cell:\n{sticky}"
        );
        assert!(
            sticky.contains("Paths:"),
            "sticky lists Paths not Ways out:\n{sticky}"
        );
        let back = hex.ways_out_display(hex.scenes.get("maze_b").unwrap());
        assert_eq!(back, vec!["S"]);
    }

    #[test]
    fn go_keyword_spends_the_seat() {
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "S".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "S".into());
        let spends_before = hex.runtime.spend_count;
        let (lines, ended, spent) = hex.handle_line(&mut campaign, "go CB2", None);
        assert!(spent, "go must spend the seat, lines={lines:?}");
        assert!(!ended);
        assert!(lines.iter().any(|l| l.contains("CB2") || l.contains('🪶')), "{lines:?}");
        // handle_intent increments spend_count in after_spent; handle_line alone marks spent.
        assert_eq!(hex.runtime.spend_count, spends_before);
        let player_scene = hex.seat_scene(PLAYER1);
        let _ = hex.after_spent_action(&mut campaign, &player_scene);
        assert_eq!(hex.runtime.spend_count, spends_before + 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stub_llm_go_invokes_arrival_paint() {
        use hexbee_provider::FakeLlm;
        let root = blackfall_root();
        assert!(root.join("canon").join("hex.toml").is_file());
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "S".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "S".into());
        let llm = FakeLlm::new([
            r#"{"line":"Damp stone leads you into CB2.","noticed":[]}"#,
        ]);
        let go = hex
            .try_go(&mut campaign, "CB2", Some(&llm), "go CB2")
            .join("\n");
        assert!(go.contains("Damp stone leads you into CB2."), "{go}");
        assert!(go.contains('🪶'), "{go}");
        assert!(
            !go.contains("Present:"),
            "painted travel must not dump Present:\n{go}"
        );
        let sticky = hex.sticky_header(&campaign, false).join("\n");
        assert!(sticky.contains("Present:"), "{sticky}");
        // Stub queue empty → next paint falls back to program travel line.
        let back = hex.try_go(&mut campaign, "S", Some(&llm), "go S").join("\n");
        assert!(back.contains("You go to S") || back.contains('🪶'), "{back}");
    }

    #[test]
    fn play_line_emits_organ_debug_for_look() {
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        let (lines, _, _) = hex.play_line(&mut campaign, "look", None);
        let joined = lines.join("\n");
        assert!(
            lines.iter().any(|l| l.starts_with("🔧 Purpose")),
            "expected organ trace:\n{joined}"
        );
        assert!(joined.contains('🪶'), "look must paint:\n{joined}");
        assert!(
            !joined.contains("Present:"),
            "look must not dump Present board (sticky owns it):\n{joined}"
        );
        let organ = crate::turn::organ_trace_from_debug_lines(&lines);
        assert!(
            organ.iter().any(|t| t.contains("Purpose")),
            "{organ:?}"
        );
    }

    #[test]
    fn play_line_emits_organ_debug_for_go() {
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "S".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "S".into());
        let (lines, _, _) = hex.play_line(&mut campaign, "go CB2", None);
        let joined = lines.join("\n");
        assert!(
            lines.iter().any(|l| l.starts_with("🔧 Purpose") && l.contains("go")),
            "expected go organ trace:\n{joined}"
        );
        assert!(joined.contains('🪶'), "{joined}");
    }

    #[test]
    fn dead_occupant_stays_visible_on_look_and_present() {
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        let corpse_id = hex
            .runtime
            .placements
            .values()
            .find(|p| p.scene_id == "Hall" && p.archetype_id.starts_with("Ogre"))
            .map(|p| p.instance_id.clone())
            .expect("hall ogre");
        hex.runtime.dead_instances.push(corpse_id.clone());
        let scene = hex.scenes.get("Hall").expect("Hall").clone();
        let living = hex.room_cast(&campaign, &scene);
        assert!(
            living.iter().all(|t| t.instance_id != corpse_id),
            "dead must leave fight/talk cast"
        );
        let look = hex.look_lines(&campaign).join("\n");
        assert!(
            look.contains("(dead)") && look.contains(&corpse_id),
            "look must keep the body:\n{look}"
        );
        let sticky = hex.sticky_header(&campaign, false).join("\n");
        assert!(
            sticky.contains("(dead)") && sticky.contains(&corpse_id),
            "Present must keep the body:\n{sticky}"
        );
        let req = hex.scene_request(&campaign, Some("look"));
        assert!(
            req.visible_facts.iter().any(|f| f.contains("(dead)")),
            "arrival/look paint facts must include body: {:?}",
            req.visible_facts
        );
        assert!(
            req.visible_cards.iter().any(|c| c.contains("(dead)")),
            "arrival cards must include body: {:?}",
            req.visible_cards
        );
    }

    #[test]
    fn offline_fight_shows_director_and_header_once() {
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        let (fight, _) = hex.fight_lines(&mut campaign, "fight Ogre Soldier 1", None);
        let joined = fight.join("\n");
        assert!(
            joined.contains("Ambush on") || joined.contains("You engage"),
            "{joined}"
        );
        assert!(
            joined.contains("♟️") && joined.contains("d20"),
            "offline fight must still show Director dice:\n{joined}"
        );
        assert!(
            joined.matches("Ambush on").count()
                + joined.matches("You engage").count()
                <= 1,
            "header at most once:\n{joined}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stub_llm_fight_shows_director_then_flavor() {
        use hexbee_provider::FakeLlm;
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        let llm = FakeLlm::new([
            r#"{"line":"You close on the ogre with a tight blade angle.\nSteel bites — he reels against the torchlight.","noticed":[]}"#,
        ]);
        let (fight, _) =
            hex.fight_lines(&mut campaign, "fight Ogre Soldier 1", Some(&llm));
        let joined = fight.join("\n");
        assert!(
            joined.contains("♟️") && joined.contains("d20"),
            "expected Director dice:\n{joined}"
        );
        assert!(
            joined.contains("tight blade") || joined.contains("Steel bites"),
            "expected multi-sentence flavor:\n{joined}"
        );
        assert!(joined.contains('🪶'), "{joined}");
        let pawn = joined.find("♟️").expect("pawn");
        let feather = joined.find('🪶').expect("feather");
        assert!(
            pawn < feather,
            "Director must precede Narrator:\n{joined}"
        );
        assert!(
            !joined.contains("Ambush on") && !joined.contains("You engage"),
            "stock Ambush/engage header must be omitted when Narrator paints:\n{joined}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stub_llm_fight_fallback_keeps_engage_header() {
        use hexbee_provider::FakeLlm;
        let root = blackfall_root();
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime
            .seat_scenes
            .insert(PLAYER1.into(), "Hall".into());
        // Empty queue → action paint falls back to program soft line.
        let llm = FakeLlm::new(Vec::<String>::new());
        let (fight, _) =
            hex.fight_lines(&mut campaign, "fight Ogre Soldier 1", Some(&llm));
        let joined = fight.join("\n");
        assert!(
            joined.contains("Ambush on") || joined.contains("You engage"),
            "fallback must keep stock header:\n{joined}"
        );
        assert!(
            joined.matches("Ambush on").count()
                + joined.matches("You engage").count()
                <= 1,
            "header once only:\n{joined}"
        );
    }
}

/// Shared fixture for the play-loop tests: the Blackfall pack seated in the Hall.
#[cfg(test)]
mod tests_support {
    use super::*;

    pub(super) fn hall_session() -> (CitadelHex, Campaign) {
        let from_cwd = CitadelHex::workspace_dir();
        let root = if from_cwd.join("canon").join("hex.toml").is_file() {
            from_cwd
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("adventures")
                .join("Blackfall Citadel")
        };
        let mut campaign = Campaign::load(&root).expect("blackfall load");
        let mut hex = CitadelHex::from_campaign(&campaign);
        hex.runtime = Default::default();
        hex.ensure_placements();
        campaign.state.current_actor = PLAYER1.into();
        hex.runtime.scene_id = "Hall".into();
        hex.runtime.seat_scenes.insert(PLAYER1.into(), "Hall".into());
        (hex, campaign)
    }
}
