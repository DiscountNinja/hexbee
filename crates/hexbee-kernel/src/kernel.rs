use std::sync::Arc;

use hexbee_core::Config;
use hexbee_mcp::McpBackend;
use hexbee_provider::{LlmClient, LlmStatus};
use hexbee_store::{Campaign, WorldFileKind};
use tracing::{info, warn};

use crate::commands::{
    apply_options_model, commit_beat, handle_kernel_command, options_status_text, BenchRequest,
    CommandResult, KernelCommand,
};
use crate::gate::{CapabilityGate, LockRequest};
use crate::hex::{HexModule, HexOutput};
use crate::intent::{Intent, IntentKind};
use crate::interpreter::{classify_line, shell_route, ShellRoute};
use crate::invoke::{format_mcp_list, invoke_capability, mcp_call_request, InvokeResult};
use crate::{KernelError, Result};

pub struct TurnOutput {
    pub lines: Vec<String>,
    pub quit: bool,
    pub ended: bool,
    /// Campaign progress was wiped; rebuild UI / hex in-memory state.
    pub reset: bool,
    /// Clear the feed and wait for space before the next seat sees the board.
    pub fog_gate: bool,
    /// CLI should run a live LLM cold/warm benchmark after this turn.
    pub llm_bench: Option<BenchRequest>,
}

/// Result of a scenario-menu pick that the CLI should boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioBoot {
    Continue,
    New,
    /// Scanned adventure pack (`id` matches a HexModule, e.g. `blackfall`).
    Pack {
        id: String,
        path: std::path::PathBuf,
        fresh: bool,
    },
}

impl Default for TurnOutput {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            quit: false,
            ended: false,
            reset: false,
            fog_gate: false,
            llm_bench: None,
        }
    }
}

impl TurnOutput {
    fn with_bench(req: BenchRequest) -> Self {
        Self {
            lines: vec!["⏱ Benchmark queued — timing cold spin-up and warm runs…".into()],
            llm_bench: Some(req),
            ..Self::default()
        }
    }
}

pub struct Kernel {
    pub config: Config,
    pub campaign: Option<Campaign>,
    pub gate: Option<CapabilityGate>,
    pub hex: Option<Box<dyn HexModule>>,
    /// Optional MCP backend (user-configured servers). Tool calls still go through the gate.
    mcp: Option<Arc<dyn McpBackend>>,
    /// Last known LLM reachability (refreshed via [`Self::refresh_ai_status`]).
    ai_status: LlmStatus,
    /// Shell waiting for New / Continue / Load after Play RPG.
    awaiting_scenario_menu: bool,
    /// Last scan of `adventures/` for the scenario menu.
    scenario_adventures: Vec<hexbee_store::AdventureRef>,
    /// Operator feed: organ routing traces (🔧). Off until `debug`.
    debug_feed: bool,
}

impl Kernel {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            campaign: None,
            gate: None,
            hex: None,
            mcp: None,
            ai_status: LlmStatus::Offline {
                detail: "not probed yet".into(),
            },
            awaiting_scenario_menu: false,
            scenario_adventures: Vec::new(),
            debug_feed: false,
        }
    }

    /// Attach a program-owned MCP registry (or fake). Replaces any previous backend.
    pub fn set_mcp(&mut self, mcp: Option<Arc<dyn McpBackend>>) {
        self.mcp = mcp;
    }

    pub fn mcp(&self) -> Option<&dyn McpBackend> {
        self.mcp.as_deref()
    }

    /// Drop organ traces unless the operator turned `debug` on.
    /// Clarify questions (❓) stay either way.
    fn visible_feed_lines(&self, lines: Vec<String>) -> Vec<String> {
        if self.debug_feed {
            return lines;
        }
        lines
            .into_iter()
            .filter(|l| !l.trim_start().starts_with('🔧'))
            .collect()
    }

    pub fn awaiting_scenario_menu(&self) -> bool {
        self.awaiting_scenario_menu
    }

    /// Refresh `adventures/` scan used by the scenario menu.
    pub fn refresh_scenario_adventures(&mut self) {
        self.refresh_scenario_adventures_from(hexbee_store::default_adventures_dir());
    }

    /// Scan a specific adventures directory (tests / custom roots).
    pub fn refresh_scenario_adventures_from(&mut self, dir: impl AsRef<std::path::Path>) {
        self.scenario_adventures = hexbee_store::discover_adventures(dir);
    }

    pub fn scenario_adventures(&self) -> &[hexbee_store::AdventureRef] {
        &self.scenario_adventures
    }

    /// Build RPG scenario menu (bundled tavern + scanned packs).
    pub fn scenario_menu_lines(&mut self) -> Vec<String> {
        self.refresh_scenario_adventures();
        self.scenario_menu_lines_cached()
    }

    /// Format the menu from the last scan (no directory refresh).
    pub fn scenario_menu_lines_cached(&self) -> Vec<String> {
        let mut lines = vec![
            "📜 RPG scenarios".into(),
            "  1) Continue — resume the bundled tavern save".into(),
            "  2) New — fresh Tavern (playable)".into(),
        ];
        let mut n = 3usize;
        for adv in &self.scenario_adventures {
            if adv.id == "tavern" {
                continue;
            }
            let tag = if Self::pack_is_playable(&adv.id) {
                "playable"
            } else {
                "listed (not playable yet)"
            };
            lines.push(format!("  {n}) {} [{}] — {tag}", adv.name, adv.id));
            n += 1;
        }
        lines.push(format!("  {n}) Load — type: load <campaign-path>"));
        n += 1;
        lines.push(format!("  {n}) Options — type: options"));
        lines.push(
            "Reply with continue, new, a number, play tavern, play blackfall, or load <path>."
                .into(),
        );
        lines.push(
            "Template: copy adventures/_blank (folders starting with _ are skipped)."
                .into(),
        );
        lines
    }

    fn pack_is_playable(id: &str) -> bool {
        matches!(id, "blackfall")
    }

    /// Scanned packs after Continue/New (excludes bundled `tavern` id).
    fn listed_scenario_adventures(&self) -> Vec<&hexbee_store::AdventureRef> {
        self.scenario_adventures
            .iter()
            .filter(|a| a.id != "tavern")
            .collect()
    }

    fn scenario_load_index(&self) -> usize {
        3 + self.listed_scenario_adventures().len()
    }

    fn scenario_options_index(&self) -> usize {
        self.scenario_load_index() + 1
    }

    /// Pack intro prose from the active campaign (empty if none).
    pub fn campaign_intro(&self) -> String {
        self.campaign
            .as_ref()
            .map(|c| c.intro_md.trim().to_string())
            .unwrap_or_default()
    }

    /// Briefing for New-game paging (hex fallback when pack file empty).
    pub fn session_intro_prose(&self) -> String {
        self.hex
            .as_ref()
            .map(|h| h.intro_prose())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.campaign_intro())
    }

    pub fn mark_intro_shown(&mut self) {
        if let Some(hex) = self.hex.as_mut() {
            hex.mark_intro_shown();
        }
    }

    /// Pack victory outro when the hex ended in victory.
    pub fn campaign_victory_outro(&self) -> Option<String> {
        let ended_victory = self
            .hex
            .as_ref()
            .is_some_and(|h| h.is_over() && h.victory_ended());
        if !ended_victory {
            return None;
        }
        let from_pack = self
            .campaign
            .as_ref()
            .map(|c| c.outro_md.trim().to_string())
            .filter(|s| !s.is_empty());
        from_pack.or_else(|| {
            self.hex
                .as_ref()
                .map(|h| h.victory_outro_text())
                .filter(|s| !s.is_empty())
        })
    }

    /// CLI helper after a menu pick that starts a hex.
    /// Listed-but-unplayable numbers stay for [`Self::resolve_scenario_menu`].
    pub fn consume_scenario_boot(&mut self, lower: &str) -> Option<ScenarioBoot> {
        if !self.awaiting_scenario_menu {
            return None;
        }
        let choice = lower.trim();
        match choice {
            "1" | "continue" | "c" => {
                self.awaiting_scenario_menu = false;
                Some(ScenarioBoot::Continue)
            }
            "2" | "new" | "n" | "new tavern" | "play tavern" => {
                self.awaiting_scenario_menu = false;
                Some(ScenarioBoot::New)
            }
            "play blackfall" | "new blackfall" | "blackfall" => {
                self.refresh_scenario_adventures();
                if let Some(adv) = self.scenario_adventures.iter().find(|a| a.id == "blackfall")
                {
                    let path = adv.path.clone();
                    self.awaiting_scenario_menu = false;
                    return Some(ScenarioBoot::Pack {
                        id: "blackfall".into(),
                        path,
                        fresh: true,
                    });
                }
                None
            }
            _ => {
                if let Ok(n) = choice.parse::<usize>() {
                    let listed = self.listed_scenario_adventures();
                    if n >= 3 && n < 3 + listed.len() {
                        let adv = listed[n - 3];
                        if Self::pack_is_playable(&adv.id) {
                            let boot = ScenarioBoot::Pack {
                                id: adv.id.clone(),
                                path: adv.path.clone(),
                                fresh: true,
                            };
                            self.awaiting_scenario_menu = false;
                            return Some(boot);
                        }
                    }
                }
                None
            }
        }
    }

    /// Probe the provider and store whether a model is connected and usable.
    pub fn refresh_ai_status(&mut self, llm: Option<&dyn LlmClient>) {
        self.ai_status = match llm {
            None => LlmStatus::Offline {
                detail: "no llm client".into(),
            },
            Some(client) => block_on_llm_probe(client),
        };
        match &self.ai_status {
            LlmStatus::Online { model, running } => {
                info!(%model, running = ?running, "ai online")
            }
            LlmStatus::Offline { detail } => warn!(%detail, "ai offline"),
        }
    }

    pub fn ai_status(&self) -> &LlmStatus {
        &self.ai_status
    }

    pub fn ai_online(&self) -> bool {
        self.ai_status.is_online()
    }

    /// Framed board title: `base` plus ` <ai offline>` when the model is unreachable.
    pub fn board_title(&self, base: &str) -> String {
        format!("{base}{}", self.ai_status.title_suffix())
    }

    /// Framed play title: pack display name when a campaign is loaded, else `base`.
    pub fn play_board_title(&self, base: &str) -> String {
        let name = self
            .campaign
            .as_ref()
            .map(|c| c.config.name.trim())
            .filter(|n| !n.is_empty())
            .unwrap_or(base);
        self.board_title(name)
    }

    /// Pass through `llm` only while the last probe reported online.
    pub fn llm_if_online<'a>(&self, llm: Option<&'a dyn LlmClient>) -> Option<&'a dyn LlmClient> {
        if self.ai_online() {
            llm
        } else {
            None
        }
    }

    pub fn has_active_hex(&self) -> bool {
        self.hex.is_some()
    }

    pub fn hex_id(&self) -> Option<&str> {
        self.hex.as_ref().map(|h| h.id())
    }

    pub fn start_hex(
        &mut self,
        hex: Box<dyn HexModule>,
        campaign: Campaign,
    ) -> Result<()> {
        let gate = CapabilityGate::new(campaign.config.clone());
        self.campaign = Some(campaign);
        self.gate = Some(gate);
        self.hex = Some(hex);
        info!(hex = self.hex_id(), "hex session started");
        Ok(())
    }

    pub fn load_campaign(&mut self, path: &str, hex: Box<dyn HexModule>) -> Result<()> {
        let campaign = Campaign::load(path)?;
        self.start_hex(hex, campaign)
    }

    pub fn run_turn(&mut self, input: &str, llm: Option<&dyn LlmClient>) -> Result<TurnOutput> {
        self.refresh_ai_status(llm);
        let llm = self.llm_if_online(llm);
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Ok(TurnOutput {
                lines: vec![],
                quit: false,
                ended: false,
                reset: false,
            fog_gate: false,
            llm_bench: None,
        });
        }

        // Shell-level routing when no hex active.
        if self.hex.is_none() {
            return self.run_shell_turn(trimmed, llm);
        }

        let actor = self
            .campaign
            .as_ref()
            .map(|c| c.state.current_actor.clone())
            .unwrap_or_else(|| "pc".into());

        let intent = classify_line(trimmed, &actor, true);

        if intent.kind == IntentKind::Command {
            return self.run_command(&intent, llm);
        }

        self.run_hex_turn(intent, llm)
    }

    fn run_shell_turn(&mut self, input: &str, _llm: Option<&dyn LlmClient>) -> Result<TurnOutput> {
        let lower = input.to_lowercase();
        if self.awaiting_scenario_menu {
            return self.resolve_scenario_menu(&lower);
        }
        if let Some(route) = shell_route(input, &lower) {
            match route {
                ShellRoute::ScenarioMenu => {
                    self.awaiting_scenario_menu = true;
                    return Ok(TurnOutput {
                        lines: self.scenario_menu_lines(),
                        quit: false,
                        ended: false,
                        reset: false,
                        fog_gate: false,
                        llm_bench: None,
                    });
                }
                ShellRoute::PlayHex(id) => {
                    self.awaiting_scenario_menu = false;
                    if id == "tavern" || id == "cards" || Self::pack_is_playable(&id) {
                        return Ok(TurnOutput {
                            lines: vec![format!(
                                "🎮 Starting `{id}` — CLI bootstraps the hex module."
                            )],
                            quit: false,
                            ended: false,
                            reset: false,
                            fog_gate: false,
                            llm_bench: None,
                        });
                    }
                    return Ok(TurnOutput {
                        lines: vec![format!(
                            "📋 `{id}` is listed but not playable yet — playable ids: tavern, cards, blackfall."
                        )],
                        quit: false,
                        ended: false,
                        reset: false,
                        fog_gate: false,
                        llm_bench: None,
                    });
                }
                ShellRoute::LoadCampaign(path) => {
                    self.awaiting_scenario_menu = false;
                    return Ok(TurnOutput {
                        lines: vec![format!("Load campaign at `{path}` via CLI bootstrap.")],
                        quit: false,
                        ended: false,
                        reset: false,
                        fog_gate: false,
                        llm_bench: None,
                    });
                }
                ShellRoute::KernelCommand(intent) => {
                    self.awaiting_scenario_menu = false;
                    return self.run_command(&intent, None);
                }
                ShellRoute::Chat => {
                    return Ok(TurnOutput {
                        lines: vec![
                            "🎮 Available: Tavern RPG — say Play RPG or Play Tavern.".into(),
                        ],
                        quit: false,
                        ended: false,
                        reset: false,
                        fog_gate: false,
                        llm_bench: None,
                    });
                }
            }
        }

        Ok(TurnOutput {
            lines: vec![
                "Say Play RPG for scenarios, Play Tavern to jump in, or `load <path>`.".into(),
            ],
            quit: false,
            ended: false,
            reset: false,
            fog_gate: false,
            llm_bench: None,
        })
    }

    fn resolve_scenario_menu(&mut self, lower: &str) -> Result<TurnOutput> {
        // Menu open already scanned; keep that list so picks match the painted numbers.
        let choice = lower.trim();
        let load_n = self.scenario_load_index();
        let options_n = self.scenario_options_index();
        match choice {
            "1" | "continue" | "c" => {
                self.awaiting_scenario_menu = false;
                Ok(TurnOutput {
                    lines: vec![
                        "▶️ Continue — CLI should resume the bundled tavern save (`play tavern` / continue)."
                            .into(),
                    ],
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                })
            }
            "2" | "new" | "n" | "new tavern" => {
                self.awaiting_scenario_menu = false;
                Ok(TurnOutput {
                    lines: vec![
                        "🆕 New Tavern — CLI should reset then `play tavern`.".into(),
                    ],
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                })
            }
            "load" => Ok(TurnOutput {
                lines: vec!["Type: load <campaign-path>".into()],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            }),
            "options" => {
                self.awaiting_scenario_menu = false;
                self.run_command(&Intent::command("options", "operator"), None)
            }
            "cancel" | "back" | "q" => {
                self.awaiting_scenario_menu = false;
                Ok(TurnOutput {
                    lines: vec!["Cancelled scenario pick.".into()],
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                })
            }
            _ => {
                if let Ok(n) = choice.parse::<usize>() {
                    let listed = self.listed_scenario_adventures();
                    if n >= 3 && n < 3 + listed.len() {
                        let name = listed[n - 3].name.clone();
                        let id = listed[n - 3].id.clone();
                        self.awaiting_scenario_menu = false;
                        if Self::pack_is_playable(&id) {
                            return Ok(TurnOutput {
                                lines: vec![format!(
                                    "🆕 {name} — CLI should start `{id}`."
                                )],
                                quit: false,
                                ended: false,
                                reset: false,
                                fog_gate: false,
                                llm_bench: None,
                            });
                        }
                        return Ok(TurnOutput {
                            lines: vec![format!(
                                "📋 {name} [{id}] is listed but not playable yet — playable packs: tavern, blackfall."
                            )],
                            quit: false,
                            ended: false,
                            reset: false,
                            fog_gate: false,
                            llm_bench: None,
                        });
                    }
                    if n == load_n {
                        return Ok(TurnOutput {
                            lines: vec!["Type: load <campaign-path>".into()],
                            quit: false,
                            ended: false,
                            reset: false,
                            fog_gate: false,
                            llm_bench: None,
                        });
                    }
                    if n == options_n {
                        self.awaiting_scenario_menu = false;
                        return self.run_command(&Intent::command("options", "operator"), None);
                    }
                }
                if shell_route(choice, choice).is_some() {
                    self.awaiting_scenario_menu = false;
                    return self.run_shell_turn(choice, None);
                }
                Ok(TurnOutput {
                    lines: {
                        let mut v = vec!["❓ Pick continue, new, load, or options.".into()];
                        v.extend(self.scenario_menu_lines_cached());
                        v
                    },
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                })
            }
        }
    }

    fn run_command(&mut self, intent: &Intent, llm: Option<&dyn LlmClient>) -> Result<TurnOutput> {
        let cmd = KernelCommand::parse(&intent.raw);
        if matches!(cmd, KernelCommand::McpList) {
            return Ok(TurnOutput {
                lines: vec![format_mcp_list(self.mcp())],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            });
        }
        if let KernelCommand::McpCall {
            server,
            tool,
            args_json,
        } = &cmd
        {
            return Ok(self.run_mcp_call(server, tool, args_json));
        }
        if matches!(cmd, KernelCommand::Debug) {
            self.debug_feed = !self.debug_feed;
            let line = if self.debug_feed {
                "🔧 Debug on — organ traces on the feed."
            } else {
                "Debug off — organ traces hidden."
            };
            return Ok(TurnOutput {
                lines: vec![line.into()],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            });
        }
        if let KernelCommand::Benchmark(req) = cmd {
            return Ok(TurnOutput::with_bench(req));
        }
        if matches!(cmd, KernelCommand::Next) && self.hex.is_some() && self.campaign.is_some() {
            if let Some(out) = self.try_pass_seat(intent, llm)? {
                return Ok(out);
            }
        }
        let Some(campaign) = self.campaign.as_mut() else {
            if matches!(cmd, KernelCommand::Quit) {
                return Ok(TurnOutput {
                    lines: vec!["👋 Bye.".into()],
                    quit: true,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                });
            }
            if matches!(cmd, KernelCommand::Help) {
                return Ok(TurnOutput {
                    lines: vec![crate::commands::operator_help_text()],
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                });
            }
            if matches!(cmd, KernelCommand::Options) {
                return Ok(TurnOutput {
                    lines: vec![options_status_text(&self.config, None, None, None)],
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                });
            }
            if let KernelCommand::OptionsModel { role, tag } = cmd {
                let msg = match apply_options_model(&mut self.config, role, &tag) {
                    CommandResult::Message(m) => m,
                    _ => "Model updated.".into(),
                };
                return Ok(TurnOutput {
                    lines: vec![msg],
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                });
            }
            if matches!(cmd, KernelCommand::Reset) {
                // No loaded session — CLI should wipe the bundled campaign.
                return Ok(TurnOutput {
                    lines: vec![
                        "🔄 No active session — reset the bundled campaign from the shell.".into(),
                    ],
                    quit: false,
                    ended: false,
                    reset: true,
                    fog_gate: false,
                    llm_bench: None,
                });
            }
            return Ok(TurnOutput {
                lines: vec!["No active campaign.".into()],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            });
        };

        if self.gate.is_none() {
            self.gate = Some(CapabilityGate::new(campaign.config.clone()));
        }

        if matches!(cmd, KernelCommand::Dict) {
            if let Some(hex) = self.hex.as_ref() {
                if let Some(dump) = hex.operator_dict() {
                    return Ok(TurnOutput {
                        lines: vec![dump],
                        quit: false,
                        ended: false,
                        reset: false,
                        fog_gate: false,
                        llm_bench: None,
                    });
                }
            }
        }

        if let KernelCommand::ViewCard(ref subject) = cmd {
            if let Some(hex) = self.hex.as_ref() {
                if let Some(dump) = hex.operator_view_card(subject) {
                    return Ok(TurnOutput {
                        lines: vec![dump],
                        quit: false,
                        ended: false,
                        reset: false,
                        fog_gate: false,
                        llm_bench: None,
                    });
                }
            }
        }

        let gate = self.gate.as_mut().expect("gate set above");
        let result = handle_kernel_command(cmd, campaign, gate, &mut self.config);
        match result {
            CommandResult::Message(msg) => Ok(TurnOutput {
                lines: vec![msg],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            }),
            CommandResult::ApprovedLock(req) => {
                let lines = self.execute_approved_lock(req);
                Ok(TurnOutput {
                    lines,
                    quit: false,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                })
            }
            CommandResult::Save => Ok(TurnOutput {
                lines: vec!["💾 Campaign saved.".into()],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            }),
            CommandResult::Quit => {
                if campaign.dirty {
                    if let Err(e) = campaign.save() {
                        warn!(%e, "save on quit failed");
                    }
                }
                Ok(TurnOutput {
                    lines: vec!["👋 Saved and quit.".into()],
                    quit: true,
                    ended: false,
                    reset: false,
                    fog_gate: false,
                    llm_bench: None,
                })
            }
            CommandResult::Reset => {
                if let Some(campaign) = self.campaign.as_ref() {
                    if let Some(hex) = self.hex.as_mut() {
                        hex.reset(campaign);
                    }
                }
                Ok(TurnOutput {
                    lines: vec![
                        "🔄 Campaign reset — fresh scene, full HP, empty transcript.".into(),
                    ],
                    quit: false,
                    ended: false,
                    reset: true,
                    fog_gate: false,
                    llm_bench: None,
                })
            }
            CommandResult::NoOp => Ok(TurnOutput {
                lines: vec![],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            }),
        }
    }

    fn try_pass_seat(
        &mut self,
        intent: &Intent,
        llm: Option<&dyn LlmClient>,
    ) -> Result<Option<TurnOutput>> {
        let hex = self
            .hex
            .as_mut()
            .ok_or(KernelError::NoActiveHex)?;
        let campaign = self
            .campaign
            .as_mut()
            .ok_or(KernelError::NoActiveHex)?;
        let gate = self
            .gate
            .as_ref()
            .cloned()
            .unwrap_or_else(|| CapabilityGate::new(campaign.config.clone()));
        let actor_id = campaign.state.current_actor.clone();
        let mut ctx = crate::hex::HexContext {
            campaign,
            gate: &gate,
            llm,
            actor_id,
        };
        let Some(output) = hex.pass_seat(&mut ctx).map_err(KernelError::Hex)? else {
            return Ok(None);
        };

        if !output.patches.is_empty() {
            commit_beat(
                ctx.campaign,
                ctx.gate,
                intent,
                &output.patches,
                output.narration.clone(),
                output.organ_trace.clone(),
            )
            .map_err(KernelError::Validation)?;
        } else if output.narration.is_some() || !intent.raw.is_empty() {
            ctx.campaign.append_transcript(hexbee_store::TranscriptBeat {
                actor_id: intent.actor_id.clone(),
                intent_kind: intent.kind.as_str().into(),
                raw: intent.raw.clone(),
                narration: output.narration.clone(),
                organ_trace: output.organ_trace.clone(),
            });
        }

        if ctx.campaign.dirty {
            if let Err(e) = ctx.campaign.save() {
                warn!(%e, "auto-save failed");
            }
        }

        let ended = hex.is_over();
        Ok(Some(TurnOutput {
            lines: self.visible_feed_lines(output.lines),
            quit: false,
            ended,
            reset: false,
            fog_gate: output.fog_gate,
            llm_bench: None,
        }))
    }

    fn run_hex_turn(
        &mut self,
        intent: Intent,
        llm: Option<&dyn LlmClient>,
    ) -> Result<TurnOutput> {
        let hex = self
            .hex
            .as_mut()
            .ok_or(KernelError::NoActiveHex)?;
        let campaign = self
            .campaign
            .as_mut()
            .ok_or(KernelError::NoActiveHex)?;
        let gate = self
            .gate
            .as_ref()
            .ok_or(KernelError::NoActiveHex)?
            .clone();

        let actor_id = campaign.state.current_actor.clone();
        let mut ctx = crate::hex::HexContext {
            campaign,
            gate: &gate,
            llm,
            actor_id,
        };

        let output: HexOutput = hex
            .handle_intent(&mut ctx, &intent)
            .map_err(KernelError::Hex)?;

        if !output.patches.is_empty() {
            commit_beat(
                ctx.campaign,
                ctx.gate,
                &intent,
                &output.patches,
                output.narration.clone(),
                output.organ_trace.clone(),
            )
            .map_err(KernelError::Validation)?;
        } else if output.narration.is_some() || !intent.raw.is_empty() {
            ctx.campaign.append_transcript(hexbee_store::TranscriptBeat {
                actor_id: intent.actor_id.clone(),
                intent_kind: intent.kind.as_str().into(),
                raw: intent.raw.clone(),
                narration: output.narration.clone(),
                organ_trace: output.organ_trace.clone(),
            });
        }

        if ctx.campaign.dirty {
            if let Err(e) = ctx.campaign.save() {
                warn!(%e, "auto-save failed");
            }
        }

        let ended = hex.is_over();
        Ok(TurnOutput {
            lines: self.visible_feed_lines(output.lines),
            quit: false,
            ended,
            reset: false,
            fog_gate: output.fog_gate,
            llm_bench: None,
        })
    }

    pub fn scene_header(&self) -> Vec<String> {
        match (&self.hex, &self.campaign) {
            (Some(hex), Some(campaign)) => hex.scene_header(campaign),
            _ => vec![],
        }
    }

    pub fn sticky_header(&self, include_intro: bool) -> Vec<String> {
        match (&self.hex, &self.campaign) {
            (Some(hex), Some(campaign)) => hex.sticky_header(campaign, include_intro),
            _ => vec![],
        }
    }

    pub fn status_footer(&self) -> String {
        match (&self.hex, &self.campaign) {
            (Some(hex), Some(campaign)) => hex.status_footer(campaign),
            _ => String::new(),
        }
    }

    /// Live beat sink for combat (Director + Narrator); clears with `None`.
    pub fn set_beat_hook(&mut self, hook: Option<Box<dyn FnMut(&[String], &str) + Send>>) {
        if let Some(hex) = self.hex.as_mut() {
            hex.set_beat_hook(hook);
        }
    }

    pub fn player_display_name(&self) -> String {
        self.hex
            .as_ref()
            .map(|h| h.player_name())
            .unwrap_or_default()
    }

    pub fn scene_fingerprint(&self) -> u64 {
        self.hex.as_ref().map(|h| h.scene_fingerprint()).unwrap_or(0)
    }

    pub fn scene_paint_fingerprint(&self) -> u64 {
        self.hex
            .as_ref()
            .map(|h| h.scene_paint_fingerprint())
            .unwrap_or(0)
    }

    pub fn scene_change_lines(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
    ) -> Vec<String> {
        self.refresh_ai_status(llm);
        let llm = self.llm_if_online(llm);
        self.hex
            .as_mut()
            .map(|h| h.scene_change_lines(llm, player_line))
            .unwrap_or_default()
    }

    pub fn scene_arrival_lines(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
    ) -> Vec<String> {
        self.refresh_ai_status(llm);
        let llm = self.llm_if_online(llm);
        self.hex
            .as_mut()
            .map(|h| h.scene_arrival_lines(llm, player_line))
            .unwrap_or_default()
    }

    pub fn is_resumed_session(&self) -> bool {
        match (&self.hex, &self.campaign) {
            (Some(hex), Some(campaign)) => hex.is_resumed_session(campaign),
            _ => false,
        }
    }

    pub fn refresh_living(
        &mut self,
        llm: Option<&dyn LlmClient>,
        player_line: Option<&str>,
    ) -> String {
        self.scene_change_lines(llm, player_line).join("\n")
    }

    /// Seed scene cast without living prose.
    pub fn prepare_scene(&mut self, llm: Option<&dyn LlmClient>) {
        self.refresh_ai_status(llm);
        let llm = self.llm_if_online(llm);
        if let Some(hex) = self.hex.as_mut() {
            hex.prepare_scene(llm);
            if let Some(yaml) = hex.take_world_yaml() {
                if let Some(campaign) = self.campaign.as_mut() {
                    campaign.world_md = yaml;
                    campaign.world_kind = WorldFileKind::Yaml;
                    campaign.dirty = true;
                }
            }
        }
    }

    pub fn hex_is_over(&self) -> bool {
        self.hex.as_ref().map(|h| h.is_over()).unwrap_or(false)
    }

    pub fn end_session(&mut self) {
        self.campaign = None;
        self.hex = None;
        self.gate = None;
    }

    pub fn save_if_dirty(&mut self) {
        if let Some(c) = self.campaign.as_mut() {
            if c.dirty {
                let _ = c.save();
            }
        }
    }

    /// True when the PC still needs a chosen display name / chargen.
    pub fn needs_player_name(&self) -> bool {
        self.needs_chargen()
    }

    /// True when character creator should run.
    pub fn needs_chargen(&self) -> bool {
        let Some(campaign) = self.campaign.as_ref() else {
            return false;
        };
        if let Some(hex) = self.hex.as_ref() {
            return hex.needs_chargen(campaign);
        }
        if let Some(pc) = campaign.actors.get("pc") {
            return is_default_display_name(&pc.name);
        }
        true
    }

    /// Apply a PC display name to sheet + in-memory hex and mark dirty.
    pub fn apply_player_name(&mut self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().all(|c| !c.is_alphanumeric()) {
            return Err(KernelError::Validation(
                "name must include a letter or number".into(),
            ));
        }
        if let Some(campaign) = self.campaign.as_mut() {
            if let Some(pc) = campaign.actors.get_mut("pc") {
                pc.name = trimmed.to_string();
            }
            campaign.dirty = true;
        }
        if let Some(hex) = self.hex.as_mut() {
            hex.set_player_name(trimmed);
        }
        self.save_if_dirty();
        Ok(())
    }

    pub fn look_is_blank(&self) -> bool {
        self.hex.as_ref().map(|h| h.look_is_blank()).unwrap_or(false)
    }

    pub fn apply_player_look(&mut self, look: &str) -> Result<()> {
        let trimmed = look.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Validation(
                "description cannot be empty".into(),
            ));
        }
        if let Some(hex) = self.hex.as_mut() {
            hex.set_player_look(trimmed);
        }
        if let Some(campaign) = self.campaign.as_mut() {
            campaign.dirty = true;
        }
        self.save_if_dirty();
        Ok(())
    }

    pub fn death_recap_lines(&mut self, llm: Option<&dyn LlmClient>) -> Vec<String> {
        match self.hex.as_mut() {
            Some(hex) => hex.death_recap_lines(llm),
            None => Vec::new(),
        }
    }

    fn run_mcp_call(&mut self, server: &str, tool: &str, args_json: &str) -> TurnOutput {
        if server.is_empty() || tool.is_empty() {
            return TurnOutput {
                lines: vec![
                    "Usage: mcp call <server> <tool> [json-object-args]".into(),
                ],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            };
        }
        let arguments = if args_json.trim().is_empty() {
            serde_json::json!({})
        } else {
            match serde_json::from_str(args_json) {
                Ok(v) => v,
                Err(e) => {
                    return TurnOutput {
                        lines: vec![format!("Invalid JSON args: {e}")],
                        quit: false,
                        ended: false,
                        reset: false,
                        fog_gate: false,
                        llm_bench: None,
                    };
                }
            }
        };
        let Some(campaign) = self.campaign.as_ref() else {
            return TurnOutput {
                lines: vec![
                    "MCP call needs an active campaign (grants come from hex.toml).".into(),
                ],
                quit: false,
                ended: false,
                reset: false,
                fog_gate: false,
                llm_bench: None,
            };
        };
        if self.gate.is_none() {
            self.gate = Some(CapabilityGate::new(campaign.config.clone()));
        }
        let (capability, payload) = mcp_call_request(server, tool, arguments);
        let mcp = self.mcp.clone();
        let gate = self.gate.as_mut().expect("gate set");
        let result = invoke_capability(gate, mcp.as_deref(), &capability, payload);
        let lines = match result {
            InvokeResult::Allowed(v) => {
                vec![format!("MCP `{server}/{tool}` ok: {v}")]
            }
            InvokeResult::Denied(reason) => {
                vec![format!("MCP denied: {reason}")]
            }
            InvokeResult::Locked { id, payload } => {
                vec![format!(
                    "🔒 Lock `{id}` queued for `{capability}`.\nPayload: {payload}\nApprove with: approve {id}"
                )]
            }
        };
        TurnOutput {
            lines,
            quit: false,
            ended: false,
            reset: false,
            fog_gate: false,
            llm_bench: None,
        }
    }

    /// Run side effects for an approved lock (MCP tool calls when capability matches).
    fn execute_approved_lock(&self, req: LockRequest) -> Vec<String> {
        let summary = format!(
            "✅ Approved `{}` — {} {}",
            req.id, req.capability, req.payload
        );
        if crate::invoke::is_mcp_capability(&req.capability) {
            match crate::invoke::execute_mcp_lock(self.mcp.as_deref(), &req) {
                Ok(body) => vec![summary, body],
                Err(e) => vec![summary, format!("MCP call failed: {e}")],
            }
        } else {
            vec![
                summary,
                "No executor for this capability yet (acknowledged only).".into(),
            ]
        }
    }

    /// Apply a finished character build (abilities + skills) to sheet + hex.
    pub fn apply_character_build(&mut self, build_json: serde_json::Value) -> Result<()> {
        if let Some(campaign) = self.campaign.as_mut() {
            if let Some(pc) = campaign.actors.get_mut("pc") {
                // Preserve hp/gold/weapon in stats while merging build fields.
                if let Some(obj) = pc.stats.as_object_mut() {
                    if let Some(incoming) = build_json.as_object() {
                        for (k, v) in incoming {
                            obj.insert(k.clone(), v.clone());
                        }
                    }
                } else {
                    pc.stats = build_json.clone();
                }
            }
            campaign.dirty = true;
        }
        if let Some(hex) = self.hex.as_mut() {
            hex.apply_character_build(&build_json)
                .map_err(KernelError::Validation)?;
        }
        self.save_if_dirty();
        Ok(())
    }
}

fn is_default_display_name(name: &str) -> bool {
    let n = name.trim();
    n.is_empty() || n.eq_ignore_ascii_case("you") || n.eq_ignore_ascii_case("traveler")
}

fn block_on_llm_probe(client: &dyn LlmClient) -> LlmStatus {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return tokio::task::block_in_place(|| handle.block_on(client.probe()));
    }
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt.block_on(client.probe()),
        Err(e) => LlmStatus::Offline {
            detail: format!("no runtime: {e}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_provider::FakeLlm;

    #[test]
    fn board_title_marks_offline_until_probe() {
        let k = Kernel::new(Config::default());
        assert_eq!(k.board_title("Hexbee"), "Hexbee <ai offline>");
        assert!(!k.ai_online());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn board_title_clears_suffix_when_fake_llm_online() {
        let mut k = Kernel::new(Config::default());
        let llm = FakeLlm::new(["ok"]);
        k.refresh_ai_status(Some(&llm as &dyn LlmClient));
        assert!(k.ai_online());
        assert_eq!(k.board_title("Tavern RPG"), "Tavern RPG");
        assert!(k.llm_if_online(Some(&llm as &dyn LlmClient)).is_some());
    }

    #[test]
    fn debug_off_hides_wrench_traces_and_keeps_clarify() {
        let k = Kernel::new(Config::default());
        let lines = k.visible_feed_lines(vec![
            "🔧 Purpose Talk targets=[groll]".into(),
            "🔧 Clarify gate".into(),
            "❓ Did you mean the `options` command, or say \"options\" in character?".into(),
            "1) Run `options` (settings / command)".into(),
        ]);
        assert!(lines.iter().all(|l| !l.starts_with('🔧')));
        assert!(lines.iter().any(|l| l.starts_with('❓')));
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn scenario_menu_lists_discovered_pack() {
        let root = std::env::temp_dir().join(format!(
            "hexbee-menu-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("_blank")).unwrap();
        std::fs::write(
            root.join("_blank").join("hex.toml"),
            r#"id = "blank"
name = "Blank"
version = "0.1.0"
"#,
        )
        .unwrap();
        let pack = root.join("moon_run");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(
            pack.join("hex.toml"),
            r#"id = "moon_run"
name = "Moon Run"
version = "0.2.0"
"#,
        )
        .unwrap();
        let bf = root.join("blackfall_pack");
        std::fs::create_dir_all(&bf).unwrap();
        std::fs::write(
            bf.join("hex.toml"),
            r#"id = "blackfall"
name = "The Blackfall Citadel"
version = "0.1.0"
"#,
        )
        .unwrap();

        let mut k = Kernel::new(Config::default());
        k.refresh_scenario_adventures_from(&root);
        let lines = k.scenario_menu_lines_cached();
        let joined = lines.join("\n");
        assert!(joined.contains("Moon Run"), "{joined}");
        assert!(joined.contains("not playable yet"), "{joined}");
        assert!(joined.contains("Blackfall"), "{joined}");
        assert!(joined.contains("playable"), "{joined}");
        assert!(!joined.contains("Blank]"), "{joined}");

        let listed = k.listed_scenario_adventures();
        let bf_idx = listed
            .iter()
            .position(|a| a.id == "blackfall")
            .expect("blackfall listed")
            + 3;
        let moon_idx = listed
            .iter()
            .position(|a| a.id == "moon_run")
            .expect("moon listed")
            + 3;

        k.awaiting_scenario_menu = true;
        let boot = k.consume_scenario_boot(&bf_idx.to_string());
        match &boot {
            Some(ScenarioBoot::Pack { id, fresh: true, .. }) if id == "blackfall" => {}
            other => panic!("expected blackfall pack boot, got {other:?}"),
        }

        k.awaiting_scenario_menu = true;
        k.refresh_scenario_adventures_from(&root);
        let refused = k.resolve_scenario_menu(&moon_idx.to_string()).expect("moon");
        assert!(
            refused
                .lines
                .iter()
                .any(|l| l.contains("Moon Run") && l.contains("not playable")),
            "{:?}",
            refused.lines
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn debug_toggles_the_feed() {
        let mut k = Kernel::new(Config::default());
        let on = k.run_turn("debug", None).expect("on");
        assert!(on.lines.iter().any(|l| l.contains("Debug on")));
        assert!(k.debug_feed);
        let shown = k.visible_feed_lines(vec!["🔧 Talk bind previous".into(), "Sally nods.".into()]);
        assert_eq!(shown.len(), 2);
        let off = k.run_turn("debug", None).expect("off");
        assert!(off.lines.iter().any(|l| l.contains("Debug off")));
        assert!(!k.debug_feed);
    }

    #[test]
    fn play_rpg_opens_scenario_menu() {
        let mut k = Kernel::new(Config::default());
        let out = k.run_turn("play rpg", None).expect("turn");
        assert!(k.awaiting_scenario_menu());
        assert!(out.lines.iter().any(|l| l.contains("Continue")));
        assert!(out.lines.iter().any(|l| l.contains("New")));
        let pick = k.run_turn("new", None).expect("pick");
        assert!(!k.awaiting_scenario_menu());
        assert!(pick.lines.iter().any(|l| l.contains("New Tavern") || l.contains("🆕")));
    }
}
