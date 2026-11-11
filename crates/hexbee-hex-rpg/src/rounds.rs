//! Table rounds: a spending action marks a seat. When every seat has gone,
//! Narrator paints the goal spotlight (no free NPC speech), then the table starts again.

use hexbee_provider::LlmClient;

use crate::game::TavernGame;
use crate::organs::format_narrator_line;
use crate::prices::match_price_query;
use crate::rules::{match_rules_normalized, TurnMode};
use crate::scene::SceneCoordinator;
use crate::state::NpcId;
use crate::worlds::SituationKnob;

#[derive(Debug, Clone)]
pub struct SeatFinish {
    /// The current actor is not a seat, so the table did not move.
    pub skipped: bool,
    pub next_actor: String,
    pub closed: bool,
    pub round_lines: Vec<String>,
}

/// Fixed reply when the line has no usable game intent (`ls`, `cash`, …).
pub fn unknown_command_line() -> &'static str {
    "HexBee doesn't understand that. Try look, inventory, talk to someone here, or say what you do."
}

/// Fixed reply when the line packs more than one move.
pub fn one_command_per_turn_line() -> &'static str {
    "Only one command per turn — say a single move."
}

/// Strong move stems — token match after normalize (not NPC name lists).
const MOVE_VERBS: &[&str] = &[
    "look",
    "examine",
    "inspect",
    "watch",
    "survey",
    "search",
    "check",
    "talk",
    "speak",
    "say",
    "tell",
    "ask",
    "go",
    "walk",
    "run",
    "enter",
    "leave",
    "shove",
    "push",
    "pull",
    "grab",
    "open",
    "close",
    "break",
    "smash",
    "lift",
    "climb",
    "kick",
    "hit",
    "strike",
    "throw",
    "drag",
    "pet",
    "sit",
    "inventory",
    "sheet",
    "help",
    "dict",
    "price",
    "pay",
    "buy",
    "tip",
    "sneak",
    "give",
    "sleep",
    "eat",
    "rest",
    "drink",
    "attack",
    "fight",
    "charm",
    "intimidate",
    "persuade",
    "convince",
    "take",
    "drop",
    "use",
    "read",
];

/// True when the line asks for more than one command/move. Does not fire on
/// “Sally and Groll” alone — both sides of `and` must look verbish.
/// Does not use a raw whole-line verb count (that false-fires on speech like
/// “intimidate… move aside”).
pub fn is_multi_move_line(normalized: &str) -> bool {
    let lower = normalized.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.contains(';') {
        let parts: Vec<_> = lower
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 2 {
            return true;
        }
    }
    for joiner in [" and then ", " after that ", " then "] {
        if let Some((left, right)) = lower.split_once(joiner) {
            if !left.trim().is_empty() && !right.trim().is_empty() {
                return true;
            }
        }
    }
    if let Some((left, right)) = lower.split_once(" and ") {
        if clause_looks_verbish(left) && clause_looks_verbish(right) {
            return true;
        }
    }
    false
}

fn clause_looks_verbish(clause: &str) -> bool {
    move_verb_count(clause) >= 1
}

fn move_verb_count(lower: &str) -> usize {
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    tokens
        .iter()
        .filter(|tok| MOVE_VERBS.contains(*tok))
        .count()
}

/// Short opaque tokens with no speech/act markers — not undirected social (`hello`).
/// Known rule/price hits are never opaque (`sleep`, `buy food`, …).
pub fn is_opaque_command(normalized: &str) -> bool {
    let t = normalized.trim().to_lowercase();
    if t.is_empty() {
        return false;
    }
    if match_rules_normalized(&t).is_some() || match_price_query(&t).is_some() {
        return false;
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() > 2 {
        return false;
    }
    if matches!(
        t.as_str(),
        "hello" | "hi" | "hey" | "hello." | "hi." | "hey." | "yo" | "sup"
    ) {
        return false;
    }
    const MARKERS: &[&str] = &[
        "hello",
        "hey",
        "hi ",
        "say",
        "tell",
        "ask",
        "talk",
        "speak",
        "look",
        "go",
        "pet",
        "sit",
        "stand",
        "walk",
        "run",
        "attack",
        "fight",
        "charm",
        "intimidate",
        "persuade",
        "inventory",
        "sheet",
        "help",
        "leave",
        "enter",
        "pay",
        "buy",
        "tip",
        "sneak",
        "give",
        "sleep",
        "eat",
        "rest",
        "drink",
        "open",
        "close",
        "take",
        "drop",
        "use",
        "read",
        "where",
        "who",
        "what",
        "how",
        "why",
        "please",
        "thanks",
    ];
    if MARKERS.iter().any(|m| t.contains(m)) {
        return false;
    }
    words.iter().all(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        !w.is_empty()
            && w.len() <= 12
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// Look, inventory, sheet, price, dict, help, and opaque unknowns do not spend a turn.
/// A pending clarify question does not either.
pub fn spends_turn(normalized: &str, pending_clarify: bool) -> bool {
    if pending_clarify {
        return false;
    }
    let lower = normalized.trim();
    if lower.is_empty() {
        return false;
    }
    if is_opaque_command(lower) {
        return false;
    }
    if is_multi_move_line(lower) {
        return false;
    }
    const FREE: &[&str] = &[
        "look",
        "l",
        "inventory",
        "inv",
        "i",
        "sheet",
        "status",
        "skills",
        "help",
        "dict",
        "price",
    ];
    if FREE.contains(&lower) {
        return false;
    }
    if let Some(hit) = match_rules_normalized(lower) {
        if hit.mode == TurnMode::Query {
            return false;
        }
        if matches!(
            hit.action_hint.as_deref(),
            Some("look" | "inventory" | "dict" | "help" | "price" | "sheet" | "skills")
        ) {
            return false;
        }
    }
    match_price_query(lower).is_none()
}

pub fn seat_ids(campaign: &hexbee_store::Campaign) -> Vec<String> {
    let mut ids: Vec<_> = campaign
        .controllable_actors()
        .into_iter()
        .map(|a| a.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Record that `actor_id` has gone. Close the round when every seat has.
pub fn finish_spent_seat(
    game: &mut TavernGame,
    actor_id: &str,
    summary: &str,
    seats: &[String],
    llm: Option<&dyn LlmClient>,
) -> SeatFinish {
    if seats.is_empty() || !seats.iter().any(|id| id == actor_id) {
        return SeatFinish {
            skipped: true,
            next_actor: actor_id.to_string(),
            closed: false,
            round_lines: Vec::new(),
        };
    }

    if !game.world.round_gone.iter().any(|id| id == actor_id) {
        game.world.round_gone.push(actor_id.to_string());
    }
    let summary: String = summary.chars().take(180).collect();
    if !summary.is_empty() {
        game.world.round_log.push(summary);
        if game.world.round_log.len() > 8 {
            let drop_n = game.world.round_log.len() - 8;
            game.world.round_log.drain(0..drop_n);
        }
    }

    if !all_gone(seats, &game.world.round_gone) {
        let next = next_pending(seats, actor_id, &game.world.round_gone)
            .unwrap_or_else(|| seats[0].clone());
        return SeatFinish {
            skipped: false,
            next_actor: next,
            closed: false,
            round_lines: Vec::new(),
        };
    }

    let log = game.world.round_log.clone();
    let round_lines = paint_npc_phase(game, seats, &log, llm);
    game.world.round_gone.clear();
    game.world.round_log.clear();
    game.world.situation.apply(SituationKnob::ClockBeat);
    SeatFinish {
        skipped: false,
        next_actor: seats[0].clone(),
        closed: true,
        round_lines,
    }
}

fn all_gone(seats: &[String], gone: &[String]) -> bool {
    seats.iter().all(|id| gone.iter().any(|g| g == id))
}

fn next_pending(seats: &[String], current: &str, gone: &[String]) -> Option<String> {
    let start = seats.iter().position(|id| id == current).unwrap_or(0);
    for step in 1..=seats.len() {
        let id = &seats[(start + step) % seats.len()];
        if !gone.iter().any(|g| g == id) {
            return Some(id.clone());
        }
    }
    None
}

fn paint_npc_phase(
    game: &mut TavernGame,
    _seats: &[String],
    _log: &[String],
    _llm: Option<&dyn LlmClient>,
) -> Vec<String> {
    game.world.ensure_presence();
    let viewer = game.world.location;
    // Off-screen / world tick: marks then activities (no Actor LLM).
    let _ = crate::marks::react_at(
        &mut game.world,
        viewer,
        &crate::marks::tavern_reactions(),
        &mut game.rng,
    );
    for loc in [
        crate::state::Location::Outside,
        crate::state::Location::MainHall,
        crate::state::Location::Kitchen,
        crate::state::Location::Upstairs,
        crate::state::Location::StorageRoom,
    ] {
        if loc != viewer {
            let _ = crate::marks::react_at(
                &mut game.world,
                loc,
                &crate::marks::tavern_reactions(),
                &mut game.rng,
            );
        }
    }
    let deltas = crate::activity::tick_all_quest_npcs(&mut game.world, &mut game.rng);
    let soft_lines = crate::soft_play::tick_followers(&mut game.soft, viewer, &mut game.rng);
    let mut lines = vec!["— round —".to_string()];
    lines.extend(crate::transit::narrate_presence_deltas(viewer, &deltas));
    lines.extend(soft_lines);
    lines.push(format_narrator_line(&spotlight_narrator_beat(&game.world)));
    lines
}

/// Goal spotlight as scene atmosphere — never quoted NPC speech.
fn spotlight_narrator_beat(world: &crate::state::WorldState) -> String {
    match SceneCoordinator::spotlight_npc(world) {
        Some(NpcId::Groll) => {
            "A cloaked figure still watches from the corner, apart from the noise.".into()
        }
        Some(NpcId::Dewr) => {
            "The goblin still loiters by the doorway, palm never far from his knife.".into()
        }
        Some(NpcId::Dremis) => {
            "Smoke and weight still press in the room — someone waiting in the dark.".into()
        }
        Some(NpcId::Sally) => "The hall still waits on the server's circuit between tables.".into(),
        Some(NpcId::Patron) | Some(NpcId::Goblin) => "The room holds for a breath.".into(),
        None => "The room holds for a breath.".into(),
    }
}

/// What the round may remember: the outcome, without feed icons or a raw seat id.
pub fn plain_round_fact(actor: &str, raw: &str, lines: &[String]) -> String {
    let beat = lines.iter().rev().find(|line| {
        let t = line.trim_start();
        t.starts_with('🪶') || t.starts_with('🎲') || t.starts_with('✅') || t.starts_with('❌')
    });
    let who = if actor.eq_ignore_ascii_case("pc") {
        "the player"
    } else {
        actor
    };
    let text = match beat {
        Some(line) => format!("{who}: {}", strip_feed_chrome(line)),
        None => format!("{who} tried: {}", strip_feed_chrome(raw)),
    };
    text.chars().take(180).collect()
}

fn strip_feed_chrome(line: &str) -> String {
    let mut text = line.trim().to_string();
    for mark in ["🪶", "💬", "🎬", "🎲", "✅", "❌", "💀", "🎭"] {
        text = text.replace(mark, "");
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Location;

    #[test]
    fn look_and_price_do_not_spend() {
        assert!(!spends_turn("look around", false));
        assert!(!spends_turn("how much for a room", false));
        assert!(!spends_turn("inventory", false));
        assert!(spends_turn("sit down", false));
        assert!(!spends_turn("sit down", true));
        assert!(!spends_turn("ls", false));
        assert!(!spends_turn("cash", false));
        assert!(spends_turn("hello", false));
    }

    #[test]
    fn opaque_command_detects_shell_tokens() {
        assert!(is_opaque_command("ls"));
        assert!(is_opaque_command("cash"));
        assert!(is_opaque_command("pwd"));
        assert!(!is_opaque_command("hello"));
        assert!(!is_opaque_command("look around"));
        assert!(!is_opaque_command("talk to groll"));
        assert!(!is_opaque_command("sleep"));
        assert!(!is_opaque_command("sit down"));
    }

    #[test]
    fn multi_move_detects_compound_actions() {
        assert!(is_multi_move_line("look at groll and talk to sally"));
        assert!(is_multi_move_line("look around and check inventory"));
        assert!(is_multi_move_line("talk to sally; shove the stool"));
        assert!(is_multi_move_line("look around then talk to groll"));
        assert!(is_multi_move_line("ask sally and then leave"));
        assert!(!is_multi_move_line("talk to sally and groll"));
        assert!(!is_multi_move_line("look at the cloaked figure"));
        assert!(!is_multi_move_line("look"));
        assert!(!is_multi_move_line("talk to the cloaked figure"));
        assert!(!spends_turn("look at groll and talk to sally", false));
    }

    #[test]
    fn paint_npc_phase_is_narrator_spotlight_not_groll_speech() {
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.player.has_password = false;
        let lines = paint_npc_phase(
            &mut game,
            &["pc".into()],
            &["the player: Success — sleeping kitty warms to you (+2)".into()],
            None,
        );
        let joined = lines.join("\n");
        assert!(joined.contains("— round —"), "got {joined}");
        assert!(
            joined.contains("cloaked figure") || joined.contains("holds for a breath"),
            "expected Narrator spotlight or hold, got {joined}"
        );
        assert!(
            !joined.contains('💬'),
            "round must not invent NPC dialogue, got {joined}"
        );
        assert!(
            !joined.to_lowercase().contains("groll:"),
            "Groll must not speak at round close, got {joined}"
        );
    }

    #[test]
    fn round_fact_drops_the_feed_prefix() {
        let fact = plain_round_fact(
            "pc",
            "I pet the kitty",
            &[
                "💬 🎭 Benny: \"I pet the kitty.\"".into(),
                "🪶 You approach the sleeping kitty by the fireplace and pet her.".into(),
            ],
        );
        assert!(fact.starts_with("the player:"));
        assert!(fact.contains("sleeping kitty"));
        assert!(!fact.contains('🪶'));
        assert!(!fact.contains("pc:"));
        assert!(!fact.contains("Benny"));
    }

    #[test]
    fn pending_seat_walks_the_table() {
        let seats = vec!["mira".into(), "pc".into()];
        let gone = vec!["pc".into()];
        assert_eq!(next_pending(&seats, "pc", &gone).as_deref(), Some("mira"));
        let gone = vec!["pc".into(), "mira".into()];
        assert!(all_gone(&seats, &gone));
    }
}
