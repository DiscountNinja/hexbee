//! Thin hex rule table — no LLM. Hits before Purpose organ.

use serde::{Deserialize, Serialize};

use crate::organs::interpret::wants_leave_command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnMode {
    Talk,
    Act,
    Query,
    /// Look at or examine something present.
    Observe,
    Ambiguous,
}

impl TurnMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "talk" | "speech" | "chat" => Some(Self::Talk),
            "act" | "action" | "attack" => Some(Self::Act),
            "query" => Some(Self::Query),
            "observe" | "look" => Some(Self::Observe),
            "ambiguous" => Some(Self::Ambiguous),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Talk => "talk",
            Self::Act => "act",
            Self::Query => "query",
            Self::Observe => "observe",
            Self::Ambiguous => "ambiguous",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleHit {
    pub mode: TurnMode,
    pub targets: Vec<String>,
    pub summary: Option<String>,
    pub action_hint: Option<String>,
    pub social_act: bool,
}

/// Player markup on the raw line, before normalize strips it.
/// Quotes force dialog. An asterisk with no quote forces an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMark {
    Dialog,
    Action,
}

pub fn player_path_mark(raw: &str) -> Option<PathMark> {
    let quoted = raw.contains('"') || raw.contains('“') || raw.contains('”');
    if quoted {
        return Some(PathMark::Dialog);
    }
    if raw.contains('*') {
        return Some(PathMark::Action);
    }
    None
}

/// Match cheap deterministic patterns on **already normalized** text.
pub fn match_rules_normalized(lower: &str) -> Option<RuleHit> {
    let trimmed = lower.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed;

    // Query
    if is_query(&lower) {
        let targets = extract_npc_targets(&lower);
        let action_hint = if crate::prices::match_price_query(&lower).is_some() {
            Some("price".into())
        } else {
            None
        };
        return Some(RuleHit {
            mode: TurnMode::Query,
            targets,
            summary: Some(if action_hint.is_some() {
                "price".into()
            } else {
                "query".into()
            }),
            action_hint,
            social_act: false,
        });
    }

    // Meta acts
    if lower == "help" || lower == "?" || lower == "commands" {
        return Some(act("help", false));
    }
    if lower == "look"
        || lower == "look around"
        || lower == "l"
        || lower == "survey"
        || lower == "examine room"
        || lower.contains("look around")
        || lower.contains("observe the room")
        || lower.contains("observe room")
        || lower.contains("look for")
        || lower.contains("search for")
        || (lower.starts_with("look ") && !lower.contains("at me"))
        || (lower.starts_with("observe ")
            && !crate::slang::mentions_npc(lower, "sally")
            && !crate::slang::mentions_npc(lower, "groll")
            && !crate::slang::mentions_npc(lower, "dewr")
            && !crate::slang::mentions_npc(lower, "goblin"))
    {
        return Some(act("look", false));
    }
    if lower.contains("take a seat")
        || lower.contains("sit down")
        || word_in_text(lower, "sit")
        || lower.contains("have a seat")
    {
        return Some(act("sit", false));
    }
    if lower.contains("pet ")
        || lower.contains("stroke ")
        || lower.contains("pat the")
        || lower.contains("pat a")
    {
        return Some(act("pet", false));
    }
    if lower == "inventory" || lower == "inv" || lower == "i" && trimmed.len() == 1 {
        return Some(RuleHit {
            mode: TurnMode::Query,
            targets: vec![],
            summary: Some("inventory".into()),
            action_hint: Some("inventory".into()),
            social_act: false,
        });
    }

    // Leave / go / enter — room leave is travel; bare leave abandons the grounds.
    if wants_leave_command(&lower) {
        return Some(act("leave", false));
    }
    if crate::organs::interpret::leave_names_a_room(&lower)
        || is_enter_or_go(&lower)
        || is_bare_entry(&lower)
    {
        return Some(RuleHit {
            mode: TurnMode::Act,
            targets: vec![],
            summary: Some("go".into()),
            action_hint: Some("go".into()),
            social_act: false,
        });
    }

    // Pay / buy / sleep
    if is_pay(&lower) {
        return Some(act("pay_scam", false));
    }
    if lower.contains("buy food")
        || lower.contains("buy a meal")
        || lower == "eat"
        || lower.contains("order food")
    {
        return Some(act("buy_food", false));
    }
    if lower == "sleep" || lower.starts_with("sleep ") || lower.contains("go to bed") {
        return Some(act("sleep", false));
    }

    // Combat
    if is_attack(&lower) {
        let targets = extract_npc_targets(&lower);
        return Some(RuleHit {
            mode: TurnMode::Act,
            targets: targets.clone(),
            summary: Some("fight".into()),
            action_hint: Some("fight".into()),
            social_act: false,
        });
    }

    // Physical verbs are actions. Do not let Purpose call them talk.
    if is_action_verb_line(&lower) {
        return Some(act("manipulate", false));
    }

    // Social pressure → Talk (skill roll decided in social.rs, not Purpose LLM).
    if let Some(hint) = social_pressure_hint(&lower) {
        return Some(RuleHit {
            mode: TurnMode::Talk,
            targets: extract_npc_targets(&lower),
            summary: Some("social".into()),
            action_hint: Some(hint.into()),
            social_act: false,
        });
    }

    // Tip / charm / password / impress — clear verbs
    if lower.contains("tip sally") || (lower.contains("tip") && lower.contains("sally")) {
        return Some(act("tip_sally", false));
    }
    if lower.contains("charm sally") || (lower.contains("charm") && lower.contains("sally")) {
        return Some(RuleHit {
            mode: TurnMode::Talk,
            targets: vec!["sally".into()],
            summary: Some("charm".into()),
            action_hint: Some("charm_sally".into()),
            social_act: false,
        });
    }
    if lower.contains("give password")
        || lower.contains("say the password")
        || lower.contains("speak the word")
        || lower == "password"
    {
        return Some(act("give_password", false));
    }
    if lower.contains("accept sword") || lower.contains("take the sword") {
        return Some(act("accept_sword", false));
    }

    // Explicit talk cues
    if is_explicit_talk(&lower) {
        return Some(RuleHit {
            mode: TurnMode::Talk,
            targets: extract_npc_targets(&lower),
            summary: Some("talk".into()),
            action_hint: Some("talk".into()),
            social_act: false,
        });
    }

    // Greetings / bare social openers → Talk (SceneCoordinator resolves who).
    if is_greeting(&lower) {
        return Some(RuleHit {
            mode: TurnMode::Talk,
            targets: extract_npc_targets(&lower),
            summary: Some("greeting".into()),
            action_hint: Some("talk".into()),
            social_act: false,
        });
    }

    // Named NPC + social/menu/price line (e.g. "how much for a room, Sally?").
    if is_npc_addressed_social(&lower) {
        return Some(RuleHit {
            mode: TurnMode::Talk,
            targets: extract_npc_targets(&lower),
            summary: Some("talk".into()),
            action_hint: Some("talk".into()),
            social_act: false,
        });
    }

    // NPC-directed questions → Talk
    if is_npc_directed_question(&lower) {
        return Some(RuleHit {
            mode: TurnMode::Talk,
            targets: extract_npc_targets(&lower),
            summary: Some("ask npc".into()),
            action_hint: Some("talk".into()),
            social_act: false,
        });
    }

    // Quoted speech → Talk
    if trimmed.starts_with('"') || trimmed.starts_with('\u{201c}') {
        return Some(RuleHit {
            mode: TurnMode::Talk,
            targets: extract_npc_targets(&lower),
            summary: Some("quoted speech".into()),
            action_hint: Some("talk".into()),
            social_act: false,
        });
    }

    None
}

fn act(hint: &str, social: bool) -> RuleHit {
    RuleHit {
        mode: TurnMode::Act,
        targets: vec![],
        summary: Some(hint.into()),
        action_hint: Some(hint.into()),
        social_act: social,
    }
}

fn is_query(lower: &str) -> bool {
    // Vendor board (food / drink / rooms) is store truth — even when naming Sally.
    if crate::prices::match_price_query(lower).is_some() {
        return true;
    }
    // Named NPC → Talk (non-price questions). Store Query is room/self / prices.
    if !extract_npc_targets(lower).is_empty() {
        return false;
    }
    // NPC-directed questions without a name still lean Talk.
    if lower.starts_with("what do you")
        || lower.starts_with("what are you")
        || lower.starts_with("why do you")
        || lower.starts_with("who are you")
        || lower.starts_with("how are you")
    {
        return false;
    }
    lower.starts_with("where ")
        || lower.starts_with("who ")
        || lower.starts_with("what ")
        || lower.starts_with("how much ")
        || lower.starts_with("are there")
        || lower.starts_with("is there")
        || lower.starts_with("anyone ")
        || lower.starts_with("anybody ")
        || lower == "anyone"
        || lower == "anybody"
        || lower.contains("anyone here")
        || lower.contains("anybody here")
        || lower.contains("anyone around")
        || lower.contains("anybody around")
        || lower.contains("who is here")
        || lower.contains("who's here")
        || lower.contains("whos here")
        || lower.contains("do i have")
        || lower == "inventory"
        || lower == "inv"
        || lower == "status"
        || lower == "sheet"
        || lower == "skills"
        || lower.contains("what do i have")
}

fn word_in_text(hay: &str, word: &str) -> bool {
    hay.split(|c: char| !c.is_alphanumeric()).any(|w| w == word)
}

/// Physical attempt to slip past a blocker into the tavern (Stealth check).
pub fn wants_sneak_past(lower: &str) -> bool {
    let lower = lower.trim();
    let sneakish = lower.contains("sneak")
        || lower.contains("sneek")
        || lower.contains("slip past")
        || lower.contains("creep past")
        || lower.contains("edge past")
        || lower.contains("steal past")
        || lower.contains("dart past")
        || lower.contains("sidle")
        || (word_in_text(lower, "past")
            && (word_in_text(lower, "goblin")
                || lower.contains("dewr")
                || word_in_text(lower, "him")
                || word_in_text(lower, "guard")
                || word_in_text(lower, "door")));
    sneakish
        && (word_in_text(lower, "past")
            || lower.contains("around")
            || lower.contains("by him")
            || lower.contains("into")
            || lower.contains("inside")
            || lower.contains("tavern")
            || lower.contains("door"))
}

fn is_enter_or_go(lower: &str) -> bool {
    let lower = lower
        .trim()
        .trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
    matches!(
        lower,
        "enter"
            | "go in"
            | "go inside"
            | "walk in"
            | "step inside"
            | "head inside"
            | "walk inside"
            | "come in"
            | "come inside"
    ) || lower.starts_with("go to ")
        || lower.starts_with("go ")
        || lower.starts_with("enter ")
        || lower.starts_with("walk into ")
        || lower.starts_with("walk in ")
        || lower.starts_with("walk inside ")
        || lower.starts_with("step into ")
        || lower.starts_with("step inside ")
        || lower.starts_with("head into ")
        || lower.starts_with("head inside ")
        || looks_like_travel(lower)
        || lower.contains("sneak")
        || lower.contains("sneek")
        || lower.contains("slip past")
        || lower.contains("creep past")
        || (lower.contains("let") && (lower.contains("in") || lower.contains("pass")))
}

fn looks_like_travel(lower: &str) -> bool {
    let verb = lower.starts_with("move ")
        || lower.starts_with("walk ")
        || lower.starts_with("climb ")
        || lower.starts_with("head ")
        || lower.starts_with("enter ")
        || lower.starts_with("step ");
    if !verb {
        return false;
    }
    lower.contains("stair")
        || lower.contains("kitchen")
        || lower.contains("hall")
        || lower.contains("door")
        || lower.contains("tavern")
        || lower.contains("inside")
        || lower.contains("upstairs")
        || lower.contains("outside")
        || lower.contains("storage")
        || lower.contains("cellar")
}

/// A move that means "into the tavern" when the line names no room exit.
pub fn is_bare_entry(lower: &str) -> bool {
    let lower = lower
        .trim()
        .trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
    matches!(
        lower,
        "enter"
            | "go in"
            | "go inside"
            | "walk in"
            | "step inside"
            | "head inside"
            | "walk inside"
            | "come in"
            | "come inside"
    ) || lower.contains("into the tavern")
        || lower.contains("in the tavern")
        || lower.contains("inside the tavern")
        || lower.contains("through the door")
        || lower.contains("into the hall")
        || lower.contains("inside the hall")
        || lower.contains("enter the hall")
        || wants_sneak_past(lower)
        || (lower.contains("let") && (lower.contains("in") || lower.contains("pass")))
}

fn is_pay(lower: &str) -> bool {
    let pay = lower == "pay"
        || lower.starts_with("pay ")
        || lower.contains("pay the")
        || lower.contains("pay him")
        || lower.contains("pay the goblin")
        || lower.contains("pay the toll")
        || lower.contains("pay the tax")
        || lower.contains("hand over") && lower.contains("coin");
    pay && !lower.contains("not pay")
        && !lower.contains("won't pay")
        && !lower.contains("wont pay")
        && !lower.contains("don't pay")
}

fn is_attack(lower: &str) -> bool {
    lower.contains("attack")
        || lower.contains("fight")
        || lower.contains("strike")
        || lower.contains("kill")
        || (lower.contains("hit ") && !lower.contains("hit on"))
}

fn is_explicit_talk(lower: &str) -> bool {
    lower.starts_with("say ")
        || lower.starts_with("tell ")
        || lower.starts_with("ask ")
        || lower.contains("talk to")
        || lower.contains("speak to")
        || lower == "talk"
}

fn is_greeting(lower: &str) -> bool {
    matches!(
        lower,
        "hello" | "hi" | "hey" | "howdy" | "greetings" | "good day" | "good evening"
    ) || lower.starts_with("hello ")
        || lower.starts_with("hi ")
        || lower.starts_with("hey ")
}

fn is_npc_directed_question(lower: &str) -> bool {
    lower.starts_with("what do you")
        || lower.starts_with("what are you")
        || lower.starts_with("why do you")
        || lower.starts_with("who are you")
        || lower.starts_with("how are you")
        || lower.starts_with("can you ")
        || lower.starts_with("could you ")
        || lower.starts_with("would you ")
}

/// Line names a present NPC and is clearly social (not a room query or physical act).
pub fn is_npc_addressed_social(lower: &str) -> bool {
    if extract_npc_targets(lower).is_empty() {
        return false;
    }
    lower.contains('?')
        || lower.contains("menu")
        || lower.contains("wares")
        || lower.contains("hello")
        || lower.contains("thanks")
        || lower.contains("thank you")
        || lower.contains("how much")
        || lower.contains("what's on")
        || lower.contains("whats on")
        || lower == "okay"
        || lower == "ok"
        || lower.ends_with(" okay")
        || lower.ends_with(" ok")
}

/// True when the line should use the Actor talk path, not narrator action beats.
pub fn is_talk_routing_line(lower: &str) -> bool {
    if let Some(hit) = match_rules_normalized(lower) {
        return hit.mode == TurnMode::Talk;
    }
    is_npc_addressed_social(lower)
}

/// Closed physical verbs. A line that leads with speech stays talk ("ask her to open the door").
const ACTION_VERBS: &[&str] = &[
    "press", "push", "pull", "pry", "poke", "shove", "knock", "tap", "lean", "grab", "grasp",
    "grip", "lift", "raise", "drag", "haul", "open", "close", "shut", "twist", "crank", "flip",
    "kick", "smash", "break", "force", "jam", "climb", "crawl", "touch", "trace", "rap", "bang",
    "slam", "yank", "tug", "jiggle", "rattle", "shake", "slide", "wedge", "lever",
];

/// True when the line uses a physical action verb and is not speech addressed to someone.
pub fn is_action_verb_line(lower: &str) -> bool {
    if speech_led(lower) {
        return false;
    }
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .any(is_action_verb_token)
}

fn is_action_verb_token(word: &str) -> bool {
    ACTION_VERBS.iter().any(|verb| {
        word == *verb
            || word == &format!("{verb}s")
            || word == &format!("{verb}ed")
            || word == &format!("{verb}d")
            || word == &format!("{verb}ing")
    })
}

fn speech_led(lower: &str) -> bool {
    lower.contains("talk to")
        || lower.contains("speak to")
        || lower.contains("speak with")
        || lower.contains("say to")
        || lower.contains("tell ")
        || lower.starts_with("ask ")
        || lower.contains(" ask ")
}

/// Back-compat name: any physical action verb, not a tavern prop list.
pub fn is_hands_on_object(lower: &str) -> bool {
    is_action_verb_line(lower)
}

/// Entity-bound catalog id, if this hint belongs to one character.
pub fn catalog_hint_owner(hint: &str) -> Option<&'static str> {
    match hint {
        "challenge_dewr" | "call_out_scam" | "pay_scam" => Some("dewr"),
        "charm_sally" | "tip_sally" => Some("sally"),
        "persuade_groll" => Some("groll"),
        "impress_dremis" => Some("dremis"),
        _ => None,
    }
}

fn names_owner(lower: &str, owner: &str) -> bool {
    match owner {
        "dewr" => {
            crate::slang::mentions_npc(lower, "goblin")
                || lower.contains("dewr")
                || lower.contains("gobbo")
        }
        "sally" => lower.contains("sally"),
        "groll" => lower.contains("groll") || lower.contains("cloak"),
        "dremis" => lower.contains("dremis"),
        _ => false,
    }
}

fn subject_is_owner(subject: &str, owner: &str) -> bool {
    let subject = subject.trim().to_lowercase();
    match owner {
        "dewr" => matches!(subject.as_str(), "dewr" | "goblin" | "gobbo"),
        "groll" => matches!(subject.as_str(), "groll" | "cloak" | "cloaked"),
        other => subject == other,
    }
}

fn names_other_quest_npc(lower: &str, owner: &str) -> bool {
    ["dewr", "sally", "groll", "dremis"]
        .into_iter()
        .filter(|id| *id != owner)
        .any(|id| names_owner(lower, id))
}

/// An entity-bound hint is kept when its owner is the subject.
/// A named other person does not inherit it. Unnamed lines keep scene-default hints such as pay.
pub fn hint_subject_ok(hint: &str, targets: &[String], line: &str) -> bool {
    let Some(owner) = catalog_hint_owner(hint) else {
        return true;
    };
    let lower = crate::slang::normalize(line);
    let owner_named =
        names_owner(&lower, owner) || targets.iter().any(|t| subject_is_owner(t, owner));
    let other_named = names_other_quest_npc(&lower, owner)
        || targets
            .iter()
            .any(|t| catalog_hint_owner_from_subject(t).is_some_and(|id| id != owner));
    if other_named && !owner_named {
        return false;
    }
    true
}

fn catalog_hint_owner_from_subject(subject: &str) -> Option<&'static str> {
    let subject = subject.trim().to_lowercase();
    match subject.as_str() {
        "dewr" | "goblin" | "gobbo" => Some("dewr"),
        "sally" => Some("sally"),
        "groll" | "cloak" | "cloaked" => Some("groll"),
        "dremis" => Some("dremis"),
        _ => None,
    }
}

pub fn social_pressure_hint(lower: &str) -> Option<&'static str> {
    let door_pressure = lower.contains("intimidate")
        || lower.contains("threaten")
        || lower.contains("creep out")
        || lower.contains("step aside")
        || lower.contains("move aside")
        || lower.contains("or else")
        || (lower.contains("draw") && lower.contains("knife") && !lower.contains("attack"));
    if door_pressure {
        // A named other person does not inherit Dewr's challenge. Unnamed door pressure still does.
        if names_other_quest_npc(lower, "dewr") && !names_owner(lower, "dewr") {
            return None;
        }
        return Some("challenge_dewr");
    }
    let scam_verb = lower.contains("not pay")
        || lower.contains("won't pay")
        || lower.contains("wont pay")
        || lower.contains("refuse")
        || lower.contains("scam")
        || lower.contains("call out")
        || lower.contains("call-out");
    let scam_is_dewr = names_owner(lower, "dewr")
        || lower.contains("tax")
        || lower.contains("toll")
        || lower.contains("door");
    let other_named = names_other_quest_npc(lower, "dewr") && !names_owner(lower, "dewr");
    if scam_verb && scam_is_dewr && !other_named {
        return Some("call_out_scam");
    }
    if lower.contains("persuade") || lower.contains("convince") || lower.contains("talk into") {
        if lower.contains("sally") {
            return Some("charm_sally");
        }
        if lower.contains("groll") || lower.contains("cloak") || lower.contains("password") {
            return Some("persuade_groll");
        }
        if lower.contains("dremis") || lower.contains("impress") {
            return Some("impress_dremis");
        }
        return None;
    }
    if lower.contains("impress") {
        return Some("impress_dremis");
    }
    None
}

/// Normalize then match deterministic rules.
pub fn match_rules(input: &str) -> Option<RuleHit> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = crate::slang::normalize(trimmed);
    match_rules_normalized(&lower)
}

pub fn extract_npc_targets(lower: &str) -> Vec<String> {
    crate::slang::extract_npc_targets(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_panel_is_act_not_talk() {
        let h = match_rules("I press on the panel on the wall.").unwrap();
        assert_eq!(h.mode, TurnMode::Act);
        assert_eq!(h.action_hint.as_deref(), Some("manipulate"));
    }

    #[test]
    fn star_forces_action_and_quotes_force_dialog() {
        assert_eq!(
            player_path_mark("*press the panel*"),
            Some(PathMark::Action)
        );
        assert_eq!(
            player_path_mark("\"I press the panel\""),
            Some(PathMark::Dialog)
        );
        assert_eq!(
            player_path_mark("*smirks* \"hello\""),
            Some(PathMark::Dialog)
        );
        assert_eq!(player_path_mark("I press the panel"), None);
    }

    #[test]
    fn yank_crate_is_act_and_ask_to_open_stays_talk() {
        let yank = match_rules("I yank the crate.").unwrap();
        assert_eq!(yank.mode, TurnMode::Act);
        let asked = match_rules("ask Sally to open the door").unwrap();
        assert_eq!(asked.mode, TurnMode::Talk);
        let aside = match_rules("Move aside before you get hurt.").unwrap();
        assert_eq!(aside.mode, TurnMode::Talk);
        assert_eq!(aside.action_hint.as_deref(), Some("challenge_dewr"));
    }

    #[test]
    fn pet_is_act_after_lexicon_normalize() {
        let n = crate::lexicon::Lexicon::bundled().normalize("I pet the sleeping kitty.");
        let h = match_rules_normalized(&n).expect("pet rule");
        assert_eq!(h.mode, TurnMode::Act);
        assert_eq!(h.action_hint.as_deref(), Some("pet"));
    }

    #[test]
    fn inventory_is_query() {
        let h = match_rules("inventory").unwrap();
        assert_eq!(h.mode, TurnMode::Query);
    }

    #[test]
    fn gobbo_pejorative_targets_goblin() {
        let h = match_rules("Hey Gobbo, move aside or you'll get hurt!").unwrap();
        assert_eq!(h.mode, TurnMode::Talk);
        assert!(h.targets.contains(&"goblin".into()));
        assert_eq!(h.action_hint.as_deref(), Some("challenge_dewr"));
    }

    #[test]
    fn asside_typo_intimidation_routes() {
        let h = match_rules("Move asside before you get hurt.").unwrap();
        assert_eq!(h.mode, TurnMode::Talk);
        assert_eq!(h.action_hint.as_deref(), Some("challenge_dewr"));
    }

    #[test]
    fn move_up_the_stairs_is_go_and_move_aside_is_not() {
        let stairs = match_rules("Move up the stairs").unwrap();
        assert_eq!(stairs.action_hint.as_deref(), Some("go"));
        let aside = match_rules("Move asside before you get hurt.").unwrap();
        assert_eq!(aside.action_hint.as_deref(), Some("challenge_dewr"));
    }

    #[test]
    fn intimidate_is_talk_then_check() {
        let h = match_rules("I intimidate the goblin — move aside").unwrap();
        assert_eq!(h.mode, TurnMode::Talk);
        assert!(!h.social_act);
        assert_eq!(h.action_hint.as_deref(), Some("challenge_dewr"));
    }

    #[test]
    fn look_is_act() {
        let h = match_rules("look around").unwrap();
        assert_eq!(h.action_hint.as_deref(), Some("look"));
    }

    #[test]
    fn ambiguous_freeform_misses() {
        assert!(match_rules("hmm maybe something weird").is_none());
    }

    #[test]
    fn sneak_past_goblin_is_sneak_intent() {
        assert!(wants_sneak_past("sneak past the goblin"));
        assert!(!wants_sneak_past("enter the hall"));
    }

    #[test]
    fn walk_into_the_tavern_is_go_not_look() {
        for line in [
            "Walk into the tavern.",
            "walk into the tavern",
            "walk inside the tavern",
            "walk in teh tavern", // typo still names the tavern
            "enter the tavern",
            "go inside",
        ] {
            let h = match_rules(line).unwrap_or_else(|| panic!("expected go rule for {line}"));
            assert_eq!(
                h.action_hint.as_deref(),
                Some("go"),
                "expected go for {line}, got {h:?}"
            );
            assert_ne!(h.action_hint.as_deref(), Some("look"));
        }
        assert!(is_bare_entry("walk into the tavern"));
        assert!(
            is_enter_or_go("walk in teh tavern") || is_bare_entry("walk in teh tavern"),
            "typo line should still travel via walk+tavern"
        );
    }

    #[test]
    fn how_much_for_room_sally_is_store_price_query() {
        let h = match_rules("How much for a room, Sally?").unwrap();
        assert_eq!(h.mode, TurnMode::Query);
        assert_eq!(h.action_hint.as_deref(), Some("price"));
        assert!(h.targets.iter().any(|t| t == "sally"));
    }

    #[test]
    fn how_much_without_npc_stays_query() {
        let h = match_rules("How much gold do I have?").unwrap();
        assert_eq!(h.mode, TurnMode::Query);
        assert_ne!(h.action_hint.as_deref(), Some("price"));
    }

    #[test]
    fn hey_sally_menu_routes_store_price() {
        let n = crate::lexicon::Lexicon::bundled().normalize("Hey Sally, what's on the menu?");
        let h = match_rules_normalized(&n).expect("menu price");
        assert_eq!(h.mode, TurnMode::Query);
        assert_eq!(h.action_hint.as_deref(), Some("price"));
        assert!(h.targets.iter().any(|t| t == "sally"));
    }

    #[test]
    fn anyone_around_is_query() {
        let h = match_rules("Anyone around in this hall?").unwrap();
        assert_eq!(h.mode, TurnMode::Query);
    }

    #[test]
    fn groll_scam_line_does_not_inherit_dewrs_callout() {
        let h = match_rules("tell Groll his fee is a scam").unwrap();
        assert_eq!(h.mode, TurnMode::Talk);
        assert_ne!(h.action_hint.as_deref(), Some("call_out_scam"));
        assert_ne!(h.action_hint.as_deref(), Some("challenge_dewr"));
    }

    fn intimidate_groll_is_not_dewrs_challenge() {
        assert_ne!(
            social_pressure_hint("intimidate groll"),
            Some("challenge_dewr")
        );
    }

    fn challenge_hint_rejected_when_subject_is_groll() {
        assert!(!hint_subject_ok(
            "challenge_dewr",
            &["groll".into()],
            "tell Groll his fee is a scam"
        ));
        assert!(hint_subject_ok(
            "challenge_dewr",
            &["dewr".into()],
            "intimidate the goblin"
        ));
        assert!(hint_subject_ok("pay_scam", &[], "pay"));
        assert!(hint_subject_ok("manipulate", &[], "press the panel"));
    }

    fn look_around_observe_is_look_act() {
        let h = match_rules("Look around, observe the room.").unwrap();
        assert_eq!(h.mode, TurnMode::Act);
        assert_eq!(h.action_hint.as_deref(), Some("look"));
    }
}
