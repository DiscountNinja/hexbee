use serde::{Deserialize, Serialize};

/// Key and/or lockpick gate on an exit or prop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LockDef {
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub lockpick_dc: Option<u8>,
}

impl LockDef {
    pub fn is_locked(&self) -> bool {
        self.key.as_ref().is_some_and(|k| !k.trim().is_empty()) || self.lockpick_dc.is_some()
    }
}

/// Phrases that discover a secret exit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretDef {
    pub reveal: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

/// One exit from a scene. Bare strings in YAML stay valid (`- Hall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExitDef {
    Simple(String),
    Full {
        target: String,
        #[serde(default)]
        lock: Option<LockDef>,
        #[serde(default)]
        secret: Option<SecretDef>,
    },
}

impl ExitDef {
    pub fn target(&self) -> &str {
        match self {
            Self::Simple(t) => t.as_str(),
            Self::Full { target, .. } => target.as_str(),
        }
    }

    pub fn lock(&self) -> Option<&LockDef> {
        match self {
            Self::Simple(_) => None,
            Self::Full { lock, .. } => lock.as_ref().filter(|l| l.is_locked()),
        }
    }

    pub fn secret(&self) -> Option<&SecretDef> {
        match self {
            Self::Simple(_) => None,
            Self::Full { secret, .. } => secret.as_ref(),
        }
    }

    pub fn is_secret(&self) -> bool {
        self.secret().is_some()
    }
}

/// A noticed prop. Bare strings in YAML stay valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PropDef {
    Simple(String),
    Full {
        name: String,
        #[serde(default)]
        lock: Option<LockDef>,
        /// Items found when the prop is opened (after unlock if locked).
        #[serde(default)]
        contains: Vec<String>,
    },
}

impl PropDef {
    pub fn name(&self) -> &str {
        match self {
            Self::Simple(n) => n.as_str(),
            Self::Full { name, .. } => name.as_str(),
        }
    }

    pub fn lock(&self) -> Option<&LockDef> {
        match self {
            Self::Simple(_) => None,
            Self::Full { lock, .. } => lock.as_ref().filter(|l| l.is_locked()),
        }
    }

    pub fn contains(&self) -> &[String] {
        match self {
            Self::Simple(_) => &[],
            Self::Full { contains, .. } => contains.as_slice(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneDef {
    pub id: String,
    pub name: String,
    /// Short maze-style label for exits that lead here (e.g. `HM`). Empty = show wire id.
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub exits: Vec<ExitDef>,
    #[serde(default)]
    pub props: Vec<PropDef>,
    /// Quest NPC id who greets undirected hello (waiter / door greeter / person in charge).
    #[serde(default)]
    pub main: Option<String>,
    /// Full cast present in the room (actor ids). May include [`main`].
    /// When empty, [`presence_ids`] falls back to `main` alone.
    #[serde(default)]
    pub occupants: Vec<String>,
    #[serde(default)]
    pub flags: serde_json::Value,
}

impl SceneDef {
    /// Trimmed exit alias, if the pack set one.
    pub fn exit_alias(&self) -> Option<&str> {
        let t = self.alias.trim();
        if t.is_empty() {
            None
        } else {
            Some(t)
        }
    }

    /// Actor ids present for look / later bind: `occupants` if set, else `main`.
    pub fn presence_ids(&self) -> Vec<String> {
        if !self.occupants.is_empty() {
            return self.occupants.clone();
        }
        self.main
            .as_ref()
            .filter(|m| !m.is_empty())
            .map(|m| vec![m.clone()])
            .unwrap_or_default()
    }

    /// All exit targets (including secrets) — wander / connectivity.
    pub fn exit_targets(&self) -> Vec<String> {
        self.exits.iter().map(|e| e.target().to_string()).collect()
    }

    /// Exits without a secret gate (player look before discoveries).
    pub fn public_exit_targets(&self) -> Vec<String> {
        self.exits
            .iter()
            .filter(|e| !e.is_secret())
            .map(|e| e.target().to_string())
            .collect()
    }

    pub fn prop_names(&self) -> Vec<String> {
        self.props.iter().map(|p| p.name().to_string()).collect()
    }

    pub fn exit_by_target(&self, target: &str) -> Option<&ExitDef> {
        let want = target.trim().to_lowercase();
        self.exits
            .iter()
            .find(|e| e.target().eq_ignore_ascii_case(&want))
    }

    pub fn exit_lock(&self, target: &str) -> Option<&LockDef> {
        self.exit_by_target(target).and_then(|e| e.lock())
    }

    pub fn exit_secret(&self, target: &str) -> Option<&SecretDef> {
        self.exit_by_target(target).and_then(|e| e.secret())
    }

    pub fn prop_by_name(&self, name: &str) -> Option<&PropDef> {
        let want = name.trim().to_lowercase();
        self.props
            .iter()
            .find(|p| p.name().eq_ignore_ascii_case(&want))
    }

    pub fn prop_lock(&self, name: &str) -> Option<&LockDef> {
        self.prop_by_name(name).and_then(|p| p.lock())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_falls_back_to_main() {
        let s = SceneDef {
            id: "r".into(),
            name: "R".into(),
            alias: String::new(),
            description: String::new(),
            exits: vec![],
            props: vec![],
            main: Some("npc".into()),
            occupants: vec![],
            flags: serde_json::json!({}),
        };
        assert_eq!(s.presence_ids(), vec!["npc".to_string()]);
    }

    #[test]
    fn presence_prefers_occupants() {
        let s = SceneDef {
            id: "r".into(),
            name: "R".into(),
            alias: String::new(),
            description: String::new(),
            exits: vec![],
            props: vec![],
            main: Some("greeter".into()),
            occupants: vec!["a".into(), "b".into()],
            flags: serde_json::json!({}),
        };
        assert_eq!(s.presence_ids(), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn exits_props_accept_strings_and_objects() {
        let yaml = r#"
id: Hall
name: Hall
exits:
  - H11
  - target: Cellar
    lock:
      key: dungeon key
      lockpick_dc: 12
  - target: Laundry
    secret:
      reveal: pull curtain
      aliases:
        - search curtains
props:
  - Fancy Chairs
  - name: Iron chest
    lock:
      key: dungeon key
      lockpick_dc: 14
    contains:
      - oversized clothes
      - sandals
"#;
        let s: SceneDef = serde_yaml::from_str(yaml).expect("parse");
        assert_eq!(s.exit_targets(), vec!["H11", "Cellar", "Laundry"]);
        assert_eq!(s.public_exit_targets(), vec!["H11", "Cellar"]);
        assert_eq!(s.exit_lock("Cellar").and_then(|l| l.key.as_deref()), Some("dungeon key"));
        assert_eq!(
            s.exit_secret("Laundry").map(|sec| sec.reveal.as_str()),
            Some("pull curtain")
        );
        assert_eq!(s.prop_names(), vec!["Fancy Chairs", "Iron chest"]);
        assert_eq!(s.prop_lock("Iron chest").and_then(|l| l.lockpick_dc), Some(14));
        assert_eq!(
            s.prop_by_name("Iron chest").unwrap().contains(),
            &["oversized clothes".to_string(), "sandals".to_string()]
        );
        assert!(s.exit_alias().is_none());
    }

    #[test]
    fn alias_parses_from_yaml() {
        let yaml = r#"
id: maze_a
name: Hedge Maze
alias: HM
exits: []
"#;
        let s: SceneDef = serde_yaml::from_str(yaml).expect("parse");
        assert_eq!(s.exit_alias(), Some("HM"));
    }
}
