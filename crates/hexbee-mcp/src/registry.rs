use std::collections::HashMap;

use rmcp::{
    model::{CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation},
    service::RunningService,
    transport::{ConfigureCommandExt, TokioChildProcess},
    RoleClient, ServiceExt,
};
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::backend::{McpBackend, McpToolInfo};
use crate::config::McpServerConfig;
use crate::error::{McpError, McpResult};

type ClientService = RunningService<RoleClient, ClientConfig>;

/// Lazy stdio MCP client registry (program-owned child processes).
pub struct McpRegistry {
    configs: HashMap<String, McpServerConfig>,
    clients: Mutex<HashMap<String, ClientService>>,
}

impl McpRegistry {
    pub fn new(servers: Vec<McpServerConfig>) -> Self {
        let mut configs = HashMap::new();
        for s in servers {
            configs.insert(s.id.clone(), s);
        }
        Self {
            configs,
            clients: Mutex::new(HashMap::new()),
        }
    }

    pub fn from_default_config() -> McpResult<Self> {
        Ok(Self::new(crate::config::load_servers_default()?))
    }

    fn config(&self, server_id: &str) -> McpResult<&McpServerConfig> {
        self.configs
            .get(server_id)
            .ok_or_else(|| McpError::UnknownServer(server_id.into()))
    }

    fn block_on<F, T>(fut: F) -> McpResult<T>
    where
        F: std::future::Future<Output = McpResult<T>>,
    {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return tokio::task::block_in_place(|| handle.block_on(fut));
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| McpError::Protocol(e.to_string()))?;
        rt.block_on(fut)
    }

    async fn connect_one(cfg: &McpServerConfig) -> McpResult<ClientService> {
        let mut cmd = Command::new(&cfg.command);
        cmd.args(&cfg.args);
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        let transport = TokioChildProcess::new(cmd.configure(|_c| {})).map_err(|e| {
            McpError::Protocol(format!("spawn `{}`: {e}", cfg.command))
        })?;

        let client_info = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("hexbee", env!("CARGO_PKG_VERSION")),
        );

        let client = client_info.serve(transport).await.map_err(|e| {
            McpError::Protocol(format!("MCP handshake `{}`: {e}", cfg.id))
        })?;
        info!(server = %cfg.id, "MCP server connected");
        Ok(client)
    }

    async fn ensure_client<'a>(
        &'a self,
        map: &'a mut HashMap<String, ClientService>,
        server_id: &str,
    ) -> McpResult<&'a mut ClientService> {
        if !map.contains_key(server_id) {
            let cfg = self.config(server_id)?.clone();
            let client = Self::connect_one(&cfg).await?;
            map.insert(server_id.to_string(), client);
        }
        Ok(map.get_mut(server_id).expect("just inserted"))
    }
}

impl McpBackend for McpRegistry {
    fn server_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self.configs.keys().cloned().collect();
        ids.sort();
        ids
    }

    fn list_tools(&self, server_id: &str) -> McpResult<Vec<McpToolInfo>> {
        let server_id = server_id.to_string();
        Self::block_on(async {
            let mut map = self.clients.lock().await;
            let client = self.ensure_client(&mut map, &server_id).await?;
            let list = client.list_tools(Default::default()).await.map_err(|e| {
                McpError::Protocol(format!("list_tools `{server_id}`: {e}"))
            })?;
            Ok(list
                .tools
                .into_iter()
                .map(|t| McpToolInfo {
                    name: t.name.to_string(),
                    description: t.description.map(|d| d.to_string()),
                })
                .collect())
        })
    }

    fn call_tool(
        &self,
        server_id: &str,
        tool: &str,
        arguments: Value,
    ) -> McpResult<Value> {
        let server_id = server_id.to_string();
        let tool_name = tool.to_string();
        Self::block_on(async {
            let mut map = self.clients.lock().await;
            let client = self.ensure_client(&mut map, &server_id).await?;
            let mut params = CallToolRequestParams::new(tool_name.clone());
            match arguments {
                Value::Null => {}
                Value::Object(map) => {
                    params = params.with_arguments(map);
                }
                other => {
                    return Err(McpError::Tool {
                        server: server_id.clone(),
                        tool: tool_name.clone(),
                        detail: format!("arguments must be a JSON object, got {other}"),
                    });
                }
            }
            let result = client.call_tool(params).await.map_err(|e| McpError::Tool {
                server: server_id.clone(),
                tool: tool_name.clone(),
                detail: e.to_string(),
            })?;
            if result.is_error.unwrap_or(false) {
                warn!(server = %server_id, tool = %tool_name, "MCP tool reported is_error");
            }
            serde_json::to_value(&result).map_err(|e| McpError::Protocol(e.to_string()))
        })
    }
}
