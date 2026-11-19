use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActorSheet {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub player_controllable: bool,
    pub voice: String,
    #[serde(default)]
    pub traits: Vec<String>,
    #[serde(default)]
    pub stats: serde_json::Value,
    #[serde(default)]
    pub inventory: Vec<String>,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub known_facts: Vec<String>,
    #[serde(default)]
    pub relationships: serde_json::Value,
    /// Legacy card fields for organ prompts.
    #[serde(default)]
    pub temperament: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub weapon: String,
    /// Optional damage mechanism label (`crush` / `blunt`, `cut`, `stab`, …).
    #[serde(default)]
    pub weapon_damage: Option<String>,
    /// Optional reach (`short`, `medium`, `long`).
    #[serde(default)]
    pub weapon_reach: Option<String>,
    #[serde(default)]
    pub likes: Vec<String>,
    #[serde(default)]
    pub taboos: Vec<String>,
    /// Finite EXP this reference can grant (deterministic progression).
    #[serde(default)]
    pub progress: Option<ActorProgress>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ActorProgress {
    #[serde(default)]
    pub exp_pool: u32,
    #[serde(default = "default_exp_per_beat")]
    pub exp_per_beat: u32,
    #[serde(default)]
    pub max_grants: u32,
}

fn default_exp_per_beat() -> u32 {
    2
}
