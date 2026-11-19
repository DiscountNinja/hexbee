//! Soft save — scenes, entities, and dispositions written by play.
//! Canon packs stay read-only; only the session tree is mutated.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::campaign::{Result, StoreError};

/// How a soft scene was first filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoftSceneSource {
    Canon,
    Invented,
}

impl Default for SoftSceneSource {
    fn default() -> Self {
        SoftSceneSource::Canon
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoftInterestKind {
    Character,
    Creature,
    Object,
    Place,
}

impl SoftInterestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Creature => "creature",
            Self::Object => "object",
            Self::Place => "place",
        }
    }
}

/// Something present in a room that the program can bind.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoftInterest {
    pub id: String,
    pub kind: SoftInterestKind,
    pub label: String,
    /// Optional link to a preset actor id (Groll, Sally, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
}

/// Room interests for one scene in the save.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoftScene {
    pub id: String,
    #[serde(default)]
    pub source: SoftSceneSource,
    #[serde(default)]
    pub interests: Vec<SoftInterest>,
}

/// Lasting state for one interest after interaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoftEntity {
    pub id: String,
    pub scene: String,
    pub kind: SoftInterestKind,
    pub label: String,
    #[serde(default)]
    pub stats: HashMap<String, serde_yaml::Value>,
    #[serde(default)]
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DispositionToward {
    #[serde(default)]
    pub score: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DispositionEntry {
    #[serde(default)]
    pub toward: HashMap<String, DispositionToward>,
    #[serde(default)]
    pub party: i32,
}

/// Who feels what toward which seat. Keys are entity or actor ids.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Dispositions {
    #[serde(flatten)]
    pub entries: HashMap<String, DispositionEntry>,
}

impl Dispositions {
    pub const SCORE_MIN: i32 = -5;
    pub const SCORE_MAX: i32 = 5;

    pub fn score_toward(&self, subject: &str, seat: &str) -> i32 {
        self.entries
            .get(subject)
            .and_then(|e| e.toward.get(seat))
            .map(|t| t.score)
            .unwrap_or(0)
    }

    pub fn party_score(&self, subject: &str) -> i32 {
        self.entries
            .get(subject)
            .map(|e| e.party)
            .unwrap_or(0)
    }

    /// Apply a clamped delta for one seat and refresh party as the mean of seats.
    pub fn apply_delta(
        &mut self,
        subject: &str,
        seat: &str,
        delta: i32,
        note: impl Into<String>,
        party_seats: &[String],
    ) {
        let entry = self.entries.entry(subject.to_string()).or_default();
        let toward = entry.toward.entry(seat.to_string()).or_default();
        toward.score = (toward.score + delta).clamp(Self::SCORE_MIN, Self::SCORE_MAX);
        let note = note.into();
        if !note.is_empty() {
            toward.note = note;
        }
        if party_seats.is_empty() {
            entry.party = toward.score;
        } else {
            let sum: i32 = party_seats
                .iter()
                .map(|id| entry.toward.get(id).map(|t| t.score).unwrap_or(0))
                .sum();
            let n = party_seats.len() as i32;
            entry.party = sum.checked_div(n).unwrap_or(0);
        }
    }
}

/// Cached Narrator arrival prose for one room (keyed by director-owned room state).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedArrivalPaint {
    /// Hash of room state when this line was painted.
    pub key: u64,
    /// Final feed line (may already include the narrator prefix).
    pub line: String,
}

/// Session soft tree loaded from `saves/<session>/`.
#[derive(Debug, Clone, Default)]
pub struct SoftSave {
    pub scenes: HashMap<String, SoftScene>,
    pub entities: HashMap<String, SoftEntity>,
    pub dispositions: Dispositions,
    /// scene id → last arrival paint (reuse when key still matches).
    pub paint_cache: HashMap<String, CachedArrivalPaint>,
    dirty: bool,
}

impl SoftSave {
    pub fn take_dirty(&mut self) -> bool {
        let d = self.dirty;
        self.dirty = false;
        d
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn entity_key(scene: &str, id: &str) -> String {
        format!("{scene}__{id}")
    }

    pub fn load(save_root: &Path) -> Result<Self> {
        let mut soft = SoftSave::default();
        let scenes_dir = save_root.join("scenes");
        if scenes_dir.is_dir() {
            for entry in fs::read_dir(&scenes_dir)? {
                let path = entry?.path();
                if !is_yaml(&path) {
                    continue;
                }
                let scene: SoftScene = serde_yaml::from_str(&fs::read_to_string(&path)?)?;
                soft.scenes.insert(scene.id.clone(), scene);
            }
        }
        let entities_dir = save_root.join("entities");
        if entities_dir.is_dir() {
            for entry in fs::read_dir(&entities_dir)? {
                let path = entry?.path();
                if !is_yaml(&path) {
                    continue;
                }
                let entity: SoftEntity = serde_yaml::from_str(&fs::read_to_string(&path)?)?;
                let key = SoftSave::entity_key(&entity.scene, &entity.id);
                soft.entities.insert(key, entity);
            }
        }
        let disp_path = save_root.join("dispositions.yaml");
        if disp_path.exists() {
            soft.dispositions = serde_yaml::from_str(&fs::read_to_string(disp_path)?)?;
        }
        let paint_path = save_root.join("paint_cache.yaml");
        if paint_path.exists() {
            soft.paint_cache = serde_yaml::from_str(&fs::read_to_string(paint_path)?)?;
        }
        soft.dirty = false;
        Ok(soft)
    }

    pub fn save(&mut self, save_root: &Path) -> Result<()> {
        let scenes_dir = save_root.join("scenes");
        let entities_dir = save_root.join("entities");
        fs::create_dir_all(&scenes_dir)?;
        fs::create_dir_all(&entities_dir)?;
        // Drop orphan soft files so a reset truly clears scars.
        clear_yaml_dir(&scenes_dir)?;
        clear_yaml_dir(&entities_dir)?;
        for scene in self.scenes.values() {
            let path = scenes_dir.join(format!("{}.yaml", scene.id));
            write_yaml(&path, scene)?;
        }
        for (key, entity) in &self.entities {
            let path = entities_dir.join(format!("{key}.yaml"));
            write_yaml(&path, entity)?;
        }
        write_yaml(&save_root.join("dispositions.yaml"), &self.dispositions)?;
        write_yaml(&save_root.join("paint_cache.yaml"), &self.paint_cache)?;
        self.dirty = false;
        Ok(())
    }

    /// Store or replace arrival paint for a scene id.
    pub fn put_arrival_paint(&mut self, scene_id: impl Into<String>, key: u64, line: impl Into<String>) {
        let line = line.into();
        if line.trim().is_empty() {
            return;
        }
        self.paint_cache.insert(
            scene_id.into(),
            CachedArrivalPaint {
                key,
                line,
            },
        );
        self.dirty = true;
    }

    pub fn arrival_paint(&self, scene_id: &str) -> Option<&CachedArrivalPaint> {
        self.paint_cache.get(scene_id)
    }

    pub fn upsert_scene(&mut self, scene: SoftScene) {
        self.scenes.insert(scene.id.clone(), scene);
        self.dirty = true;
    }

    pub fn upsert_entity(&mut self, entity: SoftEntity) {
        let key = SoftSave::entity_key(&entity.scene, &entity.id);
        self.entities.insert(key, entity);
        self.dirty = true;
    }

    pub fn get_entity(&self, scene: &str, id: &str) -> Option<&SoftEntity> {
        self.entities.get(&SoftSave::entity_key(scene, id))
    }

    pub fn get_entity_mut(&mut self, scene: &str, id: &str) -> Option<&mut SoftEntity> {
        self.entities.get_mut(&SoftSave::entity_key(scene, id))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub pack: String,
    #[serde(default)]
    pub name: String,
}

impl Default for SessionMeta {
    fn default() -> Self {
        Self {
            pack: "tavern".into(),
            name: "default".into(),
        }
    }
}

pub fn load_session_meta(save_root: &Path) -> Result<SessionMeta> {
    let path = save_root.join("meta.toml");
    if !path.exists() {
        return Ok(SessionMeta::default());
    }
    Ok(toml::from_str(&fs::read_to_string(path)?)?)
}

pub fn write_session_meta(save_root: &Path, meta: &SessionMeta) -> Result<()> {
    fs::create_dir_all(save_root)?;
    let body = toml::to_string_pretty(meta).map_err(|e| {
        StoreError::Json(serde_json::Error::io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            e.to_string(),
        )))
    })?;
    fs::write(save_root.join("meta.toml"), body)?;
    Ok(())
}

fn is_yaml(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("yaml" | "yml")
    )
}

fn clear_yaml_dir(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if is_yaml(&path) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

fn write_yaml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    fs::write(path, serde_yaml::to_string(value)?)?;
    Ok(())
}

/// Resolve pack and save roots from a workspace or legacy campaign folder.
pub fn resolve_roots(root: &Path) -> (PathBuf, PathBuf) {
    let canon = root.join("canon");
    let saves = root.join("saves");
    if canon.is_dir() {
        let session = preferred_session(&saves);
        return (canon, session);
    }
    // Legacy: one folder is both pack and save.
    (root.to_path_buf(), root.to_path_buf())
}

fn preferred_session(saves: &Path) -> PathBuf {
    let default = saves.join("default");
    if default.is_dir() || !saves.is_dir() {
        return default;
    }
    let mut dirs: Vec<_> = fs::read_dir(saves)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().next().unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disposition_clamps_and_means_party() {
        let mut d = Dispositions::default();
        let seats = vec!["pc".into(), "mira".into()];
        d.apply_delta("kitty", "pc", 2, "petted", &seats);
        d.apply_delta("kitty", "mira", 0, "", &seats);
        assert_eq!(d.score_toward("kitty", "pc"), 2);
        assert_eq!(d.party_score("kitty"), 1);
        d.apply_delta("kitty", "pc", 20, "overflow", &seats);
        assert_eq!(d.score_toward("kitty", "pc"), 5);
    }

    #[test]
    fn paint_cache_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "hexbee-paint-cache-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut soft = SoftSave::default();
        soft.put_arrival_paint("main_hall", 42, "🪶 Smoke hangs over the bar.");
        soft.save(&dir).unwrap();
        let loaded = SoftSave::load(&dir).unwrap();
        let hit = loaded.arrival_paint("main_hall").expect("cached");
        assert_eq!(hit.key, 42);
        assert!(hit.line.contains("Smoke"));
        let _ = fs::remove_dir_all(&dir);
    }
}
