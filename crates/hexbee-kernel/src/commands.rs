use hexbee_core::Config;
use hexbee_provider::{stored_predict, PredictRole};
use hexbee_store::{Campaign, StorePatch, TranscriptBeat};

use crate::gate::{CapabilityGate, GateDecision};
use crate::intent::Intent;
// use crate::intent::IntentKind;

#[derive(Debug, Clone)]
pub enum CommandResult {
    Message(String),
    /// Lock removed from the queue; caller must execute side effects (e.g. MCP).
    ApprovedLock(crate::gate::LockRequest),
    Save,
    Quit,
    Reset,
    NoOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRole {
    /// Classify / JSON (`HEXBEE_MODEL`).
    Json,
    /// Narration / speech (`HEXBEE_DIALOG_MODEL`).
    Dialog,
}

/// Which Ollama peer(s) a live `benchmark` should time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchScope {
    Both,
    Json,
    Dialog,
}

/// CLI request: unload → cold spin-up → warm rounds for configured peers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchRequest {
    pub scope: BenchScope,
    /// Warm inference rounds after the cold spin-up (1–10).
    pub warm_rounds: u8,
}

impl BenchRequest {
    pub const DEFAULT_WARM_ROUNDS: u8 = 3;

    pub fn clamp_rounds(n: u8) -> u8 {
        n.clamp(1, 10)
    }
}

#[derive(Debug, Clone)]
pub enum KernelCommand {
    Help,
    Options,
    /// `options model dialog|json <tag>`
    OptionsModel {
        role: ModelRole,
        tag: String,
    },
    /// `benchmark` / `bench` [json|dialog] [rounds]
    Benchmark(BenchRequest),
    Save,
    Load(String),
    Quit,
    Reset,
    Actor(String),
    Next,
    Undo,
    Reprompt,
    Approve(String),
    Deny(String),
    Grants,
    Locks,
    /// `mcp` / `mcp list`
    McpList,
    /// `mcp call <server> <tool> [json-args]`
    McpCall {
        server: String,
        tool: String,
        args_json: String,
    },
    Goal,
    Metrics,
    Dict,
    Debug,
    /// `view card <subject>` — dump PC or NPC/creature card fields (hex).
    ViewCard(String),
    Unknown(String),
}

impl KernelCommand {
    fn parse_mcp(input: &str) -> Self {
        let trimmed = input.trim();
        let rest = trimmed
            .strip_prefix("mcp")
            .or_else(|| trimmed.strip_prefix("MCP"))
            .unwrap_or("")
            .trim();
        if rest.is_empty() || rest.eq_ignore_ascii_case("list") {
            return Self::McpList;
        }
        let mut parts = rest.split_whitespace();
        let first = parts.next().unwrap_or("");
        if first.eq_ignore_ascii_case("call") {
            let server = parts.next().unwrap_or("").to_string();
            let tool = parts.next().unwrap_or("").to_string();
            let args_json = parts.collect::<Vec<_>>().join(" ");
            return Self::McpCall {
                server,
                tool,
                args_json,
            };
        }
        if first.eq_ignore_ascii_case("list") {
            return Self::McpList;
        }
        Self::Unknown(format!(
            "mcp: unknown subcommand. Use `mcp list` or `mcp call <server> <tool> [json]`"
        ))
    }

    fn parse_options(input: &str) -> Self {
        let trimmed = input.trim();
        let mut parts = trimmed.split_whitespace();
        let _ = parts.next(); // options
        match parts.next().map(|s| s.to_lowercase()).as_deref() {
            None => Self::Options,
            Some("model") => {
                let role_raw = parts.next().unwrap_or("").to_lowercase();
                // Preserve tag casing from the original line after the role token.
                let tag = {
                    let lower = trimmed.to_lowercase();
                    let needle = format!("options model {role_raw}");
                    lower
                        .find(&needle)
                        .map(|i| trimmed[i + needle.len()..].trim().to_string())
                        .unwrap_or_default()
                };
                let role = match role_raw.as_str() {
                    "dialog" | "narration" | "narrator" | "speech" => ModelRole::Dialog,
                    "json" | "classify" | "fast" => ModelRole::Json,
                    "" => {
                        return Self::Unknown(
                            "Usage: options model dialog <tag> | options model json <tag>".into(),
                        );
                    }
                    other => {
                        return Self::Unknown(format!(
                            "Unknown model role `{other}`. Use `dialog` or `json`."
                        ));
                    }
                };
                if tag.is_empty() {
                    return Self::Unknown(format!(
                        "Usage: options model {} <ollama-tag>",
                        match role {
                            ModelRole::Dialog => "dialog",
                            ModelRole::Json => "json",
                        }
                    ));
                }
                Self::OptionsModel { role, tag }
            }
            Some(other) => Self::Unknown(format!(
                "Unknown options subcommand `{other}`. Try `options` or `options model dialog <tag>`."
            )),
        }
    }

    fn parse_benchmark(input: &str) -> Self {
        let lower = input.trim().to_lowercase();
        let parts: Vec<&str> = lower.split_whitespace().collect();
        // Skip verb: benchmark | bench
        let rest = &parts[1..];
        let mut scope = BenchScope::Both;
        let mut rounds = BenchRequest::DEFAULT_WARM_ROUNDS;
        let mut i = 0;
        while i < rest.len() {
            match rest[i] {
                "json" | "classify" | "fast" => {
                    scope = BenchScope::Json;
                    i += 1;
                }
                "dialog" | "narration" | "narrator" | "speech" => {
                    scope = BenchScope::Dialog;
                    i += 1;
                }
                "both" | "all" => {
                    scope = BenchScope::Both;
                    i += 1;
                }
                tok => {
                    if let Ok(n) = tok.parse::<u8>() {
                        rounds = BenchRequest::clamp_rounds(n);
                        i += 1;
                    } else {
                        return Self::Unknown(format!(
                            "benchmark: unknown arg `{tok}`. Use `benchmark [json|dialog] [1-10]`."
                        ));
                    }
                }
            }
        }
        Self::Benchmark(BenchRequest { scope, warm_rounds: rounds })
    }

    pub fn parse(input: &str) -> Self {
        let lower = input.trim().to_lowercase();
        let parts: Vec<&str> = lower.split_whitespace().collect();
        match parts.first().map(|s| *s) {
            Some("help") | Some("?") => Self::Help,
            Some("options") => Self::parse_options(input),
            Some("benchmark") | Some("bench") => Self::parse_benchmark(input),
            Some("save") => Self::Save,
            Some("load") => Self::Load(input[4..].trim().to_string()),
            Some("quit") | Some("q") => Self::Quit,
            // Bare "exit" only — "exit the kitchen" is in-world, not quit.
            Some("exit") if parts.len() == 1 => Self::Quit,
            Some("reset") | Some("restart") => Self::Reset,
            Some("new") if parts.get(1) == Some(&"game") => Self::Reset,
            Some("actor") => Self::Actor(
                parts.get(1).map(|s| s.to_string()).unwrap_or_default(),
            ),
            Some("next") => Self::Next,
            Some("undo") => Self::Undo,
            Some("reprompt") => Self::Reprompt,
            Some("approve") => Self::Approve(
                parts.get(1).map(|s| s.to_string()).unwrap_or_default(),
            ),
            Some("deny") => Self::Deny(parts.get(1).map(|s| s.to_string()).unwrap_or_default()),
            Some("grants") => Self::Grants,
            Some("locks") => Self::Locks,
            Some("mcp") => Self::parse_mcp(input),
            Some("goal") => Self::Goal,
            Some("metrics") | Some("stats") => Self::Metrics,
            Some("dict") => Self::Dict,
            Some("debug") => Self::Debug,
            Some("view") if parts.get(1) == Some(&"card") => {
                let subject = input
                    .trim()
                    .split_whitespace()
                    .skip(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                Self::ViewCard(subject)
            }
            _ => Self::Unknown(input.to_string()),
        }
    }
}

/// Operator help: exact kernel commands + free-form play prompt.
pub fn operator_help_text() -> String {
    "\
📖 HexBee help

Deterministic commands (exact words — always handled by the kernel):
  help / ?       this screen
  options        show provider / models; `options model dialog|json <tag>`
  save           write campaign to disk
  load <path>    open a campaign folder (from the shell)
  actor <id>     hot-seat: speak as that sheet
  next           round-robin to the next controllable actor
  goal           print GM goals from the store
  grants / locks capability table / pending lock requests
  mcp / mcp list list configured MCP servers and tools
  mcp call <server> <tool> [json]  propose/call a tool (gated)
  approve <id>   release a pending lock (runs MCP if applicable)
  deny <id>      discard a pending lock
  metrics        counters
  benchmark      cold spin-up + warm latency (`bench [json|dialog] [1-10]`)
  dict           parser vocabulary (during play)
  view card <s>  dump traveler or NPC/creature card data (during play)
  debug          toggle organ routing trace on the feed
  reset          wipe progress (or: restart / new game)
  undo           last-snapshot stub
  reprompt       resubmit last organ call
  quit / exit    save-if-dirty and leave

Anything goes (in-world play):
  Say what you do in plain language. An interpreter maps your line into a
  fixed rules catalog — look around, talk, pay, fight, persuade, leave, and
  so on. Wrap an action in *asterisks* to force the action path. Put speech
  in \"quotes\" to force dialog. Wording can be inventive; inventing new
  mechanics cannot change the dice, inventory, or endings. Rust decides
  outcomes; the model only narrates.

  Examples:
    I glare at the goblin and call out his door tax scam
    tip Sally then ask about the cloaked patron
    go to storage and give the password
"
    .into()
}

fn model_predict_label(role: PredictRole, tag: &str) -> String {
    match stored_predict(role, tag) {
        Some(n) => format!(" (predict {n})"),
        None => String::new(),
    }
}

fn model_switch_budget_note(role: ModelRole, tag: &str) -> String {
    let pred = match role {
        ModelRole::Dialog => PredictRole::Dialog,
        ModelRole::Json => PredictRole::Json,
    };
    match stored_predict(pred, tag) {
        Some(n) => format!("  predict: {n} (cached)"),
        None => {
            "💡 New model — run `benchmark` (or `bench dialog`) to settle a predict budget for this machine."
                .into()
        }
    }
}

/// Status block for `options` (campaign fields optional when no session).
pub fn options_status_text(
    config: &Config,
    actor: Option<&str>,
    scene: Option<&str>,
    continue_budget: Option<u8>,
) -> String {
    let budget = continue_budget
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".into());
    let json_pred = model_predict_label(PredictRole::Json, &config.ollama_model);
    let dialog_pred = model_predict_label(PredictRole::Dialog, &config.ollama_dialog_model);
    format!(
        "\
⚙️ Options\n\
\n\
🔗 Provider\n\
  openai-compatible @ {url}\n\
\n\
🧠 Models\n\
  ⚡ Fast JSON (classify): {json}{json_pred}\n\
  🪶 Narration & speech: {dialog}{dialog_pred}\n\
\n\
🎭 Session\n\
  Actor: {actor}\n\
  Scene: {scene}\n\
  Continue budget: {budget}\n\
\n\
✏️ Change models\n\
  `options model dialog <tag>`\n\
  `options model json <tag>`\n\
  After a new tag, run `benchmark` (or `bench dialog`) to settle predict budgets.\n\
\n\
📁 Prefs\n\
  {prefs}\n\
\n\
🃏 Play tips\n\
  Table: `table pve` or `table pvp` (antagonists fog every handoff)\n\
  Scenarios: `play rpg` → New / Continue / Load / Options\n\
  Parser: `dict` during play for aliases the hex hears\n\
  Runtime: `alias add <word> <kind>.<id>` (existing ids only)",
        url = config.ollama_base_url,
        json = config.ollama_model,
        dialog = config.ollama_dialog_model,
        json_pred = json_pred,
        dialog_pred = dialog_pred,
        actor = actor.unwrap_or("(none)"),
        scene = scene.unwrap_or("(none)"),
        budget = budget,
        prefs = hexbee_core::resolve_config_path().display(),
    )
}

/// Apply `options model …` to config and persist user prefs.
pub fn apply_options_model(config: &mut Config, role: ModelRole, tag: &str) -> CommandResult {
    let tag = tag.trim();
    if tag.is_empty() {
        return CommandResult::Message("Model tag must be non-empty.".into());
    }
    match role {
        ModelRole::Dialog => config.ollama_dialog_model = tag.to_string(),
        ModelRole::Json => config.ollama_model = tag.to_string(),
    }
    let persist = match config.save_user_prefs() {
        Ok(()) => format!("💾 Saved to {}.", hexbee_core::resolve_config_path().display()),
        Err(e) => format!("⚠️ Runtime updated; prefs file not saved ({e})."),
    };
    let tip = model_switch_budget_note(role, tag);
    CommandResult::Message(format!(
        "🤖 Models set\n  ⚡ Fast JSON: {}\n  🪶 Narration & speech: {}\n  {persist}\n  🔄 Reloading Ollama peers…\n{tip}",
        config.ollama_model, config.ollama_dialog_model
    ))
}

pub fn handle_kernel_command(
    cmd: KernelCommand,
    campaign: &mut Campaign,
    gate: &mut CapabilityGate,
    config: &mut Config,
) -> CommandResult {
    match cmd {
        KernelCommand::Help => CommandResult::Message(operator_help_text()),
        KernelCommand::Options => CommandResult::Message(options_status_text(
            config,
            Some(campaign.state.current_actor.as_str()),
            Some(campaign.state.current_scene.as_str()),
            Some(campaign.state.continue_budget),
        )),
        KernelCommand::OptionsModel { role, tag } => apply_options_model(config, role, &tag),
        KernelCommand::Save => {
            if let Err(e) = campaign.save() {
                CommandResult::Message(format!("Save failed: {e}"))
            } else {
                CommandResult::Message("💾 Campaign saved.".into())
            }
        }
        KernelCommand::Load(path) => {
            if path.is_empty() {
                CommandResult::Message("Usage: load <campaign-path>".into())
            } else {
                CommandResult::Message(format!("Use shell `load {path}` to open a campaign folder."))
            }
        }
        KernelCommand::Quit => CommandResult::Quit,
        KernelCommand::Reset => {
            campaign.reset_progress();
            if let Err(e) = campaign.save() {
                CommandResult::Message(format!("Reset failed to save: {e}"))
            } else {
                CommandResult::Reset
            }
        }
        KernelCommand::Actor(id) => {
            if id.is_empty() {
                let list: Vec<_> = campaign
                    .controllable_actors()
                    .iter()
                    .map(|a| a.id.as_str())
                    .collect();
                CommandResult::Message(format!(
                    "Controllable actors: {}",
                    list.join(", ")
                ))
            } else if campaign.actors.contains_key(&id) {
                campaign.state.current_actor = id.clone();
                campaign.dirty = true;
                CommandResult::Message(format!("🎭 Now playing as `{id}`."))
            } else {
                CommandResult::Message(format!("Unknown actor `{id}`."))
            }
        }
        KernelCommand::Next => {
            if let Some(next) = campaign.next_actor_id() {
                campaign.state.current_actor = next.clone();
                campaign.dirty = true;
                CommandResult::Message(format!("🎭 Now playing as `{next}`."))
            } else {
                CommandResult::Message("No controllable actors.".into())
            }
        }
        KernelCommand::Undo => {
            let snap = campaign.root.join("snapshots/last.json");
            if snap.exists() {
                CommandResult::Message(
                    "↩️ Undo restores last snapshot on next load (full undo in Stage 1.5)."
                        .into(),
                )
            } else {
                CommandResult::Message("No snapshot available.".into())
            }
        }
        KernelCommand::Reprompt => {
            CommandResult::Message("🔁 Reprompt: resubmit last organ call (bounded retries).".into())
        }
        KernelCommand::Approve(id) => {
            if id.is_empty() {
                return CommandResult::Message("Usage: approve <lock-id>".into());
            }
            match gate.locks.approve(&id) {
                Some(req) => CommandResult::ApprovedLock(req),
                None => CommandResult::Message(format!("No pending lock `{id}`.")),
            }
        }
        KernelCommand::Deny(id) => {
            if id.is_empty() {
                CommandResult::Message("Usage: deny <lock-id>".into())
            } else if gate.locks.deny(&id) {
                CommandResult::Message(format!("Denied lock `{id}`."))
            } else {
                CommandResult::Message(format!("No pending lock `{id}`."))
            }
        }
        KernelCommand::Grants => CommandResult::Message(gate.grants_display()),
        KernelCommand::Locks => {
            if gate.locks.pending.is_empty() {
                CommandResult::Message("No pending lock requests.".into())
            } else {
                let lines: Vec<_> = gate
                    .locks
                    .pending
                    .iter()
                    .map(|l| format!("  {} — {} {:?}", l.id, l.capability, l.payload))
                    .collect();
                CommandResult::Message(format!("Pending locks:\n{}", lines.join("\n")))
            }
        }
        KernelCommand::McpList | KernelCommand::McpCall { .. } => {
            // Handled in Kernel::run_command (needs MCP backend).
            CommandResult::NoOp
        }
        KernelCommand::Goal => {
            let mut lines = vec!["📜 Goals:".to_string()];
            for g in &campaign.goals.goals {
                lines.push(format!("  • {} — {}", g.id, g.description));
            }
            CommandResult::Message(lines.join("\n"))
        }
        KernelCommand::Metrics => CommandResult::Message(
            hexbee_core::metrics_snapshot().render_text(),
        ),
        KernelCommand::Dict => CommandResult::Message(
            "📚 No active hex lexicon. Type `dict` during play.".into(),
        ),
        KernelCommand::ViewCard(_) => CommandResult::Message(
            "No active hex. Type `view card <subject>` during play.".into(),
        ),
        KernelCommand::Debug => CommandResult::NoOp,
        KernelCommand::Benchmark(_) => CommandResult::NoOp,
        KernelCommand::Unknown(s) => CommandResult::Message(format!("Unknown command: {s}")),
    }
}

pub fn commit_beat(
    campaign: &mut Campaign,
    gate: &CapabilityGate,
    intent: &Intent,
    patches: &[StorePatch],
    narration: Option<String>,
    organ_trace: Vec<String>,
) -> Result<(), String> {
    match gate.check_patches(patches) {
        GateDecision::Allow => {}
        GateDecision::Deny(reason) => return Err(reason),
        GateDecision::Lock(_) => return Err("effect requires lock approval".into()),
    }
    let writable = gate.writable_paths();
    campaign
        .apply_patches(patches, &writable)
        .map_err(|e| e.to_string())?;
    campaign.append_transcript(TranscriptBeat {
        actor_id: intent.actor_id.clone(),
        intent_kind: intent.kind.as_str().into(),
        raw: intent.raw.clone(),
        narration,
        organ_trace,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_options_model_dialog_and_json() {
        match KernelCommand::parse("options model dialog qwen3.5:2b") {
            KernelCommand::OptionsModel {
                role: ModelRole::Dialog,
                tag,
            } => assert_eq!(tag, "qwen3.5:2b"),
            other => panic!("expected OptionsModel dialog, got {other:?}"),
        }
        match KernelCommand::parse("options model json phi4-mini") {
            KernelCommand::OptionsModel {
                role: ModelRole::Json,
                tag,
            } => assert_eq!(tag, "phi4-mini"),
            other => panic!("expected OptionsModel json, got {other:?}"),
        }
        match KernelCommand::parse("options model classify tiny") {
            KernelCommand::OptionsModel {
                role: ModelRole::Json,
                tag,
            } => assert_eq!(tag, "tiny"),
            other => panic!("expected classify alias, got {other:?}"),
        }
        assert!(matches!(
            KernelCommand::parse("options"),
            KernelCommand::Options
        ));
    }

    #[test]
    fn parse_benchmark_scope_and_rounds() {
        match KernelCommand::parse("benchmark") {
            KernelCommand::Benchmark(r) => {
                assert_eq!(r.scope, BenchScope::Both);
                assert_eq!(r.warm_rounds, 3);
            }
            other => panic!("got {other:?}"),
        }
        match KernelCommand::parse("bench dialog 5") {
            KernelCommand::Benchmark(r) => {
                assert_eq!(r.scope, BenchScope::Dialog);
                assert_eq!(r.warm_rounds, 5);
            }
            other => panic!("got {other:?}"),
        }
        match KernelCommand::parse("benchmark json 1") {
            KernelCommand::Benchmark(r) => {
                assert_eq!(r.scope, BenchScope::Json);
                assert_eq!(r.warm_rounds, 1);
            }
            other => panic!("got {other:?}"),
        }
        match KernelCommand::parse("benchmark 99") {
            KernelCommand::Benchmark(r) => assert_eq!(r.warm_rounds, 10),
            other => panic!("got {other:?}"),
        }
        assert!(matches!(
            KernelCommand::parse("benchmark nope"),
            KernelCommand::Unknown(_)
        ));
    }

    #[test]
    fn apply_options_model_updates_and_persists() {
        let dir = std::env::temp_dir().join(format!(
            "hexbee-options-model-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::env::set_var("HEXBEE_CONFIG", &path);

        let mut cfg = Config::builtin();
        let msg = apply_options_model(&mut cfg, ModelRole::Dialog, "qwen3.5:4b");
        let CommandResult::Message(text) = msg else {
            panic!("expected Message");
        };
        assert_eq!(cfg.ollama_dialog_model, "qwen3.5:4b");
        assert_eq!(cfg.ollama_model, "phi4-mini");
        let loaded = hexbee_core::load_user_config_at(&path);
        assert_eq!(loaded.ollama_dialog_model.as_deref(), Some("qwen3.5:4b"));
        // Fresh tag → recommend benchmark (no cached predict).
        assert!(
            text.contains("benchmark") || text.contains("predict:"),
            "{text}"
        );

        std::env::remove_var("HEXBEE_CONFIG");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_switch_tips_benchmark_when_uncached() {
        let note = model_switch_budget_note(ModelRole::Dialog, "totally-unknown-model-xyz");
        assert!(note.contains("benchmark"), "{note}");
    }

    #[test]
    fn options_mentions_benchmark_after_model_change() {
        let text = options_status_text(&Config::builtin(), None, None, None);
        assert!(text.contains("benchmark"), "{text}");
    }
}
