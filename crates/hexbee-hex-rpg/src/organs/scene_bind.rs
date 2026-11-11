//! SceneBind organ — one closed-set step: action type + target id from the scene list.

use hexbee_provider::{complete_json_with_retry, LlmClient, DEFAULT_JSON_ATTEMPTS};
use hexbee_store::{SoftInterest, SoftInterestKind};
use serde::Deserialize;

use crate::npc_bind;
use crate::scene::SceneCoordinator;
use crate::soft_play;
use crate::state::{NpcId, WorldState};

/// What the subject is in the scene pile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneKind {
    Character,
    Creature,
    Object,
    Place,
}

impl SceneKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Creature => "creature",
            Self::Object => "object",
            Self::Place => "place",
        }
    }

    fn from_interest(kind: SoftInterestKind) -> Self {
        match kind {
            SoftInterestKind::Character => Self::Character,
            SoftInterestKind::Creature => Self::Creature,
            SoftInterestKind::Object => Self::Object,
            SoftInterestKind::Place => Self::Place,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneCandidate {
    pub id: String,
    pub kind: SceneKind,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneAction {
    Ask,
    Look,
    Talk,
    Act,
}

impl SceneAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Look => "look",
            Self::Talk => "talk",
            Self::Act => "act",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "look" => Some(Self::Look),
            "talk" => Some(Self::Talk),
            "act" | "action" => Some(Self::Act),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneBindResult {
    pub action: SceneAction,
    pub target: Option<String>,
    pub confidence: f32,
}

impl SceneBindResult {
    pub fn debug_line(&self) -> String {
        match &self.target {
            Some(t) => format!("SceneBind {} → {t}", self.action.as_str()),
            None => format!("SceneBind {} → (none)", self.action.as_str()),
        }
    }
}

/// Visible NPCs + soft interests + synthetic `room` for this location.
pub fn build_scene_candidates(
    world: &WorldState,
    interests: &[SoftInterest],
) -> Vec<SceneCandidate> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for id in SceneCoordinator::visible_npcs(world) {
        let slug = id.slug().to_string();
        if seen.insert(slug.clone()) {
            out.push(SceneCandidate {
                id: slug,
                kind: SceneKind::Character,
                label: id.display_name().to_string(),
            });
        }
    }

    for interest in interests {
        let id = interest
            .r#ref
            .clone()
            .unwrap_or_else(|| interest.id.clone());
        if !seen.insert(id.clone()) {
            if let Some(c) = out.iter_mut().find(|c| c.id == id) {
                if interest.label.len() > c.label.len() {
                    c.label = interest.label.clone();
                }
            }
            continue;
        }
        out.push(SceneCandidate {
            id,
            kind: SceneKind::from_interest(interest.kind),
            label: interest.label.clone(),
        });
    }

    if seen.insert("room".into()) {
        out.push(SceneCandidate {
            id: "room".into(),
            kind: SceneKind::Place,
            label: format!("{} (the room)", world.location.display_name()),
        });
    }

    out
}

pub fn interests_at(world: &WorldState, soft: &hexbee_store::SoftSave) -> Vec<SoftInterest> {
    let sid = soft_play::scene_id(world.location);
    soft.scenes
        .get(sid)
        .map(|s| s.interests.clone())
        .unwrap_or_default()
}

/// LLM SceneBind — action + target id from the closed candidate list.
/// Uses [`LlmClient::dialog`] so path and target choice share the larger model.
pub async fn scene_bind_classify(
    llm: &dyn LlmClient,
    player_line: &str,
    candidates: &[SceneCandidate],
    interests: &[SoftInterest],
) -> Option<SceneBindResult> {
    if candidates.is_empty() {
        return None;
    }
    let system = "Classify one TTRPG player line against a closed scene list.\n\
Return ONLY JSON:\n\
{\"action\":\"ask|look|talk|act\",\"target\":\"candidate_id_or_null\",\"confidence\":0.0}\n\
action: ask=room/presence survey (are there, who is here), look=inspect, talk=address/speak to, act=try to change or do.\n\
A question mark does not force ask: questions addressed to a candidate (talk to, say to, tell, ask them) are talk, not ask.\n\
target MUST be a candidate id from the list, or null if none / the whole room survey.\n\
If the line names a candidate (creature, object, or person), target MUST be that id — never swap to a different character.\n\
Match epithets (cloaked figure, dragon newt) to the listed id. Do not invent ids.\n\
Do not decide success, DC, loot, or dialogue.";
    let list = candidates
        .iter()
        .map(|c| format!("{} — {} ({})", c.id, c.label, c.kind.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let user = format!("Candidates:\n{list}\n\nPlayer: {player_line}");
    complete_json_with_retry(llm.dialog(), system, &user, DEFAULT_JSON_ATTEMPTS, |raw| {
        accept_scene_bind(raw, candidates, interests, player_line)
    })
    .await
}

fn accept_scene_bind(
    raw: &str,
    candidates: &[SceneCandidate],
    interests: &[SoftInterest],
    player_line: &str,
) -> Option<SceneBindResult> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    let parsed: BindJson = serde_json::from_str(&raw[start..=end]).ok()?;
    let action = SceneAction::parse(&parsed.action)?;
    let target = normalize_target(parsed.target.as_ref(), candidates)?;
    let confidence = parsed.confidence.unwrap_or(0.8).clamp(0.0, 1.0);
    let bind = SceneBindResult {
        action,
        target,
        confidence,
    };
    Some(reconcile_scene_bind(
        bind,
        player_line,
        candidates,
        interests,
    ))
}

#[derive(Deserialize)]
struct BindJson {
    action: String,
    #[serde(default)]
    target: Option<serde_json::Value>,
    #[serde(default)]
    confidence: Option<f32>,
}

/// `Ok(None)` = explicit null target; `None` = invalid id (reject).
fn normalize_target(
    raw: Option<&serde_json::Value>,
    candidates: &[SceneCandidate],
) -> Option<Option<String>> {
    let Some(v) = raw else {
        return Some(None);
    };
    if v.is_null() {
        return Some(None);
    }
    let s = v.as_str()?.trim().to_lowercase();
    if s.is_empty() || s == "null" || s == "none" {
        return Some(None);
    }
    if candidates.iter().any(|c| c.id == s) {
        return Some(Some(s));
    }
    // Allow label substring match → canonical id (model sometimes echoes the epithet).
    if let Some(c) = candidates
        .iter()
        .find(|c| c.label.to_lowercase().contains(&s) || s.contains(&c.id))
    {
        return Some(Some(c.id.clone()));
    }
    None
}

const SUBJECT_SKIP: &[&str] = &[
    "are", "there", "any", "the", "this", "that", "around", "here", "what", "who", "look",
    "examine", "inspect", "talk", "speak", "with", "about", "please", "some", "does", "have", "at",
    "is", "a", "an", "to", "for", "watch", "i", "in", "on", "of", "from", "into", "anyone",
    "anybody", "say", "tell", "ask", "hey", "hello", "her", "him", "his", "she", "they", "them",
    "their", "you", "your", "and", "or", "got", "get", "moment", "second",
];

/// Program-owned subject id from the closed scene list — independent of action.
/// Does not apply sticky; caller decides sticky only when this returns `None`.
pub fn bind_named_subject(
    player_line: &str,
    candidates: &[SceneCandidate],
    interests: &[SoftInterest],
) -> Option<(String, SceneKind)> {
    let lower = player_line.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }

    if let Some(interest) = soft_play::find_interest_in(interests, &lower) {
        let id = interest
            .r#ref
            .clone()
            .unwrap_or_else(|| interest.id.clone());
        if let Some(c) = candidates.iter().find(|c| c.id == id) {
            return Some((c.id.clone(), c.kind));
        }
        // Soft interest present but not yet in candidates — still bind by interest kind.
        return Some((id, SceneKind::from_interest(interest.kind)));
    }

    if let Some((id, _)) = npc_bind::bind_npc_mention(&lower, interests) {
        // Goblin porch alias → Dewr when he is the door face.
        let slug = if matches!(id, crate::state::NpcId::Goblin) {
            if candidates.iter().any(|c| c.id == "dewr") {
                "dewr".to_string()
            } else {
                id.slug().to_string()
            }
        } else {
            id.slug().to_string()
        };
        if let Some(c) = candidates.iter().find(|c| c.id == slug) {
            return Some((c.id.clone(), c.kind));
        }
    }

    // Normalized slang (gobbo → goblin) against labels that already say "goblin".
    let normalized = crate::slang::normalize(&lower);
    if normalized != lower {
        if let Some(interest) = soft_play::find_interest_in(interests, &normalized) {
            let id = interest
                .r#ref
                .clone()
                .unwrap_or_else(|| interest.id.clone());
            if let Some(c) = candidates.iter().find(|c| c.id == id) {
                return Some((c.id.clone(), c.kind));
            }
            return Some((id, SceneKind::from_interest(interest.kind)));
        }
    }

    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 && !SUBJECT_SKIP.contains(w))
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut ranked: Vec<_> = candidates.iter().collect();
    ranked.sort_by_key(|c| std::cmp::Reverse(c.label.len()));
    ranked.into_iter().find_map(|c| {
        if c.id == "room" {
            return None;
        }
        let label = c.label.to_lowercase();
        if lower.contains(&c.id) || (!label.is_empty() && lower.contains(&label)) {
            return Some((c.id.clone(), c.kind));
        }
        let label_words: Vec<&str> = label
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|w| w.len() >= 3 && !SUBJECT_SKIP.contains(w))
            .collect();
        let hit = tokens.iter().any(|tok| {
            tok == &c.id
                || label_words.iter().any(|w| w == tok)
                || (tok.starts_with(&c.id) && tok.len() <= c.id.len() + 3)
                || (c.id.starts_with(tok) && c.id.len() <= tok.len() + 3)
        });
        hit.then(|| (c.id.clone(), c.kind))
    })
}

/// When the line names a closed-set subject, force that id (never keep a person swap).
pub fn reconcile_scene_bind(
    mut bind: SceneBindResult,
    player_line: &str,
    candidates: &[SceneCandidate],
    interests: &[SoftInterest],
) -> SceneBindResult {
    if let Some((id, _)) = bind_named_subject(player_line, candidates, interests) {
        if bind.target.as_deref() != Some(id.as_str()) {
            bind.target = Some(id);
        }
    }
    bind
}

/// Offline / test bind — tokens + soft interests; not a product slang table.
pub fn scene_bind_heuristic(
    player_line: &str,
    candidates: &[SceneCandidate],
    interests: &[SoftInterest],
) -> Option<SceneBindResult> {
    let lower = player_line.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }

    // Presence surveys are Ask. Speech to someone stays Talk even with `?`.
    let action = if lower.starts_with("look")
        || lower.starts_with("examine")
        || lower.starts_with("inspect")
        || lower.starts_with("watch")
    {
        SceneAction::Look
    } else if is_presence_survey(&lower) {
        SceneAction::Ask
    } else if is_speech_address(&lower) {
        SceneAction::Talk
    } else if lower.starts_with("who ") || lower.starts_with("what ") || lower.contains('?') {
        SceneAction::Ask
    } else if act_verb_cue(&lower) {
        SceneAction::Act
    } else {
        // Undirected chatter — leave to Purpose / flavor, not a fake Act.
        return None;
    };

    let target = bind_named_subject(player_line, candidates, interests).map(|(id, _)| id);

    // Ask/look about the room with no subject → room.
    let target = match (&action, target) {
        (SceneAction::Look | SceneAction::Ask, None)
            if crate::world_doc::is_room_survey_line(&lower) =>
        {
            Some("room".into())
        }
        (_, t) => t,
    };

    Some(reconcile_scene_bind(
        SceneBindResult {
            action,
            target,
            confidence: 0.6,
        },
        player_line,
        candidates,
        interests,
    ))
}

/// Room / who-is-here surveys — not questions aimed at an NPC.
pub fn is_presence_survey(lower: &str) -> bool {
    lower.starts_with("are there")
        || lower.starts_with("is there")
        || lower.starts_with("any ")
        || lower.contains("anyone")
        || lower.contains("anybody")
        || lower.contains("who is here")
        || lower.contains("who's here")
        || lower.contains("who are here")
        || ((lower.starts_with("who ") || lower.starts_with("who's "))
            && (lower.contains("here") || lower.contains("around")))
}

/// Directed speech — talk/say/tell/ask someone. A `?` does not change this to Ask.
fn is_speech_address(lower: &str) -> bool {
    lower.contains("talk to")
        || lower.contains("speak to")
        || lower.contains("speak with")
        || lower.starts_with("say to")
        || lower.contains(" say to ")
        || lower.starts_with("tell ")
        || lower.starts_with("ask ")
}

fn act_verb_cue(lower: &str) -> bool {
    crate::rules::is_action_verb_line(lower)
}

/// Classify with LLM when present, else heuristic.
pub async fn scene_bind(
    llm: Option<&dyn LlmClient>,
    player_line: &str,
    candidates: &[SceneCandidate],
    interests: &[SoftInterest],
) -> Option<SceneBindResult> {
    if let Some(llm) = llm {
        if let Some(r) = scene_bind_classify(llm, player_line, candidates, interests).await {
            return Some(r);
        }
    }
    scene_bind_heuristic(player_line, candidates, interests)
}

pub fn candidate_kind(candidates: &[SceneCandidate], id: &str) -> Option<SceneKind> {
    candidates.iter().find(|c| c.id == id).map(|c| c.kind)
}

#[allow(dead_code)]
pub fn parse_npc_target(id: &str) -> Option<NpcId> {
    NpcId::parse(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_store::{SoftInterest, SoftInterestKind};

    fn hall_candidates() -> (Vec<SceneCandidate>, Vec<SoftInterest>) {
        let interests = vec![SoftInterest {
            id: "groll".into(),
            kind: SoftInterestKind::Character,
            label: "cloaked figure sitting apart".into(),
            r#ref: Some("groll".into()),
        }];
        let candidates = vec![
            SceneCandidate {
                id: "sally".into(),
                kind: SceneKind::Character,
                label: "Sally".into(),
            },
            SceneCandidate {
                id: "groll".into(),
                kind: SceneKind::Character,
                label: "cloaked figure sitting apart".into(),
            },
            SceneCandidate {
                id: "room".into(),
                kind: SceneKind::Place,
                label: "Main Hall (the room)".into(),
            },
        ];
        (candidates, interests)
    }

    #[test]
    fn heuristic_talk_cloaked_figure() {
        let (cands, interests) = hall_candidates();
        let r = scene_bind_heuristic("talk to the cloaked figure", &cands, &interests).unwrap();
        assert_eq!(r.action, SceneAction::Talk);
        assert_eq!(r.target.as_deref(), Some("groll"));
    }

    #[test]
    fn heuristic_look_dragon_newt() {
        let (cands, interests) = hall_candidates();
        let r = scene_bind_heuristic("look at the dragon newt", &cands, &interests).unwrap();
        assert_eq!(r.action, SceneAction::Look);
        assert_eq!(r.target.as_deref(), Some("groll"));
    }

    #[test]
    fn accept_rejects_unknown_target() {
        let (cands, interests) = hall_candidates();
        assert!(accept_scene_bind(
            r#"{"action":"talk","target":"emperor","confidence":1}"#,
            &cands,
            &interests,
            "talk to emperor",
        )
        .is_none());
    }

    #[test]
    fn accept_null_target() {
        let (cands, interests) = hall_candidates();
        let r = accept_scene_bind(
            r#"{"action":"look","target":null,"confidence":0.9}"#,
            &cands,
            &interests,
            "look around",
        )
        .unwrap();
        assert_eq!(r.action, SceneAction::Look);
        assert!(r.target.is_none());
    }

    #[test]
    fn heuristic_talk_question_stays_talk() {
        let (cands, interests) = hall_candidates();
        let r =
            scene_bind_heuristic("say to groll: please talk to me?", &cands, &interests).unwrap();
        assert_eq!(r.action, SceneAction::Talk);
        assert_eq!(r.target.as_deref(), Some("groll"));
    }

    #[test]
    fn heuristic_talk_to_with_question_stays_talk() {
        let (cands, interests) = hall_candidates();
        let r = scene_bind_heuristic("talk to sally?", &cands, &interests).unwrap();
        assert_eq!(r.action, SceneAction::Talk);
        assert_eq!(r.target.as_deref(), Some("sally"));
    }

    #[test]
    fn heuristic_presence_ask_still_ask() {
        let (cands, interests) = hall_candidates();
        let r = scene_bind_heuristic("are there any kitties around?", &cands, &interests).unwrap();
        assert_eq!(r.action, SceneAction::Ask);
    }

    fn hall_with_kitty() -> (Vec<SceneCandidate>, Vec<SoftInterest>) {
        let mut interests = hall_candidates().1;
        interests.push(SoftInterest {
            id: "kitty".into(),
            kind: SoftInterestKind::Creature,
            label: "sleeping kitty by the fireplace".into(),
            r#ref: None,
        });
        let mut cands = hall_candidates().0;
        cands.insert(
            0,
            SceneCandidate {
                id: "kitty".into(),
                kind: SceneKind::Creature,
                label: "sleeping kitty by the fireplace".into(),
            },
        );
        (cands, interests)
    }

    #[test]
    fn bind_named_subject_kitty_not_sally() {
        let (cands, interests) = hall_with_kitty();
        let (id, kind) = bind_named_subject("talk to the kitty", &cands, &interests).unwrap();
        assert_eq!(id, "kitty");
        assert_eq!(kind, SceneKind::Creature);
    }

    #[test]
    fn reconcile_rewrites_person_swap_to_kitty() {
        let (cands, interests) = hall_with_kitty();
        let swapped = SceneBindResult {
            action: SceneAction::Talk,
            target: Some("sally".into()),
            confidence: 0.9,
        };
        let r = reconcile_scene_bind(swapped, "talk to the kitty", &cands, &interests);
        assert_eq!(r.target.as_deref(), Some("kitty"));
        assert_eq!(r.action, SceneAction::Talk);
    }

    #[test]
    fn accept_rewrites_kitty_line_away_from_sally() {
        let (cands, interests) = hall_with_kitty();
        let r = accept_scene_bind(
            r#"{"action":"talk","target":"sally","confidence":1}"#,
            &cands,
            &interests,
            "talk to the kitty",
        )
        .unwrap();
        assert_eq!(r.target.as_deref(), Some("kitty"));
    }

    #[tokio::test]
    async fn scene_bind_classify_uses_the_dialog_model() {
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
                    Ok(r#"{"action":"act","target":null,"confidence":0.9}"#.to_string())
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
                    Ok(r#"{"action":"talk","target":"sally","confidence":0.9}"#.to_string())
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
        let (candidates, interests) = hall_candidates();
        let bound = scene_bind_classify(&client, "press the panel", &candidates, &interests)
            .await
            .expect("dialog model reply");
        assert_eq!(bound.action, SceneAction::Act);
        assert_eq!(dialog_hits.load(Ordering::SeqCst), 1);
        assert_eq!(classify_hits.load(Ordering::SeqCst), 0);
    }
}
