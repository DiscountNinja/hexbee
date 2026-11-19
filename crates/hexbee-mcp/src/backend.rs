use serde_json::Value;

use crate::error::McpResult;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolInfo {
    pub name: String,
    pub description: Option<String>,
}

/// Sync façade over MCP servers (real or fake). Kernel / REPL call this under the gate.
pub trait McpBackend: Send + Sync {
    fn server_ids(&self) -> Vec<String>;
    fn list_tools(&self, server_id: &str) -> McpResult<Vec<McpToolInfo>>;
    fn call_tool(
        &self,
        server_id: &str,
        tool: &str,
        arguments: Value,
    ) -> McpResult<Value>;
}
