use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::activity::{home_for, Activity, ActorStance};
use crate::combat::{
    DiseaseSheet, InjurySheet, InventoryCharges, MoraleBoard, ResourceConfig, ResourceSheet,
    SceneDistances, SceneHazard, SchoolEffect, SkillRanks,
};
use crate::progress::ExpSpentLedger;
use crate::weapons::Weapon;

/// Hot-seat honesty: allied (PvE) vs antagonistic (PvP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TableMode {
    #[default]
    Pve,
    Pvp,
}

/// Binary sex for characters and creatures (he/she, sir/ma'am). No pronouns field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Sex {
    #[default]
    Male,
    Female,
}

impl Sex {
    pub fn as_str(self) -> &'static str {
        match self {
            Sex::Male => "male",
            Sex::Female => "female",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "male" | "m" | "man" | "boy" => Some(Sex::Male),
            "female" | "f" | "woman" | "girl" => Some(Sex::Female),
            _ => None,
        }
    }
}

fn default_player_look() -> String {
    "an ordinary traveler".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Location {
    /// Street / porch in front of the tavern door.
    #[default]
    Outside,
    MainHall,
    Kitchen,
    Upstairs,
    StorageRoom,
}

impl Location {
    pub fn display_name(self) -> &'static str {
        match self {
            Location::Outside => "outside the tavern",
            Location::MainHall => "main hall",
            Location::Kitchen => "kitchen",
            Location::Upstairs => "upstairs bedrooms",
            Location::StorageRoom => "storage room",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let n = name.trim().to_lowercase();
        match n.as_str() {
            "outside" | "street" | "porch" | "door" | "front" => Some(Location::Outside),
            "hall" | "main" | "main hall" | "main_hall" | "tavern" | "inside" | "in" => {
                Some(Location::MainHall)
            }
            "kitchen" | "cook" => Some(Location::Kitchen),
            "upstairs" | "bedroom" | "bedrooms" | "rooms" | "inn" => Some(Location::Upstairs),
            "storage" | "storage room" | "storage_room" | "store" | "cellar" => {
                Some(Location::StorageRoom)
            }
            _ => None,
        }
    }

    /// Scan free text for a destination (e.g. "go to the kitchen").
    pub fn parse_from_text(text: &str) -> Option<Self> {
        let lower = text.to_lowercase();
        // Down before up — "go down the stairs" must not latch onto upstairs.
        if lower.contains("downstairs")
            || lower.contains("down the stairs")
            || lower.contains("down stairs")
            || (lower.contains("stairs") && lower.contains("down"))
        {
            return Some(Location::MainHall);
        }
        if lower.contains("upstairs")
            || lower.contains("bedroom")
            || lower.contains("up the stairs")
            || (lower.contains("stairs") && lower.contains("up"))
        {
            return Some(Location::Upstairs);
        }
        if lower.contains("kitchen") {
            return Some(Location::Kitchen);
        }
        if lower.contains("storage") || lower.contains("cellar") {
            return Some(Location::StorageRoom);
        }
        if lower.contains("outside") || lower.contains("street") || lower.contains("porch") {
            return Some(Location::Outside);
        }
        if lower.contains("main hall")
            || lower.contains("into the hall")
            || lower.contains("to the hall")
            || lower.contains("enter the hall")
            || lower.contains("enter hall")
        {
            return Some(Location::MainHall);
        }
        None
    }

    pub fn plan_tag(self) -> &'static str {
        match self {
            Location::Outside => "outside",
            Location::MainHall => "hall",
            Location::Kitchen => "kitchen",
            Location::Upstairs => "upstairs",
            Location::StorageRoom => "storage",
        }
    }

    pub fn is_interior(self) -> bool {
        !matches!(self, Location::Outside)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NpcId {
    Dewr,
    Sally,
    Groll,
    Dremis,
    Patron,
    Goblin,
}

impl NpcId {
    pub fn display_name(self) -> &'static str {
        match self {
            NpcId::Dewr => "Dewr",
            NpcId::Sally => "Sally",
            NpcId::Groll => "Groll",
            NpcId::Dremis => "Dremis",
            NpcId::Patron => "a patron",
            NpcId::Goblin => "a goblin",
        }
    }

    /// CLI / feed icon for this character.
    pub fn icon(self) -> &'static str {
        match self {
            NpcId::Dewr => "👺",
            NpcId::Sally => "🍺",
            NpcId::Groll => "🐉",
            NpcId::Dremis => "⚔️",
            NpcId::Patron => "🧔",
            NpcId::Goblin => "👹",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let n = name.trim().to_lowercase();
        let n = crate::slang::resolve_npc_alias(&n).unwrap_or(n.as_str());
        match n {
            "dewr" => Some(NpcId::Dewr),
            "sally" | "wench" => Some(NpcId::Sally),
            "groll" | "dragon" | "newt" => Some(NpcId::Groll),
            "dremis" | "warlord" | "knight" => Some(NpcId::Dremis),
            "patron" => Some(NpcId::Patron),
            "goblin" => Some(NpcId::Goblin),
            _ => None,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            NpcId::Dewr => "dewr",
            NpcId::Sally => "sally",
            NpcId::Groll => "groll",
            NpcId::Dremis => "dremis",
            NpcId::Patron => "patron",
            NpcId::Goblin => "goblin",
        }
    }
}

/// Room-only soft prop currently in hand (never career / inventory).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftWield {
    pub scene: String,
    pub interest_id: String,
    pub label: String,
    pub weapon: Weapon,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerState {
    /// Display name for the traveler (status bar + POV prompts).
    #[serde(default = "default_player_name")]
    pub name: String,
    #[serde(default)]
    pub sex: Sex,
    /// Brief appearance line for NPC reaction and action flavor.
    #[serde(default = "default_player_look")]
    pub look: String,
    pub hp: i32,
    pub max_hp: i32,
    pub gold: i32,
    pub weapon: Weapon,
    /// Ephemeral improvised soft weapon for this room only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_wield: Option<SoftWield>,
    /// SRD 5e-shaped build (abilities + skill proficiencies).
    #[serde(default)]
    pub build: crate::skills::CharacterBuild,
    pub has_password: bool,
    pub has_amulet: bool,
    pub sally_tip_discount: bool,
    pub sally_charmed: bool,
    pub dewr_backed_down: bool,
    pub aura_cleared: bool,
    pub met_dewr: bool,
    /// Dewr's door-tax scam has been paid, called out, or fought through.
    pub dewr_scam_cleared: bool,
    /// Groll dismissed vague banter — hall spotlight may shift to the sealed panel.
    #[serde(default)]
    pub groll_rebuffed: bool,
    /// Player noticed the proud wall panel / storage seam (explore lead for Groll).
    #[serde(default)]
    pub noticed_storage_seal: bool,
    /// Panel seal opened after the word was used (travel or press). Soft smash cannot set this.
    #[serde(default)]
    pub storage_seal_broken: bool,
    /// First abandon without the amulet already warned — second leave runs the ambush.
    #[serde(default)]
    pub leave_warned: bool,
    /// Open wounds / scars — empty means healthy.
    #[serde(default)]
    pub injuries: InjurySheet,
    #[serde(default)]
    pub diseases: DiseaseSheet,
    #[serde(default)]
    pub resources: ResourceSheet,
    /// Off-hand weapon when dual-wielding.
    #[serde(default)]
    pub off_hand: Option<Weapon>,
    #[serde(default)]
    pub dual_wield_proficient: bool,
    #[serde(default)]
    pub mounted: bool,
    /// Per-item charges, quiver, skill slots — program-owned.
    #[serde(default)]
    pub gear_charges: InventoryCharges,
    /// School / weapon / trap proficiency ranks (Destruction school ≠ pistol).
    #[serde(default)]
    pub skill_ranks: SkillRanks,
}

impl PlayerState {
    pub fn skill_bonus(&self, skill: crate::skills::Skill) -> i32 {
        self.build.skill_bonus(skill)
    }
}

fn default_player_name() -> String {
    "You".into()
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            name: default_player_name(),
            sex: Sex::Male,
            look: default_player_look(),
            hp: 10,
            max_hp: 10,
            gold: 100,
            weapon: Weapon::Knife,
            soft_wield: None,
            build: crate::skills::CharacterBuild::default(),
            has_password: false,
            has_amulet: false,
            sally_tip_discount: false,
            sally_charmed: false,
            dewr_backed_down: false,
            aura_cleared: false,
            met_dewr: false,
            dewr_scam_cleared: false,
            groll_rebuffed: false,
            noticed_storage_seal: false,
            storage_seal_broken: false,
            leave_warned: false,
            injuries: InjurySheet::default(),
            diseases: DiseaseSheet::default(),
            resources: ResourceSheet::default(),
            off_hand: None,
            dual_wield_proficient: false,
            mounted: false,
            gear_charges: InventoryCharges::default(),
            skill_ranks: SkillRanks::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NpcRuntime {
    pub id: NpcId,
    pub hp: i32,
    pub max_hp: i32,
    pub weapon: Weapon,
    pub alive: bool,
    /// Current room — program-owned presence.
    #[serde(default)]
    pub scene: Location,
    /// Duty / home room.
    #[serde(default)]
    pub home: Location,
    #[serde(default)]
    pub activity: Activity,
    #[serde(default)]
    pub stance: ActorStance,
    #[serde(default)]
    pub injuries: InjurySheet,
    #[serde(default)]
    pub diseases: DiseaseSheet,
    #[serde(default)]
    pub factions: Vec<String>,
    #[serde(default)]
    pub size: crate::combat::CreatureSize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldState {
    pub location: Location,
    pub player: PlayerState,
    pub dremis: NpcRuntime,
    pub dewr: NpcRuntime,
    pub groll: NpcRuntime,
    pub sally: NpcRuntime,
    pub sword_offer_available: bool,
    pub sword_offer_taken: bool,
    pub first_talk_pending: bool,
    /// Prop ids the player has noticed here (kitchen door, patron's trade, etc.).
    #[serde(default)]
    pub discovered_props: Vec<String>,
    /// Soft-flag ids from the world file the player has looked for or observed.
    #[serde(default)]
    pub discovered_soft: Vec<String>,
    /// Soft details whose local stake or check already succeeded.
    #[serde(default)]
    pub soft_resolved: Vec<String>,
    /// Seated actor ids who have already acted in this round.
    #[serde(default)]
    pub round_gone: Vec<String>,
    /// Short committed outcomes from this round, for the NPC phase.
    #[serde(default)]
    pub round_log: Vec<String>,
    /// Attitude, heat, time, declared runtime flags — not canon truth.
    #[serde(flatten)]
    pub situation: crate::worlds::Situation,
    /// Soft scene distances for combat / interaction (no grid).
    #[serde(default)]
    pub distances: SceneDistances,
    #[serde(default)]
    pub morale: MoraleBoard,
    #[serde(default)]
    pub resource_config: ResourceConfig,
    /// Last committed combat round log (for LLM narration).
    #[serde(default)]
    pub last_combat_log: String,
    /// Typed school effects (illusion / conjuration / alteration) — program-owned.
    #[serde(default)]
    pub school_effects: Vec<SchoolEffect>,
    /// Ward / trap hazards in the scene.
    #[serde(default)]
    pub hazards: Vec<SceneHazard>,
    /// Per-reference EXP spent this world playthrough (pools refill on new session).
    #[serde(default)]
    pub exp_spent: ExpSpentLedger,
    /// Scene id slug → mark ids (`body`, `dirty`, `alarm`, …).
    #[serde(default)]
    pub scene_marks: HashMap<String, Vec<String>>,
    /// Per seated actor id → room (multi-PC). Acting seat syncs to [`location`].
    #[serde(default)]
    pub seat_scenes: HashMap<String, Location>,
    #[serde(default)]
    pub table_mode: TableMode,
    /// When false, hydrate quest NPC home/scene from tavern defaults (old saves).
    #[serde(default)]
    pub presence_ready: bool,
    /// Persisted scene outcome: `death` / `bad_ending` / `victory`.
    #[serde(default)]
    pub scene_end: Option<String>,
}

impl Default for WorldState {
    fn default() -> Self {
        Self {
            location: Location::Outside,
            player: PlayerState::default(),
            dremis: NpcRuntime {
                id: NpcId::Dremis,
                hp: 20,
                max_hp: 20,
                weapon: Weapon::BattleAxe,
                alive: true,
                scene: Location::StorageRoom,
                home: Location::StorageRoom,
                activity: Activity::Idle,
                stance: ActorStance::default(),
                injuries: InjurySheet::default(),
                diseases: DiseaseSheet::default(),
                factions: vec!["storage".into()],
                size: crate::combat::CreatureSize::Medium,
            },
            dewr: NpcRuntime {
                id: NpcId::Dewr,
                hp: 8,
                max_hp: 8,
                weapon: Weapon::Knife,
                alive: true,
                scene: Location::Outside,
                home: Location::Outside,
                activity: Activity::Idle,
                stance: ActorStance::default(),
                injuries: InjurySheet::default(),
                diseases: DiseaseSheet::default(),
                factions: vec!["door_goblins".into()],
                size: crate::combat::CreatureSize::Small,
            },
            groll: NpcRuntime {
                id: NpcId::Groll,
                hp: 8,
                max_hp: 8,
                weapon: Weapon::Mace,
                alive: true,
                scene: Location::MainHall,
                home: Location::MainHall,
                activity: Activity::Idle,
                stance: ActorStance::default(),
                injuries: InjurySheet::default(),
                diseases: DiseaseSheet::default(),
                factions: vec![],
                size: crate::combat::CreatureSize::Medium,
            },
            sally: NpcRuntime {
                id: NpcId::Sally,
                hp: 8,
                max_hp: 8,
                weapon: Weapon::None,
                alive: true,
                scene: Location::MainHall,
                home: Location::MainHall,
                activity: Activity::Idle,
                stance: ActorStance::default(),
                injuries: InjurySheet::default(),
                diseases: DiseaseSheet::default(),
                factions: vec!["tavern_staff".into()],
                size: crate::combat::CreatureSize::Medium,
            },
            sword_offer_available: true,
            sword_offer_taken: false,
            first_talk_pending: true,
            discovered_props: Vec::new(),
            discovered_soft: Vec::new(),
            soft_resolved: Vec::new(),
            round_gone: Vec::new(),
            round_log: Vec::new(),
            situation: crate::worlds::Situation::default(),
            distances: SceneDistances::default(),
            morale: MoraleBoard::default(),
            resource_config: ResourceConfig::default(),
            last_combat_log: String::new(),
            school_effects: Vec::new(),
            hazards: Vec::new(),
            exp_spent: ExpSpentLedger::default(),
            scene_marks: HashMap::new(),
            seat_scenes: HashMap::new(),
            table_mode: TableMode::Pve,
            presence_ready: true,
            scene_end: None,
        }
    }
}

impl WorldState {
    pub fn attitude_toward(&self, npc: &str) -> i32 {
        self.situation.attitude_toward(npc)
    }

    pub fn npc_flag(&self, npc: &str, flag: &str) -> bool {
        self.situation.npc_flag(npc, flag)
    }

    pub fn check_fail_count(&self, secret_id: &str) -> u32 {
        self.situation.check_fail_count(secret_id)
    }

    pub fn set_npc_flag(&mut self, npc: &str, flag: &str) {
        if let Some(f) = crate::worlds::SituationFlag::parse(flag) {
            self.situation.apply(crate::worlds::SituationKnob::NpcFlag {
                npc: npc.to_string(),
                flag: f,
            });
        } else {
            // Canon sheet flags (sworn_silent, etc.) — seed only, not runtime minted.
            self.situation.seed_canon_npc_flag(npc, flag);
        }
    }

    /// Hydrate quest NPC rooms from tavern homes when loading older saves.
    pub fn ensure_presence(&mut self) {
        if self.presence_ready {
            return;
        }
        for (rt, id) in [
            (&mut self.dewr, NpcId::Dewr),
            (&mut self.sally, NpcId::Sally),
            (&mut self.groll, NpcId::Groll),
            (&mut self.dremis, NpcId::Dremis),
        ] {
            let home = home_for(id);
            rt.home = home;
            // Outside is the serde default for missing fields — treat as unset for non-Dewr.
            if matches!(id, NpcId::Dewr) {
                if rt.scene == Location::Outside || rt.scene == home {
                    rt.scene = home;
                }
            } else if rt.scene == Location::Outside {
                rt.scene = home;
            }
            // Storage is sealed — only Dremis belongs there.
            if !matches!(id, NpcId::Dremis) && rt.scene == Location::StorageRoom {
                rt.scene = home;
            }
        }
        if self.player.dewr_scam_cleared && self.dewr.alive {
            // After scam clear, Dewr may loiter in the hall (legacy visible_npcs).
            if self.dewr.scene == Location::Outside {
                self.dewr.scene = Location::MainHall;
            }
        }
        self.presence_ready = true;
    }

    pub fn npc(&self, id: NpcId) -> Option<&NpcRuntime> {
        match id {
            NpcId::Dewr => Some(&self.dewr),
            NpcId::Sally => Some(&self.sally),
            NpcId::Groll => Some(&self.groll),
            NpcId::Dremis => Some(&self.dremis),
            NpcId::Patron | NpcId::Goblin => None,
        }
    }

    pub fn npc_mut(&mut self, id: NpcId) -> Option<&mut NpcRuntime> {
        match id {
            NpcId::Dewr => Some(&mut self.dewr),
            NpcId::Sally => Some(&mut self.sally),
            NpcId::Groll => Some(&mut self.groll),
            NpcId::Dremis => Some(&mut self.dremis),
            NpcId::Patron | NpcId::Goblin => None,
        }
    }

    pub fn scene_slug(loc: Location) -> &'static str {
        match loc {
            Location::Outside => "outside",
            Location::MainHall => "main_hall",
            Location::Kitchen => "kitchen",
            Location::Upstairs => "upstairs",
            Location::StorageRoom => "storage_room",
        }
    }

    pub fn marks_at(&self, loc: Location) -> Vec<String> {
        self.scene_marks
            .get(Self::scene_slug(loc))
            .cloned()
            .unwrap_or_default()
    }

    pub fn add_mark(&mut self, loc: Location, mark: &str) {
        let key = Self::scene_slug(loc).to_string();
        let entry = self.scene_marks.entry(key).or_default();
        if !entry.iter().any(|m| m == mark) {
            entry.push(mark.to_string());
        }
    }

    pub fn clear_mark(&mut self, loc: Location, mark: &str) {
        let key = Self::scene_slug(loc);
        if let Some(entry) = self.scene_marks.get_mut(key) {
            entry.retain(|m| m != mark);
        }
    }

    /// Sync acting seat room into [`location`] (and seat map).
    pub fn set_acting_seat_scene(&mut self, actor_id: &str, loc: Location) {
        self.location = loc;
        self.seat_scenes.insert(actor_id.to_string(), loc);
    }

    pub fn seat_scene(&self, actor_id: &str) -> Location {
        self.seat_scenes
            .get(actor_id)
            .copied()
            .unwrap_or(self.location)
    }
}
