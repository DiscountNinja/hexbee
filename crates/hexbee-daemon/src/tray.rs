//! Linux tray / autostart helpers for the daemon.
//!
//! Installs the HexBee icon into the user icon theme, writes an autostart
//! `.desktop` that references it, and runs a lightweight status watcher that
//! can raise `notify-send` alerts (with that icon) when the daemon drops.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use tracing::{info, warn};

use crate::client::DaemonClient;
use crate::error::{DaemonError, DaemonResult};

/// Canonical brand icon shipped in the repo (`assets/hexbee-icon.png`).
const ICON_PNG: &[u8] = include_bytes!("../../../assets/hexbee-icon.png");

pub fn installed_icon_path() -> DaemonResult<PathBuf> {
    let dir = dirs::data_dir()
        .ok_or_else(|| DaemonError::Msg("no data dir".into()))?
        .join("icons")
        .join("hicolor")
        .join("256x256")
        .join("apps");
    Ok(dir.join("hexbee.png"))
}

/// Write the brand icon into the user hicolor theme (idempotent).
pub fn install_icon() -> DaemonResult<PathBuf> {
    let path = installed_icon_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, ICON_PNG)?;
    // Also keep a copy under the HexBee data dir for notify-send absolute paths.
    let data_icon = dirs::data_dir()
        .ok_or_else(|| DaemonError::Msg("no data dir".into()))?
        .join("hexbee")
        .join("hexbee-icon.png");
    if let Some(parent) = data_icon.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&data_icon, ICON_PNG)?;
    info!(path = %path.display(), "installed hexbee icon");
    Ok(path)
}

pub fn autostart_desktop_path() -> DaemonResult<PathBuf> {
    let dir = dirs::config_dir()
        .ok_or_else(|| DaemonError::Msg("no config dir".into()))?
        .join("autostart");
    Ok(dir.join("hexbee-daemon.desktop"))
}

pub fn install_autostart(daemon_bin: &str) -> DaemonResult<PathBuf> {
    let icon = install_icon()?;
    let path = autostart_desktop_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=HexBee Daemon\n\
         Comment=HexBee control-plane daemon\n\
         Exec={daemon_bin} daemon\n\
         Icon={icon}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n\
         StartupNotify=false\n",
        icon = icon.display()
    );
    fs::write(&path, content)?;
    info!(path = %path.display(), "installed daemon autostart");
    Ok(path)
}

pub fn uninstall_autostart() -> DaemonResult<()> {
    let path = autostart_desktop_path()?;
    if path.exists() {
        fs::remove_file(&path)?;
        info!(path = %path.display(), "removed daemon autostart");
    }
    Ok(())
}

fn icon_for_notify() -> Option<PathBuf> {
    let data = dirs::data_dir()?.join("hexbee").join("hexbee-icon.png");
    if data.exists() {
        return Some(data);
    }
    let theme = installed_icon_path().ok()?;
    theme.exists().then_some(theme)
}

fn notify(title: &str, body: &str) {
    let mut cmd = Command::new("notify-send");
    if let Some(icon) = icon_for_notify() {
        cmd.args(["-i", &icon.display().to_string()]);
    }
    let _ = cmd.args([title, body]).status();
}

/// Poll daemon health; notify on transitions. Suitable for a tray-adjacent process.
pub async fn run_tray_watcher(base_url: &str) -> DaemonResult<()> {
    let _ = install_icon();
    let client = DaemonClient::new(base_url);
    let mut was_up: Option<bool> = None;
    info!("tray watcher started (poll {base_url})");
    println!("HexBee tray watcher — Ctrl-C to stop. Watching {base_url}");
    loop {
        let up = client.health().await.is_ok();
        match (was_up, up) {
            (None, true) => {
                println!("daemon: up");
                notify("HexBee", "Daemon is up");
            }
            (None, false) => {
                println!("daemon: down (waiting)");
            }
            (Some(true), false) => {
                warn!("daemon went down");
                println!("daemon: DOWN");
                notify("HexBee", "Daemon went down");
            }
            (Some(false), true) => {
                info!("daemon recovered");
                println!("daemon: up again");
                notify("HexBee", "Daemon recovered");
            }
            _ => {}
        }
        was_up = Some(up);
        if up {
            if let Ok(status) = client.status().await {
                let workers = status
                    .get("workers")
                    .and_then(|w| w.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let jobs = status
                    .get("recent_jobs")
                    .and_then(|w| w.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                println!("status: workers={workers} recent_jobs={jobs}");
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
