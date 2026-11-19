//! Commit-then-paint: shared narrator after a rules-resolved beat.
//!
//! Adventures build [`ActionNarrationRequest`] with locked machine facts; this
//! helper only paints. No WorldState, soft merge, or pack ids.

use hexbee_provider::LlmClient;

use crate::soft_play::PaintedNotice;

use super::cast::format_narrator_line;
use super::dialogue::{generate_action_narration, ActionNarrationRequest};

/// Narrate one committed beat. Returns (narrator-prefixed line, soft noticed fixtures).
///
/// Offline / no LLM → formatted fallback and empty noticed.
/// The model must honor `locked_outcome` and must not grant loot, victory, or
/// posture the program did not already set.
pub async fn paint_committed_action(
    llm: Option<&dyn LlmClient>,
    req: &ActionNarrationRequest,
) -> (String, Vec<PaintedNotice>) {
    let (raw, noticed) = if let Some(client) = llm {
        let paint = generate_action_narration(client, req).await;
        (paint.line, paint.noticed)
    } else {
        (req.fallback.clone(), Vec::new())
    };
    let raw = if raw.trim().is_empty() {
        req.fallback.clone()
    } else {
        raw
    };
    (format_narrator_line(&raw), noticed)
}

/// Sync helper for adventure modules that already use `block_in_place`.
pub fn paint_committed_action_blocking(
    llm: Option<&dyn LlmClient>,
    req: &ActionNarrationRequest,
) -> (String, Vec<PaintedNotice>) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| {
            handle.block_on(paint_committed_action(llm, req))
        }),
        Err(_) => (format_narrator_line(&req.fallback), Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(fallback: &str) -> ActionNarrationRequest {
        ActionNarrationRequest {
            action_card: "go Hall".into(),
            locked_outcome: vec!["success=true".into(), "dest=Hall".into()],
            location: "Hall".into(),
            visible_cards: vec![],
            visible_facts: vec![],
            player_line: Some("go Hall".into()),
            fallback: fallback.into(),
            memory: String::new(),
            player_name: "Dewrik".into(),
            setting: "A grim citadel.".into(),
            player_card: String::new(),
        }
    }

    #[tokio::test]
    async fn offline_uses_fallback() {
        let (out, noticed) = paint_committed_action(None, &req("You go to Hall.")).await;
        assert!(out.contains("You go to Hall."));
        assert!(out.contains('🪶'));
        assert!(noticed.is_empty());
    }

    #[test]
    fn blocking_offline_fallback() {
        let (out, _) = paint_committed_action_blocking(None, &req("Stealth fails."));
        assert!(out.contains("Stealth fails."));
    }

    #[tokio::test]
    async fn stub_llm_paints_once() {
        use hexbee_provider::FakeLlm;
        let llm = FakeLlm::new([
            r#"{"line":"Stone halls swallow your steps toward Hall.","noticed":[]}"#,
        ]);
        let (out, noticed) = paint_committed_action(Some(&llm), &req("You go to Hall.")).await;
        assert!(
            out.contains("Stone halls swallow your steps toward Hall."),
            "{out}"
        );
        assert!(out.contains('🪶'), "{out}");
        assert!(noticed.is_empty());
        // Queue emptied — second paint falls back (exactly one stub reply used).
        let (again, _) = paint_committed_action(Some(&llm), &req("You go to Hall.")).await;
        assert!(again.contains("You go to Hall."), "{again}");
    }
}
