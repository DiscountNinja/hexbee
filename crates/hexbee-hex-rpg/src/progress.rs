//! Deterministic leveling: logarithmic character XP, use-based skills, portable career.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::combat::{InjurySheet, InventoryCharges, ProficiencyRank, SkillRanks};
use crate::skills::{Ability, CharacterBuild};
use crate::weapons::Weapon;

pub const MAX_LEVEL: u8 = 12;
pub const ABILITY_SOFT_CAP: i32 = 20;
pub const SPECIALTY_BONUS: i32 = 1;

/// XP needed to advance from level `from` to `from+1`.
/// Logarithmic: each step strictly harder. `xp_to_next(L) = round(8 * ln(L+1) * L)`.
pub fn xp_to_next(from_level: u8) -> u32 {
    let l = from_level.max(1) as f64;
    let raw = 8.0 * (l + 1.0).ln() * l;
    raw.round().max(1.0) as u32
}

/// Cumulative XP required to *be* at `level` (level 1 = 0).
pub fn cumulative_xp_for_level(level: u8) -> u32 {
    let level = level.clamp(1, MAX_LEVEL);
    let mut total = 0u32;
    for l in 1..level {
        total = total.saturating_add(xp_to_next(l));
    }
    total
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Specialty {
    pub key: String,
    #[serde(default = "one_bonus")]
    pub bonus: i32,
}

fn one_bonus() -> i32 {
    SPECIALTY_BONUS
}

/// Portable player career — separate from world session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerCareer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub sex: crate::state::Sex,
    /// Brief appearance line (species + vibe) for NPC reaction / flavor.
    #[serde(default = "default_career_look")]
    pub look: String,
    #[serde(default = "one_level")]
    pub level: u8,
    #[serde(default)]
    pub xp: u32,
    /// XP earned toward the next level (0..xp_to_next(level)).
    #[serde(default)]
    pub xp_into_level: u32,
    #[serde(default)]
    pub build: CharacterBuild,
    #[serde(default)]
    pub skill_ranks: SkillRanks,
    /// Progress toward next rank / specialty, keyed by skill string (`weapon:pistol`, `school:destruction`, `srd:intimidation`).
    #[serde(default)]
    pub skill_progress: HashMap<String, u32>,
    #[serde(default)]
    pub specialties: Vec<Specialty>,
    #[serde(default)]
    pub injuries: InjurySheet,
    #[serde(default)]
    pub gold: i32,
    #[serde(default = "default_weapon")]
    pub weapon: Weapon,
    #[serde(default)]
    pub off_hand: Option<Weapon>,
    #[serde(default)]
    pub gear_charges: InventoryCharges,
    #[serde(default)]
    pub inventory: Vec<String>,
    #[serde(default)]
    pub pending_asi: u8,
    #[serde(default)]
    pub dual_wield_proficient: bool,
    #[serde(default)]
    pub mounted: bool,
}

fn one_level() -> u8 {
    1
}

fn default_weapon() -> Weapon {
    Weapon::Knife
}

fn default_career_look() -> String {
    "an ordinary traveler".into()
}

impl Default for PlayerCareer {
    fn default() -> Self {
        Self {
            id: "pc".into(),
            name: "You".into(),
            sex: crate::state::Sex::Male,
            look: default_career_look(),
            level: 1,
            xp: 0,
            xp_into_level: 0,
            build: CharacterBuild::default(),
            skill_ranks: SkillRanks::default(),
            skill_progress: HashMap::new(),
            specialties: Vec::new(),
            injuries: InjurySheet::default(),
            gold: 100,
            weapon: Weapon::Knife,
            off_hand: None,
            gear_charges: InventoryCharges::default(),
            inventory: Vec::new(),
            pending_asi: 0,
            dual_wield_proficient: false,
            mounted: false,
        }
    }
}

impl PlayerCareer {
    pub fn path_for(characters_root: &Path, id: &str) -> PathBuf {
        characters_root.join(id).join("sheet.yaml")
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_yaml::from_str(&raw).map_err(|e| e.to_string())
    }

    pub fn load_or_default(characters_root: &Path, id: &str) -> Self {
        let path = Self::path_for(characters_root, id);
        Self::load(&path).unwrap_or_else(|_| {
            let mut c = Self::default();
            c.id = id.into();
            c
        })
    }

    pub fn save(&self, characters_root: &Path) -> Result<(), String> {
        let dir = characters_root.join(&self.id);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("sheet.yaml");
        let raw = serde_yaml::to_string(self).map_err(|e| e.to_string())?;
        fs::write(path, raw).map_err(|e| e.to_string())
    }

    pub fn specialty_bonus(&self, key: &str) -> i32 {
        self.specialties
            .iter()
            .find(|s| s.key == key)
            .map(|s| s.bonus.min(SPECIALTY_BONUS))
            .unwrap_or(0)
    }

    /// Apply character XP; may level up and queue ASI picks.
    pub fn grant_character_xp(&mut self, amount: u32) -> Vec<String> {
        let mut notes = Vec::new();
        if amount == 0 || self.level >= MAX_LEVEL {
            return notes;
        }
        self.xp = self.xp.saturating_add(amount);
        self.xp_into_level = self.xp_into_level.saturating_add(amount);
        while self.level < MAX_LEVEL {
            let need = xp_to_next(self.level);
            if self.xp_into_level < need {
                break;
            }
            self.xp_into_level -= need;
            self.level += 1;
            self.pending_asi = self.pending_asi.saturating_add(1);
            notes.push(format!(
                "Level up → {}. Choose an ability (+1, cap {ABILITY_SOFT_CAP}).",
                self.level
            ));
        }
        if self.level >= MAX_LEVEL {
            self.xp_into_level = 0;
        }
        notes
    }

    /// Spend one pending ASI on an ability. Returns Err if none pending or at cap.
    pub fn apply_asi(&mut self, ability: Ability) -> Result<String, String> {
        if self.pending_asi == 0 {
            return Err("No ability score increase pending.".into());
        }
        let score = self.build.abilities.get(ability);
        if score >= ABILITY_SOFT_CAP {
            return Err(format!(
                "{} is already at the soft cap ({ABILITY_SOFT_CAP}).",
                ability.label()
            ));
        }
        let next = score + 1;
        self.build.abilities.set(ability, next);
        self.pending_asi -= 1;
        Ok(format!(
            "{} increased to {next} ({} ASI remaining).",
            ability.label(),
            self.pending_asi
        ))
    }

    /// Successful use of a skill key — progress toward next rank or specialty.
    pub fn grant_skill_use(&mut self, key: &str) -> Vec<String> {
        let mut notes = Vec::new();
        let progress = self.skill_progress.entry(key.to_string()).or_insert(0);
        *progress = progress.saturating_add(1);
        let prog = *progress;

        let rank = rank_for_key(&self.skill_ranks, key);
        if rank < ProficiencyRank::Master {
            let need = uses_to_next_rank(rank);
            if prog >= need {
                let next = next_rank(rank);
                set_rank_for_key(&mut self.skill_ranks, key, next);
                *self.skill_progress.get_mut(key).unwrap() = 0;
                notes.push(format!("{key} → {:?}", next));
            }
        } else if !self.specialties.iter().any(|s| s.key == key) {
            let need = uses_to_specialty();
            if prog >= need {
                self.specialties.push(Specialty {
                    key: key.into(),
                    bonus: SPECIALTY_BONUS,
                });
                *self.skill_progress.get_mut(key).unwrap() = 0;
                notes.push(format!("{key} specialty +{SPECIALTY_BONUS}"));
            }
        }
        notes
    }
}

fn uses_to_next_rank(current: ProficiencyRank) -> u32 {
    match current {
        ProficiencyRank::Untrained => 5,
        ProficiencyRank::Novice => 10,
        ProficiencyRank::Trained => 20,
        ProficiencyRank::Adept => 40,
        ProficiencyRank::Expert => 80,
        ProficiencyRank::Master => u32::MAX,
    }
}

fn uses_to_specialty() -> u32 {
    40
}

fn next_rank(r: ProficiencyRank) -> ProficiencyRank {
    match r {
        ProficiencyRank::Untrained => ProficiencyRank::Novice,
        ProficiencyRank::Novice => ProficiencyRank::Trained,
        ProficiencyRank::Trained => ProficiencyRank::Adept,
        ProficiencyRank::Adept => ProficiencyRank::Expert,
        ProficiencyRank::Expert => ProficiencyRank::Master,
        ProficiencyRank::Master => ProficiencyRank::Master,
    }
}

fn rank_for_key(ranks: &SkillRanks, key: &str) -> ProficiencyRank {
    let sk = crate::combat::SkillKey::parse(key);
    ranks.rank_for(&sk)
}

fn set_rank_for_key(ranks: &mut SkillRanks, key: &str, rank: ProficiencyRank) {
    let lower = key.to_lowercase();
    if let Some(rest) = lower.strip_prefix("weapon:") {
        ranks.set_weapon(rest, rank);
    } else if let Some(rest) = lower.strip_prefix("school:") {
        if let Some(sch) = crate::combat::SpellSchool::parse(rest) {
            ranks.set_school(sch, rank);
        }
    } else if lower == "trap" {
        ranks.trap = rank;
    } else if let Some(rest) = lower.strip_prefix("srd:") {
        // SRD skills tracked via weapons map under srd:<name> for progress only;
        // CharacterBuild proficiencies stay separate — store rank in weapons for specialty path.
        ranks.set_weapon(&format!("srd:{rest}"), rank);
    } else {
        ranks.set_weapon(&lower, rank);
    }
}

/// Canon / reference card EXP budget (read from actor YAML).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProgressPool {
    #[serde(default)]
    pub exp_pool: u32,
    #[serde(default = "default_per_beat")]
    pub exp_per_beat: u32,
    #[serde(default)]
    pub max_grants: u32,
}

fn default_per_beat() -> u32 {
    2
}

impl ProgressPool {
    pub fn is_empty_def(&self) -> bool {
        self.exp_pool == 0 && self.max_grants == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressVerb {
    Look,
    Act,
    Talk,
    Other,
}

impl ProgressVerb {
    pub fn from_purpose(kind: &str) -> Self {
        match kind.to_lowercase().as_str() {
            "look" | "query" | "observe" => Self::Look,
            "talk" | "speech" => Self::Talk,
            "act" | "action" | "fight" | "attack" => Self::Act,
            _ => Self::Other,
        }
    }

    pub fn eligible_for_exp(self) -> bool {
        matches!(self, Self::Act | Self::Talk)
    }
}

#[derive(Debug, Clone)]
pub struct GrantRequest {
    pub verb: ProgressVerb,
    pub reference_id: String,
    pub success: bool,
    /// Character XP (stakes) vs skill-only.
    pub stakes: bool,
    pub skill_key: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GrantResult {
    pub notes: Vec<String>,
    pub character_xp: u32,
    pub pool_drained: u32,
}

/// Session-side spent counters per reference id.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExpSpentLedger {
    #[serde(default)]
    pub spent: HashMap<String, u32>,
    #[serde(default)]
    pub grants: HashMap<String, u32>,
}

impl ExpSpentLedger {
    pub fn remaining(&self, id: &str, pool: &ProgressPool) -> u32 {
        let spent = self.spent.get(id).copied().unwrap_or(0);
        let grants = self.grants.get(id).copied().unwrap_or(0);
        let by_pool = pool.exp_pool.saturating_sub(spent);
        if pool.max_grants > 0 {
            let by_grants = pool
                .max_grants
                .saturating_sub(grants)
                .saturating_mul(pool.exp_per_beat.max(1));
            by_pool.min(by_grants)
        } else {
            by_pool
        }
    }

    pub fn record(&mut self, id: &str, amount: u32) {
        *self.spent.entry(id.into()).or_insert(0) += amount;
        *self.grants.entry(id.into()).or_insert(0) += 1;
    }
}

/// Deterministic grant from a limited pool. Look / failure / empty → zero.
pub fn try_grant(
    career: &mut PlayerCareer,
    ledger: &mut ExpSpentLedger,
    pools: &HashMap<String, ProgressPool>,
    req: &GrantRequest,
) -> GrantResult {
    let mut out = GrantResult::default();
    if !req.verb.eligible_for_exp() || !req.success {
        return out;
    }
    let Some(pool) = pools.get(&req.reference_id) else {
        return out;
    };
    if pool.is_empty_def() {
        return out;
    }
    let remain = ledger.remaining(&req.reference_id, pool);
    if remain == 0 {
        return out;
    }
    let crumb = pool.exp_per_beat.min(remain).max(0);
    if crumb == 0 {
        return out;
    }
    ledger.record(&req.reference_id, crumb);
    out.pool_drained = crumb;

    if let Some(key) = &req.skill_key {
        out.notes.extend(career.grant_skill_use(key));
    }
    if req.stakes {
        let notes = career.grant_character_xp(crumb);
        out.character_xp = crumb;
        out.notes.extend(notes);
    }
    out
}

/// Default-deny front door for adapters (Blackfall and any later pack).
///
/// Grants only when `pools` lists `req.reference_id`. An empty or missing pool list is a
/// no-op: nothing is granted until the pack writes pools. Same result as [`try_grant`], named
/// so call sites read as a permission check.
pub fn try_grant_if_allowed(
    career: &mut PlayerCareer,
    ledger: &mut ExpSpentLedger,
    pools: &HashMap<String, ProgressPool>,
    req: &GrantRequest,
) -> GrantResult {
    if pools.is_empty() {
        return GrantResult::default();
    }
    try_grant(career, ledger, pools, req)
}

/// Default bundled character directory: `<workspace>/characters`.
pub fn bundled_characters_dir() -> PathBuf {
    crate::module::bundled_workspace_dir().join("characters")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xp_to_next_monotonic() {
        for l in 1..MAX_LEVEL {
            assert!(
                xp_to_next(l) < xp_to_next(l + 1),
                "level {l} → {} should be < {}",
                xp_to_next(l),
                xp_to_next(l + 1)
            );
        }
    }

    #[test]
    fn try_grant_if_allowed_denies_without_pools() {
        let mut career = PlayerCareer::default();
        let mut ledger = ExpSpentLedger::default();
        let req = GrantRequest {
            verb: ProgressVerb::Talk,
            reference_id: "ogre".into(),
            success: true,
            stakes: true,
            skill_key: None,
        };
        let none = HashMap::new();
        let out = try_grant_if_allowed(&mut career, &mut ledger, &none, &req);
        assert_eq!((out.character_xp, out.pool_drained), (0, 0));
        assert!(ledger.spent.is_empty());

        let mut pools = HashMap::new();
        pools.insert(
            "ogre".to_string(),
            ProgressPool {
                exp_pool: 4,
                exp_per_beat: 2,
                max_grants: 2,
            },
        );
        let out = try_grant_if_allowed(&mut career, &mut ledger, &pools, &req);
        assert_eq!(out.pool_drained, 2);
        // Unlisted reference id stays denied.
        let mut other = req.clone();
        other.reference_id = "queen".into();
        let out = try_grant_if_allowed(&mut career, &mut ledger, &pools, &other);
        assert_eq!(out.pool_drained, 0);
    }

    #[test]
    fn look_grants_nothing() {
        let mut career = PlayerCareer::default();
        let mut ledger = ExpSpentLedger::default();
        let mut pools = HashMap::new();
        pools.insert(
            "dewr".into(),
            ProgressPool {
                exp_pool: 40,
                exp_per_beat: 2,
                max_grants: 20,
            },
        );
        let r = try_grant(
            &mut career,
            &mut ledger,
            &pools,
            &GrantRequest {
                verb: ProgressVerb::Look,
                reference_id: "dewr".into(),
                success: true,
                stakes: true,
                skill_key: Some("srd:intimidation".into()),
            },
        );
        assert_eq!(r.pool_drained, 0);
        assert_eq!(career.xp, 0);
    }

    #[test]
    fn talk_success_drains_pool() {
        let mut career = PlayerCareer::default();
        let mut ledger = ExpSpentLedger::default();
        let mut pools = HashMap::new();
        pools.insert(
            "dewr".into(),
            ProgressPool {
                exp_pool: 40,
                exp_per_beat: 2,
                max_grants: 20,
            },
        );
        let r = try_grant(
            &mut career,
            &mut ledger,
            &pools,
            &GrantRequest {
                verb: ProgressVerb::Talk,
                reference_id: "dewr".into(),
                success: true,
                stakes: true,
                skill_key: Some("srd:intimidation".into()),
            },
        );
        assert_eq!(r.pool_drained, 2);
        assert_eq!(career.xp, 2);
        assert_eq!(ledger.spent.get("dewr"), Some(&2));
    }

    #[test]
    fn asi_and_cap() {
        let mut c = PlayerCareer::default();
        c.pending_asi = 1;
        assert!(c.apply_asi(Ability::Str).is_ok());
        c.pending_asi = 1;
        c.build.abilities.str = ABILITY_SOFT_CAP;
        assert!(c.apply_asi(Ability::Str).is_err());
    }

    #[test]
    fn specialty_after_master() {
        let mut c = PlayerCareer::default();
        c.skill_ranks.set_weapon("pistol", ProficiencyRank::Master);
        for _ in 0..uses_to_specialty() {
            c.grant_skill_use("weapon:pistol");
        }
        assert_eq!(c.specialty_bonus("weapon:pistol"), 1);
        // Destruction master must not create pistol specialty.
        c.skill_ranks.set_school(
            crate::combat::SpellSchool::Destruction,
            ProficiencyRank::Master,
        );
        for _ in 0..uses_to_specialty() {
            c.grant_skill_use("school:destruction");
        }
        assert_eq!(c.specialty_bonus("weapon:pistol"), 1);
        assert_eq!(c.specialty_bonus("school:destruction"), 1);
    }

    #[test]
    fn career_roundtrip_yaml() {
        let dir = tempfile_dir();
        let mut c = PlayerCareer::default();
        c.id = "hero".into();
        c.gold = 42;
        c.save(&dir).unwrap();
        let loaded = PlayerCareer::load(&PlayerCareer::path_for(&dir, "hero")).unwrap();
        assert_eq!(loaded.gold, 42);
        assert_eq!(loaded.id, "hero");
    }

    fn tempfile_dir() -> PathBuf {
        let p = std::env::temp_dir().join(format!("hexbee_career_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }
}
