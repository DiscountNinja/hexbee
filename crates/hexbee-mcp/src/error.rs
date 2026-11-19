use thiserror::Error;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("MCP config error: {0}")]
    Config(String),
    #[error("unknown MCP server `{0}`")]
    UnknownServer(String),
    #[error("MCP tool `{tool}` on server `{server}` failed: {detail}")]
    Tool {
        server: String,
        tool: String,
        detail: String,
    },
    #[error("MCP I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("MCP protocol: {0}")]
    Protocol(String),
}

pub type McpResult<T> = Result<T, McpError>;
