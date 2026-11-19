use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;
use tracing::{debug, info};

use crate::actor::ActorSheet;
use crate::config::HexConfig;
use crate::discover::load_pack_prose;
use crate::goals::GoalsDoc;
use crate::patch::{path_matches_pattern, StorePatch};
use crate::scene::SceneDef;
use crate::soft::{
    load_session_meta, resolve_roots, write_session_meta, SessionMeta, SoftSave,
};
use crate::transcript::{TranscriptBeat, TranscriptLog};

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("toml error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("patch path not writable: {path}")]
    PathNotWritable { path: String },
    #[error("missing file: {0}")]
    Missing(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CampaignState {
    pub current_scene: String,
    pub current_actor: String,
    #[serde(default = "default_continue_budget")]
    pub continue_budget: u8,
    #[serde(default)]
    pub rng_seed: Option<u64>,
    #[serde(default)]
    pub clock: u32,
    /// Hex-specific runtime blob (WorldState for tavern).
    #[serde(default)]
    pub runtime: serde_json::Value,
}

fn default_continue_budget() -> u8 {
    1
}

impl Default for CampaignState {
    fn default() -> Self {
        Self {
            current_scene: "outside".into(),
            current_actor: "pc".into(),
            continue_budget: 1,
            rng_seed: None,
            clock: 0,
            runtime: serde_json::Value::Object(Default::default()),
        }
    }
}

/// Which file holds the world document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldFileKind {
    Markdown,
    Yaml,
}

/// On-disk campaign — canon pack (read-only) + session save (writable).
#[derive(Debug, Clone)]
pub struct Campaign {
    /// Workspace root that holds `canon/` and `saves/`, or a legacy single tree.
    pub root: PathBuf,
    /// Drop-and-play pack. Play must not write here.
    pub pack_root: PathBuf,
    /// This playthrough. All soft scars and state live here.
    pub save_root: PathBuf,
    pub config: HexConfig,
    /// Canon world prose (`world.md` or legacy yaml body).
    pub world_md: String,
    pub world_kind: WorldFileKind,
    /// New-game briefing from pack `intro.md` (empty if missing).
    pub intro_md: String,
    /// Victory ending from pack `outro.md` (empty if missing).
    pub outro_md: String,
    pub goals: GoalsDoc,
    pub scenes: HashMap<String, SceneDef>,
    pub actors: HashMap<String, ActorSheet>,
    pub state: CampaignState,
    pub transcript: TranscriptLog,
    pub soft: SoftSave,
    pub session: SessionMeta,
    pub dirty: bool,
}

impl Campaign {
    /// Load a workspace (`canon/` + `saves/<session>/`) or a legacy single campaign folder.
    pub fn load(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let (pack_root, save_root) = resolve_roots(&root);
        Self::load_pack_save(root, pack_root, save_root)
    }

    pub fn load_pack_save(
        workspace: PathBuf,
        pack_root: PathBuf,
        save_root: PathBuf,
    ) -> Result<Self> {
        info!(
            pack = %pack_root.display(),
            save = %save_root.display(),
            "loading campaign pack and save"
        );

        let config = if pack_root.join("hex.toml").exists() {
            let raw = fs::read_to_string(pack_root.join("hex.toml"))?;
            toml::from_str(&raw)?
        } else {
            HexConfig::default()
        };

        let (world_md, world_kind) = load_world_body(&pack_root)?;
        let intro_md = load_pack_prose(&pack_root, "intro.md");
        let outro_md = load_pack_prose(&pack_root, "outro.md");
        let goals = load_goals(&pack_root)?;
        let scenes = load_records(&pack_root.join("scenes"), |scene: &SceneDef| scene.id.clone())?;
        let mut actors =
            load_records(&pack_root.join("actors"), |actor: &ActorSheet| actor.id.clone())?;

        // Living sheets from the save override presets when present.
        let sheet_actors =
            load_records(&save_root.join("sheets"), |actor: &ActorSheet| actor.id.clone())?;
        for (id, sheet) in sheet_actors {
            actors.insert(id, sheet);
        }

        fs::create_dir_all(&save_root)?;
        let session = load_session_meta(&save_root)?;

        let state = if save_root.join("state.json").exists() {
            serde_json::from_str(&fs::read_to_string(save_root.join("state.json"))?)?
        } else {
            CampaignState::default()
        };

        let transcript = if save_root.join("transcript.jsonl").exists() {
            load_transcript_jsonl(&save_root.join("transcript.jsonl"))?
        } else {
            TranscriptLog::default()
        };

        let soft = SoftSave::load(&save_root)?;

        Ok(Self {
            root: workspace,
            pack_root,
            save_root,
            config,
            world_md,
            world_kind,
            intro_md,
            outro_md,
            goals,
            scenes,
            actors,
            state,
            transcript,
            soft,
            session,
            dirty: false,
        })
    }

    /// Path to authored secrets in the pack.
    pub fn secrets_path(&self) -> PathBuf {
        let yaml = self.pack_root.join("secrets.yaml");
        if yaml.exists() {
            yaml
        } else {
            self.pack_root.join("secrets.json")
        }
    }

    /// Write only the session save. Canon pack stays untouched.
    pub fn save(&mut self) -> Result<()> {
        fs::create_dir_all(&self.save_root)?;
        fs::create_dir_all(self.save_root.join("sheets"))?;
        fs::create_dir_all(self.save_root.join("locks"))?;
        fs::create_dir_all(self.save_root.join("snapshots"))?;

        write_session_meta(&self.save_root, &self.session)?;

        for actor in self.actors.values() {
            if actor.player_controllable || actor.id == "pc" {
                let path = self.save_root.join("sheets").join(format!("{}.yaml", actor.id));
                write_yaml(&path, actor)?;
            }
        }

        let state_tmp = self.save_root.join("state.json.tmp");
        fs::write(&state_tmp, serde_json::to_string_pretty(&self.state)?)?;
        fs::rename(state_tmp, self.save_root.join("state.json"))?;

        save_transcript_jsonl(&self.save_root.join("transcript.jsonl"), &self.transcript)?;

        let snap = self.save_root.join("snapshots").join("last.json");
        fs::write(&snap, serde_json::to_string_pretty(&self.state)?)?;

        self.soft.save(&self.save_root)?;

        self.dirty = false;
        debug!(path = %self.save_root.display(), "session save written");
        Ok(())
    }

    pub fn apply_patches(&mut self, patches: &[StorePatch], writable: &[String]) -> Result<()> {
        for patch in patches {
            if !writable.iter().any(|p| path_matches_pattern(&patch.path, p)) {
                return Err(StoreError::PathNotWritable {
                    path: patch.path.clone(),
                });
            }
            apply_one_patch(self, patch)?;
        }
        self.dirty = true;
        Ok(())
    }

    pub fn append_transcript(&mut self, beat: TranscriptBeat) {
        self.transcript.append(beat);
        self.dirty = true;
    }

    /// Wipe progress: default scene/actor, empty runtime, empty transcript and soft scars.
    /// Canon pack files are kept. PC name + chargen reset so a new game re-prompts.
    pub fn reset_progress(&mut self) {
        self.state = CampaignState::default();
        self.transcript = TranscriptLog::default();
        self.soft = SoftSave::default();
        self.soft.mark_dirty();
        if let Some(pc) = self.actors.get_mut("pc") {
            pc.name = "You".into();
            // Clear 5e sheet so character creator runs again.
            if let Some(obj) = pc.stats.as_object_mut() {
                for key in [
                    "str",
                    "dex",
                    "con",
                    "int",
                    "wis",
                    "cha",
                    "skills",
                    "preset",
                    "proficiency_bonus",
                    "chargen_done",
                    "might",
                    "nerve",
                    "wit",
                ] {
                    obj.remove(key);
                }
            }
        }
        self.dirty = true;
        info!(path = %self.root.display(), "campaign progress reset");
    }

    pub fn writable_paths(&self) -> Vec<String> {
        self.config
            .grants
            .iter()
            .find(|g| g.capability == "store.patch")
            .map(|g| g.writable_paths.clone())
            .unwrap_or_default()
    }

    pub fn controllable_actors(&self) -> Vec<&ActorSheet> {
        self.actors
            .values()
            .filter(|a| a.player_controllable || a.id == "pc")
            .collect()
    }

    pub fn next_actor_id(&self) -> Option<String> {
        let mut ids: Vec<_> = self
            .controllable_actors()
            .into_iter()
            .map(|a| a.id.clone())
            .collect();
        ids.sort();
        if ids.is_empty() {
            return None;
        }
        let cur = &self.state.current_actor;
        if let Some(pos) = ids.iter().position(|id| id == cur) {
            Some(ids[(pos + 1) % ids.len()].clone())
        } else {
            Some(ids[0].clone())
        }
    }
}

fn apply_one_patch(campaign: &mut Campaign, patch: &StorePatch) -> Result<()> {
    let parts: Vec<&str> = patch.path.split('.').collect();
    match parts.as_slice() {
        ["state", field] => set_state_field(&mut campaign.state, field, &patch.value),
        ["runtime", rest @ ..] => set_runtime_field(&mut campaign.state.runtime, rest, &patch.value),
        ["actors", id, field] => {
            if let Some(actor) = campaign.actors.get_mut(*id) {
                set_actor_field(actor, field, &patch.value);
            }
        }
        ["scenes", id, "flags", flag] => {
            if let Some(scene) = campaign.scenes.get_mut(*id) {
                if let Some(obj) = scene.flags.as_object_mut() {
                    obj.insert(flag.to_string(), patch.value.clone());
                }
            }
        }
        _ => {
            debug!(path = %patch.path, "patch applied to runtime fallback");
            set_runtime_field(
                &mut campaign.state.runtime,
                &[patch.path.as_str()],
                &patch.value,
            );
        }
    }
    Ok(())
}

fn set_state_field(state: &mut CampaignState, field: &str, value: &serde_json::Value) {
    match field {
        "current_scene" => {
            if let Some(s) = value.as_str() {
                state.current_scene = s.into();
            }
        }
        "current_actor" => {
            if let Some(s) = value.as_str() {
                state.current_actor = s.into();
            }
        }
        "continue_budget" => {
            if let Some(n) = value.as_u64() {
                state.continue_budget = n as u8;
            }
        }
        "clock" => {
            if let Some(n) = value.as_u64() {
                state.clock = n as u32;
            }
        }
        "rng_seed" => state.rng_seed = value.as_u64(),
        _ => {}
    }
}

fn set_runtime_field(runtime: &mut serde_json::Value, path: &[&str], value: &serde_json::Value) {
    if path.is_empty() {
        *runtime = value.clone();
        return;
    }
    if !runtime.is_object() {
        *runtime = serde_json::json!({});
    }
    let mut cur = runtime;
    for (i, key) in path.iter().enumerate() {
        if i == path.len() - 1 {
            if let Some(map) = cur.as_object_mut() {
                map.insert(key.to_string(), value.clone());
            }
        } else {
            if !cur.get(*key).map(|v| v.is_object()).unwrap_or(false) {
                if let Some(map) = cur.as_object_mut() {
                    map.insert(key.to_string(), serde_json::json!({}));
                }
            }
            cur = cur.get_mut(*key).unwrap();
        }
    }
}

fn set_actor_field(actor: &mut ActorSheet, field: &str, value: &serde_json::Value) {
    match field {
        "inventory" => {
            if let Some(arr) = value.as_array() {
                actor.inventory = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
            }
        }
        "flags" => {
            if let Some(arr) = value.as_array() {
                actor.flags = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
            }
        }
        "stats" => actor.stats = value.clone(),
        _ => {}
    }
}

fn load_world_body(root: &Path) -> Result<(String, WorldFileKind)> {
    let yaml_path = root.join("world.yaml");
    if yaml_path.exists() {
        return Ok((fs::read_to_string(yaml_path)?, WorldFileKind::Yaml));
    }
    let md = fs::read_to_string(root.join("world.md")).unwrap_or_default();
    Ok((md, WorldFileKind::Markdown))
}

fn load_goals(root: &Path) -> Result<GoalsDoc> {
    let yaml_path = root.join("goals.yaml");
    if yaml_path.exists() {
        return Ok(serde_yaml::from_str(&fs::read_to_string(yaml_path)?)?);
    }
    let json_path = root.join("goals.json");
    if json_path.exists() {
        return Ok(serde_json::from_str(&fs::read_to_string(json_path)?)?);
    }
    Ok(GoalsDoc { goals: vec![] })
}

/// Load `.yaml` records, then `.json` only when that id is not already present.
fn load_records<T, F>(dir: &Path, id_of: F) -> Result<HashMap<String, T>>
where
    T: DeserializeOwned,
    F: Fn(&T) -> String,
{
    let mut map = HashMap::new();
    if !dir.is_dir() {
        return Ok(map);
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if matches!(ext, "yaml" | "yml" | "json") {
            paths.push(path);
        }
    }
    paths.sort_by(|a, b| {
        let rank = |p: &Path| {
            match p.extension().and_then(|e| e.to_str()) {
                Some("yaml" | "yml") => 0,
                _ => 1,
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
    });
    for path in paths {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let raw = fs::read_to_string(&path)?;
        let item: T = if ext == "json" {
            serde_json::from_str(&raw)?
        } else {
            serde_yaml::from_str(&raw)?
        };
        let id = id_of(&item);
        map.entry(id).or_insert(item);
    }
    Ok(map)
}

fn write_yaml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let body = serde_yaml::to_string(value)?;
    fs::write(path, body)?;
    Ok(())
}

fn load_transcript_jsonl(path: &Path) -> Result<TranscriptLog> {
    let raw = fs::read_to_string(path)?;
    let mut beats = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        beats.push(serde_json::from_str(line)?);
    }
    Ok(TranscriptLog { beats })
}

fn save_transcript_jsonl(path: &Path, log: &TranscriptLog) -> Result<()> {
    let mut out = String::new();
    for beat in &log.beats {
        out.push_str(&serde_json::to_string(beat)?);
        out.push('\n');
    }
    fs::write(path, out)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::StorePatch;

    #[test]
    fn pack_save_split_does_not_write_canon() {
        let root = std::env::temp_dir().join(format!("hexbee-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pack = root.join("canon");
        let save = root.join("saves").join("default");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir_all(&save).unwrap();
        fs::write(pack.join("world.md"), "# Pack\n\n## Hard facts\n- stay").unwrap();
        fs::write(
            pack.join("hex.toml"),
            r#"id = "t"
name = "T"
version = "0.1.0"
[[grants]]
capability = "store.patch"
kind = "grant"
writable_paths = ["state.*", "runtime", "runtime.*"]
"#,
        )
        .unwrap();
        let mut campaign = Campaign::load(&root).unwrap();
        campaign.state.current_scene = "main_hall".into();
        campaign.soft.upsert_scene(crate::soft::SoftScene {
            id: "main_hall".into(),
            source: crate::soft::SoftSceneSource::Canon,
            interests: vec![],
        });
        campaign.save().unwrap();
        assert!(save.join("state.json").exists());
        assert!(save.join("scenes").join("main_hall.yaml").exists());
        assert!(!pack.join("state.json").exists());
        let world_after = fs::read_to_string(pack.join("world.md")).unwrap();
        assert!(world_after.contains("# Pack"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn round_trip_state() {
        let dir = std::env::temp_dir().join(format!("hexbee-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut campaign = Campaign {
            root: dir.clone(),
            pack_root: dir.clone(),
            save_root: dir.clone(),
            config: HexConfig::default(),
            world_md: "# Test".into(),
            world_kind: WorldFileKind::Markdown,
            intro_md: String::new(),
            outro_md: String::new(),
            goals: GoalsDoc { goals: vec![] },
            scenes: HashMap::new(),
            actors: HashMap::new(),
            state: CampaignState {
                current_scene: "outside".into(),
                current_actor: "pc".into(),
                continue_budget: 1,
                rng_seed: Some(42),
                clock: 0,
                runtime: serde_json::json!({"hp": 10}),
            },
            transcript: TranscriptLog::default(),
            soft: SoftSave::default(),
            session: SessionMeta::default(),
            dirty: true,
        };

        campaign.save().unwrap();
        let loaded = Campaign::load(&dir).unwrap();
        assert_eq!(loaded.state.current_scene, "outside");
        assert_eq!(loaded.state.rng_seed, Some(42));
        assert_eq!(loaded.state.runtime["hp"], 10);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_patch_state() {
        let mut campaign = empty_campaign();
        let writable = campaign.writable_paths();
        campaign
            .apply_patches(
                &[StorePatch::set_str("state.current_scene", "main_hall")],
                &writable,
            )
            .unwrap();
        assert_eq!(campaign.state.current_scene, "main_hall");
    }

    fn empty_campaign() -> Campaign {
        Campaign {
            root: PathBuf::from("/tmp/unused"),
            pack_root: PathBuf::from("/tmp/unused"),
            save_root: PathBuf::from("/tmp/unused"),
            config: HexConfig::default(),
            world_md: String::new(),
            world_kind: WorldFileKind::Markdown,
            intro_md: String::new(),
            outro_md: String::new(),
            goals: GoalsDoc { goals: vec![] },
            scenes: HashMap::new(),
            actors: HashMap::new(),
            state: CampaignState::default(),
            transcript: TranscriptLog::default(),
            soft: SoftSave::default(),
            session: SessionMeta::default(),
            dirty: false,
        }
    }

    #[test]
    fn load_reads_intro_and_outro() {
        let root = std::env::temp_dir().join(format!("hexbee-intro-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pack = root.join("canon");
        let save = root.join("saves").join("default");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir_all(&save).unwrap();
        fs::write(pack.join("world.md"), "# Pack\n").unwrap();
        fs::write(
            pack.join("hex.toml"),
            r#"id = "t"
name = "T"
version = "0.1.0"
"#,
        )
        .unwrap();
        fs::write(pack.join("intro.md"), "Welcome traveler.").unwrap();
        fs::write(pack.join("outro.md"), "You won.").unwrap();
        let campaign = Campaign::load(&root).unwrap();
        assert!(campaign.intro_md.contains("Welcome"));
        assert!(campaign.outro_md.contains("won"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reset_clears_soft_scars_not_pack() {
        let root = std::env::temp_dir().join(format!("hexbee-reset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pack = root.join("canon");
        let save = root.join("saves").join("default");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir_all(&save).unwrap();
        fs::write(pack.join("world.md"), "# Pack\n\n## Hard facts\n- stay").unwrap();
        fs::write(
            pack.join("hex.toml"),
            r#"id = "t"
name = "T"
version = "0.1.0"
[[grants]]
capability = "store.patch"
kind = "grant"
writable_paths = ["state.*", "runtime", "runtime.*"]
"#,
        )
        .unwrap();
        let mut campaign = Campaign::load(&root).unwrap();
        campaign.soft.upsert_entity(crate::soft::SoftEntity {
            id: "stool".into(),
            scene: "main_hall".into(),
            kind: crate::soft::SoftInterestKind::Object,
            label: "broken stool".into(),
            stats: Default::default(),
            flags: vec!["broken".into()],
        });
        campaign.save().unwrap();
        assert!(save.join("entities").join("main_hall__stool.yaml").exists());
        campaign.reset_progress();
        campaign.save().unwrap();
        assert!(campaign.soft.entities.is_empty());
        assert!(campaign.soft.scenes.is_empty());
        assert!(!save.join("entities").join("main_hall__stool.yaml").exists());
        assert!(fs::read_to_string(pack.join("world.md"))
            .unwrap()
            .contains("# Pack"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reset_progress_clears_runtime() {
        let mut actors = HashMap::new();
        actors.insert(
            "pc".into(),
            crate::ActorSheet {
                id: "pc".into(),
                name: "Mira".into(),
                player_controllable: true,
                voice: String::new(),
                traits: vec![],
                stats: serde_json::json!({}),
                inventory: vec![],
                flags: vec![],
                known_facts: vec![],
                relationships: serde_json::json!({}),
                temperament: String::new(),
                description: String::new(),
                weapon: String::new(),
                weapon_damage: None,
                weapon_reach: None,
                likes: vec![],
                taboos: vec![],
                progress: None,
            },
        );
        let mut campaign = empty_campaign();
        campaign.actors = actors;
        campaign.state = CampaignState {
            current_scene: "main_hall".into(),
            current_actor: "sally".into(),
            continue_budget: 1,
            rng_seed: Some(1),
            clock: 9,
            runtime: serde_json::json!({"player":{"hp":0}}),
        };
        campaign.transcript = TranscriptLog {
            beats: vec![TranscriptBeat {
                actor_id: "pc".into(),
                intent_kind: "action".into(),
                raw: "look".into(),
                narration: None,
                organ_trace: vec![],
            }],
        };
        campaign.reset_progress();
        assert_eq!(campaign.state.current_scene, "outside");
        assert_eq!(campaign.state.current_actor, "pc");
        assert!(campaign.transcript.beats.is_empty());
        assert_eq!(
            campaign.actors.get("pc").map(|a| a.name.as_str()),
            Some("You")
        );
        assert!(
            campaign
                .state
                .runtime
                .as_object()
                .map(|o| o.is_empty())
                .unwrap_or(true)
        );
        assert!(campaign.dirty);
    }

    #[test]
    fn deny_forbidden_patch() {
        let mut campaign = empty_campaign();
        let writable = campaign.writable_paths();
        let err = campaign
            .apply_patches(
                &[StorePatch::set_i64("actors.pc.stats.might", 99)],
                &writable,
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::PathNotWritable { .. }));
    }
}
