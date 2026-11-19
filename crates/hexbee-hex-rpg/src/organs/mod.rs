// Scaffold organs — Director/Actor/Judge/Narrator helpers exist; live path uses purpose + dialogue.
mod actor;
pub mod director;
mod judge;
// mod narrator;

mod gm;
mod purpose;
pub mod scene_bind;

pub use gm::GmOrgan;
pub use purpose::{purpose_classify, purpose_heuristic, PurposeResult};
pub use scene_bind::{
    bind_named_subject, build_scene_candidates, interests_at, is_presence_survey, scene_bind,
    SceneAction, SceneBindResult, SceneCandidate, SceneKind,
};

pub mod interpret;
pub use interpret::{
    heuristic_interpret_plan, wants_abandon_grounds, wants_leave_command, ActionPlan, ActionTag,
};
pub mod dialogue;
pub use dialogue::{
    generate_npc_line, generate_player_line, generate_scene_narration, generate_scene_transition,
    template_player_line, template_scene_transition, ActionNarrationRequest, DialogueRequest,
    PlayerSpeechRequest, SceneRequest, SceneTransitionRequest,
};
pub mod paint;
pub use paint::{paint_committed_action, paint_committed_action_blocking};
pub mod cast;
pub mod competency;
pub use cast::{
    authored_player_speech, finalize_npc_line_with_prior, format_narrator_line, format_npc_display,
    format_player_display, generate_ambient_cast, npc_display_icon, parse_staged_line,
    propose_soft_detail, speech_to_npc, split_player_line, PlayerLineParts,
};
