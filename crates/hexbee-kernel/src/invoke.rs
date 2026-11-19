use hexbee_mcp::{capability_for_server, server_id_from_capability, McpBackend};
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::gate::{CapabilityGate, GateDecision, LockRequest};

#[derive(Debug, Clone)]
pub enum InvokeResult {
    Allowed(Value),
    Denied(String),
    Locked { id: String, payload: Value },
}

pub fn is_mcp_capability(capability: &str) -> bool {
    server_id_from_capability(capability).is_some()
}

/// Gate a capability request; on Allow and MCP, call the tool immediately.
pub fn invoke_capability(
    gate: &mut CapabilityGate,
    mcp: Option<&dyn McpBackend>,
    capability: &str,
    payload: Value,
) -> InvokeResult {
    match gate.check_capability(capability, payload.clone()) {
        GateDecision::Deny(reason) => InvokeResult::Denied(reason),
        GateDecision::Lock(req) => InvokeResult::Locked {
            id: req.id,
            payload: req.payload,
        },
        GateDecision::Allow => match execute_mcp_payload(mcp, &payload) {
            Ok(v) => InvokeResult::Allowed(v),
            Err(e) => InvokeResult::Denied(e),
        },
    }
}

/// Build payload and capability for `mcp call <server> <tool> <args>`.
pub fn mcp_call_request(server: &str, tool: &str, arguments: Value) -> (String, Value) {
    let capability = capability_for_server(server);
    let payload = json!({
        "server": server,
        "tool": tool,
        "arguments": arguments,
    });
    (capability, payload)
}

pub fn execute_mcp_lock(
    mcp: Option<&dyn McpBackend>,
    req: &LockRequest,
) -> Result<String, String> {
    let value = execute_mcp_payload(mcp, &req.payload)?;
    Ok(format!("MCP result: {value}"))
}

fn execute_mcp_payload(mcp: Option<&dyn McpBackend>, payload: &Value) -> Result<Value, String> {
    let Some(backend) = mcp else {
        return Err("no MCP registry configured".into());
    };
    let server = payload
        .get("server")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "lock payload missing server".to_string())?;
    let tool = payload
        .get("tool")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "lock payload missing tool".to_string())?;
    let arguments = payload.get("arguments").cloned().unwrap_or(Value::Object(Default::default()));
    info!(%server, %tool, "MCP tool call");
    backend.call_tool(server, tool, arguments).map_err(|e| {
        warn!(%e, "MCP tool call failed");
        e.to_string()
    })
}

pub fn format_mcp_list(mcp: Option<&dyn McpBackend>) -> String {
    let Some(backend) = mcp else {
        return "MCP: no registry loaded (check ~/.config/hexbee/mcp.toml).".into();
    };
    let ids = backend.server_ids();
    if ids.is_empty() {
        return "MCP: no servers configured.".into();
    }
    let mut lines = vec!["MCP servers:".to_string()];
    for id in ids {
        match backend.list_tools(&id) {
            Ok(tools) if tools.is_empty() => {
                lines.push(format!("  {id} — (no tools)"));
            }
            Ok(tools) => {
                let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
                lines.push(format!("  {id} — {}", names.join(", ")));
            }
            Err(e) => lines.push(format!("  {id} — error: {e}")),
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_mcp::{FakeMcp, McpToolInfo};
    use hexbee_store::{CapabilityKind, GrantEntry, HexConfig};
    use std::sync::Arc;

    fn gate_with(capability: &str, kind: CapabilityKind) -> CapabilityGate {
        let mut cfg = HexConfig::default();
        cfg.grants.push(GrantEntry {
            capability: capability.into(),
            kind,
            writable_paths: vec![],
        });
        CapabilityGate::new(cfg)
    }

    #[test]
    fn deny_without_grant() {
        let mut gate = CapabilityGate::new(HexConfig::default());
        let fake = FakeMcp::new().with_server(
            "demo",
            vec![McpToolInfo {
                name: "echo".into(),
                description: None,
            }],
        );
        let (cap, payload) = mcp_call_request("demo", "echo", json!({}));
        let result = invoke_capability(&mut gate, Some(&fake), &cap, payload);
        assert!(matches!(result, InvokeResult::Denied(_)));
        assert_eq!(fake.call_count(), 0);
    }

    #[test]
    fn grant_calls_immediately() {
        let mut gate = gate_with("mcp.demo.call", CapabilityKind::Grant);
        let fake = FakeMcp::new().with_server(
            "demo",
            vec![McpToolInfo {
                name: "echo".into(),
                description: None,
            }],
        );
        let (cap, payload) = mcp_call_request("demo", "echo", json!({"x": 1}));
        let result = invoke_capability(&mut gate, Some(&fake), &cap, payload);
        assert!(matches!(result, InvokeResult::Allowed(_)));
        assert_eq!(fake.call_count(), 1);
    }

    #[test]
    fn lock_queues_then_approve_executes() {
        let mut gate = gate_with("mcp.demo.call", CapabilityKind::Lock);
        let fake = Arc::new(FakeMcp::new().with_server(
            "demo",
            vec![McpToolInfo {
                name: "echo".into(),
                description: None,
            }],
        ));
        let (cap, payload) = mcp_call_request("demo", "echo", json!({"x": 1}));
        let result = invoke_capability(&mut gate, Some(fake.as_ref()), &cap, payload);
        let id = match result {
            InvokeResult::Locked { id, .. } => id,
            other => panic!("expected Locked, got {other:?}"),
        };
        assert_eq!(fake.call_count(), 0);
        let req = gate.locks.approve(&id).expect("approve");
        let out = execute_mcp_lock(Some(fake.as_ref()), &req).expect("exec");
        assert!(out.contains("MCP result"));
        assert_eq!(fake.call_count(), 1);
    }
}
