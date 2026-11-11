//! Purpose organ — classify Talk | Act | Query | Ambiguous when rules miss.

use hexbee_provider::{LlmClient, DEFAULT_JSON_ATTEMPTS};
use serde::{Deserialize, Serialize};

use crate::rules::{RuleHit, TurnMode};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PurposeResult {
    pub mode: TurnMode,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub summary: Option<String>,
    /// Path word from rules, or a generic word the organ may repeat (`talk`, `look`, `go`, `manipulate`).
    /// Entity-bound catalog ids are not taken from the model.
    #[serde(default)]
    pub action_hint: Option<String>,
    /// True when speech is pressure / convince / intimidate (Check-shaped).
    #[serde(default)]
    pub social_act: bool,
    /// 0.0–1.0 from Purpose organ when LLM classifies; None when rules/lexicon routed.
    #[serde(default)]
    pub confidence: Option<f32>,
}

impl PurposeResult {
    pub fn ambiguous(raw: &str) -> Self {
        Self {
            mode: TurnMode::Ambiguous,
            targets: vec![],
            summary: Some(raw.into()),
            action_hint: None,
            social_act: false,
            confidence: None,
        }
    }

    pub fn from_rule(hit: &RuleHit) -> Self {
        Self {
            mode: hit.mode,
            targets: hit.targets.clone(),
            summary: hit.summary.clone(),
            action_hint: hit.action_hint.clone(),
            social_act: hit.social_act,
            confidence: Some(1.0),
        }
    }
}

/// Rules shared by both prompt shapes. Wording is the bake-off contract.
const PURPOSE_RULES: &str = "Return ONLY JSON: {\"intent\":\"act\",\"subject\":\"\"}\n\
intent is one of act, talk, query, observe, ambiguous.\n\
subject is empty, or one word the player line contains.\n\
act = a physical change. talk = words to someone, including asking them. A named addressee is talk.\n\
query = a question to the game with no addressee. observe = look or examine. ambiguous = unclear.";

/// Which end of the prompt carries the decision rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PurposePrompt {
    /// Rules in the system message. The user message ends on the player line.
    /// Measured better for tags under 2b.
    LineLast,
    /// A one-line system message. The user message ends on the rule block.
    /// Measured better from 2b up.
    RuleLast,
}

/// Line-last under 2b. Rule-last at 2b and up, and when the tag has no size.
fn purpose_prompt_profile(model_id: &str) -> PurposePrompt {
    match model_size_b(model_id) {
        Some(size) if size < 2.0 => PurposePrompt::LineLast,
        _ => PurposePrompt::RuleLast,
    }
}

/// Last `<number>b` in the tag. `qwen3.5:0.8b` is 0.8, not 3.5.
fn model_size_b(model_id: &str) -> Option<f32> {
    let lower = model_id.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut found = None;
    for i in 0..bytes.len() {
        if bytes[i] != b'b' {
            continue;
        }
        let mut j = i;
        while j > 0 && (bytes[j - 1].is_ascii_digit() || bytes[j - 1] == b'.') {
            j -= 1;
        }
        if j == i {
            continue;
        }
        let token = &lower[j..i];
        if token.starts_with('.') || token.ends_with('.') || token.matches('.').count() > 1 {
            continue;
        }
        if let Ok(size) = token.parse::<f32>() {
            found = Some(size);
        }
    }
    found
}

fn purpose_messages(
    profile: PurposePrompt,
    location: &str,
    present: &str,
    memory: &str,
    input: &str,
) -> (&'static str, String) {
    let scene =
        format!("Location: {location}\nPresent: {present}\nMemory: {memory}\nPlayer: {input}");
    match profile {
        PurposePrompt::LineLast => (PURPOSE_RULES, scene),
        PurposePrompt::RuleLast => (
            "Classify the player line.",
            format!("{scene}\n\n{PURPOSE_RULES}"),
        ),
    }
}

/// LLM Purpose when the rule table misses. Validated / reprompted.
///
/// Path choice uses [`LlmClient::dialog`]. The prompt shape follows that
/// client's model id: under 2b the player line stays last; 2b and up put the
/// rules last. If the dialog tag is missing, `dialog()` falls back to the
/// small classify model and the profile follows that tag.
pub async fn purpose_classify(
    llm: &dyn LlmClient,
    input: &str,
    location: &str,
    present: &str,
    memory: &str,
) -> PurposeResult {
    let llm = llm.dialog();
    let (system, user) = purpose_messages(
        purpose_prompt_profile(llm.model_id()),
        location,
        present,
        memory,
        input,
    );
    let mut rejected_subject = false;
    for attempt in 1..=DEFAULT_JSON_ATTEMPTS {
        let user_attempt = if attempt == 1 {
            user.clone()
        } else {
            format!(
                "{user}\n\nRetry {attempt}/{DEFAULT_JSON_ATTEMPTS}: JSON only, \
{{\"intent\":\"act\",\"subject\":\"\"}}. \
intent is one word. Leave subject empty unless that word is in the player line."
            )
        };
        match llm.complete_json(system, &user_attempt).await {
            Ok(text) => match accept_purpose(&text, input) {
                Some(purpose) => return purpose,
                None => rejected_subject = true,
            },
            Err(e) => {
                tracing::warn!(attempt, error = %e, "purpose organ call failed");
            }
        }
    }
    tracing::warn!("purpose organ failed");
    if rejected_subject {
        return PurposeResult {
            mode: TurnMode::Ambiguous,
            targets: vec![],
            summary: None,
            action_hint: None,
            social_act: false,
            confidence: Some(0.0),
        };
    }
    PurposeResult::ambiguous(input)
}

/// Accept `intent | subject`, or a JSON object with mode/intent and targets/subject.
/// A subject the player line does not name rejects the whole reply.
fn accept_purpose(text: &str, player_line: &str) -> Option<PurposeResult> {
    if let Some(purpose) = accept_purpose_line(text, player_line) {
        return Some(purpose);
    }
    accept_purpose_json(text, player_line)
}

fn accept_purpose_line(text: &str, player_line: &str) -> Option<PurposeResult> {
    for raw in text.lines() {
        let line = raw.trim().trim_matches('`').trim();
        let Some((intent, subject)) = line.split_once('|') else {
            continue;
        };
        if subject.contains('|') {
            continue;
        }
        let Some(mode) = TurnMode::parse(intent) else {
            continue;
        };
        if let Some(purpose) = purpose_from_parts(mode, subject, player_line) {
            return Some(purpose);
        }
        // A parsed intent with a subject the line does not name rejects the reply.
        if !normalize_subject(subject).is_empty() {
            return None;
        }
    }
    None
}

fn accept_purpose_json(text: &str, player_line: &str) -> Option<PurposeResult> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&text[start..=end]).ok()?;
    let intent = v
        .get("intent")
        .and_then(|s| s.as_str())
        .or_else(|| v.get("mode").and_then(|s| s.as_str()))?;
    let subject = v
        .get("subject")
        .and_then(|s| s.as_str())
        .map(str::to_string)
        .or_else(|| {
            v.get("targets").and_then(|t| t.as_array()).map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        })
        .unwrap_or_default();
    let mode = TurnMode::parse(intent)?;
    purpose_from_parts(mode, &subject, player_line)
}

fn purpose_from_parts(mode: TurnMode, subject: &str, player_line: &str) -> Option<PurposeResult> {
    let _ = hexbee_kernel::Validator::validate_intent_kind(match mode {
        TurnMode::Talk => "speech",
        TurnMode::Act | TurnMode::Observe => "action",
        TurnMode::Query => "query",
        TurnMode::Ambiguous => "ambiguous",
    });
    if mode == TurnMode::Ambiguous {
        return Some(PurposeResult {
            mode,
            targets: vec![],
            summary: None,
            action_hint: None,
            social_act: false,
            confidence: Some(0.0),
        });
    }
    let subject = normalize_subject(subject);
    if !subject.is_empty() && !subject_named_in_line(&subject, player_line) {
        return None;
    }
    let targets = if subject.is_empty() {
        vec![]
    } else {
        vec![subject]
    };
    let action_hint = match mode {
        TurnMode::Talk => Some("talk".into()),
        TurnMode::Observe => Some("look".into()),
        TurnMode::Act | TurnMode::Query | TurnMode::Ambiguous => None,
    };
    Some(PurposeResult {
        mode,
        targets,
        summary: None,
        action_hint,
        social_act: false,
        confidence: Some(1.0),
    })
}

fn normalize_subject(subject: &str) -> String {
    let subject = subject.trim().trim_matches('"').trim().to_lowercase();
    match subject.as_str() {
        "" | "-" | "none" | "null" | "empty" => String::new(),
        _ => subject,
    }
}

fn subject_named_in_line(subject: &str, player_line: &str) -> bool {
    let player = tokens(player_line);
    let subject_words = tokens(subject);
    if subject_words.is_empty() {
        return true;
    }
    if subject_words.len() == 1 {
        let aliases: &[&str] = match subject_words[0].as_str() {
            "dewr" | "goblin" | "gobbo" => &["dewr", "goblin", "gobbo"],
            "groll" => &["groll", "cloak", "cloaked"],
            "sally" => &["sally"],
            "dremis" => &["dremis"],
            _ => &[],
        };
        if !aliases.is_empty() {
            return aliases
                .iter()
                .any(|alias| player.iter().any(|w| w == alias));
        }
    }
    subject_words
        .iter()
        .all(|word| player.iter().any(|w| w == word))
}

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect()
}

/// Heuristic Purpose when no LLM (tests / offline).
pub fn purpose_heuristic(input: &str) -> PurposeResult {
    if let Some(hit) = crate::rules::match_rules(input) {
        return PurposeResult::from_rule(&hit);
    }
    let lower = crate::slang::normalize(input);
    if looks_query(&lower) {
        return PurposeResult {
            mode: TurnMode::Query,
            targets: vec![],
            summary: Some("query".into()),
            action_hint: None,
            social_act: false,
            confidence: Some(0.85),
        };
    }
    if let Some(hint) = crate::rules::social_pressure_hint(&lower) {
        return PurposeResult {
            mode: TurnMode::Talk,
            targets: crate::rules::extract_npc_targets(&lower),
            summary: Some("social pressure".into()),
            action_hint: Some(hint.into()),
            social_act: false,
            confidence: Some(0.8),
        };
    }
    if looks_talk(&lower) {
        return PurposeResult {
            mode: TurnMode::Talk,
            targets: crate::rules::extract_npc_targets(&lower),
            summary: Some("talk".into()),
            action_hint: Some("talk".into()),
            social_act: false,
            confidence: Some(0.75),
        };
    }
    if looks_act(&lower) {
        return PurposeResult {
            mode: TurnMode::Act,
            targets: crate::rules::extract_npc_targets(&lower),
            summary: Some("act".into()),
            action_hint: None,
            social_act: false,
            confidence: Some(0.7),
        };
    }
    PurposeResult::ambiguous(input)
}

fn looks_query(lower: &str) -> bool {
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
        || lower.starts_with("are there")
        || lower.starts_with("is there")
        || lower.contains("inventory")
        || lower.contains("do i have")
        || lower == "sheet"
        || lower == "status"
        || lower == "skills"
}

fn looks_talk(lower: &str) -> bool {
    lower.starts_with("say ")
        || lower.starts_with("tell ")
        || lower.starts_with("ask ")
        || lower.contains("talk to")
        || lower.contains("speak to")
        || lower.starts_with('"')
        || lower.starts_with('\u{201c}')
        || matches!(
            lower,
            "hello" | "hi" | "hey" | "howdy" | "greetings" | "talk"
        )
        || lower.starts_with("what do you")
        || lower.starts_with("can you ")
}

fn looks_act(lower: &str) -> bool {
    lower.contains("attack")
        || lower.contains("fight")
        || lower.contains("go ")
        || lower.contains("enter")
        || lower.contains("leave")
        || lower.contains("look")
        || lower.contains("pay")
        || lower.contains("buy")
        || lower.contains("sleep")
        || lower.contains("sneak")
        || crate::rules::is_action_verb_line(lower)
        || lower.starts_with("i ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heuristic_intimidate_is_talk() {
        let p = purpose_heuristic("I intimidate the goblin — move aside");
        assert_eq!(p.mode, TurnMode::Talk);
        assert!(!p.social_act);
        assert_eq!(p.action_hint.as_deref(), Some("challenge_dewr"));
    }

    #[test]
    fn heuristic_inventory_is_query() {
        let p = purpose_heuristic("what's in my inventory?");
        assert_eq!(p.mode, TurnMode::Query);
    }

    #[test]
    fn purpose_prompt_profile_follows_model_size() {
        assert_eq!(
            purpose_prompt_profile("qwen3.5:0.8b"),
            PurposePrompt::LineLast
        );
        assert_eq!(
            purpose_prompt_profile("qwen2.5:0.5b"),
            PurposePrompt::LineLast
        );
        assert_eq!(
            purpose_prompt_profile("qwen3.5:2b"),
            PurposePrompt::RuleLast
        );
        assert_eq!(
            purpose_prompt_profile("qwen2.5:7b"),
            PurposePrompt::RuleLast
        );
        assert_eq!(
            purpose_prompt_profile("qwen3.5:9b"),
            PurposePrompt::RuleLast
        );
        assert_eq!(
            purpose_prompt_profile("hexbee:latest"),
            PurposePrompt::RuleLast
        );
        assert_eq!(purpose_prompt_profile("fake"), PurposePrompt::RuleLast);
        assert_eq!(purpose_prompt_profile(""), PurposePrompt::RuleLast);
    }

    #[test]
    fn purpose_messages_put_the_heavy_line_where_the_profile_says() {
        let (system, user) = purpose_messages(
            PurposePrompt::LineLast,
            "Main Hall",
            "Sally; Groll",
            "",
            "nice weather today",
        );
        assert!(system.starts_with("Return ONLY JSON"));
        assert!(user.ends_with("Player: nice weather today"));
        assert!(!user.contains("Return ONLY JSON"));

        let (system, user) = purpose_messages(
            PurposePrompt::RuleLast,
            "Main Hall",
            "Sally; Groll",
            "",
            "nice weather today",
        );
        assert_eq!(system, "Classify the player line.");
        assert!(user.contains("Player: nice weather today\n\nReturn ONLY JSON"));
        assert!(user.ends_with("ambiguous = unclear."));
    }

    #[test]
    #[test]
    fn accept_purpose_line_keeps_a_named_subject() {
        let p =
            accept_purpose("talk | sally", "ask Sally about the cloaked patron").expect("parse");
        assert_eq!(p.mode, TurnMode::Talk);
        assert_eq!(p.targets, vec!["sally"]);
    }

    #[test]
    fn accept_purpose_rejects_a_subject_the_line_does_not_name() {
        assert!(accept_purpose("talk | sally", "hello").is_none());
        assert!(accept_purpose("talk | sally", "qzx bleem the flarp").is_none());
    }

    #[test]
    fn accept_purpose_json_rejects_an_invented_subject() {
        let raw = r#"{"mode":"talk","targets":["Sally","Bleem"],"action_hint":"challenge_dewr"}"#;
        assert!(accept_purpose(raw, "ask Sally about the patron").is_none());
    }

    #[test]
    fn accept_purpose_ambiguous_is_empty() {
        let p = accept_purpose("ambiguous | sally", "hello").expect("parse");
        assert_eq!(p.mode, TurnMode::Ambiguous);
        assert!(p.targets.is_empty());
        assert!(p.action_hint.is_none());
        assert!(p.confidence.is_some());
    }

    #[test]
    #[test]
    fn accept_purpose_allows_a_subject_quoted_from_the_line() {
        let raw = r#"{"intent":"query","subject":"what's in my inventory?"}"#;
        let p = accept_purpose(raw, "what's in my inventory?").expect("quoted subject");
        assert_eq!(p.mode, TurnMode::Query);
    }

    #[test]
    fn accept_purpose_observe_sets_look() {
        let p = accept_purpose("observe | panel", "look at the panel").expect("parse");
        assert_eq!(p.mode, TurnMode::Observe);
        assert_eq!(p.action_hint.as_deref(), Some("look"));
        assert_eq!(p.targets, vec!["panel"]);
    }

    #[tokio::test]
    async fn purpose_classify_uses_the_dialog_model() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        use hexbee_provider::{BoxFuture, LlmClient, LlmResult, LlmStatus};

        struct Peer {
            hits: Arc<AtomicUsize>,
        }

        struct Split {
            classify_hits: Arc<AtomicUsize>,
            peer: Peer,
        }

        impl LlmClient for Peer {
            fn complete<'a>(
                &'a self,
                _system: &'a str,
                _user: &'a str,
            ) -> BoxFuture<'a, LlmResult<String>> {
                Box::pin(async move {
                    self.hits.fetch_add(1, Ordering::SeqCst);
                    Ok(
                        r#"{"mode":"act","targets":[],"summary":"press","action_hint":"manipulate","social_act":false,"confidence":4}"#
                            .to_string(),
                    )
                })
            }

            fn dialog<'a>(&'a self) -> &'a dyn LlmClient {
                self
            }

            fn probe<'a>(&'a self) -> BoxFuture<'a, LlmStatus> {
                Box::pin(async {
                    LlmStatus::Offline {
                        detail: "unused".into(),
                    }
                })
            }
        }

        impl LlmClient for Split {
            fn complete<'a>(
                &'a self,
                _system: &'a str,
                _user: &'a str,
            ) -> BoxFuture<'a, LlmResult<String>> {
                Box::pin(async move {
                    self.classify_hits.fetch_add(1, Ordering::SeqCst);
                    Ok(r#"{"mode":"talk","targets":[],"summary":"wrong model","social_act":false,"confidence":5}"#.to_string())
                })
            }

            fn dialog<'a>(&'a self) -> &'a dyn LlmClient {
                &self.peer
            }

            fn probe<'a>(&'a self) -> BoxFuture<'a, LlmStatus> {
                Box::pin(async {
                    LlmStatus::Offline {
                        detail: "unused".into(),
                    }
                })
            }
        }

        let classify_hits = Arc::new(AtomicUsize::new(0));
        let dialog_hits = Arc::new(AtomicUsize::new(0));
        let client = Split {
            classify_hits: classify_hits.clone(),
            peer: Peer {
                hits: dialog_hits.clone(),
            },
        };
        let purpose = purpose_classify(&client, "I press the panel", "Hall", "Sally", "").await;
        assert_eq!(purpose.mode, TurnMode::Act);
        assert_eq!(dialog_hits.load(Ordering::SeqCst), 1);
        assert_eq!(classify_hits.load(Ordering::SeqCst), 0);
    }
}
