use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{McpError, McpResult};

/// One user-configured MCP server (stdio child process).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpServerConfig {
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct McpFile {
    #[serde(default)]
    servers: Vec<McpServerConfig>,
}

/// Default `~/.config/hexbee/mcp.toml` (or `$XDG_CONFIG_HOME/hexbee/mcp.toml`).
pub fn default_config_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("hexbee").join("mcp.toml");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("hexbee")
            .join("mcp.toml");
    }
    PathBuf::from("mcp.toml")
}

/// Resolve config path: `HEXBEE_MCP_CONFIG` override, else default.
pub fn resolve_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("HEXBEE_MCP_CONFIG") {
        return PathBuf::from(p);
    }
    default_config_path()
}

/// Load servers from a TOML file. Missing file ⇒ empty list (not an error).
pub fn load_servers(path: &Path) -> McpResult<Vec<McpServerConfig>> {
    if !path.exists() {
        return Ok(vec![]);
    }
    let text = std::fs::read_to_string(path)?;
    let file: McpFile = toml::from_str(&text)
        .map_err(|e| McpError::Config(format!("{}: {e}", path.display())))?;
    for s in &file.servers {
        if s.id.trim().is_empty() {
            return Err(McpError::Config("server id must be non-empty".into()));
        }
        if s.command.trim().is_empty() {
            return Err(McpError::Config(format!(
                "server `{}` has empty command",
                s.id
            )));
        }
        if s.id.contains('.') || s.id.contains(' ') {
            return Err(McpError::Config(format!(
                "server id `{}` must be a single token (no dots or spaces)",
                s.id
            )));
        }
    }
    Ok(file.servers)
}

/// Load from `HEXBEE_MCP_CONFIG` or the default path.
pub fn load_servers_default() -> McpResult<Vec<McpServerConfig>> {
    load_servers(&resolve_config_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_servers_toml() {
        let dir = std::env::temp_dir().join(format!(
            "hexbee-mcp-cfg-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcp.toml");
        std::fs::write(
            &path,
            r#"
[[servers]]
id = "demo"
command = "echo"
args = ["-n"]
"#,
        )
        .unwrap();
        let servers = load_servers(&path).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].id, "demo");
        assert_eq!(servers[0].command, "echo");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_empty() {
        let path = std::env::temp_dir().join("hexbee-mcp-missing-nope.toml");
        let _ = std::fs::remove_file(&path);
        assert!(load_servers(&path).unwrap().is_empty());
    }
}
