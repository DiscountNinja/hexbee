//! What an adventure supplies so the shared router can run.

use hexbee_provider::LlmClient;
use hexbee_store::SoftInterest;

use crate::lexicon::LexiconRoute;
use crate::organs::{PurposeResult, SceneCandidate};

/// Adventure view for [`crate::turn::route_line`]. Read-only except [`PlayAdapter::prepare_scene_bind`].
#[allow(async_fn_in_trait)]
pub trait PlayAdapter {
    /// Lexicon / slang normalization of the raw player line.
    fn normalize(&self, input: &str) -> String;

    /// Pattern rules on the normalized line.
    fn rule_hits(&self, normalized: &str) -> Option<PurposeResult>;

    /// True when the normalized line names the `command.dict` entry.
    fn lexicon_dict_hit(&self, normalized: &str) -> bool;

    /// Lexicon hit count for unmatched-chatter checks.
    fn lexicon_hit_count(&self, normalized: &str) -> usize;

    /// Full lexicon route (clarify, social talk, …). Adventures without a lexicon return `None`.
    fn lexicon_route(&self, _input: &str) -> Option<LexiconRoute> {
        None
    }

    /// Directed action at something that is not here: the kernel miss line, if any.
    fn missing_entity_line(&self, _normalized: &str) -> Option<String> {
        None
    }

    /// Hook run before SceneBind (e.g. author the soft scene for this place).
    async fn prepare_scene_bind(&mut self, _llm: Option<&dyn LlmClient>) {}

    /// Closed candidate list for SceneBind.
    fn scene_candidates(&self) -> Vec<SceneCandidate>;

    /// Soft interests in the room, for bind hints.
    fn scene_interests(&self) -> Vec<SoftInterest> {
        Vec::new()
    }

    /// Who is here, one line for the purpose classifier.
    fn present_summary(&self) -> String;

    /// Recent beats, one line for the purpose classifier.
    fn memory_line(&self) -> String;

    /// Place name for the purpose classifier.
    fn location_label(&self) -> String;
}
