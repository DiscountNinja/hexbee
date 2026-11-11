//! Hard gate when the language-model API is down: retry, cancel, or auto-reconnect.
//!
//! Later feature (not built here): cloud multi-provider failover — if the primary
//! API is dead, try a configured secondary (cloud or other local).

use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use hexbee_kernel::Kernel;
use hexbee_provider::{DualOllamaClient, LlmClient, LlmStatus};

use crate::ui::{draw_board, LineEditor};

const RECONNECT_INTERVAL: Duration = Duration::from_secs(3);
const GATE_POLL: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateCommand {
    Retry,
    Cancel,
    /// Empty line or unrecognized — keep waiting.
    Ignore,
}

/// Parse gate input: retry / cancel (and quit aliases).
pub fn parse_gate_command(line: &str) -> GateCommand {
    match line.trim().to_lowercase().as_str() {
        "retry" | "r" => GateCommand::Retry,
        "cancel" | "quit" | "exit" | "q" => GateCommand::Cancel,
        _ => GateCommand::Ignore,
    }
}

fn offline_detail(status: &LlmStatus) -> String {
    match status {
        LlmStatus::Offline { detail } => detail.clone(),
        LlmStatus::Online { .. } => String::new(),
    }
}

fn gate_body(detail: &str) -> String {
    format!(
        "HexBee needs a working language model.\n\
         {detail}\n\n\
         Type retry to probe now, or cancel to quit.\n\
         Auto-reconnect is trying in the background."
    )
}

/// Block until the LLM probe is online, or quit the process on cancel.
/// Returns only when online (caller continues). Cancel saves and exits.
pub fn ensure_llm_or_exit(kernel: &mut Kernel, llm: &DualOllamaClient, _editor: &mut LineEditor) {
    kernel.refresh_ai_status(Some(llm as &dyn LlmClient));
    if kernel.ai_online() {
        return;
    }

    let stop = Arc::new(AtomicBool::new(false));
    let online_flag = Arc::new(AtomicBool::new(false));

    let stop_bg = stop.clone();
    let online_bg = online_flag.clone();
    let llm_bg = llm.clone();
    let bg = thread::spawn(move || {
        while !stop_bg.load(Ordering::SeqCst) {
            thread::sleep(RECONNECT_INTERVAL);
            if stop_bg.load(Ordering::SeqCst) {
                break;
            }
            // Dedicated runtime for probe — gate runs on the main async runtime's blocking path.
            let status = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(llm_bg.probe()),
                Err(_) => continue,
            };
            if status.is_online() {
                online_bg.store(true, Ordering::SeqCst);
                break;
            }
        }
    });

    let (cmd_tx, cmd_rx) = mpsc::channel::<String>();
    let stop_stdin = stop.clone();
    // Detached: read_line cannot be interrupted; abandon on Online (next Enter wakes it).
    let _stdin_thread = thread::Builder::new()
        .name("hexbee-llm-gate-stdin".into())
        .spawn(move || {
            let stdin = io::stdin();
            let mut locked = stdin.lock();
            let mut line = String::new();
            while !stop_stdin.load(Ordering::SeqCst) {
                line.clear();
                match locked.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if cmd_tx.send(line.clone()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        })
        .expect("spawn llm gate stdin");

    loop {
        if online_flag.load(Ordering::SeqCst) {
            stop.store(true, Ordering::SeqCst);
            kernel.refresh_ai_status(Some(llm as &dyn LlmClient));
            let _ = bg.join();
            eprintln!("AI reconnected — continuing.");
            return;
        }

        kernel.refresh_ai_status(Some(llm as &dyn LlmClient));
        if kernel.ai_online() {
            stop.store(true, Ordering::SeqCst);
            let _ = bg.join();
            eprintln!("AI online — continuing.");
            return;
        }
        let mut detail = offline_detail(kernel.ai_status());
        if detail.is_empty() {
            detail = "provider offline".into();
        }

        draw_board(
            &format!("HexBee{}", kernel.ai_status().title_suffix()),
            &gate_body(&detail),
            "💡 retry · cancel · auto-reconnect running",
            "",
        );
        print!("retry/cancel> ");
        let _ = io::stdout().flush();

        match cmd_rx.recv_timeout(GATE_POLL) {
            Ok(raw) => match parse_gate_command(&raw) {
                GateCommand::Retry => {
                    kernel.refresh_ai_status(Some(llm as &dyn LlmClient));
                    if kernel.ai_online() {
                        stop.store(true, Ordering::SeqCst);
                        let _ = bg.join();
                        eprintln!("AI online — continuing.");
                        return;
                    }
                }
                GateCommand::Cancel => {
                    stop.store(true, Ordering::SeqCst);
                    kernel.save_if_dirty();
                    eprintln!("Stopping models…");
                    llm.unload_models_blocking();
                    eprintln!("👋 Bye.");
                    std::process::exit(0);
                }
                GateCommand::Ignore => {}
            },
            Err(RecvTimeoutError::Timeout) => {
                // Check auto-reconnect flag next loop.
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop.store(true, Ordering::SeqCst);
                kernel.save_if_dirty();
                eprintln!("Stopping models…");
                llm.unload_models_blocking();
                eprintln!("👋 Bye.");
                std::process::exit(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn parse_retry_and_cancel() {
        assert_eq!(parse_gate_command("retry"), GateCommand::Retry);
        assert_eq!(parse_gate_command("R"), GateCommand::Retry);
        assert_eq!(parse_gate_command("cancel"), GateCommand::Cancel);
        assert_eq!(parse_gate_command("quit"), GateCommand::Cancel);
        assert_eq!(parse_gate_command("q"), GateCommand::Cancel);
        assert_eq!(parse_gate_command(""), GateCommand::Ignore);
        assert_eq!(parse_gate_command("play tavern"), GateCommand::Ignore);
    }

    #[test]
    fn reconnect_flag_clears_wait_without_retry_command() {
        // Unit stand-in for auto-reconnect: flag going Online ends the wait loop.
        let online = Arc::new(AtomicBool::new(false));
        let online2 = online.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            online2.store(true, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        while !online.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "reconnect flag should clear wait"
            );
        }
        assert!(online.load(Ordering::SeqCst));
    }
}
