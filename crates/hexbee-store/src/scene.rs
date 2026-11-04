use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub exits: Vec<String>,
    #[serde(default)]
    pub props: Vec<String>,
    /// Quest NPC id who greets undirected hello (waiter / door greeter / person in charge).
    #[serde(default)]
    pub main: Option<String>,
    #[serde(default)]
    pub flags: serde_json::Value,
}
