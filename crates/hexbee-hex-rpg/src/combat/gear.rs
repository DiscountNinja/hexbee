//! Custom gear / spell YAML — schools, charges, skill keys, school_stats.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::distance::DistanceBand;
use super::mechanism::DamageMechanism;
use super::proficiency::ProficiencyRank;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpellSchool {
    Destruction,
    Ward,
    Illusion,
    Conjuration,
    Alteration,
    Healing,
}

impl SpellSchool {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Destruction => "destruction",
            Self::Ward => "ward",
            Self::Illusion => "illusion",
            Self::Conjuration => "conjuration",
            Self::Alteration => "alteration",
            Self::Healing => "healing",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "destruction" => Some(Self::Destruction),
            "ward" => Some(Self::Ward),
            "illusion" => Some(Self::Illusion),
            "conjuration" => Some(Self::Conjuration),
            "alteration" => Some(Self::Alteration),
            "healing" => Some(Self::Healing),
            _ => None,
        }
    }
}

impl Default for SpellSchool {
    fn default() -> Self {
        Self::Destruction
    }
}

/// Who supplies the proficiency die for this gear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillKey {
    /// `weapon:pistol`, `weapon:bow`, or `weapon:m1911`
    Weapon(String),
    /// `school:destruction` etc.
    School(SpellSchool),
    /// Physical traps — Ward math, trap skill.
    Trap,
}

impl Default for SkillKey {
    fn default() -> Self {
        Self::School(SpellSchool::Destruction)
    }
}

impl SkillKey {
    pub fn parse(s: &str) -> Self {
        let lower = s.trim().to_lowercase();
        if lower == "trap" || lower == "skill:trap" {
            return Self::Trap;
        }
        if let Some(rest) = lower.strip_prefix("weapon:") {
            return Self::Weapon(rest.to_string());
        }
        if let Some(rest) = lower.strip_prefix("school:") {
            if let Some(sch) = SpellSchool::parse(rest) {
                return Self::School(sch);
            }
        }
        // Bare school name
        if let Some(sch) = SpellSchool::parse(&lower) {
            return Self::School(sch);
        }
        Self::Weapon(lower)
    }

    pub fn as_yaml(&self) -> String {
        match self {
            Self::Weapon(w) => format!("weapon:{w}"),
            Self::School(s) => format!("school:{}", s.as_str()),
            Self::Trap => "trap".into(),
        }
    }
}

fn deserialize_skill_key<'de, D>(deserializer: D) -> Result<SkillKey, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(deserializer)?;
    Ok(SkillKey::parse(&s))
}

fn serialize_skill_key<S>(key: &SkillKey, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&key.as_yaml())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectileKind {
    None,
    Bullet,
    Arrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RechargeKind {
    None,
    PortableMag,
    EnchantedTable,
    RestNode,
    Ritual,
    Consumable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RechargeDef {
    pub kind: RechargeKind,
    #[serde(default)]
    pub requires: String,
    #[serde(default = "one")]
    pub turns: u32,
}

fn one() -> u32 {
    1
}

impl Default for RechargeDef {
    fn default() -> Self {
        Self {
            kind: RechargeKind::None,
            requires: String::new(),
            turns: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendKind {
    Charge,
    Mana,
    Slot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WardHazard {
    Blast,
    Stab,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WardTrigger {
    Enter,
    Timer,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealTarget {
    #[serde(rename = "self")]
    SelfTarget,
    Other,
    Any,
}

impl Default for HealTarget {
    fn default() -> Self {
        Self::Any
    }
}

/// Typed school limits — fail closed when required fields missing at resolve.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SchoolStats {
    Destruction {
        #[serde(default, alias = "damage_type")]
        damage_type: String,
        #[serde(default = "default_dice")]
        dice: String,
        #[serde(default = "one_u8")]
        bolts: u8,
        #[serde(default)]
        projectile: ProjectileKind,
        #[serde(default)]
        aoe: bool,
        #[serde(default)]
        aoe_band: String,
        #[serde(default = "one_u8")]
        location_rolls: u8,
    },
    Ward {
        hazard: WardHazard,
        #[serde(default = "default_enter")]
        trigger: WardTrigger,
        #[serde(default = "five")]
        duration_turns: u32,
        #[serde(default = "default_near")]
        aoe_band: String,
        #[serde(default)]
        damage_type: String,
        #[serde(default = "default_dice")]
        dice: String,
    },
    Illusion {
        #[serde(default = "default_sight")]
        sense: String,
        #[serde(default = "twelve")]
        believability: i32,
        #[serde(default = "five")]
        duration_turns: u32,
        #[serde(default)]
        detectable_by: Vec<String>,
        /// Always false for illusions — solid means wrong school.
        #[serde(default)]
        blocks_passage: bool,
        #[serde(default)]
        form_id: String,
    },
    Conjuration {
        form_id: String,
        #[serde(default = "default_barrier")]
        solidity: String,
        duration_turns: u32,
        #[serde(default)]
        transparent: bool,
        #[serde(default = "ten")]
        hp_or_soak: i32,
    },
    Alteration {
        #[serde(default)]
        from_tag: String,
        to_form: String,
        /// None = permanent allowed.
        #[serde(default)]
        duration_turns: Option<u32>,
        #[serde(default = "default_true")]
        reversible: bool,
        #[serde(default = "default_creature")]
        target_kind: String,
    },
    Healing {
        #[serde(default = "sixty")]
        tend_quality: i32,
        #[serde(default = "default_true")]
        stops_bleed: bool,
        #[serde(default)]
        clears_flags: Vec<String>,
        #[serde(default)]
        targets: HealTarget,
        #[serde(default = "one")]
        cooldown: u32,
    },
}

fn default_dice() -> String {
    "d8".into()
}
fn one_u8() -> u8 {
    1
}
fn five() -> u32 {
    5
}
fn ten() -> i32 {
    10
}
fn twelve() -> i32 {
    12
}
fn sixty() -> i32 {
    60
}
fn default_enter() -> WardTrigger {
    WardTrigger::Enter
}
fn default_near() -> String {
    "near".into()
}
fn default_sight() -> String {
    "sight".into()
}
fn default_barrier() -> String {
    "barrier".into()
}
fn default_creature() -> String {
    "creature".into()
}
fn default_true() -> bool {
    true
}

impl Default for ProjectileKind {
    fn default() -> Self {
        Self::None
    }
}

impl Default for SpendKind {
    fn default() -> Self {
        Self::Charge
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GearDef {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_true")]
    pub weapon: bool,
    #[serde(default)]
    pub use_ammo: bool,
    #[serde(default = "one_i32")]
    pub charges: i32,
    #[serde(default)]
    pub reloadable: bool,
    #[serde(default)]
    pub range_bands: Vec<String>,
    #[serde(default)]
    pub school: SpellSchool,
    #[serde(
        default,
        deserialize_with = "deserialize_skill_key",
        serialize_with = "serialize_skill_key"
    )]
    pub skill: SkillKey,
    #[serde(default)]
    pub combat_description: Option<String>,
    #[serde(default)]
    pub recharge: RechargeDef,
    #[serde(default)]
    pub spend: SpendKind,
    #[serde(default)]
    pub magazine_size: Option<i32>,
    pub school_stats: SchoolStats,
    // Legacy flat fields kept for YAML that still puts destruction stats top-level;
    // prefer school_stats. Merged in after deserialize via helpers.
    #[serde(default, alias = "damage_type")]
    pub damage_type: String,
    #[serde(default)]
    pub dice: String,
    #[serde(default = "one_u8")]
    pub bolts: u8,
    #[serde(default)]
    pub projectile: ProjectileKind,
    #[serde(default)]
    pub aoe: bool,
    #[serde(default)]
    pub aoe_band: String,
    #[serde(default = "one_u8")]
    pub location_rolls: u8,
}

fn one_i32() -> i32 {
    1
}

impl GearDef {
    /// Destruction attack fields from school_stats (or legacy top-level).
    pub fn destruction_stats(
        &self,
    ) -> Option<(String, String, u8, ProjectileKind, bool, String, u8)> {
        match &self.school_stats {
            SchoolStats::Destruction {
                damage_type,
                dice,
                bolts,
                projectile,
                aoe,
                aoe_band,
                location_rolls,
            } => Some((
                damage_type.clone(),
                dice.clone(),
                *bolts,
                *projectile,
                *aoe,
                aoe_band.clone(),
                *location_rolls,
            )),
            _ if self.school == SpellSchool::Destruction => Some((
                self.damage_type.clone(),
                if self.dice.is_empty() {
                    default_dice()
                } else {
                    self.dice.clone()
                },
                self.bolts,
                self.projectile,
                self.aoe,
                self.aoe_band.clone(),
                self.location_rolls,
            )),
            _ => None,
        }
    }

    pub fn mechanism(&self) -> DamageMechanism {
        let dt = match &self.school_stats {
            SchoolStats::Destruction { damage_type, .. }
            | SchoolStats::Ward { damage_type, .. } => damage_type.as_str(),
            _ => self.damage_type.as_str(),
        };
        DamageMechanism::parse(dt).unwrap_or(DamageMechanism::Burn)
    }

    pub fn die_faces(&self) -> u8 {
        let s = match &self.school_stats {
            SchoolStats::Destruction { dice, .. } | SchoolStats::Ward { dice, .. } => dice.as_str(),
            _ => {
                if self.dice.is_empty() {
                    "d8"
                } else {
                    self.dice.as_str()
                }
            }
        };
        s.to_lowercase()
            .trim_start_matches('d')
            .parse()
            .unwrap_or(8)
    }

    pub fn bolts(&self) -> u8 {
        match &self.school_stats {
            SchoolStats::Destruction { bolts, .. } => *bolts,
            _ => self.bolts.max(1),
        }
    }

    pub fn is_aoe(&self) -> bool {
        match &self.school_stats {
            SchoolStats::Destruction { aoe, .. } => *aoe,
            SchoolStats::Ward { .. } => true,
            _ => self.aoe,
        }
    }

    pub fn aoe_band_str(&self) -> &str {
        match &self.school_stats {
            SchoolStats::Destruction { aoe_band, .. } | SchoolStats::Ward { aoe_band, .. } => {
                aoe_band.as_str()
            }
            _ => self.aoe_band.as_str(),
        }
    }

    pub fn location_rolls(&self) -> u8 {
        match &self.school_stats {
            SchoolStats::Destruction { location_rolls, .. } => (*location_rolls).max(1),
            _ => self.location_rolls.max(1),
        }
    }

    pub fn projectile_kind(&self) -> ProjectileKind {
        match &self.school_stats {
            SchoolStats::Destruction { projectile, .. } => *projectile,
            _ => self.projectile,
        }
    }

    pub fn allowed_bands(&self) -> Vec<DistanceBand> {
        if self.range_bands.is_empty() {
            return vec![DistanceBand::Near, DistanceBand::Mid, DistanceBand::Far];
        }
        self.range_bands
            .iter()
            .filter_map(|b| DistanceBand::parse(b))
            .collect()
    }

    pub fn in_range(&self, band: DistanceBand) -> bool {
        self.allowed_bands().contains(&band)
    }

    pub fn mag_capacity(&self) -> i32 {
        self.magazine_size.unwrap_or(self.charges)
    }

    pub fn sticks(&self) -> bool {
        matches!(self.projectile_kind(), ProjectileKind::Arrow)
    }

    pub fn pass_through(&self) -> bool {
        matches!(self.projectile_kind(), ProjectileKind::Bullet)
    }

    pub fn validate_school_stats(&self) -> Result<(), String> {
        match (&self.school, &self.school_stats) {
            (SpellSchool::Destruction, SchoolStats::Destruction { .. }) => Ok(()),
            (SpellSchool::Ward, SchoolStats::Ward { .. }) => Ok(()),
            (SpellSchool::Illusion, SchoolStats::Illusion { blocks_passage, .. }) => {
                if *blocks_passage {
                    Err("illusion must not block passage (use conjuration)".into())
                } else {
                    Ok(())
                }
            }
            (SpellSchool::Conjuration, SchoolStats::Conjuration { duration_turns, .. }) => {
                if *duration_turns == 0 {
                    Err("conjuration requires duration_turns > 0".into())
                } else {
                    Ok(())
                }
            }
            (SpellSchool::Alteration, SchoolStats::Alteration { to_form, .. }) => {
                if to_form.is_empty() {
                    Err("alteration requires to_form".into())
                } else {
                    Ok(())
                }
            }
            (SpellSchool::Healing, SchoolStats::Healing { .. }) => Ok(()),
            (sch, _) => Err(format!(
                "school_stats kind mismatch for school {}",
                sch.as_str()
            )),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GearCatalog {
    pub by_id: HashMap<String, GearDef>,
}

impl GearCatalog {
    pub fn load_dir(dir: &Path) -> Self {
        let mut by_id = HashMap::new();
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("yaml" | "yml")
                ) {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(&path) {
                    match serde_yaml::from_str::<GearDef>(&raw) {
                        Ok(g) => {
                            by_id.insert(g.id.clone(), g);
                        }
                        Err(e) => {
                            tracing::warn!(?path, %e, "gear yaml parse failed");
                        }
                    }
                }
            }
        }
        if by_id.is_empty() {
            for g in builtin_gear() {
                by_id.insert(g.id.clone(), g);
            }
        }
        Self { by_id }
    }

    pub fn get(&self, id: &str) -> Option<&GearDef> {
        self.by_id.get(id)
    }

    pub fn ids(&self) -> Vec<&str> {
        self.by_id.keys().map(|s| s.as_str()).collect()
    }

    pub fn id_school_hints(&self) -> Vec<String> {
        let mut v: Vec<_> = self
            .by_id
            .values()
            .map(|g| format!("{} ({})", g.id, g.school.as_str()))
            .collect();
        v.sort();
        v
    }

    pub fn match_from_text(&self, line: &str) -> Option<&GearDef> {
        let lower = line.to_lowercase();
        let mut best: Option<&GearDef> = None;
        for g in self.by_id.values() {
            let id_hit = lower.contains(&g.id.replace('_', " ")) || lower.contains(&g.id);
            let label_hit = !g.label.is_empty() && lower.contains(&g.label.to_lowercase());
            if id_hit || label_hit {
                best = Some(g);
                break;
            }
            if g.id.contains("firebolt")
                && (lower.contains("firebolt") || lower.contains("fire bolt"))
            {
                best = Some(g);
                break;
            }
            if g.id.contains("m1911") && (lower.contains("m1911") || lower.contains("pistol")) {
                best = Some(g);
                break;
            }
            if g.id.contains("bow") && lower.contains("bow") {
                best = Some(g);
                break;
            }
            if g.id.contains("grenade") && lower.contains("grenade") {
                best = Some(g);
                break;
            }
            if g.id.contains("polymorph") && lower.contains("polymorph") {
                best = Some(g);
                break;
            }
            if g.id.contains("illusion") && lower.contains("illusion") {
                best = Some(g);
                break;
            }
            if g.id.contains("barrier") && lower.contains("barrier") {
                best = Some(g);
                break;
            }
            if g.id.contains("mend") && (lower.contains("mend") || lower.contains("heal")) {
                best = Some(g);
                break;
            }
            if g.id.contains("glyph") && lower.contains("glyph") {
                best = Some(g);
                break;
            }
            if g.id.contains("false_wall")
                && (lower.contains("false wall") || lower.contains("fake wall"))
            {
                best = Some(g);
                break;
            }
        }
        best
    }
}

pub fn quiver_draw_pool(prof: ProficiencyRank) -> u8 {
    match prof {
        ProficiencyRank::Untrained => 1,
        ProficiencyRank::Novice => 3,
        ProficiencyRank::Trained
        | ProficiencyRank::Adept
        | ProficiencyRank::Expert
        | ProficiencyRank::Master => 5,
    }
}

fn dest_stats(
    damage_type: &str,
    dice: &str,
    bolts: u8,
    projectile: ProjectileKind,
    aoe: bool,
    aoe_band: &str,
    location_rolls: u8,
) -> SchoolStats {
    SchoolStats::Destruction {
        damage_type: damage_type.into(),
        dice: dice.into(),
        bolts,
        projectile,
        aoe,
        aoe_band: aoe_band.into(),
        location_rolls,
    }
}

pub fn builtin_gear() -> Vec<GearDef> {
    vec![
        GearDef {
            id: "scroll_firebolt".into(),
            label: "Scroll of FireBolt".into(),
            weapon: true,
            use_ammo: true,
            charges: 1,
            reloadable: false,
            range_bands: vec!["near".into(), "mid".into(), "far".into()],
            school: SpellSchool::Destruction,
            skill: SkillKey::School(SpellSchool::Destruction),
            combat_description: Some(
                "Three glowing firebolts form above and streak toward the victim.".into(),
            ),
            recharge: RechargeDef::default(),
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: dest_stats("burn", "d20", 3, ProjectileKind::None, false, "", 1),
            damage_type: "burn".into(),
            dice: "d20".into(),
            bolts: 3,
            projectile: ProjectileKind::None,
            aoe: false,
            aoe_band: String::new(),
            location_rolls: 1,
        },
        GearDef {
            id: "m1911".into(),
            label: "M1911".into(),
            weapon: true,
            use_ammo: true,
            charges: 7,
            reloadable: true,
            range_bands: vec!["near".into(), "mid".into(), "far".into()],
            school: SpellSchool::Destruction,
            skill: SkillKey::Weapon("pistol".into()),
            combat_description: None,
            recharge: RechargeDef {
                kind: RechargeKind::PortableMag,
                requires: "mag_45acp".into(),
                turns: 1,
            },
            spend: SpendKind::Charge,
            magazine_size: Some(7),
            school_stats: dest_stats("avulsion", "d20", 1, ProjectileKind::Bullet, false, "", 1),
            damage_type: "avulsion".into(),
            dice: "d20".into(),
            bolts: 1,
            projectile: ProjectileKind::Bullet,
            aoe: false,
            aoe_band: String::new(),
            location_rolls: 1,
        },
        GearDef {
            id: "short_bow".into(),
            label: "short bow".into(),
            weapon: true,
            use_ammo: true,
            charges: 0,
            reloadable: true,
            range_bands: vec!["near".into(), "mid".into(), "far".into()],
            school: SpellSchool::Destruction,
            skill: SkillKey::Weapon("bow".into()),
            combat_description: None,
            recharge: RechargeDef::default(),
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: dest_stats("penetrate", "d8", 1, ProjectileKind::Arrow, false, "", 1),
            damage_type: "penetrate".into(),
            dice: "d8".into(),
            bolts: 1,
            projectile: ProjectileKind::Arrow,
            aoe: false,
            aoe_band: String::new(),
            location_rolls: 1,
        },
        GearDef {
            id: "frag_grenade".into(),
            label: "frag grenade".into(),
            weapon: true,
            use_ammo: true,
            charges: 1,
            reloadable: false,
            range_bands: vec!["near".into(), "mid".into()],
            school: SpellSchool::Destruction,
            skill: SkillKey::Weapon("thrown".into()),
            combat_description: Some("The grenade bursts — shrapnel fills the blast.".into()),
            recharge: RechargeDef::default(),
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: dest_stats("avulsion", "d12", 1, ProjectileKind::None, true, "near", 2),
            damage_type: "avulsion".into(),
            dice: "d12".into(),
            bolts: 1,
            projectile: ProjectileKind::None,
            aoe: true,
            aoe_band: "near".into(),
            location_rolls: 2,
        },
        GearDef {
            id: "wand_polymorph".into(),
            label: "wand of polymorph".into(),
            weapon: false,
            use_ammo: true,
            charges: 3,
            reloadable: true,
            range_bands: vec!["near".into(), "mid".into()],
            school: SpellSchool::Alteration,
            skill: SkillKey::School(SpellSchool::Alteration),
            combat_description: None,
            recharge: RechargeDef {
                kind: RechargeKind::EnchantedTable,
                requires: "recharge_table".into(),
                turns: 1,
            },
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: SchoolStats::Alteration {
                from_tag: String::new(),
                to_form: "toad".into(),
                duration_turns: Some(5),
                reversible: true,
                target_kind: "creature".into(),
            },
            damage_type: String::new(),
            dice: String::new(),
            bolts: 1,
            projectile: ProjectileKind::None,
            aoe: false,
            aoe_band: String::new(),
            location_rolls: 1,
        },
        GearDef {
            id: "ward_spike_glyph".into(),
            label: "spike glyph".into(),
            weapon: false,
            use_ammo: true,
            charges: 1,
            reloadable: false,
            range_bands: vec!["here".into(), "near".into()],
            school: SpellSchool::Ward,
            skill: SkillKey::School(SpellSchool::Ward),
            combat_description: Some("A ward glyph waits — spikes for whoever enters.".into()),
            recharge: RechargeDef::default(),
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: SchoolStats::Ward {
                hazard: WardHazard::Stab,
                trigger: WardTrigger::Enter,
                duration_turns: 10,
                aoe_band: "here".into(),
                damage_type: "penetrate".into(),
                dice: "d8".into(),
            },
            damage_type: "penetrate".into(),
            dice: "d8".into(),
            bolts: 1,
            projectile: ProjectileKind::None,
            aoe: false,
            aoe_band: "here".into(),
            location_rolls: 1,
        },
        GearDef {
            id: "illusion_false_wall".into(),
            label: "false wall".into(),
            weapon: false,
            use_ammo: true,
            charges: 1,
            reloadable: false,
            range_bands: vec!["here".into(), "near".into()],
            school: SpellSchool::Illusion,
            skill: SkillKey::School(SpellSchool::Illusion),
            combat_description: Some(
                "A brick wall shimmers — pass through and it is nothing.".into(),
            ),
            recharge: RechargeDef::default(),
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: SchoolStats::Illusion {
                sense: "sight".into(),
                believability: 12,
                duration_turns: 8,
                detectable_by: vec!["illusion".into()],
                blocks_passage: false,
                form_id: "brick_wall".into(),
            },
            damage_type: String::new(),
            dice: String::new(),
            bolts: 1,
            projectile: ProjectileKind::None,
            aoe: false,
            aoe_band: String::new(),
            location_rolls: 1,
        },
        GearDef {
            id: "conjure_barrier".into(),
            label: "conjured barrier".into(),
            weapon: false,
            use_ammo: true,
            charges: 1,
            reloadable: false,
            range_bands: vec!["here".into(), "near".into()],
            school: SpellSchool::Conjuration,
            skill: SkillKey::School(SpellSchool::Conjuration),
            combat_description: Some(
                "Solid mass fills the doorway — temporary, often clear.".into(),
            ),
            recharge: RechargeDef::default(),
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: SchoolStats::Conjuration {
                form_id: "barrier".into(),
                solidity: "barrier".into(),
                duration_turns: 6,
                transparent: true,
                hp_or_soak: 10,
            },
            damage_type: String::new(),
            dice: String::new(),
            bolts: 1,
            projectile: ProjectileKind::None,
            aoe: false,
            aoe_band: String::new(),
            location_rolls: 1,
        },
        GearDef {
            id: "mend_wounds".into(),
            label: "mend wounds".into(),
            weapon: false,
            use_ammo: true,
            charges: 2,
            reloadable: false,
            range_bands: vec!["here".into(), "near".into()],
            school: SpellSchool::Healing,
            skill: SkillKey::School(SpellSchool::Healing),
            combat_description: Some("Warm light knits flesh.".into()),
            recharge: RechargeDef::default(),
            spend: SpendKind::Charge,
            magazine_size: None,
            school_stats: SchoolStats::Healing {
                tend_quality: 100,
                stops_bleed: true,
                clears_flags: vec![],
                targets: HealTarget::Any,
                cooldown: 1,
            },
            damage_type: String::new(),
            dice: String::new(),
            bolts: 1,
            projectile: ProjectileKind::None,
            aoe: false,
            aoe_band: String::new(),
            location_rolls: 1,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firebolt_in_builtins() {
        let cat = GearCatalog {
            by_id: builtin_gear()
                .into_iter()
                .map(|g| (g.id.clone(), g))
                .collect(),
        };
        let g = cat.get("scroll_firebolt").unwrap();
        assert_eq!(g.bolts(), 3);
        assert!(!g.reloadable);
        assert_eq!(g.school, SpellSchool::Destruction);
        assert!(matches!(
            g.skill,
            SkillKey::School(SpellSchool::Destruction)
        ));
        assert!(cat
            .match_from_text("I cast firebolt from the scroll")
            .is_some());
    }

    #[test]
    fn pistol_uses_weapon_skill_not_destruction_school() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "m1911")
            .unwrap();
        assert_eq!(g.school, SpellSchool::Destruction);
        assert_eq!(g.skill, SkillKey::Weapon("pistol".into()));
    }

    #[test]
    fn quiver_pool_by_prof() {
        assert_eq!(quiver_draw_pool(ProficiencyRank::Untrained), 1);
        assert_eq!(quiver_draw_pool(ProficiencyRank::Novice), 3);
        assert_eq!(quiver_draw_pool(ProficiencyRank::Trained), 5);
    }

    #[test]
    fn yaml_dir_loads_scroll() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("canon/gear");
        let cat = GearCatalog::load_dir(&dir);
        let g = cat.get("scroll_firebolt").expect("yaml scroll");
        assert_eq!(g.bolts(), 3);
        assert!(!g.reloadable);
        assert_eq!(g.school, SpellSchool::Destruction);
        assert!(cat.get("m1911").is_some());
        assert!(cat.get("illusion_false_wall").is_some());
    }

    #[test]
    fn illusion_cannot_block() {
        let g = builtin_gear()
            .into_iter()
            .find(|x| x.id == "illusion_false_wall")
            .unwrap();
        assert!(g.validate_school_stats().is_ok());
    }
}
