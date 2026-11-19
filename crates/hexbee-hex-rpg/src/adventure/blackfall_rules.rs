//! Blackfall keyword table: exact commands map to a [`PurposeResult`] with no model call.
//!
//! The table runs first in the shared turn loop, so a keyword always wins. A line that
//! matches nothing here returns `None` and falls through to SceneBind and Purpose.
//! Rules only name an intent (`action_hint`) and a free-text target. The adventure
//! still checks legality when it runs the matching handler.

use crate::organs::PurposeResult;
use crate::rules::TurnMode;

pub const HINT_LOOK: &str = "look";
pub const HINT_INVENTORY: &str = "inventory";
pub const HINT_HELP: &str = "help";
pub const HINT_DETECT: &str = "detect";
pub const HINT_FILL_GLASS: &str = "fill_glass";
pub const HINT_FETCH_BOTTLE: &str = "fetch_bottle";
pub const HINT_GO: &str = "go";
pub const HINT_LEAVE: &str = "leave";
pub const HINT_STEALTH: &str = "stealth";
pub const HINT_HIDE: &str = "hide";
pub const HINT_HIDE_BEHIND: &str = "hide_behind";
pub const HINT_UNHIDE: &str = "unhide";
pub const HINT_UNLOCK: &str = "unlock";
pub const HINT_TOUCH: &str = "touch";
pub const HINT_TALK: &str = "talk";
pub const HINT_FIGHT: &str = "fight";
pub const HINT_KILL_QUEEN: &str = "kill_queen";

/// Lowercase and trim. Blackfall keeps its commands literal; no slang table.
pub fn normalize_line(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// True for hints that only read state. They do not spend the seat's turn.
pub fn hint_is_free(hint: &str) -> bool {
    matches!(
        hint,
        HINT_LOOK | HINT_INVENTORY | HINT_HELP | HINT_UNHIDE
    )
}

fn hit(mode: TurnMode, hint: &str, targets: Vec<String>) -> PurposeResult {
    PurposeResult {
        mode,
        targets,
        summary: Some(format!("blackfall:{hint}")),
        action_hint: Some(hint.into()),
        social_act: false,
        confidence: Some(1.0),
    }
}

fn act(hint: &str, targets: Vec<String>) -> PurposeResult {
    hit(TurnMode::Act, hint, targets)
}

fn one_target(rest: &str) -> Vec<String> {
    let t = rest.trim();
    if t.is_empty() {
        Vec::new()
    } else {
        vec![t.to_string()]
    }
}

/// Drop leading filler words from a target phrase.
fn strip_filler(rest: &str) -> &str {
    let mut t = rest.trim();
    loop {
        let next = ["to ", "with ", "the ", "a ", "an "]
            .iter()
            .find_map(|p| t.strip_prefix(p));
        match next {
            Some(n) => t = n.trim_start(),
            None => return t,
        }
    }
}

fn word_prefix<'a>(lower: &'a str, verbs: &[&'static str]) -> Option<(&'static str, &'a str)> {
    for v in verbs {
        if lower == *v {
            return Some((v, ""));
        }
        if let Some(rest) = lower.strip_prefix(v).and_then(|r| r.strip_prefix(' ')) {
            return Some((v, rest.trim()));
        }
    }
    None
}

fn strip_any<'a>(lower: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes.iter().find_map(|p| lower.strip_prefix(p))
}

/// Match one normalized line (see [`normalize_line`]).
pub fn match_line(normalized: &str) -> Option<PurposeResult> {
    let lower = normalized.trim();
    if lower.is_empty() {
        return None;
    }

    if lower == "look"
        || lower == "l"
        || lower.starts_with("look ")
        || lower.starts_with("examine ")
    {
        return Some(hit(TurnMode::Observe, HINT_LOOK, Vec::new()));
    }
    if matches!(lower, "inventory" | "i" | "inv" | "sheet" | "status") {
        return Some(hit(TurnMode::Query, HINT_INVENTORY, Vec::new()));
    }
    if lower == "help" || lower == "?" {
        return Some(hit(TurnMode::Query, HINT_HELP, Vec::new()));
    }
    if lower == "detect" {
        return Some(act(HINT_DETECT, Vec::new()));
    }
    if matches!(
        lower,
        "fill glass" | "pour wine" | "refill glass" | "fill wine"
    ) {
        return Some(act(HINT_FILL_GLASS, Vec::new()));
    }
    if matches!(
        lower,
        "take wine" | "get wine" | "get bottle" | "take bottle" | "fetch wine"
    ) {
        return Some(act(HINT_FETCH_BOTTLE, Vec::new()));
    }
    if let Some(rest) = strip_any(lower, &["go ", "move ", "walk ", "enter "]) {
        return Some(act(HINT_GO, one_target(rest)));
    }
    if lower == "leave" {
        return Some(act(HINT_LEAVE, Vec::new()));
    }
    if lower == "stealth" || lower == "sneak" {
        return Some(act(HINT_STEALTH, Vec::new()));
    }
    if lower.starts_with("hide behind") {
        let rest = lower.strip_prefix("hide behind").unwrap_or("");
        return Some(act(HINT_HIDE_BEHIND, one_target(strip_filler(rest))));
    }
    if lower == "hide" || lower == "cloak" {
        return Some(act(HINT_HIDE, Vec::new()));
    }
    if lower == "unhide" || lower == "reveal" {
        return Some(act(HINT_UNHIDE, Vec::new()));
    }
    if let Some(rest) = strip_any(lower, &["unlock ", "lockpick ", "pick "]) {
        return Some(act(HINT_UNLOCK, one_target(strip_filler(rest))));
    }
    if let Some(rest) = strip_any(lower, &["touch ", "identify ", "feel "]) {
        return Some(act(HINT_TOUCH, one_target(strip_filler(rest))));
    }
    if let Some((verb, rest)) = word_prefix(lower, &["talk", "say", "ask", "speak"]) {
        return Some(hit(TurnMode::Talk, HINT_TALK, talk_targets(verb, rest)));
    }
    if let Some(rest) = strip_any(
        lower,
        &["fight ", "attack ", "hit ", "strike ", "ambush "],
    ) {
        return Some(act(HINT_FIGHT, one_target(strip_filler(rest))));
    }
    if matches!(lower, "fight" | "attack") {
        return Some(act(HINT_FIGHT, Vec::new()));
    }
    if lower.contains("kill queen")
        || lower.contains("slay seraphine")
        || lower.contains("assassinate")
    {
        return Some(act(HINT_KILL_QUEEN, Vec::new()));
    }
    None
}

/// Who a talk line names, when it names someone. `say hello` names nobody.
fn talk_targets(verb: &str, rest: &str) -> Vec<String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Vec::new();
    }
    match verb {
        "say" => rest
            .strip_prefix("to ")
            .map(|r| one_target(strip_filler(cut_topic(r))))
            .unwrap_or_default(),
        _ => one_target(strip_filler(cut_topic(rest))),
    }
}

/// `ask ogre about the gate` names the ogre, not the gate.
fn cut_topic(rest: &str) -> &str {
    rest.split_once(" about ").map(|(who, _)| who).unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(line: &str) -> Option<PurposeResult> {
        match_line(&normalize_line(line))
    }

    fn hint(line: &str) -> String {
        m(line)
            .and_then(|p| p.action_hint)
            .unwrap_or_else(|| "<none>".into())
    }

    #[test]
    fn exact_commands_map_to_hints() {
        assert_eq!(hint("look"), HINT_LOOK);
        assert_eq!(hint("L"), HINT_LOOK);
        assert_eq!(hint("examine door"), HINT_LOOK);
        assert_eq!(hint("inv"), HINT_INVENTORY);
        assert_eq!(hint("?"), HINT_HELP);
        assert_eq!(hint("detect"), HINT_DETECT);
        assert_eq!(hint("pour wine"), HINT_FILL_GLASS);
        assert_eq!(hint("get bottle"), HINT_FETCH_BOTTLE);
        assert_eq!(hint("leave"), HINT_LEAVE);
        assert_eq!(hint("sneak"), HINT_STEALTH);
        assert_eq!(hint("stealth"), HINT_STEALTH);
        assert_eq!(hint("cloak"), HINT_HIDE);
        assert_eq!(hint("hide behind curtain"), HINT_HIDE_BEHIND);
        assert_eq!(hint("reveal"), HINT_UNHIDE);
        assert_eq!(hint("lockpick door"), HINT_UNLOCK);
        assert_eq!(hint("feel knife"), HINT_TOUCH);
        assert_eq!(hint("ambush ogre 1"), HINT_FIGHT);
        assert_eq!(hint("assassinate the queen"), HINT_KILL_QUEEN);
        assert_eq!(hint("slay seraphine"), HINT_KILL_QUEEN);
    }

    #[test]
    fn go_carries_destination() {
        let p = m("go Hall").unwrap();
        assert_eq!(p.mode, TurnMode::Act);
        assert_eq!(p.targets, vec!["hall".to_string()]);
        assert_eq!(m("walk CB1").unwrap().targets, vec!["cb1".to_string()]);
        assert_eq!(m("move HM2").unwrap().targets, vec!["hm2".to_string()]);
        assert_eq!(m("move HM2").unwrap().action_hint.as_deref(), Some(HINT_GO));
    }

    #[test]
    fn talk_extracts_target_when_named() {
        let p = m("talk to Ogre Soldier 2").unwrap();
        assert_eq!(p.mode, TurnMode::Talk);
        assert_eq!(p.targets, vec!["ogre soldier 2".to_string()]);
        assert_eq!(
            m("ask the guard about the gate").unwrap().targets,
            vec!["guard".to_string()]
        );
        assert!(m("talk").unwrap().targets.is_empty());
        assert!(m("say hello there").unwrap().targets.is_empty());
        assert_eq!(
            m("say to queen hello").unwrap().targets,
            vec!["queen hello".to_string()]
        );
    }

    #[test]
    fn fight_strips_articles() {
        assert_eq!(
            m("attack the ogre soldier 1").unwrap().targets,
            vec!["ogre soldier 1".to_string()]
        );
    }

    #[test]
    fn free_language_falls_through() {
        assert!(m("tiptoe past the guards").is_none());
        assert!(m("sayonara").is_none());
        assert!(m("").is_none());
    }

    #[test]
    fn reads_are_free_and_acts_spend() {
        assert!(hint_is_free(HINT_LOOK));
        assert!(hint_is_free(HINT_UNHIDE));
        assert!(!hint_is_free(HINT_GO));
        assert!(!hint_is_free(HINT_STEALTH));
    }
}
