//! What routing decided before any handler runs.

use crate::clarify::ClarifyNeed;
use crate::organs::PurposeResult;

/// Result of [`crate::turn::route_line`]. The caller owns display and pending-clarify state.
#[derive(Debug, Clone)]
pub enum RouteOutcome {
    /// Kernel reply for this line (opaque command, multi-move, directed miss, …).
    Store(String),
    /// Ask the player before touching the store. Callers build the prompt with
    /// [`crate::clarify::prompt_for`] against their own world view.
    Clarify(ClarifyNeed),
    /// Unmatched chatter — flavor talk, optional target ids.
    FlavorTalk(Vec<String>),
    /// Routed purpose for the adventure to dispatch.
    Purpose(PurposeResult),
}

/// Feed lines for operator `debug` (🔧). Adventures prepend these; the kernel gates display.
pub fn route_debug_lines(outcome: &RouteOutcome) -> Vec<String> {
    match outcome {
        RouteOutcome::Purpose(purpose) => {
            let mode = purpose.mode;
            let targets = purpose.targets.join(",");
            let hint = purpose
                .action_hint
                .as_deref()
                .filter(|h| !h.is_empty())
                .map(|h| format!(" hint={h}"))
                .unwrap_or_default();
            vec![format!("🔧 Purpose {mode:?} targets=[{targets}]{hint}")]
        }
        RouteOutcome::Clarify(_) => vec!["🔧 Clarify gate".into()],
        RouteOutcome::FlavorTalk(_) => vec!["🔧 Flavor talk".into()],
        RouteOutcome::Store(_) => vec!["🔧 Route store".into()],
    }
}

/// Strip the wrench prefix for transcript / HexOutput.organ_trace.
pub fn organ_trace_from_debug_lines(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter_map(|l| {
            let t = l.trim_start();
            t.strip_prefix('🔧')
                .map(|rest| rest.trim_start().to_string())
                .filter(|s| !s.is_empty())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::TurnMode;

    #[test]
    fn purpose_debug_includes_mode_targets_hint() {
        let outcome = RouteOutcome::Purpose(PurposeResult {
            mode: TurnMode::Act,
            targets: vec!["Hall".into()],
            summary: None,
            action_hint: Some("go".into()),
            social_act: false,
            confidence: Some(1.0),
        });
        let lines = route_debug_lines(&outcome);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with('🔧'));
        assert!(lines[0].contains("Purpose Act"));
        assert!(lines[0].contains("targets=[Hall]"));
        assert!(lines[0].contains("hint=go"));
        assert_eq!(
            organ_trace_from_debug_lines(&lines),
            vec!["Purpose Act targets=[Hall] hint=go".to_string()]
        );
    }
}
