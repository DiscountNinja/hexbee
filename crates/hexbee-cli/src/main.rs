//! Hexbee CLI — play REPL, daemon, client, tray, device-sim.

mod llm_gate;
mod modes;
mod ui;

use std::sync::Arc;

use hexbee_core::{init_logging, metrics_snapshot, Config};
use hexbee_hex_cards::CardsHex;
use hexbee_hex_rpg::{party_mode_menu_lines, CitadelHex, PartyMode, TavernHex};
use hexbee_kernel::{
    shell_route, BenchRequest, BenchScope, FrameLayout, Kernel, ScenarioBoot,
};
use hexbee_mcp::{resolve_config_path, McpBackend, McpRegistry};
use hexbee_provider::{run_live_bench, BenchPeer, DualOllamaClient, LlmClient};
use tracing::{info, warn};

use llm_gate::ensure_llm_or_exit;
use ui::{
    chunk_pages, draw_board, print_scroll_lines, scroll_tail, term_height, wait_for_space,
    with_spinner,
    wrap_prose_lines, LineEditor,
};

/// Save, unload Ollama models, print bye, exit. Used for Ctrl-C / quit / errors.
fn shutdown_hexbee(kernel: &mut Kernel, llm: &DualOllamaClient, code: i32) -> ! {
    kernel.save_if_dirty();
    eprintln!("Stopping models…");
    llm.unload_models_blocking();
    eprintln!("👋 Bye.");
    std::process::exit(code);
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !modes::is_repl(&args) {
        if let Err(e) = modes::dispatch(&args).await {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }

    let config = Config::default();
    let log_file = match init_logging() {
        Ok(path) => {
            info!(path = %path.display(), "logging initialized");
            path.display().to_string()
        }
        Err(e) => {
            eprintln!("warning: logging init failed: {e}");
            config.log_file.clone()
        }
    };

    let mut llm = DualOllamaClient::new(
        &config.ollama_base_url,
        &config.ollama_model,
        &config.ollama_dialog_model,
    );
    let mut kernel = Kernel::new(config.clone());
    attach_mcp_registry(&mut kernel);
    let mut editor = LineEditor::new().expect("readline editor");

    // LLM is required — block until online or the operator cancels.
    ensure_llm_or_exit(&mut kernel, &llm, &mut editor);

    // Spin agents into memory before play. Load the heavier narrator first so it
    // claims the GPU; the lighter classify tag warms last (often CPU-spill safe).
    if config.ollama_model != config.ollama_dialog_model {
        let _ = with_spinner("loading narrator", async { llm.warm_dialog().await }).await;
    }
    let _ = with_spinner("loading interpreter", async { llm.warm_classify().await }).await;

    let model_splash = model_splash_line(&kernel);
    let mut log = vec![
        "🐝 Hexbee v0.2 — kernel + store".into(),
        model_splash,
        format!("📜 Logs: {log_file}  (tail -f {log_file})"),
        "📊 Type 'metrics' or 'benchmark' anytime. Kernel cmds: options, save, reset, actor, goal, mcp, debug".into(),
        String::new(),
        "Say 🎮 Play Tavern or 🃏 Play Cards to begin. Auto-saves. Type `reset` for a fresh start.".into(),
    ];

    info!("hexbee cli ready");

    loop {
        let prompt_label = if kernel.has_active_hex() {
            format!("hexbee [{}]>", kernel.hex_id().unwrap_or("hex"))
        } else {
            "hexbee>".into()
        };

        if kernel.has_active_hex() {
            run_active_hex_turn(&mut kernel, &mut llm, &mut editor).await;
            if !kernel.has_active_hex() {
                log.push("🎲 Returned from hex session.".into());
                log.push(metrics_snapshot().render_text());
            }
            continue;
        }

        ensure_llm_or_exit(&mut kernel, &llm, &mut editor);
        log[1] = model_splash_line(&kernel);
        draw_board(
            &kernel.board_title("Hexbee"),
            &log.join("\n"),
            "💡 Play Tavern · Play Cards · help · reset · load <path> · metrics · benchmark · debug · quit",
            "",
        );
        let Some(line) = (match editor.prompt(&prompt_label) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("input error: {e}");
                shutdown_hexbee(&mut kernel, &llm, 1);
            }
        }) else {
            // Ctrl-C / Ctrl-D / EOF — save, unload models, exit.
            shutdown_hexbee(&mut kernel, &llm, 0);
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        if is_bare_exit(line) {
            if confirm_exit(&mut editor) {
                shutdown_hexbee(&mut kernel, &llm, 0);
            }
            continue;
        }

        if is_reset_command(line) {
            match reset_bundled_campaign() {
                Ok(()) => log.push(
                    "🔄 Bundled campaign reset. Say Play Tavern to start fresh.".into(),
                ),
                Err(e) => log.push(format!("Reset failed: {e}")),
            }
            continue;
        }

        if try_start_hex(&mut kernel, line, &mut editor, &llm) {
            ensure_llm_or_exit(&mut kernel, &llm, &mut editor);
            run_active_hex_turn(&mut kernel, &mut llm, &mut editor).await;
            if !kernel.has_active_hex() {
                log.push("🎲 Returned from hex session.".into());
                log.push(metrics_snapshot().render_text());
            }
            continue;
        }

        ensure_llm_or_exit(&mut kernel, &llm, &mut editor);
        match kernel.run_turn(line, Some(&llm as &dyn LlmClient)) {
            Ok(out) => {
                if out.quit {
                    log.push(metrics_snapshot().render_text());
                    draw_board(
                        &kernel.board_title("Hexbee"),
                        &log.join("\n"),
                        "💡 quitting",
                        "",
                    );
                    shutdown_hexbee(&mut kernel, &llm, 0);
                }
                if out.reset {
                    match reset_bundled_campaign() {
                        Ok(()) => log.push(
                            "🔄 Bundled campaign reset. Say Play Tavern to start fresh.".into(),
                        ),
                        Err(e) => log.push(format!("Reset failed: {e}")),
                    }
                    continue;
                }
                log.extend(out.lines);
                if let Some(req) = out.llm_bench {
                    let report =
                        run_queued_benchmark(&mut kernel, &mut llm, &mut editor, req).await;
                    log.extend(report);
                }
                sync_llm_models(&mut kernel, &mut llm, &mut editor).await;
                log[1] = model_splash_line(&kernel);
            }
            Err(e) => log.push(format!("Error: {e}")),
        }

        const MAX_LOG: usize = 24;
        if log.len() > MAX_LOG {
            let skip = log.len() - MAX_LOG;
            log = log.split_off(skip);
            log.insert(0, "…".into());
        }
    }
}

fn try_start_hex(
    kernel: &mut Kernel,
    line: &str,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
) -> bool {
    let lower = line.to_lowercase();
    if let Some(boot) = kernel.consume_scenario_boot(&lower) {
        match boot {
            ScenarioBoot::New => {
                let _ = reset_bundled_campaign();
                start_tavern(kernel, editor, llm);
            }
            ScenarioBoot::Continue => {
                start_tavern(kernel, editor, llm);
            }
            ScenarioBoot::Pack { id, path, fresh } => {
                if id == "blackfall" {
                    if fresh {
                        let _ = reset_blackfall_campaign(&path);
                    }
                    start_blackfall(kernel, editor, llm, &path);
                }
            }
        }
        return kernel.has_active_hex();
    }
    if let Some(route) = shell_route(line, &lower) {
        use hexbee_kernel::ShellRoute;
        match route {
            ShellRoute::PlayHex(id) => {
                if id == "cards" {
                    start_cards(kernel);
                    return true;
                }
                if id == "tavern" {
                    start_tavern(kernel, editor, llm);
                    return kernel.has_active_hex();
                }
                if id == "blackfall" {
                    start_blackfall(
                        kernel,
                        editor,
                        llm,
                        &CitadelHex::workspace_dir(),
                    );
                    return kernel.has_active_hex();
                }
                // Unknown / unscanned id — kernel paints "not playable".
                return false;
            }
            ShellRoute::ScenarioMenu => {
                // Let kernel.run_turn paint the menu and set awaiting flag.
                return false;
            }
            ShellRoute::LoadCampaign(path) => {
                start_tavern_at(kernel, &path, editor, llm);
                return kernel.has_active_hex();
            }
            _ => {}
        }
    }
    false
}

/// Paginate briefing / victory prose to fit one framed screen; space advances.
fn show_paged_prose(
    title: &str,
    prose: &str,
    kernel: &Kernel,
    _editor: &mut LineEditor,
) {
    let trimmed = prose.trim();
    if trimmed.is_empty() {
        return;
    }
    let frame = FrameLayout::from_terminal();
    // Title rule + title + rule + footer rule + prompt + bottom rule.
    let chrome = 6usize;
    let max_rows = term_height().saturating_sub(chrome).max(1);
    let wrapped = wrap_prose_lines(trimmed, frame.inner_width);
    let pages = chunk_pages(&wrapped, max_rows);
    let player = kernel.player_display_name();
    let last = pages.len().saturating_sub(1);
    for (i, page) in pages.iter().enumerate() {
        let footer = if i < last {
            "⏸ Press space to continue"
        } else {
            "⏸ Press space"
        };
        draw_board(title, &page.join("\n"), footer, &player);
        // Raw Space/Enter — rustyline only advances on Enter.
        if !wait_for_space().unwrap_or(true) {
            break;
        }
    }
}

fn is_reset_command(line: &str) -> bool {
    matches!(
        line.trim().to_lowercase().as_str(),
        "reset" | "restart" | "new game"
    )
}

fn reset_bundled_campaign() -> Result<(), String> {
    let mut campaign = hexbee_store::Campaign::load(hexbee_hex_rpg::bundled_workspace_dir())
        .map_err(|e| e.to_string())?;
    campaign.reset_progress();
    let save = campaign.save_root.clone();
    let _ = std::fs::remove_dir_all(save.join("scenes"));
    let _ = std::fs::remove_dir_all(save.join("entities"));
    let _ = std::fs::remove_file(save.join("dispositions.yaml"));
    campaign.save().map_err(|e| e.to_string())?;
    info!("bundled session save wiped; canon pack kept");
    Ok(())
}

fn start_tavern(kernel: &mut Kernel, editor: &mut LineEditor, llm: &DualOllamaClient) {
    let (hex, campaign) = TavernHex::open_bundled();
    if let Err(e) = kernel.start_hex(Box::new(hex), campaign) {
        warn!(%e, "failed to start tavern");
    } else {
        info!("tavern hex started from bundled campaign");
        run_character_creator(kernel, editor, llm, false);
    }
}

fn reset_blackfall_campaign(path: &std::path::Path) -> Result<(), String> {
    let mut campaign = hexbee_store::Campaign::load(path).map_err(|e| e.to_string())?;
    campaign.reset_progress();
    let save = campaign.save_root.clone();
    let _ = std::fs::remove_dir_all(save.join("scenes"));
    let _ = std::fs::remove_dir_all(save.join("entities"));
    let _ = std::fs::remove_file(save.join("dispositions.yaml"));
    let _ = std::fs::remove_file(save.join("state.json"));
    campaign.save().map_err(|e| e.to_string())?;
    info!("blackfall session save wiped; canon pack kept");
    Ok(())
}

fn start_blackfall(
    kernel: &mut Kernel,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
    path: &std::path::Path,
) {
    let (mut hex, mut campaign) = match CitadelHex::open_at(path) {
        Ok(v) => v,
        Err(e) => {
            warn!(%e, "failed to open blackfall");
            return;
        }
    };
    let mode = prompt_party_mode(editor);
    hex.apply_party_mode(&mut campaign, mode);
    if let Err(e) = kernel.start_hex(Box::new(hex), campaign) {
        warn!(%e, "failed to start blackfall");
    } else {
        info!(?mode, "blackfall hex started");
        let _ = llm;
    }
}

fn prompt_party_mode(editor: &mut LineEditor) -> PartyMode {
    for line in party_mode_menu_lines() {
        println!("{line}");
    }
    loop {
        let reply = match editor.prompt("party>") {
            Ok(Some(v)) => v,
            Ok(None) | Err(_) => return PartyMode::Solo,
        };
        if let Some(mode) = PartyMode::parse(&reply) {
            return mode;
        }
        println!("Pick solo, coop, or antagonist.");
    }
}

fn start_cards(kernel: &mut Kernel) {
    let (hex, campaign) = CardsHex::open_bundled();
    if let Err(e) = kernel.start_hex(Box::new(hex), campaign) {
        warn!(%e, "failed to start cards");
    } else {
        info!("cards hex started from bundled campaign");
    }
}

fn start_tavern_at(
    kernel: &mut Kernel,
    path: &str,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
) {
    let hex = TavernHex::new(&hexbee_store::Campaign::load(path).unwrap_or_else(|e| {
        warn!(%e, path, "campaign load failed, using bundled");
        hexbee_store::Campaign::load(hexbee_hex_rpg::bundled_workspace_dir()).expect("bundled")
    }));
    if let Ok(campaign) = hexbee_store::Campaign::load(path) {
        if kernel.start_hex(Box::new(hex), campaign).is_ok() {
            run_character_creator(kernel, editor, llm, false);
        }
    }
}

fn prompt_line(
    kernel: &mut Kernel,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
    label: &str,
) -> String {
    match editor.prompt(label) {
        Ok(Some(v)) => v,
        Ok(None) => shutdown_hexbee(kernel, llm, 0),
        Err(_) => shutdown_hexbee(kernel, llm, 1),
    }
}

/// Name → build preset/custom → skills → write sheet. Replaces name-only prompt.
fn run_character_creator(
    kernel: &mut Kernel,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
    force: bool,
) {
    if !force && !kernel.needs_chargen() {
        return;
    }

    // 1. Name
    let name = loop {
        draw_board(
            &kernel.play_board_title("HexBee RPG"),
            "Who walks into this muddy street?\nChoose a character name.",
            "letters or numbers · Enter when ready",
            "",
        );
        let reply = prompt_line(kernel, editor, llm, "name>");
        match kernel.apply_player_name(&reply) {
            Ok(()) => break reply.trim().to_string(),
            Err(e) => warn!(%e, "invalid player name"),
        }
    };

    // 1b. Look / description when blank
    prompt_blank_look_if_needed(kernel, editor, llm);

    // 2. Preset or Custom
    let presets = hexbee_hex_rpg::BuildPreset::ALL;
    let preset_lines: String = presets
        .iter()
        .enumerate()
        .map(|(i, p)| format!("  {} — {} ({})", i + 1, p.label(), p.blurb()))
        .collect::<Vec<_>>()
        .join("\n");
    draw_board(
        "Character Creator",
        &format!(
            "Welcome, {name}.\nPick a build preset, or type custom:\n{preset_lines}"
        ),
        "1–4 · face/scout/scholar/bruiser · custom",
        &name,
    );
    let mut build = loop {
        let reply = prompt_line(kernel, editor, llm, "build>")
            .trim()
            .to_lowercase();
        if reply == "custom" || reply == "c" {
            break custom_array_build(kernel, editor, llm);
        }
        if let Some(p) = hexbee_hex_rpg::BuildPreset::parse(&reply) {
            break hexbee_hex_rpg::CharacterBuild::from_preset(p);
        }
        warn!("unknown build; try 1–4 or custom");
    };

    // 3. Confirm / edit skills
    build = edit_skills(kernel, editor, llm, build);

    draw_board(
        "Character Creator",
        &format!("{name}\n\n{}", build.sheet_summary()),
        "Enter to confirm · or type redo to restart skills",
        &name,
    );
    let confirm = prompt_line(kernel, editor, llm, "ok>");
    if confirm.trim().eq_ignore_ascii_case("redo") {
        build = edit_skills(kernel, editor, llm, build);
    }

    let json = build.to_stats_json();
    if let Err(e) = kernel.apply_character_build(json) {
        warn!(%e, "failed to apply character build");
    } else {
        info!(%name, preset = ?build.preset, "character created");
    }
}

fn custom_array_build(
    kernel: &mut Kernel,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
) -> hexbee_hex_rpg::CharacterBuild {
    use hexbee_hex_rpg::{AbilityScores, STANDARD_ARRAY};
    draw_board(
        "Custom Build",
        &format!(
            "Assign the standard array {:?} to STR DEX CON INT WIS CHA.\n\
Enter six numbers separated by spaces (must be those values).",
            STANDARD_ARRAY
        ),
        "e.g. 15 14 13 12 10 8",
        "",
    );
    let scores = loop {
        let reply = prompt_line(kernel, editor, llm, "array>");
        let nums: Vec<i32> = reply
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .collect();
        if nums.len() != 6 {
            warn!("need six numbers");
            continue;
        }
        let mut sorted = nums.clone();
        sorted.sort_unstable();
        let mut expected = STANDARD_ARRAY.to_vec();
        expected.sort_unstable();
        if sorted != expected {
            warn!("must use each of {:?} exactly once", STANDARD_ARRAY);
            continue;
        }
        break [
            nums[0], nums[1], nums[2], nums[3], nums[4], nums[5],
        ];
    };
    let mut build = hexbee_hex_rpg::CharacterBuild::default();
    build.abilities = AbilityScores::from_ordered(scores);
    build.preset = Some("custom".into());
    build.skills.clear();
    build
}

fn edit_skills(
    kernel: &mut Kernel,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
    mut build: hexbee_hex_rpg::CharacterBuild,
) -> hexbee_hex_rpg::CharacterBuild {
    use hexbee_hex_rpg::{Skill, SKILL_PICKS};
    let catalog: String = Skill::ALL
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{:2}. {}", i + 1, s.label()))
        .collect::<Vec<_>>()
        .join("\n");
    let current: String = build
        .skills
        .iter()
        .map(|s| s.label())
        .collect::<Vec<_>>()
        .join(", ");
    draw_board(
        "Skill Proficiencies",
        &format!(
            "Pick {SKILL_PICKS} skills (numbers or names, comma/space separated).\n\
Current: {current}\n\n{catalog}\n\nEnter to keep current."
        ),
        "e.g. 15 16 11 12  or  persuasion intimidation insight stealth",
        "",
    );
    let reply = prompt_line(kernel, editor, llm, "skills>");
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        if build.skills.len() == SKILL_PICKS {
            return build;
        }
        // Ensure we have exactly SKILL_PICKS from Face default if empty.
        if build.skills.is_empty() {
            build.skills = hexbee_hex_rpg::BuildPreset::Face.skills().to_vec();
        }
        return build;
    }
    let mut picked = Vec::new();
    for token in trimmed.split(|c: char| c == ',' || c.is_whitespace()) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if let Ok(n) = token.parse::<usize>() {
            if (1..=Skill::ALL.len()).contains(&n) {
                let sk = Skill::ALL[n - 1];
                if !picked.contains(&sk) {
                    picked.push(sk);
                }
                continue;
            }
        }
        if let Some(sk) = Skill::parse(token) {
            if !picked.contains(&sk) {
                picked.push(sk);
            }
        }
    }
    if picked.len() != SKILL_PICKS {
        warn!(
            "need exactly {SKILL_PICKS} skills (got {}); keeping previous",
            picked.len()
        );
        return build;
    }
    build.skills = picked;
    build
}

fn model_splash_line(kernel: &Kernel) -> String {
    let cfg = &kernel.config;
    if cfg.ollama_model == cfg.ollama_dialog_model {
        kernel.ai_status().splash_model_line(&cfg.ollama_base_url)
    } else {
        format!(
            "🤖 Fast JSON: {} | Narration + speech: {} @ {}",
            cfg.ollama_model, cfg.ollama_dialog_model, cfg.ollama_base_url
        )
    }
}

/// After `options model …`, rebuild Ollama peers to match kernel config.
async fn sync_llm_models(kernel: &mut Kernel, llm: &mut DualOllamaClient, editor: &mut LineEditor) {
    if llm.matches_models(
        &kernel.config.ollama_model,
        &kernel.config.ollama_dialog_model,
    ) {
        return;
    }
    let classify = kernel.config.ollama_model.clone();
    let dialog = kernel.config.ollama_dialog_model.clone();
    let _ = with_spinner("switching models", async {
        llm.rebind_models(classify, dialog).await;
    })
    .await;
    ensure_llm_or_exit(kernel, llm, editor);
}

fn bench_peers(scope: BenchScope) -> Vec<BenchPeer> {
    match scope {
        BenchScope::Both => vec![BenchPeer::Dialog, BenchPeer::Json],
        BenchScope::Json => vec![BenchPeer::Json],
        BenchScope::Dialog => vec![BenchPeer::Dialog],
    }
}

/// Cold spin-up + warm runs for the live peers (`benchmark` command).
async fn run_queued_benchmark(
    kernel: &mut Kernel,
    llm: &mut DualOllamaClient,
    editor: &mut LineEditor,
    req: BenchRequest,
) -> Vec<String> {
    sync_llm_models(kernel, llm, editor).await;
    ensure_llm_or_exit(kernel, llm, editor);
    let peers = bench_peers(req.scope);
    let rounds = req.warm_rounds;
    with_spinner("benchmarking models", async {
        run_live_bench(llm, &peers, rounds).await
    })
    .await
}

async fn run_active_hex_turn(
    kernel: &mut Kernel,
    llm: &mut DualOllamaClient,
    editor: &mut LineEditor,
) {
    ensure_llm_or_exit(kernel, llm, editor);
    let resuming = kernel.is_resumed_session();
    with_spinner("setting the scene", async {
        kernel.prepare_scene(Some(llm as &dyn LlmClient));
    })
    .await;
    let mut last_paint = kernel.scene_paint_fingerprint();
    let mut feed: Vec<String> = Vec::new();
    if resuming {
        let scene_lines = with_spinner("setting the scene", async {
            kernel.scene_arrival_lines(Some(llm as &dyn LlmClient), None)
        })
        .await;
        push_scene_lines(&mut feed, &scene_lines);
        last_paint = kernel.scene_paint_fingerprint();
    }
    // Blank PC look — prompt free-text before play (do not overwrite a description).
    prompt_blank_look_if_needed(kernel, editor, llm);
    if !resuming {
        let intro = kernel.session_intro_prose();
        if !intro.trim().is_empty() {
            show_paged_prose(
                &kernel.board_title("Briefing"),
                &intro,
                kernel,
                editor,
            );
            kernel.mark_intro_shown();
        }
    }
    let mut sticky = kernel.sticky_header(false);
    refresh_hex_page(&sticky, &feed, kernel);
    let mut feed_printed = feed.len();

    // Dead/over on load: recap then restart — no play turn.
    if kernel.hex_is_over() {
        let recap = with_spinner("remembering how it ended", async {
            kernel.death_recap_lines(Some(llm as &dyn LlmClient))
        })
        .await;
        push_turn_lines(&mut feed, &recap);
        feed.push("🏁 Scene over — restart required.".into());
        feed.push("Type `reset` for a new game, or press Enter to leave.".into());
        print_scroll_lines(&feed[feed_printed..], &kernel.player_display_name());
        refresh_hex_page(&sticky, &feed, kernel);
        let reply = match editor.prompt("reset / Enter>") {
            Ok(v) => v.unwrap_or_default(),
            Err(_) => String::new(),
        };
        if is_reset_command(reply.trim()) {
            if let Ok(out) = kernel.run_turn("reset", None) {
                if out.reset {
                    run_character_creator(kernel, editor, llm, true);
                    prompt_blank_look_if_needed(kernel, editor, llm);
                    last_paint = kernel.scene_paint_fingerprint();
                    with_spinner("setting the scene", async {
                        kernel.prepare_scene(Some(llm as &dyn LlmClient));
                    })
                    .await;
                    sticky = kernel.sticky_header(false);
                    feed.clear();
                    feed.push("🔄 Fresh start.".into());
                    refresh_hex_page(&sticky, &feed, kernel);
                    feed_printed = feed.len();
                } else {
                    kernel.end_session();
                    return;
                }
            } else {
                kernel.end_session();
                return;
            }
        } else {
            kernel.end_session();
            return;
        }
    }

    loop {
        if kernel.hex_is_over() {
            let recap = with_spinner("remembering how it ended", async {
                kernel.death_recap_lines(Some(llm as &dyn LlmClient))
            })
            .await;
            push_turn_lines(&mut feed, &recap);
            feed.push("🏁 Scene over — restart required.".into());
            feed.push("Type `reset` for a new game, or press Enter to leave.".into());
            feed.push(metrics_snapshot().render_text());
            print_scroll_lines(&feed[feed_printed..], &kernel.player_display_name());
            refresh_hex_page(&sticky, &feed, kernel);
            let reply = match editor.prompt("reset / Enter>") {
                Ok(v) => v.unwrap_or_default(),
                Err(_) => String::new(),
            };
            if is_reset_command(reply.trim()) {
                if let Ok(out) = kernel.run_turn("reset", None) {
                    if out.reset {
                        run_character_creator(kernel, editor, llm, true);
                        prompt_blank_look_if_needed(kernel, editor, llm);
                        last_paint = kernel.scene_paint_fingerprint();
                        with_spinner("setting the scene", async {
                            kernel.prepare_scene(Some(llm as &dyn LlmClient));
                        })
                        .await;
                        sticky = kernel.sticky_header(false);
                        feed.clear();
                        feed.push("🔄 Fresh start.".into());
                        refresh_hex_page(&sticky, &feed, kernel);
                        feed_printed = feed.len();
                        continue;
                    }
                }
            }
            kernel.end_session();
            break;
        }

        ensure_llm_or_exit(kernel, llm, editor);

        let prompt = format!("hexbee [{}]>", kernel.hex_id().unwrap_or("hex"));
        let Some(line) = (match editor.prompt(&prompt) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("input error: {e}");
                shutdown_hexbee(kernel, llm, 1);
            }
        }) else {
            // Ctrl-C / Ctrl-D / EOF — save, unload models, exit.
            shutdown_hexbee(kernel, llm, 0);
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        if is_bare_exit(line) {
            if confirm_exit(editor) {
                kernel.end_session();
                shutdown_hexbee(kernel, llm, 0);
            }
            continue;
        }
        if matches!(line.to_lowercase().as_str(), "quit") {
            kernel.end_session();
            shutdown_hexbee(kernel, llm, 0);
        }

        let feed_before = feed.len();

        ensure_llm_or_exit(kernel, llm, editor);
        // Live combat beats: flush + Enter between Director/Narrator pairs (no outer spinner).
        let live_feed = std::sync::Arc::new(std::sync::Mutex::new(feed.clone()));
        let live_printed = std::sync::Arc::new(std::sync::Mutex::new(feed_printed));
        let player_for_beat = kernel.player_display_name();
        {
            let live_feed = std::sync::Arc::clone(&live_feed);
            let live_printed = std::sync::Arc::clone(&live_printed);
            kernel.set_beat_hook(Some(Box::new(move |lines, status| {
                // Clear turn-spinner line so Enter prompt is readable.
                eprint!("\r{}\r", " ".repeat(48));
                let mut feed_g = live_feed.lock().expect("beat feed");
                let mut printed_g = live_printed.lock().expect("beat printed");
                push_turn_lines(&mut feed_g, lines);
                print_scroll_lines(&feed_g[*printed_g..], &player_for_beat);
                *printed_g = feed_g.len();
                if !status.trim().is_empty() {
                    eprintln!("{status}");
                }
                eprint!("  … press Enter ");
                let _ = std::io::Write::flush(&mut std::io::stderr());
                let mut buf = String::new();
                let _ = std::io::stdin().read_line(&mut buf);
            })));
        }
        let turn = with_spinner("playing the beat", async {
            kernel.run_turn(line, Some(llm as &dyn LlmClient))
        })
        .await;
        kernel.set_beat_hook(None);
        {
            let live = live_feed.lock().expect("beat feed");
            feed.clear();
            feed.extend(live.iter().cloned());
            feed_printed = *live_printed.lock().expect("beat printed");
        }

        // Mid-session death: re-probe after the turn; gate if the API is gone.
        kernel.refresh_ai_status(Some(llm as &dyn LlmClient));
        if !kernel.ai_online() {
            feed.push("Language model unavailable.".into());
            print_scroll_lines(&feed[feed_printed..], &kernel.player_display_name());
            feed_printed = feed.len();
            ensure_llm_or_exit(kernel, llm, editor);
        }

        match turn {
            Ok(out) => {
                if out.quit {
                    kernel.end_session();
                    shutdown_hexbee(kernel, llm, 0);
                }
                let bench_req = out.llm_bench.clone();
                if out.fog_gate {
                    feed.clear();
                    feed.push(out.lines.iter().find(|l| l.contains("Press space")).cloned().unwrap_or_else(|| {
                        "⏸ Press space to begin turn.".into()
                    }));
                    refresh_hex_page(&sticky, &feed, kernel);
                    let _ = wait_for_space();
                    feed.clear();
                    sticky = kernel.sticky_header(false);
                    // Remaining turn lines after the gate (now-playing + any leftover).
                    let rest: Vec<_> = out
                        .lines
                        .into_iter()
                        .filter(|l| !l.contains("Press space"))
                        .collect();
                    push_turn_lines(&mut feed, &rest);
                    refresh_hex_page(&sticky, &feed, kernel);
                    feed_printed = feed.len();
                    continue;
                }
                push_turn_lines_skipping_live(&mut feed, &out.lines, feed_before);
                if let Some(req) = bench_req {
                    let report = run_queued_benchmark(kernel, llm, editor, req).await;
                    push_turn_lines(&mut feed, &report);
                }
                if out.reset {
                    run_character_creator(kernel, editor, llm, true);
                    last_paint = kernel.scene_paint_fingerprint();
                    with_spinner("setting the scene", async {
                        kernel.prepare_scene(Some(llm as &dyn LlmClient));
                    })
                    .await;
                    let intro = kernel.session_intro_prose();
                    if !intro.trim().is_empty() {
                        show_paged_prose(
                            &kernel.board_title("Briefing"),
                            &intro,
                            kernel,
                            editor,
                        );
                        kernel.mark_intro_shown();
                    }
                    sticky = kernel.sticky_header(false);
                    feed.clear();
                    feed.push("🔄 Fresh start.".into());
                    refresh_hex_page(&sticky, &feed, kernel);
                    feed_printed = feed.len();
                    continue;
                }
                if out.ended {
                    if let Some(outro) = kernel.campaign_victory_outro() {
                        show_paged_prose(
                            &kernel.board_title("Victory"),
                            &outro,
                            kernel,
                            editor,
                        );
                    }
                    // Loop top handles death recap + restart prompt.
                    continue;
                }
            }
            Err(e) => {
                feed.push(format!("⚠️ {e}"));
                kernel.refresh_ai_status(Some(llm as &dyn LlmClient));
                if !kernel.ai_online() {
                    ensure_llm_or_exit(kernel, llm, editor);
                }
            }
        }

        sync_llm_models(kernel, llm, editor).await;

        if feed.len() == feed_before {
            feed.push(
                "… (no readable beat — try again, or look / talk more directly)".into(),
            );
        }

        let paint = kernel.scene_paint_fingerprint();
        // Location only — soft scars, looks, and aura must not wipe the scroll feed.
        let scene_moved = paint != last_paint;
        // Always rebuild Present (corpses, unlocks, greeter) even when the seat stays put.
        sticky = kernel.sticky_header(false);
        if scene_moved {
            last_paint = paint;
            // Prefer transition/arrival already painted this turn (go sets arrival_narrated).
            // Keep Director dice / combat banners too — a travel+swing turn must not
            // drop ♟️ lines when the room feed is rebuilt.
            let from_turn: Vec<String> = feed[feed_before..]
                .iter()
                .filter(|l| keep_on_scene_rebuild(l.trim()))
                .map(|l| l.trim().to_string())
                .filter(|l| l != "— scene —")
                .collect();
            let mut scene_lines = if !from_turn.is_empty() {
                from_turn
            } else {
                with_spinner("setting the scene", async {
                    kernel.scene_change_lines(Some(llm as &dyn LlmClient), Some(line))
                })
                .await
            };
            // Room changed but arrival was claimed / missed — never blank the page.
            if scene_lines.is_empty() {
                scene_lines = with_spinner("setting the scene", async {
                    kernel.scene_arrival_lines(Some(llm as &dyn LlmClient), Some(line))
                })
                .await;
            }
            if !scene_lines.is_empty() {
                feed.clear();
                push_scene_lines(&mut feed, &scene_lines);
                refresh_hex_page(&sticky, &feed, kernel);
                feed_printed = feed.len();
            } else {
                // Still nothing to paint — update Present, keep the scroll.
                refresh_hex_page(&sticky, &feed, kernel);
                feed_printed = feed.len();
            }
        } else if feed.len() > feed_printed {
            // Same room (look, talk, opaque "doesn't understand", …): still clear+redraw
            // so the reply sits inside the framed board — scroll-append alone looks like
            // the line was never taken. Sticky already refreshed so a kill shows (dead).
            refresh_hex_page(&sticky, &feed, kernel);
            feed_printed = feed.len();
        }

        const MAX_FEED: usize = 500;
        if feed.len() > MAX_FEED {
            let skip = feed.len() - MAX_FEED;
            feed = feed.split_off(skip);
            feed.insert(0, "…".into());
            feed_printed = feed_printed.saturating_sub(skip);
            if feed_printed > feed.len() {
                feed_printed = feed.len();
            }
        }
    }
}

/// Lines that belong on the rebuilt room page after a location change.
fn keep_on_scene_rebuild(t: &str) -> bool {
    t.starts_with('🪶')
        || t.starts_with("— scene —")
        || t.starts_with("♟️")
        || t.starts_with('🎲')
        || t.starts_with('⚠')
        || t.starts_with("🗡️")
        || t.starts_with("⚔️")
        || t.starts_with('💨')
        || t.starts_with('💀')
        || t.starts_with('🏁')
        || t.starts_with('💫')
        || t.starts_with('🔧')
}

/// Append scene paint lines (`— scene —` header + transition/arrival).
fn push_scene_lines(feed: &mut Vec<String>, lines: &[String]) {
    let mut any = false;
    for l in lines {
        let l = l.trim();
        if !l.is_empty() && !is_ui_noise(l) {
            if !any {
                feed.push("— scene —".into());
                any = true;
            }
            feed.push(l.to_string());
        }
    }
}

/// After a live beat hook, skip turn lines already flushed into `feed` this turn.
fn push_turn_lines_skipping_live(feed: &mut Vec<String>, lines: &[String], feed_before: usize) {
    let already: std::collections::HashSet<&str> = feed[feed_before..]
        .iter()
        .map(|s| s.as_str())
        .collect();
    let fresh: Vec<String> = lines
        .iter()
        .flat_map(|l| l.split('\n'))
        .map(str::trim)
        .filter(|p| !p.is_empty() && !already.contains(*p))
        .map(|p| p.to_string())
        .collect();
    if fresh.is_empty() {
        return;
    }
    push_turn_lines(feed, &fresh);
}

/// Append one turn's lines in order; drop duplicate success banners after a check line.
fn push_turn_lines(feed: &mut Vec<String>, lines: &[String]) {
    let mut saw_check_outcome = false;
    let mut narrating = false;
    for l in lines {
        for part in l.split('\n') {
            let part = part.trim();
            if part.is_empty() || is_ui_noise(part) {
                continue;
            }
            if part.contains('→') && (part.contains('✅') || part.contains('❌')) {
                saw_check_outcome = true;
                narrating = false;
                feed.push(part.to_string());
                continue;
            }
            if saw_check_outcome
                && (part.starts_with("✅ Success") || part.starts_with("❌ Failure"))
            {
                continue;
            }
            saw_check_outcome = false;

            if part.starts_with('🪶') {
                narrating = true;
                feed.push(part.to_string());
            } else if narrating
                && !part.starts_with('💬')
                && !part.starts_with("🎬")
                && !part.starts_with('🎲')
                && !part.starts_with("♟️")
                && !part.starts_with('🩺')
            {
                feed.push(format!("🪶 {part}"));
            } else {
                narrating = part.starts_with('🪶');
                feed.push(part.to_string());
            }
        }
    }
}

/// Full-screen framed page (scene change, session start, game over).
fn refresh_hex_page(sticky: &[String], feed: &[String], kernel: &Kernel) {
    let footer = kernel.status_footer();
    let player = kernel.player_display_name();
    let sticky_lines = sticky.len() + 2;
    let footer_lines = footer.lines().count() + 4;
    let scroll_rows = term_height().saturating_sub(sticky_lines + footer_lines + 2);
    let visible = scroll_tail(feed, scroll_rows);
    let mut body = sticky.join("\n");
    if !visible.is_empty() {
        body.push_str("\n\n");
        body.push_str(&visible.join("\n"));
    }
    draw_board(&kernel.play_board_title("HexBee RPG"), &body, &footer, &player);
}

fn is_ui_noise(part: &str) -> bool {
    let lower = part.to_lowercase();
    lower.starts_with("loc:")
        || lower.starts_with("memory:")
        || lower.starts_with("❤️ hp")
        || lower.starts_with("hp ")
        || (lower.contains("❤️ hp") && lower.contains("gold"))
        || lower.contains("return only json")
        || lower.starts_with("framing:")
        || lower.starts_with("beat:")
}

/// Bare `exit` / `exit.` — program quit (with confirmation). Multi-word is play.
fn is_bare_exit(line: &str) -> bool {
    let trimmed = line
        .trim()
        .trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
    trimmed.eq_ignore_ascii_case("exit")
}

fn confirm_exit(editor: &mut LineEditor) -> bool {
    match editor.prompt("Exit HexBee? [y/N]") {
        Ok(Some(ans)) => {
            let a = ans.trim().to_lowercase();
            matches!(a.as_str(), "y" | "yes")
        }
        Ok(None) | Err(_) => false,
    }
}

/// If the PC look/description is blank, prompt for free-text and persist it.
fn prompt_blank_look_if_needed(
    kernel: &mut Kernel,
    editor: &mut LineEditor,
    llm: &DualOllamaClient,
) {
    if !kernel.look_is_blank() {
        return;
    }
    let name = kernel.player_display_name();
    loop {
        draw_board(
            &kernel.play_board_title("HexBee RPG"),
            &format!(
                "{name}'s look is blank.\nDescribe how you appear — a short free-text line."
            ),
            "e.g. a scarred dwarf with a crooked grin · Enter when ready",
            &name,
        );
        let reply = prompt_line(kernel, editor, llm, "look>");
        match kernel.apply_player_look(&reply) {
            Ok(()) => break,
            Err(e) => warn!(%e, "invalid look"),
        }
    }
}

/// Load user MCP servers (`HEXBEE_MCP_CONFIG` or `~/.config/hexbee/mcp.toml`).
fn attach_mcp_registry(kernel: &mut Kernel) {
    let path = resolve_config_path();
    match McpRegistry::from_default_config() {
        Ok(reg) => {
            let n = reg.server_ids().len();
            if n == 0 {
                info!(path = %path.display(), "MCP config empty or missing");
            } else {
                info!(path = %path.display(), servers = n, "MCP registry loaded");
            }
            let backend: Arc<dyn McpBackend> = Arc::new(reg);
            kernel.set_mcp(Some(backend));
        }
        Err(e) => {
            warn!(path = %path.display(), %e, "MCP config failed to load");
            kernel.set_mcp(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::keep_on_scene_rebuild;

    #[test]
    fn scene_rebuild_keeps_organ_traces() {
        assert!(keep_on_scene_rebuild("🔧 Purpose Act targets=[Hall] hint=go"));
        assert!(keep_on_scene_rebuild("🪶 You look around."));
        assert!(!keep_on_scene_rebuild("Present: Ogre Soldier [Ogre#1]"));
    }
}
