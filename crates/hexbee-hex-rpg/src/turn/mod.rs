//! Shared play-turn loop: route a player line to a purpose, clarify gate, or store reply.
//!
//! Adventures (tavern, Blackfall, …) implement [`PlayAdapter`] and hand it to [`route_line`].
//! The program owns routing order and legality; models only classify and paint.

mod adapter;
mod beat;
mod candidates;
mod dispatch;
mod outcome;
mod route;

pub use adapter::PlayAdapter;
pub use beat::CommittedBeat;
pub use candidates::candidates_from_presence;
pub use dispatch::{dispatch_for, TurnDispatch};
pub use outcome::{organ_trace_from_debug_lines, route_debug_lines, RouteOutcome};
pub use route::{
    purpose_from_player_mark, purpose_from_scene_bind, route_line, should_scene_bind_fill,
};
