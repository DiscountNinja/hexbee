//! Route one player line to a [`RouteOutcome`]. Order is fixed; adapters fill the slots.
//!
//! path mark → opaque → multi-move → kernel word → dict → missing entity → rules (+ SceneBind fill)
//! → lexicon route → SceneBind → purpose classify → ambiguous fallbacks.

use hexbee_provider::LlmClient;

use super::adapter::PlayAdapter;
use super::outcome::RouteOutcome;
use crate::clarify::{self, ClarifyNeed};
use crate::lexicon::LexiconRoute;
use crate::organs::{
    purpose_classify, purpose_heuristic, scene_bind, PurposeResult, SceneAction, SceneBindResult,
};
use crate::rules::TurnMode;

async fn scene_bind_purpose<A: PlayAdapter>(
    adapter: &mut A,
    input: &str,
    llm: Option<&dyn LlmClient>,
) -> Option<PurposeResult> {
    adapter.prepare_scene_bind(llm).await;
    let interests = adapter.scene_interests();
    let candidates = adapter.scene_candidates();
    let bind = scene_bind(llm, input, &candidates, &interests).await?;
    purpose_from_scene_bind(&bind)
}

pub async fn route_line<A: PlayAdapter>(
    adapter: &mut A,
    input: &str,
    llm: Option<&dyn LlmClient>,
) -> RouteOutcome {
    let normalized = adapter.normalize(input);

    if let Some(mark) = crate::rules::player_path_mark(input) {
        return RouteOutcome::Purpose(purpose_from_player_mark(mark, &normalized));
    }

    // A line the adventure's own rules claim is a command, never opaque noise.
    if adapter.rule_hits(&normalized).is_none() && crate::rounds::is_opaque_command(&normalized) {
        return RouteOutcome::Store(crate::rounds::unknown_command_line().into());
    }

    if crate::rounds::is_multi_move_line(&normalized) {
        return RouteOutcome::Store(crate::rounds::one_command_per_turn_line().into());
    }

    if let Some(word) = clarify::kernel_word_in_speech(&normalized) {
        return RouteOutcome::Clarify(ClarifyNeed::KernelWordInSpeech { word });
    }

    if adapter.lexicon_dict_hit(&normalized) {
        return RouteOutcome::Purpose(LexiconRoute::Dict.to_purpose_result());
    }

    if let Some(line) = adapter.missing_entity_line(&normalized) {
        return RouteOutcome::Store(line);
    }

    if let Some(purpose) = adapter.rule_hits(&normalized) {
        // Epithet talk / subject look: rules often fire with empty targets — SceneBind fills id.
        if should_scene_bind_fill(&purpose, &normalized) {
            if let Some(mut filled) = scene_bind_purpose(adapter, input, llm).await {
                // Directed talk must stay Talk even if SceneBind wrongly returns Ask for `?`.
                if purpose.mode == TurnMode::Talk && filled.mode == TurnMode::Query {
                    filled.mode = TurnMode::Talk;
                    filled.action_hint = Some("talk".into());
                }
                return RouteOutcome::Purpose(filled);
            }
        }
        return RouteOutcome::Purpose(purpose);
    }

    if let Some(route) = adapter.lexicon_route(input) {
        return match &route {
            LexiconRoute::Clarify(need) => RouteOutcome::Clarify(need.clone()),
            LexiconRoute::TalkSocial {
                action_hint,
                targets,
                topic_id,
                ..
            } => {
                let target_label = topic_id
                    .strip_prefix("actor.")
                    .unwrap_or(topic_id.as_str())
                    .to_string();
                if clarify::needs_flavor_vs_social(input, &normalized) {
                    RouteOutcome::Clarify(ClarifyNeed::FlavorVsSocial {
                        target_label,
                        action_hint: action_hint.clone(),
                        targets: targets.clone(),
                    })
                } else {
                    RouteOutcome::Purpose(route.to_purpose_result())
                }
            }
            _ => RouteOutcome::Purpose(route.to_purpose_result()),
        };
    }

    // Rules/lexicon miss → SceneBind (closed scene list) before Purpose.
    if let Some(purpose) = scene_bind_purpose(adapter, input, llm).await {
        return RouteOutcome::Purpose(purpose);
    }

    let loc = adapter.location_label();
    let present = adapter.present_summary();
    let memory = adapter.memory_line();
    let purpose = if let Some(llm) = llm {
        purpose_classify(llm, input, &loc, &present, &memory).await
    } else {
        purpose_heuristic(input)
    };

    // The organ's own ambiguous result is a refusal. Do not rewrite it into chatter or an act.
    if purpose.mode == TurnMode::Ambiguous && purpose.confidence.is_some() {
        return RouteOutcome::Purpose(purpose);
    }

    if purpose.mode == TurnMode::Ambiguous && !clarify::purpose_is_dangerous(&purpose) {
        let lex_hits = adapter.lexicon_hit_count(&normalized);
        if clarify::is_unmatched_chatter(&normalized, lex_hits) {
            return RouteOutcome::FlavorTalk(vec![]);
        }
        let fallback = purpose_heuristic(input);
        if fallback.mode != TurnMode::Ambiguous {
            return RouteOutcome::Purpose(fallback);
        }
        if crate::rules::is_talk_routing_line(&normalized) {
            return RouteOutcome::Purpose(PurposeResult {
                mode: TurnMode::Talk,
                targets: crate::rules::extract_npc_targets(&normalized),
                summary: Some("talk".into()),
                action_hint: Some("talk".into()),
                social_act: false,
                confidence: Some(0.85),
            });
        }
        return RouteOutcome::Purpose(PurposeResult {
            mode: TurnMode::Act,
            targets: vec![],
            summary: Some("act".into()),
            action_hint: None,
            social_act: false,
            confidence: Some(0.5),
        });
    }
    if clarify::purpose_needs_clarify(&purpose) {
        return RouteOutcome::Clarify(ClarifyNeed::LowConfidence {
            summary: purpose.summary.clone().unwrap_or_else(|| input.into()),
            action_hint: purpose.action_hint.clone(),
            targets: purpose.targets.clone(),
        });
    }

    RouteOutcome::Purpose(purpose)
}

pub fn purpose_from_player_mark(mark: crate::rules::PathMark, normalized: &str) -> PurposeResult {
    match mark {
        crate::rules::PathMark::Dialog => PurposeResult {
            mode: TurnMode::Talk,
            targets: crate::rules::extract_npc_targets(normalized),
            summary: Some("quoted speech".into()),
            action_hint: Some("talk".into()),
            social_act: false,
            confidence: Some(1.0),
        },
        crate::rules::PathMark::Action => PurposeResult {
            mode: TurnMode::Act,
            targets: vec![],
            summary: Some("manipulate".into()),
            action_hint: Some("manipulate".into()),
            social_act: false,
            confidence: Some(1.0),
        },
    }
}

/// When rules hit but left targets empty, SceneBind should resolve who/what.
pub fn should_scene_bind_fill(purpose: &PurposeResult, normalized: &str) -> bool {
    if !purpose.targets.is_empty() {
        return false;
    }
    if purpose.mode == TurnMode::Talk && is_directed_talk_line(normalized) {
        return true;
    }
    if purpose.action_hint.as_deref() == Some("look")
        && crate::direction::look_names_subject(normalized)
    {
        return true;
    }
    false
}

/// Map a closed-set SceneBind hit into a PurposeResult for dispatch.
pub fn purpose_from_scene_bind(bind: &SceneBindResult) -> Option<PurposeResult> {
    let targets: Vec<String> = bind.target.iter().cloned().collect();
    // Null target: sticky talk, room survey, and exit queries keep their own paths.
    if targets.is_empty() {
        return None;
    }
    let (mode, action_hint) = match bind.action {
        SceneAction::Ask => (TurnMode::Query, Some("ask".into())),
        SceneAction::Look => (TurnMode::Query, Some("look".into())),
        SceneAction::Talk => (TurnMode::Talk, Some("talk".into())),
        SceneAction::Act => (TurnMode::Act, None),
    };
    Some(PurposeResult {
        mode,
        targets,
        summary: Some(bind.debug_line()),
        action_hint,
        social_act: false,
        confidence: Some(bind.confidence),
    })
}

/// Directed speech / address — Director may assign a speaker when ambiguous.
fn is_directed_talk_line(input: &str) -> bool {
    let lower = crate::slang::normalize(input);
    const VERBS: &[&str] = &[
        "say",
        "tell",
        "ask",
        "talk",
        "speak",
        "whisper",
        "shout",
        "yell",
        "call",
        "insult",
        "threaten",
        "flirt",
        "persuade",
        "convince",
        "charm",
        "intimidate",
        "hey",
        "hi ",
        "hello",
    ];
    // Bare greeting alone is undirected ambient — handled by ignore beat.
    let trimmed = lower.trim();
    if matches!(trimmed, "hello" | "hi" | "hey" | "hello." | "hi." | "hey.") {
        return false;
    }
    VERBS.iter().any(|v| {
        if *v == "hi " {
            trimmed.starts_with("hi ") || trimmed.contains(" hi ")
        } else {
            trimmed == *v
                || trimmed.starts_with(&format!("{v} "))
                || trimmed.contains(&format!(" {v} "))
                || trimmed.starts_with(&format!("{v},"))
        }
    }) || trimmed.contains('!')
        || trimmed.contains("you ")
        || trimmed.starts_with("you")
}
