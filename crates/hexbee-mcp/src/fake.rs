use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::backend::{McpBackend, McpToolInfo};
use crate::error::{McpError, McpResult};

/// In-memory MCP backend for tests (no child processes).
#[derive(Debug, Default)]
pub struct FakeMcp {
    tools: HashMap<String, Vec<McpToolInfo>>,
    /// Recorded calls: (server, tool, args)
    pub calls: Mutex<Vec<(String, String, Value)>>,
    /// Optional forced error for `call_tool`.
    pub fail_with: Mutex<Option<String>>,
}

impl FakeMcp {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_server(mut self, id: impl Into<String>, tools: Vec<McpToolInfo>) -> Self {
        self.tools.insert(id.into(), tools);
        self
    }

    pub fn call_count(&self) -> usize {
        self.calls.lock().map(|c| c.len()).unwrap_or(0)
    }
}

impl McpBackend for FakeMcp {
    fn server_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self.tools.keys().cloned().collect();
        ids.sort();
        ids
    }

    fn list_tools(&self, server_id: &str) -> McpResult<Vec<McpToolInfo>> {
        self.tools
            .get(server_id)
            .cloned()
            .ok_or_else(|| McpError::UnknownServer(server_id.into()))
    }

    fn call_tool(
        &self,
        server_id: &str,
        tool: &str,
        arguments: Value,
    ) -> McpResult<Value> {
        if !self.tools.contains_key(server_id) {
            return Err(McpError::UnknownServer(server_id.into()));
        }
        if let Ok(mut slot) = self.fail_with.lock() {
            if let Some(detail) = slot.take() {
                return Err(McpError::Tool {
                    server: server_id.into(),
                    tool: tool.into(),
                    detail,
                });
            }
        }
        if let Ok(mut calls) = self.calls.lock() {
            calls.push((server_id.into(), tool.into(), arguments.clone()));
        }
        Ok(json!({
            "ok": true,
            "server": server_id,
            "tool": tool,
            "arguments": arguments,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_lists_and_calls() {
        let fake = FakeMcp::new().with_server(
            "demo",
            vec![McpToolInfo {
                name: "echo".into(),
                description: Some("echo".into()),
            }],
        );
        assert_eq!(fake.server_ids(), vec!["demo".to_string()]);
        let tools = fake.list_tools("demo").unwrap();
        assert_eq!(tools[0].name, "echo");
        let out = fake
            .call_tool("demo", "echo", json!({"msg": "hi"}))
            .unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(fake.call_count(), 1);
    }
}
