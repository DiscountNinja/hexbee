//! Scene / dialogue / action narration.
//!
//! Lock outcomes in Rust; models paint prose and speech. Length caps are generous
//! so mid/large models can write full descriptions and dialogue.

use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use hexbee_provider::LlmClient;
use hexbee_provider::{
    complete_json_with_retry, complete_json_with_retry_nudge, DEFAULT_JSON_ATTEMPTS,
};

/// Hard ceiling after accept — room for multi-paragraph Narrator / Actor prose.
const MAX_LINE_CHARS: usize = 6000;

/// Prompt scaffolding models sometimes parrot back as "narration".
const PROMPT_LEAK_PREFIXES: &[&str] = &[
    "loc:",
    "location:",
    "memory:",
    "facts:",
    "player:",
    "locked:",
    "who:",
    "intent hint:",
    "goal(known):",
    "beat:",
    "now:",
    "place:",
    "said:",
    "visible facts",
    "action card",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DialogueRequest {
    pub npc_name: String,
    /// Short voice tag only, e.g. "Dewr: snarky goblin, crude".
    pub card_summary: String,
    /// Dialog digest from the character card (temper / likes / taboos / voice).
    #[serde(default)]
    pub card_dialog: String,
    /// Situation slice (location, check, flags).
    #[serde(default)]
    pub situation: String,
    pub location: String,
    pub player_line: String,
    pub allowed_facts: Vec<String>,
    /// Rolling memory one-liner (may be empty).
    #[serde(default)]
    pub memory: String,
    /// Physical action from the traveler (`*...*` / `<...>`), if any.
    #[serde(default)]
    pub player_action: String,
    /// Spoken words from the traveler, if split from action.
    #[serde(default)]
    pub player_speech: String,
    /// Rules-locked facts from a resolved check (success, roll, etc.).
    #[serde(default)]
    pub locked_outcome: Vec<String>,
    /// When set, the NPC must honor this success/failure in their reply.
    #[serde(default)]
    pub check_success: Option<bool>,
    /// Campaign genre cue (WorldDoc blurb/tone).
    #[serde(default)]
    pub setting: String,
    /// Short traveler flavor card (optional color only).
    #[serde(default)]
    pub player_card: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DialogueResponse {
    pub line: String,
    /// Room fixtures first mentioned in this paint beat (Narrator only).
    #[serde(default)]
    pub noticed: Vec<crate::soft_play::PaintedNotice>,
}

impl DialogueResponse {
    pub fn just_line(line: impl Into<String>) -> Self {
        Self {
            line: line.into(),
            noticed: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneRequest {
    pub location: String,
    pub known_goal: String,
    /// Short voice tags, not full cards.
    pub visible_cards: Vec<String>,
    pub visible_facts: Vec<String>,
    /// Ignored for Looking cue — kept for echo sanitization only.
    pub player_line: Option<String>,
    #[serde(default)]
    pub memory: String,
    /// Named POV character (second person "You").
    #[serde(default = "default_pov_name")]
    pub player_name: String,
    /// Campaign genre cue (WorldDoc blurb/tone).
    #[serde(default)]
    pub setting: String,
    /// Short traveler flavor card (optional color only).
    #[serde(default)]
    pub player_card: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneTransitionRequest {
    pub from_place: String,
    pub to_place: String,
    pub known_goal: String,
    pub player_line: Option<String>,
    #[serde(default)]
    pub memory: String,
    #[serde(default = "default_pov_name")]
    pub player_name: String,
    /// Campaign genre cue (WorldDoc blurb/tone).
    #[serde(default)]
    pub setting: String,
    /// Short traveler flavor card (optional color only).
    #[serde(default)]
    pub player_card: String,
}

fn default_pov_name() -> String {
    "You".into()
}

/// Prompt card for one resolved rules beat.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionNarrationRequest {
    pub action_card: String,
    pub locked_outcome: Vec<String>,
    pub location: String,
    /// Short voice tags only.
    pub visible_cards: Vec<String>,
    pub visible_facts: Vec<String>,
    pub player_line: Option<String>,
    pub fallback: String,
    #[serde(default)]
    pub memory: String,
    #[serde(default = "default_pov_name")]
    pub player_name: String,
    /// Campaign genre cue (WorldDoc blurb/tone).
    #[serde(default)]
    pub setting: String,
    /// Short traveler flavor card (optional color only).
    #[serde(default)]
    pub player_card: String,
}

fn template_line(req: &DialogueRequest) -> String {
    let name = req.npc_name.to_lowercase();
    let say = if req.player_speech.is_empty() {
        crate::organs::speech_to_npc(&req.player_line, &req.npc_name).to_lowercase()
    } else {
        req.player_speech.to_lowercase()
    };
    if name.contains("dewr") || name.contains("goblin") {
        "*smirks, palm still out* \"Door tax. Ten gold. Pay up or keep dreaming.\"".into()
    } else if name.contains("sally") {
        if say.contains("menu")
            || say.contains("food")
            || say.contains("drink")
            || say.contains("eat")
            || say.contains("order")
            || say.contains("hungry")
            || say.contains("thirsty")
        {
            "*taps the board* \"Stew, bread, and ale — kitchen door if you want a hot plate.\""
                .into()
        } else {
            "*wipes a mug, eyes bright* \"Welcome in. Tips keep the ale flowing.\"".into()
        }
    } else if name.contains("groll") {
        if say.contains("seam")
            || say.contains("panel")
            || say.contains("cellar")
            || say.contains("locked")
            || say.contains("wall")
        {
            "*cloak shifts* \"You found the seam. Ask about that — carefully.\"".into()
        } else {
            "*cloak shifts, voice low* \"Come back when you've got something worth my ears.\""
                .into()
        }
    } else if name.contains("dremis") {
        "*smoke curls; eyes burn* \"Speak carefully.\"".into()
    } else {
        format!("*looks you over* \"Evenin'. Don't mind me.\"",)
    }
}

fn template_scene(req: &SceneRequest) -> String {
    let mut line = format!("You take in the {}.", req.location);
    if let Some(spot) = spotlight_from_goal(&req.known_goal) {
        line.push_str(" Your eye catches ");
        line.push_str(spot);
        line.push('.');
    }
    line
}

fn spotlight_from_goal(goal: &str) -> Option<&str> {
    let spot = goal.split("Spotlight:").nth(1)?.trim();
    if spot.is_empty() {
        None
    } else {
        Some(spot)
    }
}

pub fn template_scene_transition(req: &SceneTransitionRequest) -> String {
    let from = req.from_place.to_lowercase();
    let to = req.to_place.to_lowercase();
    if from == to {
        return "The room feels different — someone or something has shifted.".into();
    }
    match (from.as_str(), to.as_str()) {
        ("outside the tavern", "main hall") => {
            "You push through the tavern door into warmth, smoke, and clattering mugs.".into()
        }
        ("main hall", "outside the tavern") => {
            "You step back out into the muddy street and the bite of open air.".into()
        }
        ("main hall", "kitchen") => {
            "You duck through the kitchen door, heat and stew-smell ahead.".into()
        }
        ("kitchen", "main hall") => "You carry the kitchen's heat back into the noisy hall.".into(),
        ("main hall", "upstairs") => {
            "You climb the narrow stairs to the rented rooms above.".into()
        }
        ("upstairs", "main hall") => "You descend the stairs into the hall's smoky bustle.".into(),
        ("main hall", "storage room") | ("main hall", "storage") => {
            "A hidden seam in the wall gives way; you slip into a cramped back room.".into()
        }
        ("storage room", "main hall") | ("storage", "main hall") => {
            "You ease back through the hidden seam into the main hall.".into()
        }
        _ => format!("You move from {} to {}.", req.from_place, req.to_place),
    }
}

/// Observed near-synonyms for the paint payload. Canonical ask stays `line`.
/// The program maps these before validation; do not list them in the prompt.
const LINE_FIELD_ALIASES: &[&str] =
    &["line", "scene", "description", "response", "key_line"];

/// Recover the spoken / narrated string from an organ reply.
///
/// JSON must be an object with exactly one of [`LINE_FIELD_ALIASES`] as a
/// non-empty string, and no other keys. Plain text (no leading `{`) is kept
/// as a legacy fallback for models that skip JSON entirely.
fn parse_line(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&trimmed[start..=end]) {
                return line_from_object(&v);
            }
        }
        return None;
    }
    if !trimmed.is_empty() {
        let cleaned = trimmed.lines().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn line_from_object(v: &serde_json::Value) -> Option<String> {
    parse_narration_payload(v).map(|(line, _)| line)
}

/// Parse Narrator JSON object: one line alias + optional `noticed` array.
fn parse_narration_payload(
    v: &serde_json::Value,
) -> Option<(String, Vec<crate::soft_play::PaintedNotice>)> {
    let obj = v.as_object()?;
    let mut found: Option<String> = None;
    let mut noticed = Vec::new();
    for (key, val) in obj {
        if LINE_FIELD_ALIASES.contains(&key.as_str()) {
            if found.is_some() {
                return None;
            }
            let s = val.as_str()?.trim();
            if s.is_empty() {
                return None;
            }
            found = Some(s.to_string());
        } else if key == "noticed" {
            noticed = crate::soft_play::parse_noticed_value(val);
        } else {
            return None;
        }
    }
    Some((found?, noticed))
}

/// Recover line + optional noticed fixtures from a Narrator reply.
fn parse_narration_paint(text: &str) -> Option<(String, Vec<crate::soft_play::PaintedNotice>)> {
    let trimmed = text.trim();
    if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&trimmed[start..=end]) {
                return parse_narration_payload(&v);
            }
        }
        return None;
    }
    // Plain text fallback — no structured notices.
    if !trimmed.is_empty() {
        let cleaned = trimmed.lines().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() {
            return Some((cleaned, Vec::new()));
        }
    }
    None
}

/// Engine fact bundles (`snake_case=true; …`) — tiny models regurgitate these from the prompt.
pub fn looks_like_fact_dump(lower: &str) -> bool {
    let t = lower.trim();
    if t.is_empty() {
        return false;
    }
    // Quoted in-character line — allow even if one stray flag appears.
    if (t.contains('"') || t.contains('«')) && t.matches('=').count() <= 1 {
        return false;
    }
    if t.contains("=true") || t.contains("=false") {
        return true;
    }
    let factish = t
        .split(|c: char| c == ';' || c == ',')
        .filter(|s| {
            let s = s.trim();
            s.contains('_') && s.contains('=')
        })
        .count();
    factish >= 2 || (factish == 1 && !t.contains('"') && !t.contains('*'))
}

/// Chat-model refusal — not in-character dialogue.
pub fn looks_like_llm_refusal(lower: &str) -> bool {
    let t = lower.trim();
    t.contains("can't assist")
        || t.contains("cannot assist")
        || t.contains("can't help with that")
        || t.contains("cannot help with that")
        || t.contains("as an ai")
        || t.contains("as a language model")
        || t.contains("i'm an ai")
        || ((t.contains("i'm sorry") || t.contains("i am sorry"))
            && (t.contains("can't") || t.contains("cannot")))
}

/// NPC line attributing speech to someone other than this NPC (`Jules: Hey Groll…`).
pub fn looks_like_wrong_speaker_relay(line: &str, npc_name: &str) -> bool {
    relay_speaker_mismatch(line, npc_name)
}

fn relay_speaker_mismatch(line: &str, npc_name: &str) -> bool {
    let mut trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Whole line wrapped in quotes (`"Jules: …"`).
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[trimmed.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[trimmed.len() - 1] == b'\'')
        {
            trimmed = trimmed[1..trimmed.len() - 1].trim();
        }
    }
    let Some((speaker, rest)) = trimmed.split_once(':') else {
        return false;
    };
    let speaker = speaker
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('“')
        .trim_matches('”')
        .to_lowercase();
    let npc = npc_name.trim().to_lowercase();
    if speaker.is_empty() || speaker == npc || npc.contains(&speaker) || speaker.contains(&npc) {
        return false;
    }
    if !speaker
        .chars()
        .all(|c| c.is_alphabetic() || c.is_whitespace())
    {
        return false;
    }
    let rest = rest
        .trim()
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '“' || c == '”');
    !rest.is_empty() && rest.len() >= 3
}

fn looks_like_prompt_leak(lower: &str) -> bool {
    let t = lower.trim();
    if t.is_empty() || t == "..." || t == "…" || t == "\"...\"" {
        return true;
    }
    if looks_like_fact_dump(t) {
        return true;
    }
    if looks_like_llm_refusal(t) {
        return true;
    }
    // Tiny models love to parrot JSON schema examples.
    if t.contains("does something")
        || t.contains("says this")
        || t.contains("says something")
        || t == "present:"
        || t.starts_with("present:")
        || t.starts_with("here:")
        || t.starts_with("who:")
        || t.starts_with("they do:")
        || t.starts_with("they say:")
        || t.starts_with("they tried:")
        || t.starts_with("outcome:")
        || t.starts_with("notes:")
        || t.starts_with("recent:")
        || t.starts_with("context:")
        || t.starts_with("traveler:")
        || t.starts_with("traveler action:")
        || t.starts_with("traveler speech:")
        || t.starts_with("traveler tried:")
        || t.contains("goal(known)")
        || t.starts_with("known goal")
        || t == "(looks around)"
        || t.contains("(nothing yet)")
        || t.contains("(none)")
        || t.contains("you set atmosphere")
        || t.contains("always second person")
        || t.contains("who is here:")
    {
        return true;
    }
    for p in PROMPT_LEAK_PREFIXES {
        if t == p.trim_end_matches(':') || t.starts_with(p) {
            return true;
        }
    }
    if t.contains("at most 2 vivid")
        || t.contains("do not list stats")
        || t.contains("return only json")
        || t.contains("never output labels")
        || t.contains("honor locked")
        || t.contains("honor the locked")
        || t.contains("put physical")
        || t.contains("stage direction")
    {
        return true;
    }
    // Bare place-name echo is not narration.
    matches!(
        t,
        "outside the tavern" | "main hall" | "outside" | "kitchen" | "upstairs" | "storage room"
    )
}

fn normalize_echo_words(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn echoes_player(out_lower: &str, player: &str) -> bool {
    let p = player.trim().to_lowercase();
    if p.len() < 6 {
        return false;
    }
    let a = normalize_echo_words(out_lower);
    let b = normalize_echo_words(&p);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    // Mostly the player's line pasted back.
    if a.contains(&b) && b.len() * 10 >= a.len() * 7 {
        return true;
    }
    if b.contains(&a) && a.len() >= 12 && a.len() * 10 >= b.len() * 6 {
        return true;
    }
    let aw: std::collections::HashSet<&str> = a.split_whitespace().collect();
    let bw: std::collections::HashSet<&str> = b.split_whitespace().collect();
    if aw.is_empty() || bw.is_empty() {
        return false;
    }
    let inter = aw.intersection(&bw).count();
    let union = aw.union(&bw).count();
    // Near-copy of the whole line.
    if inter * 100 / union.max(1) >= 75 && inter >= 3 {
        return true;
    }
    // NPC line is almost entirely a clause lifted from the player (repeated threat).
    let covered = aw.iter().filter(|w| bw.contains(*w)).count();
    aw.len() >= 4 && covered * 10 >= aw.len() * 8 && covered >= 4
}

/// NPC must not narrate the visitor in third person (scene prose as "dialogue").
/// Second-person Narrator prose ("You…") is allowed and must not trip this.
pub fn looks_like_visitor_pov_narration(lower: &str) -> bool {
    let t = lower.trim();
    if t.is_empty() {
        return false;
    }
    if t.contains("the traveler") || t.contains("the player") {
        return true;
    }
    if t.contains("had a feeling") || t.contains("would have to face") {
        return true;
    }
    // Narrator / action paint is second person — not visitor POV as dialogue.
    if t.starts_with("you ")
        || t.starts_with("you'd ")
        || t.starts_with("you're ")
        || t.starts_with("you've ")
        || t.starts_with("you'll ")
    {
        return false;
    }
    let has_quote = t.contains('"') || t.contains('“') || t.contains('”') || t.contains('\'');
    let has_stage = t.contains('*');
    if has_quote || has_stage {
        return false;
    }
    // Multi-clause third-person prose with no spoken line and no stage business.
    let breaks = t.matches('.').count() + t.matches('!').count() + t.matches('?').count();
    breaks >= 2 && t.split_whitespace().count() >= 12
}

/// First proper name from a voice tag like "Dewr — snarky goblin" or "Dewr: crude".
pub fn cast_name_from_card(card: &str) -> Option<String> {
    let head = card
        .split_once('—')
        .or_else(|| card.split_once('-'))
        .map(|(a, _)| a)
        .or_else(|| card.split_once(':').map(|(a, _)| a))
        .unwrap_or(card)
        .trim();
    let first = head.split_whitespace().next()?.trim();
    if first.len() < 2 || first.eq_ignore_ascii_case("a") || first.eq_ignore_ascii_case("an") {
        return None;
    }
    // Ambient "tired carter" — skip leading adjectives when multi-word lowercase.
    if first.chars().next()?.is_lowercase() && head.split_whitespace().count() > 1 {
        return head.split_whitespace().last().map(|s| s.to_string());
    }
    Some(first.to_string())
}

/// True when a Present NPC is written as the subject of the traveler's attempted beat.
pub fn npc_mirrors_action(out_lower: &str, cast_names: &[&str]) -> bool {
    let t = out_lower.trim();
    if t.is_empty() {
        return false;
    }
    const MIRROR_TAILS: &[&str] = &[
        " looked around",
        " looks around",
        " looking around",
        " looked about",
        " looks about",
        " surveyed",
        " surveys",
        " scanned",
        " scans",
        " peered",
        " peers",
        " gazed",
        " gazes",
        " looked",
        " looks ",
        " looking ",
        " snuck",
        " sneaked",
        " sneaks",
        " sneaking",
        " slipped",
        " slips",
        " slipping",
        " crept",
        " creeps",
        " creeping",
        " darted",
        " darts",
        " edged past",
        " past the",
        " past a",
        " past him",
        " tried to sneak",
        " tried to slip",
        " tried to creep",
    ];
    for raw in cast_names {
        let name = raw.trim().to_lowercase();
        if name.len() < 2 {
            continue;
        }
        // Subject at start, or quoted / mid-line "{name} snuck…".
        for tail in MIRROR_TAILS {
            let needle = format!("{name}{tail}");
            if t.starts_with(&needle) || t.contains(&needle) {
                return true;
            }
        }
    }
    false
}

/// True when narration names a quest NPC who is not in the present cast.
pub fn invents_absent_cast(out_lower: &str, cast_names: &[&str]) -> bool {
    const QUEST: &[&str] = &["dewr", "sally", "groll", "dremis"];
    let present: Vec<String> = cast_names
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    for npc in QUEST {
        let here = present
            .iter()
            .any(|p| p == *npc || p.starts_with(npc) || p.contains(npc));
        if here {
            continue;
        }
        if out_lower.contains(npc) {
            return true;
        }
    }
    false
}

/// Cap length and drop lines that echo prompts, locations, or the player's own words.
#[cfg(test)]
pub fn sanitize_narration(line: &str, echo_needles: &[&str], fallback: &str) -> String {
    match accept_narration(line, echo_needles) {
        Some(ok) => ok,
        None => fallback.to_string(),
    }
}

/// Like [`sanitize_narration`], but `None` when the line is unusable (caller may retry).
#[cfg(test)]
pub fn accept_narration(line: &str, echo_needles: &[&str]) -> Option<String> {
    accept_narration_with_cast(line, echo_needles, &[])
}

/// Reject prompt leaks, player echoes, and NPC-as-subject survey mirrors.
pub fn accept_narration_with_cast(
    line: &str,
    echo_needles: &[&str],
    cast_names: &[&str],
) -> Option<String> {
    accept_narration_tier(line, echo_needles, cast_names, false)
}

/// Softer accept for banter (no locked check): still blocks refusals / wrong speaker.
pub fn accept_banter_with_cast(
    line: &str,
    echo_needles: &[&str],
    cast_names: &[&str],
) -> Option<String> {
    accept_narration_tier(line, echo_needles, cast_names, true)
}

fn accept_narration_tier(
    line: &str,
    echo_needles: &[&str],
    cast_names: &[&str],
    soft_banter: bool,
) -> Option<String> {
    // Preserve paragraph breaks; collapse only intra-line runs of spaces.
    let mut out = line
        .trim()
        .lines()
        .map(|l| {
            let mut s = l.trim().to_string();
            while s.contains("  ") {
                s = s.replace("  ", " ");
            }
            s
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if out.starts_with('{') && out.contains("\"line\"") {
        if let Some(parsed) = parse_line(&out) {
            out = parsed;
        }
    }
    for name in cast_names {
        let prefix = format!("{}:", name.trim().to_lowercase());
        if out.to_lowercase().starts_with(&prefix) {
            out = out[prefix.len()..].trim().to_string();
            break;
        }
    }
    if out.chars().count() > MAX_LINE_CHARS {
        let truncated: String = out.chars().take(MAX_LINE_CHARS.saturating_sub(1)).collect();
        out = format!("{truncated}…");
    }
    let lower = out.to_lowercase();
    if looks_like_llm_refusal(&lower) {
        return None;
    }
    if looks_like_visitor_pov_narration(&lower) {
        return None;
    }
    if let Some(npc) = cast_names.first() {
        if looks_like_wrong_speaker_relay(&out, npc) {
            return None;
        }
    }
    if looks_like_prompt_leak(&lower) {
        return None;
    }
    for needle in echo_needles {
        let n = needle.trim();
        if n.len() >= 8 && n.contains('=') {
            let nl = n.to_lowercase();
            if lower == nl || lower.contains(&nl) {
                return None;
            }
        }
    }
    if npc_mirrors_action(&lower, cast_names) {
        return None;
    }
    for needle in echo_needles {
        let n = needle.trim();
        if n.is_empty() {
            continue;
        }
        if echoes_player(&lower, n) {
            return None;
        }
        if n.starts_with("💬 you:") && lower.contains(&n.to_lowercase()) {
            return None;
        }
        if !soft_banter
            && n.len() >= 12
            && lower.contains(&n.to_lowercase())
            && (n.len() >= 20 || lower.len() < n.len() + 10)
        {
            return None;
        }
    }
    if soft_banter {
        if out.is_empty() {
            return None;
        }
        return Some(out);
    }
    let mut hits = 0usize;
    for needle in echo_needles {
        let n = needle.trim();
        if n.len() >= 12 && lower.contains(&n.to_lowercase()) {
            hits += 1;
        }
    }
    if hits >= 2 || out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Narrator lines must not contain spoken dialogue — that belongs to Actor (`💬`).
pub fn narrator_has_dialogue(line: &str) -> bool {
    let lower = line.to_lowercase();
    const ATTRIBUTION: &[&str] = &[
        " said ",
        " said,",
        " says ",
        " says,",
        " replied",
        " asks ",
        " ask ",
        " whispered",
        " muttered",
        " shouted",
        " called out",
        " told you",
        " she said",
        " he said",
        " they said",
    ];
    if ATTRIBUTION.iter().any(|p| lower.contains(p)) {
        return true;
    }
    narrator_quoted_spans(line)
        .iter()
        .any(|s| s.trim().len() >= 2 && !s.trim().starts_with('*'))
}

fn narrator_quoted_spans(line: &str) -> Vec<String> {
    let mut spans = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == '"' || c == '\'' || c == '“' || c == '‘' {
            let open = chars.next().unwrap();
            let close = match open {
                '"' => '"',
                '\'' => '\'',
                '“' => '”',
                '‘' => '’',
                _ => '"',
            };
            let mut inner = String::new();
            for ch in chars.by_ref() {
                if ch == close {
                    break;
                }
                inner.push(ch);
            }
            if !inner.is_empty() {
                spans.push(inner);
            }
        } else {
            chars.next();
        }
    }
    spans
}

/// Like [`accept_narration_with_cast`], but rejects quoted speech (narrator organ only).
pub fn accept_narrator_narration(
    line: &str,
    echo_needles: &[&str],
    cast_names: &[&str],
) -> Option<String> {
    let ok = accept_narration_with_cast(line, echo_needles, cast_names)?;
    if narrator_has_dialogue(&ok) {
        return None;
    }
    if looks_like_cast_roster(&ok) {
        return None;
    }
    Some(ok)
}

/// Comma-separated name dump with little prose (e.g. "Sally, Groll, Dewr, kitty, Sally").
pub fn looks_like_cast_roster(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    let commas = t.matches(',').count();
    if commas < 2 {
        return false;
    }
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.len() < 3 || words.len() > 14 {
        return false;
    }
    const VERBS: &[&str] = &[
        "you",
        "pet",
        "lean",
        "leans",
        "purr",
        "purrs",
        "approach",
        "approaches",
        "reach",
        "reaches",
        "touch",
        "touches",
        "stroke",
        "strokes",
        "warm",
        "hand",
        "the",
        "a",
        "an",
        "into",
        "your",
        "with",
        "from",
        "and",
        "to",
        "of",
        "in",
        "on",
        "at",
        "is",
        "are",
    ];
    // Roster lines are mostly tokens/names separated by commas, few verbs/prose.
    let content: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric());
            !w.is_empty() && !VERBS.contains(&w)
        })
        .collect();
    if content.len() < 3 {
        return false;
    }
    let verb_hits = words
        .iter()
        .filter(|w| {
            matches!(
                w.trim_matches(|c: char| !c.is_alphanumeric()),
                "pet"
                    | "pets"
                    | "lean"
                    | "leans"
                    | "purr"
                    | "purrs"
                    | "approach"
                    | "approaches"
                    | "touch"
                    | "touches"
                    | "stroke"
                    | "strokes"
                    | "nuzzle"
                    | "nuzzles"
                    | "walk"
                    | "walks"
                    | "stand"
                    | "stands"
                    | "sit"
                    | "sits"
            )
        })
        .count();
    verb_hits == 0 && commas + 1 >= content.len().saturating_sub(1)
}

fn short_facts(facts: &[String], max: usize) -> String {
    facts
        .iter()
        .take(max)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ")
}

fn short_tags(tags: &[String], max: usize) -> String {
    tags.iter()
        .take(max)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ")
}

/// Request for a short PC spoken beat when the player only addressed someone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerSpeechRequest {
    pub player_name: String,
    pub npc_name: String,
    pub location: String,
    #[serde(default)]
    pub fallback: String,
}

/// Invent a brief in-character player line when they typed bare `talk to X`.
/// Does not grant loot or change the world — presentation only.
pub async fn generate_player_line(
    llm: &dyn LlmClient,
    req: &PlayerSpeechRequest,
) -> DialogueResponse {
    let llm = llm.dialog();
    let pov = if req.player_name.trim().is_empty() {
        "You"
    } else {
        req.player_name.trim()
    };
    let npc = req.npc_name.trim();
    let system = format!(
        "You write one spoken line for the player character {pov} addressing {npc} at {place}.\n\
Return ONLY JSON with key line (string): a natural greeting or opener in quotes or plain speech.\n\
No stage directions, no NPC reply, no loot, no plot grants. Do not narrate the room.",
        place = req.location,
    );
    let user = format!("Speak to {npc}.");
    let fallback = if req.fallback.trim().is_empty() {
        format!("Got a moment, {npc}?")
    } else {
        req.fallback.clone()
    };
    let line = complete_json_with_retry(llm, &system, &user, DEFAULT_JSON_ATTEMPTS, |text| {
        let raw = parse_line(text)?;
        let cleaned = raw.trim().trim_matches('"').trim();
        // Invented PC openers stay one line; authored speech uses the typed text elsewhere.
        if cleaned.is_empty() || cleaned.chars().count() > 400 {
            return None;
        }
        // Reject if the model answered as the NPC.
        let lower = cleaned.to_lowercase();
        if lower.starts_with(&npc.to_lowercase()) && lower.contains(':') {
            return None;
        }
        Some(cleaned.to_string())
    })
    .await
    .unwrap_or(fallback);
    DialogueResponse::just_line(line)
}

pub fn template_player_line(npc_name: &str) -> String {
    let name = npc_name.trim();
    if name.is_empty() {
        "Got a moment?".into()
    } else {
        format!("Got a moment, {name}?")
    }
}

/// Visitor speech string for Actor prompts / echo needles.
fn actor_visitor_speech(req: &DialogueRequest) -> String {
    let they_say = if req.player_speech.is_empty() {
        crate::organs::speech_to_npc(&req.player_line, &req.npc_name)
    } else {
        crate::organs::speech_to_npc(&req.player_speech, &req.npc_name)
    };
    if they_say.trim().is_empty() {
        let raw = req.player_line.trim();
        if raw.is_empty() {
            String::new()
        } else {
            raw.to_string()
        }
    } else {
        they_say
    }
}

/// Natural-language Actor user prompt — omits empty / `(none)` rows so tiny models do not parrot them.
pub(crate) fn actor_banter_user(req: &DialogueRequest) -> String {
    let voice = if req.card_dialog.trim().is_empty() {
        req.card_summary.as_str()
    } else {
        req.card_dialog.as_str()
    };
    let mut parts = Vec::new();
    if !voice.trim().is_empty() {
        parts.push(format!("You are {} — {}.", req.npc_name, voice.trim()));
    } else {
        parts.push(format!("You are {}.", req.npc_name));
    }
    let place = if req.situation.trim().is_empty() {
        format!("at {}", req.location)
    } else {
        req.situation.trim().to_string()
    };
    parts.push(format!("Place: {place}."));
    let locked = short_facts(&req.locked_outcome, 16);
    match req.check_success {
        Some(true) => {
            parts.push(
                "The visitor WON this check. Concede, yield, or reward — do not refuse, deny, or talk as if they failed."
                    .into(),
            );
            if !locked.is_empty() {
                parts.push(format!("Honor this locked outcome: {locked}"));
            }
            if let Some(beat) = req
                .locked_outcome
                .iter()
                .find_map(|f| f.strip_prefix("success_beat="))
            {
                parts.push(format!(
                    "Deliver this success beat (same meaning; your voice OK): {beat}"
                ));
            }
        }
        Some(false) => {
            parts.push(
                "The visitor FAILED this check. Hold your ground — do not grant what they wanted."
                    .into(),
            );
            if !locked.is_empty() {
                parts.push(format!("Honor this locked outcome: {locked}"));
            }
        }
        None => {}
    }
    if !req.memory.trim().is_empty() {
        parts.push(format!("Recent memory: {}", req.memory.trim()));
    }
    let did = req.player_action.trim();
    if !did.is_empty() {
        parts.push(format!("The visitor did: {did}"));
    }
    let said = actor_visitor_speech(req);
    if said.trim().is_empty() {
        parts.push("The visitor has come in and is waiting for you to speak.".into());
    } else {
        parts.push(format!("The visitor said: \"{}\"", said.trim()));
    }
    parts.push("Reply in character.".into());
    parts.join("\n")
}

fn setting_rule(setting: &str) -> String {
    let s = if setting.trim().is_empty() {
        "Low-fantasy tavern period piece."
    } else {
        setting.trim()
    };
    format!(
        "Setting: {s}. Stay in that world; do not invent modern technology, appliances, or anachronisms unless the setting says so."
    )
}

fn traveler_flavor_rule(player_card: &str) -> String {
    let card = player_card.trim();
    if card.is_empty() {
        return String::new();
    }
    format!(
        "Traveler (flavor only): {card}. Honor listed sex (he/she, sir/ma'am); react socially to their look (warmth, wariness, space) in speech and action color. Do not invent a different sex or a new appearance; do not invent gear, gold, stats, or new wounds; do not stop bleeding in prose."
    )
}

fn paint_context_preamble(setting: &str, player_card: &str) -> String {
    let mut parts = vec![setting_rule(setting)];
    let traveler = traveler_flavor_rule(player_card);
    if !traveler.is_empty() {
        parts.push(traveler);
    }
    parts.join("\n")
}

fn actor_banter_system(req: &DialogueRequest) -> String {
    let voice = if req.card_summary.trim().is_empty() {
        req.npc_name.clone()
    } else {
        req.card_summary.clone()
    };
    let preamble = paint_context_preamble(&req.setting, &req.player_card);
    if req.check_success == Some(true) {
        let dewr_win = if req.npc_name.eq_ignore_ascii_case("dewr")
            || req.npc_name.to_lowercase().contains("dewr")
        {
            " Dewr is a coward: on this win he panics and scurries away from the doorway — show that, not a cool refusal.\n"
        } else {
            ""
        };
        format!(
            "{preamble}\n\
You are {name}, {voice}, at {place}.\n\
Answer as {name}. The visitor already WON the check — concede or reward; never sound like a refusal.\n\
{dewr_win}\
Honor Locked outcome / success_beat in the user message.\n\
Do not narrate the visitor, repeat their words, or speak as anyone else.\n\
Return ONLY JSON with key line (string).",
            name = req.npc_name,
            voice = voice,
            place = req.location,
            dewr_win = dewr_win,
        )
    } else if req.check_success == Some(false) {
        format!(
            "{preamble}\n\
You are {name}, {voice}, at {place}.\n\
Answer as {name}. The visitor FAILED the check — hold the line; do not grant the ask.\n\
Honor Locked outcome in the user message.\n\
Do not narrate the visitor, repeat their words, or speak as anyone else.\n\
Return ONLY JSON with key line (string).",
            name = req.npc_name,
            voice = voice,
            place = req.location,
        )
    } else {
        format!(
            "{preamble}\n\
You are {name}, {voice}, at {place}.\n\
Answer as {name}. Role play only.\n\
Do not narrate the visitor, repeat their words, or speak as anyone else.\n\
Return ONLY JSON with key line (string).",
            name = req.npc_name,
            voice = voice,
            place = req.location,
        )
    }
}

/// Generate an NPC dialogue line from voice + situation + locked facts.
pub async fn generate_npc_line(llm: &dyn LlmClient, req: &DialogueRequest) -> DialogueResponse {
    let llm = llm.dialog();
    let facts = short_facts(&req.allowed_facts, 12);
    let system = actor_banter_system(req);
    let traveler_speech = actor_visitor_speech(req);
    let they_do = req.player_action.trim().to_string();
    let user = actor_banter_user(req);
    let fallback = template_line(req);
    let fallback_for_finalize = fallback.clone();
    let needles = [
        traveler_speech.as_str(),
        they_do.as_str(),
        req.card_summary.as_str(),
        req.card_dialog.as_str(),
        facts.as_str(),
        req.location.as_str(),
        req.memory.as_str(),
    ];
    let cast = [req.npc_name.as_str()];
    let locked_check = req.check_success.is_some();
    let retry_nudge = format!(
        "Answer as {name}. Role play only. No refusals, no other NPC names.",
        name = req.npc_name,
    );
    let line = complete_json_with_retry_nudge(
        llm,
        &system,
        &user,
        DEFAULT_JSON_ATTEMPTS,
        Some(&retry_nudge),
        |text| {
            let raw = parse_line(text)?;
            if locked_check {
                accept_narration_with_cast(&raw, &needles, &cast)
            } else {
                accept_banter_with_cast(&raw, &needles, &cast)
            }
        },
    )
    .await
    .unwrap_or_else(|| {
        warn!(
            npc = %req.npc_name,
            reason = "accept_failed_after_retries",
            dialogue_fallback = true,
            "dialogue_fallback"
        );
        fallback
    });
    let line = crate::organs::finalize_npc_line_with_prior(
        &line,
        &req.npc_name,
        &req.player_line,
        &fallback_for_finalize,
        &[&req.memory],
    );
    info!(npc = %req.npc_name, chars = line.len(), "dialogue ready");
    DialogueResponse::just_line(line)
}

/// One sentence: the crossing between places (second person). Does not describe who is present.
pub async fn generate_scene_transition(
    llm: &dyn LlmClient,
    req: &SceneTransitionRequest,
) -> DialogueResponse {
    let llm = llm.dialog();
    let pov = if req.player_name.trim().is_empty() {
        "You"
    } else {
        req.player_name.trim()
    };
    let preamble = paint_context_preamble(&req.setting, &req.player_card);
    let system = format!(
        "{preamble}\n\
Narrate a scene transition for {pov}. Always second person (\"You…\").\n\
Write a vivid crossing from {from} to {to} — footsteps, doorways, light, sound. A few sentences or a short paragraph is fine.\n\
If a Spotlight is listed, let the last image be that thing, with no explanation.\n\
Do not name a password or an amulet, and do not tell them what to do.\n\
Do NOT describe who else is standing in the new room. No stats or labels.\n\
Never start with Loc/Memory/Player/Present/POV. Return ONLY JSON with key line (string).",
        pov = pov,
        from = req.from_place,
        to = req.to_place,
    );
    let user = format!(
        "From: {}\nTo: {}\nGoal(known): {}\nCue: The crossing only — not the arrival room, and not a prior room from memory.",
        req.from_place,
        req.to_place,
        req.known_goal,
    );
    let fallback = template_scene_transition(req);
    let needles = [
        req.from_place.as_str(),
        req.to_place.as_str(),
        req.known_goal.as_str(),
        req.memory.as_str(),
    ];
    let line = complete_json_with_retry(llm, &system, &user, DEFAULT_JSON_ATTEMPTS, |text| {
        let raw = parse_line(text)?;
        accept_narrator_narration(&raw, &needles, &[])
    })
    .await
    .unwrap_or_else(|| {
        info!("scene transition using fallback after retries");
        fallback
    });
    info!(chars = line.len(), "scene transition ready");
    DialogueResponse::just_line(line)
}

const NOTICED_JSON_HINT: &str = "Optional noticed: list up to 4 room fixtures you actually named in line \
(object|place|creature only). Example noticed:[{\"id\":\"nightstand\",\"kind\":\"object\",\"label\":\"wooden nightstand\"}]. \
Only props present in your line; no loot, gold, amulet, password, or quest cast. Omit noticed if none.";

/// Narrate what is here now.
pub async fn generate_scene_narration(llm: &dyn LlmClient, req: &SceneRequest) -> DialogueResponse {
    let llm = llm.dialog();
    let tags = short_tags(&req.visible_cards, 12);
    let facts = short_facts(&req.visible_facts, 12);
    let pov = if req.player_name.trim().is_empty() {
        "You"
    } else {
        req.player_name.trim()
    };
    let preamble = paint_context_preamble(&req.setting, &req.player_card);
    let system = format!(
        "{preamble}\n\
Describe {place} for {pov} as they find it. Always second person (\"You…\").\n\
Write a rich description: light, sound, smell, who is near, and what draws the eye. One or two paragraphs is welcome.\n\
Use your own words. People and things already listed may be in the picture.\n\
This is {place} only — do not describe any other room.\n\
Do not state the goal. Do not mention a password or an amulet. Do not tell them what to do or where to go.\n\
Do not invent anyone who is not already here, and do not invent quest items.\n\
No spoken dialogue — the people speak on their own turn.\n\
Never start with Loc/Memory/Who/Player/Present/POV.\n\
Return ONLY JSON: {{\"line\":\"...\",\"noticed\":[]}} . {noticed_hint}",
        pov = pov,
        place = req.location,
        noticed_hint = NOTICED_JSON_HINT,
    );
    // Fixed cue — never feed the raw player command (tiny models make NPCs perform it).
    let user = format!(
        "POV: {pov}\nGoal(known): {}\nWho is here: {}\nPlace notes: {}\nCue: {place} as {pov} finds it now. Describe this place only; do not copy these notes.",
        req.known_goal,
        if tags.is_empty() { "(none)" } else { &tags },
        if facts.is_empty() { "(none)" } else { &facts },
        place = req.location,
    );
    let fallback = template_scene(req);
    let mut needle_owned: Vec<String> = Vec::new();
    if let Some(p) = &req.player_line {
        needle_owned.push(p.clone());
    }
    let cast_owned: Vec<String> = req
        .visible_cards
        .iter()
        .filter_map(|c| cast_name_from_card(c))
        .collect();
    let paint = complete_json_with_retry(llm, &system, &user, DEFAULT_JSON_ATTEMPTS, |text| {
        let (raw, noticed) = parse_narration_paint(text)?;
        let needles: Vec<&str> = needle_owned.iter().map(String::as_str).collect();
        let cast: Vec<&str> = cast_owned.iter().map(String::as_str).collect();
        let ok = accept_narrator_narration(&raw, &needles, &cast)?;
        if invents_absent_cast(&ok.to_lowercase(), &cast) {
            return None;
        }
        Some((ok, noticed))
    })
    .await;
    let (line, noticed) = paint.unwrap_or_else(|| {
        info!("scene narration using fallback after retries");
        (fallback, Vec::new())
    });
    info!(chars = line.len(), noticed = noticed.len(), "scene narration ready");
    DialogueResponse { line, noticed }
}

/// Narrate one rules-resolved beat. Outcomes locked; model only paints.
pub async fn generate_action_narration(
    llm: &dyn LlmClient,
    req: &ActionNarrationRequest,
) -> DialogueResponse {
    let llm = llm.dialog();
    let tags = short_tags(&req.visible_cards, 8);
    let locked = short_facts(&req.locked_outcome, 16);
    let combat = req.locked_outcome.iter().any(|o| {
        let l = o.to_lowercase();
        l.contains("combat_swing")
            || l.starts_with("hit=")
            || l.starts_with("ambush=")
            || l.starts_with("director=")
    });
    let rich = req.locked_outcome.iter().any(|o| {
        let l = o.to_lowercase();
        l.contains("arrived=")
            || l.contains("dewr_backed_down")
            || l.contains("entered_main_hall")
            || l.contains("from_outside")
            || l.contains("travel")
    });
    let pov = if req.player_name.trim().is_empty() {
        "You"
    } else {
        req.player_name.trim()
    };
    let dressed = req.locked_outcome.iter().any(|o| {
        let l = o.to_lowercase();
        l.starts_with("soft_interact")
            || l.starts_with("soft_discovered")
            || l.starts_with("soft_entity")
            || l.starts_with("soft_pet")
            || l.starts_with("soft_examine")
    });
    let budget = if combat {
        "Second person (\"You…\"). Use Attacker and Defender cards for body, weapon, and presence. \
Describe the attempt and the locked result with sensory force — steel, breath, stagger. \
One or two short paragraphs are welcome (you may use a newline inside JSON line). \
Do not print d20 totals or TN numbers; the Director feed already showed those."
    } else if rich || dressed {
        "Second person (\"You…\"). Write a full beat: what they do, how the creature or thing responds, sensory color (fur, purr, warmth, scent). Vary the wording — do not reuse a stock lean/purr line. A paragraph is welcome."
    } else {
        "Second person (\"You…\"). Narrate what they do and how the room answers — sensory detail welcome; a full paragraph is fine."
    };
    let preamble = paint_context_preamble(&req.setting, &req.player_card);
    let system = format!(
        "{preamble}\n\
Narrate one scene beat at {place} for {pov}. Rules already decided the outcome.\n\
Framing: {card}\n\
Honor the locked outcome. {budget}\n\
Describe the attempt in your own words. Do not print what they typed.\n\
Mundane reactions may invent sensory color (purr, lean, shift of weight) that fits the locked facts.\n\
Do not invent loot, deaths, wounds, or canon flags not in the locked outcome.\n\
People and things already here can be part of the picture. Set them beside the action.\n\
No quoted speech and no \"she said\" — the people speak on their own turn.\n\
Do not let someone else perform {pov}'s action.\n\
Do not state the goal, mention a password or an amulet, or tell them what to do.\n\
Never output labels (Loc/Memory/Locked/Player/Present/POV).\n\
Return ONLY JSON: {{\"line\":\"...\",\"noticed\":[]}} . {noticed_hint}",
        place = req.location,
        card = req.action_card,
        budget = budget,
        pov = pov,
        noticed_hint = NOTICED_JSON_HINT,
    );
    let (attacker_card, defender_card, who_here) = if combat && req.visible_cards.len() >= 2 {
        (
            req.visible_cards[0].as_str(),
            req.visible_cards[1].as_str(),
            if tags.is_empty() { "(none)" } else { tags.as_str() },
        )
    } else {
        ("(n/a)", "(n/a)", if tags.is_empty() { "(none)" } else { tags.as_str() })
    };
    let facts = short_facts(&req.visible_facts, 8);
    let user = if combat {
        format!(
            "POV: {pov}\nMemory: {}\nAttacker: {attacker_card}\nDefender: {defender_card}\n\
Who is here: {who_here}\nScene: {}\nLocked outcome: {}\nThey tried: {}",
            if req.memory.is_empty() {
                "(nothing yet)"
            } else {
                &req.memory
            },
            if facts.is_empty() { "(quiet)" } else { &facts },
            if locked.is_empty() { "(none)" } else { &locked },
            req.player_line.as_deref().unwrap_or("(acted)")
        )
    } else {
        format!(
            "POV: {pov}\nMemory: {}\nWho is here: {}\nLocked outcome: {}\nThey tried: {}",
            if req.memory.is_empty() {
                "(nothing yet)"
            } else {
                &req.memory
            },
            if tags.is_empty() { "(none)" } else { &tags },
            if locked.is_empty() { "(none)" } else { &locked },
            req.player_line.as_deref().unwrap_or("(acted)")
        )
    };
    // Echo-check the player line only — machine keys (success=, disposition=, outcome_detail=)
    // reject good soft-detail paint when the model names the creature.
    let mut needle_owned: Vec<String> = Vec::new();
    if let Some(p) = &req.player_line {
        needle_owned.push(p.clone());
    }
    let cast_owned: Vec<String> = req
        .visible_cards
        .iter()
        .filter_map(|c| cast_name_from_card(c))
        .collect();
    let fallback = req.fallback.clone();
    let paint = complete_json_with_retry(llm, &system, &user, DEFAULT_JSON_ATTEMPTS, |text| {
        let (raw, noticed) = parse_narration_paint(text)?;
        let needles: Vec<&str> = needle_owned.iter().map(String::as_str).collect();
        let cast: Vec<&str> = cast_owned.iter().map(String::as_str).collect();
        let ok = accept_narrator_narration(&raw, &needles, &cast)?;
        if invents_absent_cast(&ok.to_lowercase(), &cast) {
            return None;
        }
        Some((ok, noticed))
    })
    .await;
    let (line, noticed) = paint.unwrap_or_else(|| {
        info!("action narration using fallback after retries");
        (fallback, Vec::new())
    });
    info!(chars = line.len(), noticed = noticed.len(), "action narration ready");
    DialogueResponse { line, noticed }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_provider::FakeLlm;

    #[tokio::test]
    async fn dialogue_rejects_refusal_and_relay() {
        let llm = FakeLlm::new([
            r#"{"line":"I'm sorry, but I can't assist with that."}"#,
            r#"{"line":"Jules: 'Talk to Groll.'}"#,
        ]);
        let resp = generate_npc_line(
            &llm,
            &DialogueRequest {
                npc_name: "Groll".into(),
                card_summary: "Groll: cloaked patron".into(),
                card_dialog: String::new(),
                situation: String::new(),
                location: "main hall".into(),
                player_line: "Talk to Groll.".into(),
                allowed_facts: vec![],
                memory: String::new(),
                player_action: String::new(),
                player_speech: String::new(),
                locked_outcome: vec![],
                check_success: None,
            setting: String::new(),
            player_card: String::new(),
            },
        )
        .await;
        assert!(
            resp.line.contains("Move along") || resp.line.contains("cloak"),
            "expected Groll fallback, got {}",
            resp.line
        );
    }

    #[tokio::test]
    async fn dialogue_rejects_fact_dump_regurgitation() {
        let facts =
            "cloaked_patron_in_corner=true; dewr_inside_near_door=true; kitchen_door_visible=true";
        let llm = FakeLlm::new([format!(r#"{{"line":"{facts}"}}"#)]);
        let resp = generate_npc_line(
            &llm,
            &DialogueRequest {
                npc_name: "Groll".into(),
                card_summary: "Groll: cloaked patron".into(),
                card_dialog: String::new(),
                situation: String::new(),
                location: "main hall".into(),
                player_line: "Groll".into(),
                allowed_facts: vec![
                    "cloaked_patron_in_corner=true".into(),
                    "dewr_inside_near_door=true".into(),
                    "kitchen_door_visible=true".into(),
                ],
                memory: String::new(),
                player_action: String::new(),
                player_speech: String::new(),
                locked_outcome: vec![],
                check_success: None,
            setting: String::new(),
            player_card: String::new(),
            },
        )
        .await;
        assert!(
            resp.line.contains("Move along") || resp.line.contains("cloak"),
            "expected Groll template fallback, got {}",
            resp.line
        );
        assert!(!resp.line.contains("=true"), "got {}", resp.line);
    }

    #[tokio::test]
    async fn uses_fake_line() {
        let llm = FakeLlm::new([r#"{"line":"Scram, softskin."}"#]);
        let resp = generate_npc_line(
            &llm,
            &DialogueRequest {
                npc_name: "Dewr".into(),
                card_summary: "Dewr: snarky, crude".into(),
                card_dialog: "Dewr | voice: short, mocking | temper: snarky".into(),
                situation: "at outside the tavern; dewr_scam_cleared=false".into(),
                location: "outside".into(),
                player_line: "hello".into(),
                allowed_facts: vec!["dewr_blocks_door=true".into()],
                memory: String::new(),
                player_action: String::new(),
                player_speech: String::new(),
                locked_outcome: vec![],
                check_success: None,
            setting: String::new(),
            player_card: String::new(),
            },
        )
        .await;
        assert_eq!(resp.line, "Scram, softskin.");
    }

    #[tokio::test]
    async fn reject_all_falls_back_to_template() {
        let llm = FakeLlm::new([
            r#"{"line":"I'm sorry, but I can't assist with that."}"#,
            r#"{"line":"I'm sorry, but I can't assist with that."}"#,
            r#"{"line":"I'm sorry, but I can't assist with that."}"#,
            r#"{"line":"I'm sorry, but I can't assist with that."}"#,
        ]);
        let resp = generate_npc_line(
            &llm,
            &DialogueRequest {
                npc_name: "Sally".into(),
                card_summary: "Sally: playful".into(),
                card_dialog: "Sally | voice: playful | likes: tips".into(),
                situation: "at main hall; outcome=fail".into(),
                location: "main hall".into(),
                player_line: "charm you".into(),
                allowed_facts: vec![],
                memory: String::new(),
                player_action: String::new(),
                player_speech: String::new(),
                locked_outcome: vec!["success=false".into()],
                check_success: Some(false),
            setting: String::new(),
            player_card: String::new(),
            },
        )
        .await;
        assert!(
            resp.line.contains("Welcome") || resp.line.contains("ale") || resp.line.contains("mug"),
            "expected Sally template fallback, got {}",
            resp.line
        );
    }

    #[tokio::test]
    async fn dialogue_retries_past_placeholder_then_succeeds() {
        let llm = FakeLlm::new([
            r#"{"line":"*does something* \"says this\""}"#,
            r#"{"line":"*smirks* \"Ten gold, softskin.\""}"#,
        ]);
        let resp = generate_npc_line(
            &llm,
            &DialogueRequest {
                npc_name: "Dewr".into(),
                card_summary: "Dewr: snarky, crude".into(),
                card_dialog: String::new(),
                situation: String::new(),
                location: "outside".into(),
                player_line: "hello".into(),
                allowed_facts: vec!["dewr_blocks_door=true".into()],
                memory: String::new(),
                player_action: String::new(),
                player_speech: String::new(),
                locked_outcome: vec![],
                check_success: None,
            setting: String::new(),
            player_card: String::new(),
            },
        )
        .await;
        assert!(resp.line.contains("Ten gold"), "got {}", resp.line);
        assert!(!resp.line.contains("does something"));
    }

    #[test]
    fn narrator_rejects_dialogue_and_attribution() {
        assert!(narrator_has_dialogue(
            "You tried to talk to Sally, but she was busy. She said, 'Do you have any wares?'"
        ));
        assert!(narrator_has_dialogue(r#"*taps board* "Stew and ale.""#));
        assert!(!narrator_has_dialogue(
            "You approach the bar. Sally wipes a mug and nods toward the kitchen door."
        ));
        assert!(!narrator_has_dialogue("*cloak shifts, voice low*"));
    }

    #[tokio::test]
    async fn action_narration_rejects_npc_dialogue() {
        let llm = FakeLlm::new([
            r#"{"line":"You try to talk to Sally. She said, 'Do you have any wares?'}"}"#,
        ]);
        let req = ActionNarrationRequest {
            action_card: "Player asks Sally about the menu.".into(),
            locked_outcome: vec![],
            location: "main hall".into(),
            visible_cards: vec!["Sally: playful".into()],
            visible_facts: vec![],
            player_line: Some("Hey Sally, what's on the menu?".into()),
            fallback: "You catch Sally's eye between tables.".into(),
            memory: String::new(),
            player_name: "Jules".into(),
            setting: String::new(),
            player_card: String::new(),
        };
        let resp = generate_action_narration(&llm, &req).await;
        assert_eq!(resp.line, "You catch Sally's eye between tables.");
        assert!(!resp.line.contains("wares"));
    }

    #[tokio::test]
    async fn action_narration_honors_fake_and_fallback() {
        let llm = FakeLlm::new([r#"{"line":"Your knife kisses air as he ducks."}"#]);
        let req = ActionNarrationRequest {
            action_card: "Combat miss.".into(),
            locked_outcome: vec!["hit=false".into()],
            location: "outside".into(),
            visible_cards: vec!["Dewr: snarky".into()],
            visible_facts: vec![],
            player_line: Some("I stab".into()),
            fallback: "You miss Dewr.".into(),
            memory: String::new(),
            player_name: "Mira".into(),
            setting: String::new(),
            player_card: String::new(),
        };
        let resp = generate_action_narration(&llm, &req).await;
        assert_eq!(resp.line, "Your knife kisses air as he ducks.");

        let empty = FakeLlm::new(Vec::<String>::new());
        let resp = generate_action_narration(&empty, &req).await;
        assert_eq!(resp.line, "You miss Dewr.");
    }

    #[tokio::test]
    async fn combat_action_narration_keeps_multiline_flavor() {
        let llm = FakeLlm::new([
            r#"{"line":"You drive in low under the club.\nThe blade finds a seam — he staggers hard.","noticed":[]}"#,
        ]);
        let req = ActionNarrationRequest {
            action_card: "Fight Ogre Soldier".into(),
            locked_outcome: vec![
                "combat_swing=true".into(),
                "hit=true".into(),
                "dead=false".into(),
                "ambush=false".into(),
                "foe=Ogre Soldier".into(),
            ],
            location: "Hall".into(),
            visible_cards: vec![
                "Dewrik (weapon: knife) — lean assassin".into(),
                "Ogre Soldier (weapon: club) — hulking guard".into(),
            ],
            visible_facts: vec!["present=Ogre Soldier".into()],
            player_line: Some("fight Ogre Soldier".into()),
            fallback: "⚔️ You hit Ogre Soldier with knife.".into(),
            memory: String::new(),
            player_name: "Dewrik".into(),
            setting: "Dark fantasy citadel.".into(),
            player_card: "lean assassin".into(),
        };
        let resp = generate_action_narration(&llm, &req).await;
        assert!(
            resp.line.contains("drive in low") && resp.line.contains("staggers"),
            "{}",
            resp.line
        );
        assert!(
            resp.line.contains('\n') || resp.line.contains("staggers"),
            "expected multi-sentence combat flavor, got {}",
            resp.line
        );
    }

    #[test]
    fn sanitize_rejects_card_echo() {
        let card = "Dewr — snarky, unhelpful goblin who loiters at the door";
        let echoed = format!(
            "You see {card}. Also dewr_blocks_door=true and player_hp=10 and more filler text here."
        );
        let out = sanitize_narration(&echoed, &[card, "dewr_blocks_door=true"], "fallback");
        assert_eq!(out, "fallback");
    }

    #[test]
    fn wrong_speaker_detects_unquoted_relay() {
        assert!(looks_like_wrong_speaker_relay(
            "Jules: Hey Groll, What's new?",
            "Groll"
        ));
        assert!(looks_like_wrong_speaker_relay(
            r#""Jules: Hey Groll, What's new?""#,
            "Groll",
        ));
        assert!(!looks_like_wrong_speaker_relay(
            r#"*cloak shifts* "Move along.""#,
            "Groll",
        ));
    }

    #[test]
    fn sanitize_rejects_fact_dump() {
        let facts = "Cloaked_patron_in_corner=true; dewr_inside_near_door=true; kitchen_door_visible=true; stairs_up_visible=true";
        assert!(looks_like_fact_dump(facts));
        assert_eq!(
            accept_narration_with_cast(facts, &[facts], &["Groll"]),
            None
        );
    }

    #[test]
    fn accept_rejects_traveler_pov_narration() {
        let bad = "The traveler took a deep breath, looking at the lantern light outside the tavern. He had a feeling that he had been caught and would have to face the consequences.";
        assert!(looks_like_visitor_pov_narration(&bad.to_lowercase()));
        assert_eq!(
            accept_narration_with_cast(
                bad,
                &["Last chance runt, out of the way or bleed."],
                &["Dewr"]
            ),
            None
        );
        assert!(accept_banter_with_cast(bad, &[], &["Dewr"]).is_none());
    }

    #[test]
    fn accept_rejects_player_threat_echo() {
        let player = "Out of the way, punk. You're going to get hurt.";
        let echo = "You're going to get hurt. You're going to get hurt.";
        assert_eq!(accept_narration_with_cast(echo, &[player], &["Dewr"]), None);
    }

    #[test]
    fn accept_keeps_in_character_stage_and_quote() {
        let good = r#"*ears flatten* "Scram.""#;
        let out = accept_narration_with_cast(
            good,
            &["Last chance runt, out of the way or bleed."],
            &["Dewr"],
        );
        assert_eq!(out.as_deref(), Some(good));
    }

    #[test]
    fn accept_preserves_paragraph_breaks() {
        let multi = "You step into warm air and woodsmoke.\n\nThe bar lanterns pool gold on the floorboards.";
        let out = accept_narrator_narration(multi, &[], &[]).unwrap();
        assert!(
            out.contains('\n'),
            "paragraphs must survive accept, got {out:?}"
        );
        assert!(out.contains("woodsmoke"));
        assert!(out.contains("lanterns"));
    }

    #[test]
    fn parse_line_accepts_documented_aliases() {
        for key in ["line", "scene", "description", "response", "key_line"] {
            let raw = format!(r#"{{"{key}":"You take in the smoky hall."}}"#);
            assert_eq!(
                parse_line(&raw).as_deref(),
                Some("You take in the smoky hall."),
                "alias {key}"
            );
        }
    }

    #[test]
    fn parse_line_rejects_multiple_aliases_or_extra_keys() {
        assert!(parse_line(r#"{"line":"a","scene":"b"}"#).is_none());
        assert!(parse_line(r#"{"scene":"You enter.","confidence":0.9}"#).is_none());
        assert!(parse_line(r#"{"text":"You enter."}"#).is_none());
        assert!(parse_line(r#"{"line":""}"#).is_none());
        assert!(parse_line(r#"{"line":42}"#).is_none());
    }

    #[test]
    fn parse_narration_keeps_noticed_side_channel() {
        let raw = r#"{"line":"You notice a wooden nightstand with a leather journal.","noticed":[{"id":"nightstand","kind":"object","label":"wooden nightstand"},{"id":"journal","kind":"object","label":"leather journal"},{"id":"amulet","kind":"object","label":"glowing amulet"}]}"#;
        let (line, noticed) = parse_narration_paint(raw).expect("parse");
        assert!(line.contains("nightstand"));
        assert_eq!(noticed.len(), 2, "amulet leak rejected: {noticed:?}");
        assert!(noticed.iter().any(|n| n.id == "journal"));
        assert!(parse_line(raw).unwrap().contains("nightstand"));
    }

    #[test]
    fn accept_allows_long_narration_under_cap() {
        let long = format!(
            "You take in the hall. {}",
            "Warm light and low talk fill the room. ".repeat(80)
        );
        assert!(long.chars().count() > 720);
        assert!(long.chars().count() < 6000);
        let out = accept_narrator_narration(&long, &[], &[]).unwrap();
        assert!(!out.ends_with('…'), "must not truncate under the new cap");
        assert!(out.chars().count() > 720);
    }

    #[test]
    fn narrator_rejects_cast_roster_dump() {
        let dump = "Sally, Groll, Dewr, kitty, Sally";
        assert!(looks_like_cast_roster(dump));
        assert_eq!(accept_narrator_narration(dump, &[], &[]), None);
        let good = "You pet the sleeping kitty. It leans into your hand.";
        assert!(!looks_like_cast_roster(good));
        assert_eq!(
            accept_narrator_narration(good, &["Pet the kitty."], &[]).as_deref(),
            Some(good)
        );
    }

    #[test]
    fn sanitize_rejects_loc_leak_and_player_echo() {
        assert_eq!(
            sanitize_narration("Loc: outside the tavern", &[], "fallback"),
            "fallback"
        );
        assert_eq!(
            sanitize_narration("outside the tavern", &[], "fallback"),
            "fallback"
        );
        let player = "*I stare down the Goblin with a mean mug.*";
        assert_eq!(
            sanitize_narration(player, &[player], "Dewr snarls."),
            "Dewr snarls."
        );
        assert_eq!(sanitize_narration("...", &[], "fallback"), "fallback");
        assert_eq!(
            sanitize_narration(
                r#"*does something* "says this""#,
                &[],
                r#"*smirks* "Pay up.""#
            ),
            r#"*smirks* "Pay up.""#
        );
        assert_eq!(sanitize_narration("Present:", &[], "fallback"), "fallback");
        assert_eq!(
            sanitize_narration("Traveler: (looks around)", &[], "fallback"),
            "fallback"
        );
    }

    #[tokio::test]
    async fn dialogue_rejects_npc_claiming_traveler_sneak() {
        let llm = FakeLlm::new([
            r#"{"line":"Dewr snuck past the Goblin."}"#,
            r#"{"line":"*smirks, palm still out* \"Door tax. Ten gold.\""}"#,
        ]);
        let resp = generate_npc_line(
            &llm,
            &DialogueRequest {
                npc_name: "Dewr".into(),
                card_summary: "Dewr: snarky, crude".into(),
                card_dialog: String::new(),
                situation: String::new(),
                location: "outside".into(),
                player_line: "Sneek past the Goblin.".into(),
                allowed_facts: vec!["dewr_blocks_door=true".into()],
                memory: String::new(),
                player_action: "sneak past".into(),
                player_speech: String::new(),
                locked_outcome: vec![],
                check_success: None,
            setting: String::new(),
            player_card: String::new(),
            },
        )
        .await;
        assert!(
            !resp.line.to_lowercase().contains("snuck"),
            "must not claim traveler sneak, got {}",
            resp.line
        );
        assert!(
            resp.line.contains("gold") || resp.line.contains("Door"),
            "got {}",
            resp.line
        );
    }

    #[test]
    fn invents_absent_groll_outside() {
        assert!(invents_absent_cast(
            "dewr blocked the doorway, but groll refused to move aside",
            &["Dewr"]
        ));
        assert!(!invents_absent_cast(
            "dewr blocked the doorway and demanded coin",
            &["Dewr"]
        ));
    }

    #[tokio::test]
    async fn action_narration_rejects_invented_groll() {
        let llm = FakeLlm::new([
            r#"{"line":"Dewr blocked the doorway and demanded the coin, but groll refused to move aside."}"#,
        ]);
        let req = ActionNarrationRequest {
            action_card: "Blocked doorway.".into(),
            locked_outcome: vec!["blocked=true".into()],
            location: "outside".into(),
            visible_cards: vec!["Dewr — snarky goblin".into()],
            visible_facts: vec![],
            player_line: Some("walk in".into()),
            fallback: "The goblin blocks the doorway, palm out for coin.".into(),
            memory: String::new(),
            player_name: "Moot".into(),
            setting: String::new(),
            player_card: String::new(),
        };
        let resp = generate_action_narration(&llm, &req).await;
        assert!(
            !resp.line.to_lowercase().contains("groll"),
            "got {}",
            resp.line
        );
    }

    #[test]
    fn template_transition_outside_to_hall() {
        let t = template_scene_transition(&SceneTransitionRequest {
            from_place: "outside the tavern".into(),
            to_place: "main hall".into(),
            known_goal: "Find the amulet".into(),
            player_line: None,
            memory: String::new(),
            player_name: "You".into(),
            setting: String::new(),
            player_card: String::new(),
        });
        assert!(t.to_lowercase().contains("door") || t.to_lowercase().contains("tavern"));
    }

    #[test]
    fn sanitize_rejects_none_placeholder() {
        assert_eq!(accept_narration_with_cast("(none)", &[], &["Dewr"]), None);
        assert_eq!(
            accept_narration_with_cast("Jules, you set atmosphere at the main hall", &[], &[]),
            None
        );
    }

    #[test]
    fn sanitize_rejects_npc_mirroring_look() {
        let line = "Dewr looked around, his eyes scanning the outside of the tavern door.";
        assert!(npc_mirrors_action(&line.to_lowercase(), &["Dewr"]));
        assert_eq!(accept_narration_with_cast(line, &[], &["Dewr"]), None);
        assert_eq!(
            accept_narration_with_cast(line, &[], &["Dewr"])
                .unwrap_or_else(|| { "You take in the muddy street.".into() }),
            "You take in the muddy street."
        );
        // Second person is fine.
        assert!(accept_narration_with_cast(
            "You look around. A goblin blocks the door, palm out.",
            &[],
            &["Dewr"]
        )
        .is_some());
    }

    #[test]
    fn cast_name_from_card_splits() {
        assert_eq!(
            cast_name_from_card("Dewr — snarky goblin").as_deref(),
            Some("Dewr")
        );
        assert_eq!(
            cast_name_from_card("Dewr: snarky, crude").as_deref(),
            Some("Dewr")
        );
    }

    #[test]
    fn actor_banter_user_omits_empty_none_fields() {
        let req = DialogueRequest {
            npc_name: "Sally".into(),
            card_summary: "young flirty waitress".into(),
            card_dialog: String::new(),
            situation: "at main hall".into(),
            location: "main hall".into(),
            player_line: "talk to sally".into(),
            allowed_facts: vec![],
            memory: String::new(),
            player_action: String::new(),
            player_speech: "Tell me about yourself?".into(),
            locked_outcome: vec![],
            check_success: None,
            setting: String::new(),
            player_card: String::new(),
        };
        let user = actor_banter_user(&req);
        assert!(
            !user.contains("(none)"),
            "must not feed (none) placeholders, got {user}"
        );
        assert!(
            !user.to_lowercase().contains("they do"),
            "empty action must not appear, got {user}"
        );
        assert!(
            user.contains("The visitor said:") && user.contains("Tell me about yourself?"),
            "expected natural visitor said line, got {user}"
        );
        assert!(
            user.contains("You are Sally"),
            "expected identity lead, got {user}"
        );
    }

    #[test]
    fn paint_preamble_includes_setting_and_traveler() {
        let p = paint_context_preamble(
            "Candlelight inn — no modern kitchens",
            "Mira — armed with knife — Healthy",
        );
        assert!(p.contains("Setting:"), "got {p}");
        assert!(p.contains("Candlelight"), "got {p}");
        assert!(p.contains("Traveler (flavor only):"), "got {p}");
        assert!(p.contains("Mira"), "got {p}");
        let npc = actor_banter_system(&DialogueRequest {
            npc_name: "Dewr".into(),
            card_summary: "Dewr: snarky".into(),
            card_dialog: String::new(),
            situation: String::new(),
            location: "outside".into(),
            player_line: "hi".into(),
            allowed_facts: vec![],
            memory: String::new(),
            player_action: String::new(),
            player_speech: "hi".into(),
            locked_outcome: vec![],
            check_success: None,
            setting: "Candlelight inn".into(),
            player_card: "Mira — knife".into(),
        });
        assert!(npc.contains("Setting:"), "got {npc}");
        assert!(!npc.contains("fantasy tavern"), "got {npc}");
    }

    #[tokio::test]
    async fn scene_narration_rejects_npc_look_then_fallback() {
        let llm =
            FakeLlm::new([r#"{"line":"Dewr looked around, his eyes scanning the surroundings."}"#]);
        let req = SceneRequest {
            location: "outside the tavern".into(),
            known_goal: "Find the amulet".into(),
            visible_cards: vec!["Dewr — snarky goblin, palm out".into()],
            visible_facts: vec![],
            player_line: Some("Look around.".into()),
            memory: String::new(),
            player_name: "Mira".into(),
            setting: String::new(),
            player_card: String::new(),
        };
        let resp = generate_scene_narration(&llm, &req).await;
        assert!(
            !resp.line.to_lowercase().starts_with("dewr"),
            "expected fallback second-person, got {}",
            resp.line
        );
        assert!(
            resp.line.to_lowercase().contains("you")
                || resp.line.to_lowercase().contains("outside"),
            "got {}",
            resp.line
        );
    }
}
