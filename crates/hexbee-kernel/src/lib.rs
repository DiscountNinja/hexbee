//! HexBee kernel — interpreter, router, capability gate, commands.

mod check;
mod commands;
mod error;
mod gate;
mod hex;
mod interpreter;
mod intent;
mod invoke;
mod kernel;
mod terminal;
mod validator;

pub use check::{CheckOutcome, CheckRequest};
pub use commands::{
    apply_options_model, operator_help_text, options_status_text, BenchRequest, BenchScope,
    CommandResult, KernelCommand, ModelRole,
};
pub use error::{KernelError, Result};
pub use gate::{CapabilityGate, GateDecision, LockQueue, LockRequest};
pub use hex::{HexContext, HexModule, HexOutput, HexResult};
pub use interpreter::{classify_line, interpret_with_llm, looks_like_games_inquiry, shell_route, ShellRoute};
pub use intent::{Intent, IntentKind};
pub use invoke::{
    format_mcp_list, invoke_capability, is_mcp_capability, mcp_call_request, InvokeResult,
};
pub use kernel::{Kernel, ScenarioBoot};
pub use terminal::{term_height, term_width, FrameLayout};
pub use validator::Validator;

pub use hexbee_core::{Config, MetricsSnapshot, metrics_snapshot};
