//! HexBee MCP client — connect to user-configured stdio servers.
//!
//! Spawning children is program-owned. Tool calls must still pass the
//! capability gate (`mcp.<server>.call`) in the kernel.

mod backend;
mod config;
mod error;
mod fake;
mod registry;

pub use backend::{McpBackend, McpToolInfo};
pub use config::{
    default_config_path, load_servers, load_servers_default, resolve_config_path, McpServerConfig,
};
pub use error::{McpError, McpResult};
pub use fake::FakeMcp;
pub use registry::McpRegistry;

/// Capability string for a configured server: `mcp.<server_id>.call`.
pub fn capability_for_server(server_id: &str) -> String {
    format!("mcp.{server_id}.call")
}

/// Parse `mcp.<server_id>.call` → `Some(server_id)`.
pub fn server_id_from_capability(capability: &str) -> Option<&str> {
    let rest = capability.strip_prefix("mcp.")?;
    let (server, suffix) = rest.rsplit_once('.')?;
    if suffix == "call" && !server.is_empty() && !server.contains('.') {
        Some(server)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_round_trip() {
        assert_eq!(capability_for_server("filesystem"), "mcp.filesystem.call");
        assert_eq!(
            server_id_from_capability("mcp.filesystem.call"),
            Some("filesystem")
        );
        assert_eq!(server_id_from_capability("mail.send"), None);
        assert_eq!(server_id_from_capability("mcp.a.b.call"), None);
    }
}
