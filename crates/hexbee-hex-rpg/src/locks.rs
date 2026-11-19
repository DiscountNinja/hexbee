//! Keys, lockpicking, and secret-exit reveal matching — shared RPG rules.

use hexbee_store::{ExitDef, LockDef, SecretDef};
use rand::Rng;
use serde_json::Value;

use crate::skills::{ability_mod, PROFICIENCY_BONUS};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnlockOutcome {
    Opened,
    AlreadyOpen,
    Denied { reason: String },
}

fn normalize_key_token(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Case-insensitive key match (equality or substring on normalized forms).
pub fn inventory_has_key(inventory: &[String], key_need: &str) -> bool {
    let need = normalize_key_token(key_need);
    if need.is_empty() {
        return false;
    }
    inventory.iter().any(|item| {
        let got = normalize_key_token(item);
        got == need || got.contains(&need) || need.contains(&got)
    })
}

pub fn try_key_unlock(inventory: &[String], lock: &LockDef) -> UnlockOutcome {
    let Some(key) = lock.key.as_ref().filter(|k| !k.trim().is_empty()) else {
        return UnlockOutcome::Denied {
            reason: "This lock has no key path.".into(),
        };
    };
    if inventory_has_key(inventory, key) {
        UnlockOutcome::Opened
    } else {
        UnlockOutcome::Denied {
            reason: format!("You need a key ({key})."),
        }
    }
}

fn sheet_has_lockpicking(traits: &[String]) -> bool {
    traits.iter().any(|t| {
        matches!(
            t.to_lowercase().as_str(),
            "lockpicking" | "lockpick" | "lock-picking"
        )
    })
}

fn dex_from_stats(stats: &Value, has_lockpicking: bool) -> i32 {
    stats
        .get("dex")
        .and_then(|v| v.as_i64())
        .or_else(|| stats.get("DEX").and_then(|v| v.as_i64()))
        .map(|n| n as i32)
        .unwrap_or(if has_lockpicking { 14 } else { 10 })
}

/// Result of a lockpick check (always includes the d20 line when a roll happens).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockpickResult {
    pub opened: bool,
    pub line: String,
}

impl LockpickResult {
    pub fn to_outcome(&self) -> UnlockOutcome {
        if self.opened {
            UnlockOutcome::Opened
        } else {
            UnlockOutcome::Denied {
                reason: self.line.clone(),
            }
        }
    }
}

/// Needs trait `lockpicking`, then d20 + Dex mod + proficiency vs `lockpick_dc`.
pub fn try_lockpick<R: Rng>(
    traits: &[String],
    stats: &Value,
    lock: &LockDef,
    rng: &mut R,
) -> UnlockOutcome {
    resolve_lockpick(traits, stats, lock, rng).to_outcome()
}

pub fn resolve_lockpick<R: Rng>(
    traits: &[String],
    stats: &Value,
    lock: &LockDef,
    rng: &mut R,
) -> LockpickResult {
    let Some(dc) = lock.lockpick_dc else {
        return LockpickResult {
            opened: false,
            line: "This lock cannot be picked.".into(),
        };
    };
    if !sheet_has_lockpicking(traits) {
        return LockpickResult {
            opened: false,
            line: "You lack lockpicking skill.".into(),
        };
    }
    let dex = dex_from_stats(stats, true);
    let bonus = ability_mod(dex) + PROFICIENCY_BONUS;
    let roll = rng.gen_range(1..=20);
    let total = roll + bonus;
    let check = format!("d20 {roll} {bonus:+} = {total} vs DC {dc}");
    if total >= i32::from(dc) {
        LockpickResult {
            opened: true,
            line: format!("Lockpick succeeds ({check})."),
        }
    } else {
        LockpickResult {
            opened: false,
            line: format!("Lockpick fails ({check})."),
        }
    }
}

pub fn normalize_action(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn words_in_order(haystack: &str, needle: &str) -> bool {
    let mut rest = haystack;
    for w in needle.split_whitespace() {
        if let Some(idx) = rest.find(w) {
            rest = &rest[idx + w.len()..];
        } else {
            return false;
        }
    }
    true
}

pub fn secret_reveal_matches(action: &str, secret: &SecretDef) -> bool {
    let act = normalize_action(action);
    if act.is_empty() {
        return false;
    }
    let phrases: Vec<String> = std::iter::once(secret.reveal.as_str())
        .chain(secret.aliases.iter().map(|a| a.as_str()))
        .map(normalize_action)
        .filter(|p| !p.is_empty())
        .collect();
    phrases
        .iter()
        .any(|p| act == *p || act.contains(p) || p.contains(&act) || words_in_order(&act, p))
}

pub fn find_secret_exit_revealed_by<'a>(
    action: &str,
    exits: &'a [ExitDef],
) -> Option<&'a ExitDef> {
    exits
        .iter()
        .filter(|e| e.secret().is_some())
        .find(|e| e.secret().is_some_and(|s| secret_reveal_matches(action, s)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_store::SecretDef;
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use serde_json::json;

    #[test]
    fn key_match_normalizes() {
        assert!(inventory_has_key(
            &["dungeon key".into()],
            "dungeon_key"
        ));
        assert!(!inventory_has_key(&["rope".into()], "dungeon key"));
    }

    #[test]
    fn lockpick_needs_trait_and_dc() {
        let lock = LockDef {
            key: None,
            lockpick_dc: Some(5),
        };
        let mut rng = StdRng::seed_from_u64(1);
        let deny = try_lockpick(&[], &json!({}), &lock, &mut rng);
        assert!(matches!(deny, UnlockOutcome::Denied { .. }));
        let ok = resolve_lockpick(
            &["lockpicking".into()],
            &json!({"dex": 18}),
            &lock,
            &mut rng,
        );
        assert!(ok.opened);
        assert!(ok.line.contains("d20"));
        assert!(ok.line.contains("DC 5"));
    }

    #[test]
    fn secret_phrase_match() {
        let s = SecretDef {
            reveal: "pull curtain".into(),
            aliases: vec!["search curtains".into()],
        };
        assert!(secret_reveal_matches("I pull the curtain aside", &s));
        assert!(secret_reveal_matches("search curtains", &s));
        assert!(!secret_reveal_matches("open door", &s));
    }
}
