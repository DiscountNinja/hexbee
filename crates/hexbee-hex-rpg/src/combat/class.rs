//! Editable YAML combat classes.
#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::proficiency::ProficiencyRank;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CombatClass {
    pub id: String,
    pub label: String,
    /// Preferred vital body-part ids for auto-target.
    #[serde(default)]
    pub vital_focus: Vec<String>,
    /// weapon id → proficiency rank name
    #[serde(default)]
    pub weapon_proficiency: HashMap<String, String>,
    #[serde(default)]
    pub morale_baseline: i32,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl CombatClass {
    pub fn proficiency_for(&self, weapon: &str) -> ProficiencyRank {
        self.weapon_proficiency
            .get(weapon)
            .and_then(|s| ProficiencyRank::parse(s))
            .unwrap_or(ProficiencyRank::Untrained)
    }

    pub fn soldier() -> Self {
        Self {
            id: "soldier".into(),
            label: "Soldier".into(),
            vital_focus: vec!["upper_torso".into()],
            weapon_proficiency: HashMap::from([
                ("spear".into(), "trained".into()),
                ("royal sword".into(), "trained".into()),
                ("mace".into(), "novice".into()),
            ]),
            morale_baseline: 1,
            tags: vec!["military".into()],
        }
    }

    pub fn cutthroat() -> Self {
        Self {
            id: "cutthroat".into(),
            label: "Cutthroat".into(),
            vital_focus: vec!["neck".into(), "upper_torso".into()],
            weapon_proficiency: HashMap::from([
                ("knife".into(), "expert".into()),
                ("bow".into(), "trained".into()),
            ]),
            morale_baseline: 0,
            tags: vec!["assassin".into()],
        }
    }

    pub fn brawler() -> Self {
        Self {
            id: "brawler".into(),
            label: "Brawler".into(),
            vital_focus: vec![],
            weapon_proficiency: HashMap::from([("unarmed".into(), "adept".into())]),
            morale_baseline: 1,
            tags: vec!["brawler".into()],
        }
    }
}

pub fn load_classes_dir(dir: &Path) -> Vec<CombatClass> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return builtin_classes();
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(c) = serde_yaml::from_str::<CombatClass>(&raw) {
                out.push(c);
            }
        }
    }
    if out.is_empty() {
        builtin_classes()
    } else {
        out
    }
}

pub fn builtin_classes() -> Vec<CombatClass> {
    vec![
        CombatClass::soldier(),
        CombatClass::cutthroat(),
        CombatClass::brawler(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutthroat_knife_expert() {
        let c = CombatClass::cutthroat();
        assert_eq!(c.proficiency_for("knife"), ProficiencyRank::Expert);
    }
}
