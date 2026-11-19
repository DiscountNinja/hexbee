//! Mode → handler family. Adapters own the handlers; the match lives here once.

use crate::organs::PurposeResult;
use crate::rules::TurnMode;

/// Which handler family a routed purpose belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnDispatch {
    Talk,
    Query,
    Act,
    /// Look / survey — adapters usually run Act with `action_hint = look`.
    Observe,
    /// Refusal — the organ could not say what the line means.
    Ambiguous,
}

pub fn dispatch_for(purpose: &PurposeResult) -> TurnDispatch {
    match purpose.mode {
        TurnMode::Talk => TurnDispatch::Talk,
        TurnMode::Query => TurnDispatch::Query,
        TurnMode::Act => TurnDispatch::Act,
        TurnMode::Observe => TurnDispatch::Observe,
        TurnMode::Ambiguous => TurnDispatch::Ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn purpose(mode: TurnMode) -> PurposeResult {
        PurposeResult {
            mode,
            targets: vec![],
            summary: None,
            action_hint: None,
            social_act: false,
            confidence: None,
        }
    }

    #[test]
    fn maps_every_mode() {
        assert_eq!(dispatch_for(&purpose(TurnMode::Talk)), TurnDispatch::Talk);
        assert_eq!(dispatch_for(&purpose(TurnMode::Query)), TurnDispatch::Query);
        assert_eq!(dispatch_for(&purpose(TurnMode::Act)), TurnDispatch::Act);
        assert_eq!(dispatch_for(&purpose(TurnMode::Observe)), TurnDispatch::Observe);
        assert_eq!(
            dispatch_for(&purpose(TurnMode::Ambiguous)),
            TurnDispatch::Ambiguous
        );
    }
}
