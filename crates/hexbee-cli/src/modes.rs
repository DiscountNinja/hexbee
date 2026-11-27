//! Subcommands: daemon, client, tray, device-sim.

use std::path::PathBuf;

use hexbee_core::init_logging;
use hexbee_daemon::{
    default_data_dir, run_daemon, tray, DaemonClient, DaemonConfig, GatewayConfig,
};
use tracing::info;

pub async fn dispatch(args: &[String]) -> Result<(), String> {
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("play");
    match cmd {
        "play" | "repl" => Ok(()), // caller continues into REPL
        "daemon" => run_daemon_cmd(args).await,
        "client" => run_client_cmd(args).await,
        "tray" => run_tray_cmd(args).await,
        "device-sim" => run_device_sim(args).await,
        "help" | "-h" | "--help" => {
            print_help();
            Ok(())
        }
        other => Err(format!(
            "unknown command '{other}'. Try: play | daemon | client | tray | device-sim | help"
        )),
    }
}

pub fn is_repl(args: &[String]) -> bool {
    matches!(
        args.first().map(|s| s.as_str()),
        None | Some("play") | Some("repl")
    )
}

fn print_help() {
    println!(
        "\
HexBee

  hexbee                 Play REPL (default)
  hexbee play            Play REPL
  hexbee daemon          Run control-plane daemon (localhost:7420)
  hexbee client <cmd>    Thin operator client
  hexbee tray            Status watcher + notifications
  hexbee tray install-autostart
  hexbee tray uninstall-autostart
  hexbee device-sim      Simulate Android kiosk (pair + press + clip)

client commands:
  status | events | jobs | workers | devices | projects | tools | locks
  pair [name] | cancel <job_id> | grant <capability> <kind>
  project <objective...>     create company project
  show <project_id>          project + work orders
  pause|continue|pcancel <project_id>
  tick                       run one company manager tick
  questions <project_id>
  answer <project_id> <question_id> <text...>
  approve|deny <lock_id>
"
    );
}

async fn run_daemon_cmd(args: &[String]) -> Result<(), String> {
    let _ = init_logging();
    let mut config = DaemonConfig::default();
    if let Some(i) = args.iter().position(|a| a == "--data-dir") {
        if let Some(p) = args.get(i + 1) {
            config.data_dir = PathBuf::from(p);
        }
    }
    if let Some(i) = args.iter().position(|a| a == "--bind") {
        if let Some(b) = args.get(i + 1) {
            config.bind = b.parse().map_err(|e| format!("bad --bind: {e}"))?;
        }
    }
    // Prefer user config for model if present
    let cfg = hexbee_core::Config::default();
    config.gateway = GatewayConfig {
        default_model: cfg.ollama_dialog_model.clone(),
        ollama_base_url: cfg.ollama_base_url.clone(),
        default_num_predict: 512,
        think: false,
    };
    info!(data_dir = %config.data_dir.display(), bind = %config.bind, "starting daemon");
    eprintln!(
        "HexBee daemon — data {} — http://{}",
        config.data_dir.display(),
        config.bind
    );
    run_daemon(config).await.map_err(|e| e.to_string())
}

async fn run_client_cmd(args: &[String]) -> Result<(), String> {
    let client = DaemonClient::default_local();
    let sub = args.get(1).map(|s| s.as_str()).unwrap_or("status");
    let value = match sub {
        "status" => client.status().await,
        "events" => client.events(30).await,
        "jobs" => client.jobs(30).await,
        "workers" => client.workers().await,
        "devices" => client.devices().await,
        "projects" => client.projects(30).await,
        "tools" => client.company_tools().await,
        "locks" => client.locks(30).await,
        "tick" => client.company_tick().await,
        "questions" => {
            let id = args.get(2).ok_or("usage: client questions <project_id>")?;
            client.questions(id).await
        }
        "answer" => {
            let pid = args.get(2).ok_or("usage: client answer <project_id> <question_id> <text...>")?;
            let qid = args.get(3).ok_or("usage: client answer <project_id> <question_id> <text...>")?;
            let text = args[4..].join(" ");
            if text.trim().is_empty() {
                return Err("usage: client answer <project_id> <question_id> <text...>".into());
            }
            client.answer_question(pid, qid, &text).await
        }
        "project" => {
            let objective = args[2..].join(" ");
            if objective.trim().is_empty() {
                return Err("usage: client project <objective...>".into());
            }
            client.create_project(&objective).await
        }
        "show" => {
            let id = args.get(2).ok_or("usage: client show <project_id>")?;
            client.project(id).await
        }
        "pause" => {
            let id = args.get(2).ok_or("usage: client pause <project_id>")?;
            client.pause_project(id).await
        }
        "continue" => {
            let id = args.get(2).ok_or("usage: client continue <project_id>")?;
            client.continue_project(id).await
        }
        "pair" => {
            let name = args.get(2).map(|s| s.as_str()).unwrap_or("kiosk-1");
            client.pair_device(name, "android_kiosk").await
        }
        "cancel" => {
            let id = args.get(2).ok_or("usage: client cancel <job_id>")?;
            client.cancel_job(id).await
        }
        "pcancel" => {
            let id = args.get(2).ok_or("usage: client pcancel <project_id>")?;
            client.cancel_project(id).await
        }
        "approve" => {
            let id = args.get(2).ok_or("usage: client approve <lock_id>")?;
            client.approve_lock(id).await
        }
        "deny" => {
            let id = args.get(2).ok_or("usage: client deny <lock_id>")?;
            client.deny_lock(id).await
        }
        "grant" => {
            let cap = args.get(2).ok_or("usage: client grant <capability> <kind>")?;
            let kind = args.get(3).ok_or("usage: client grant <capability> <kind>")?;
            client.set_grant(cap, kind).await
        }
        other => return Err(format!("unknown client command '{other}'")),
    }
    .map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
    Ok(())
}

async fn run_tray_cmd(args: &[String]) -> Result<(), String> {
    match args.get(1).map(|s| s.as_str()) {
        Some("install-autostart") => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let path = tray::install_autostart(&exe.display().to_string())
                .map_err(|e| e.to_string())?;
            println!("installed {}", path.display());
            Ok(())
        }
        Some("uninstall-autostart") => {
            tray::uninstall_autostart().map_err(|e| e.to_string())?;
            println!("autostart removed");
            Ok(())
        }
        _ => tray::run_tray_watcher("http://127.0.0.1:7420")
            .await
            .map_err(|e| e.to_string()),
    }
}

async fn run_device_sim(args: &[String]) -> Result<(), String> {
    let client = DaemonClient::default_local();
    let name = args.get(1).map(|s| s.as_str()).unwrap_or("sim-kiosk");
    eprintln!("pairing device '{name}'…");
    let paired = client
        .pair_device(name, "android_kiosk")
        .await
        .map_err(|e| e.to_string())?;
    let token = paired
        .pointer("/device/pairing_token")
        .and_then(|v| v.as_str())
        .ok_or("pair response missing token")?
        .to_string();
    eprintln!("token={token}");
    eprintln!("doorbell press…");
    let press = client
        .doorbell_press(&token)
        .await
        .map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string_pretty(&press).unwrap_or_default());
    eprintln!("uploading stub clip…");
    let clip = b"fake-doorbell-clip-bytes";
    let up = client
        .upload_clip(&token, "doorbell-clip.bin", clip.to_vec(), 20)
        .await
        .map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string_pretty(&up).unwrap_or_default());
    eprintln!("device-sim done. data dir hint: {}", default_data_dir().display());
    Ok(())
}
