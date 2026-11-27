//! HexBee control-plane daemon.
//!
//! - Owns authoritative SQLite (workers never write it)
//! - Scheduler: what/when · Dispatcher: where
//! - Result channel → validate-and-commit
//! - LLM gateway distinct from inference workers

pub mod api;
pub mod client;
pub mod commit;
pub mod company;
pub mod device_tools;
pub mod dispatcher;
pub mod doorbell;
pub mod error;
pub mod gate;
pub mod gateway;
pub mod jobs;
pub mod result_channel;
pub mod runtime;
pub mod scheduler;
pub mod store;
pub mod tray;
pub mod workers;

pub use client::DaemonClient;
pub use company::{CreateProjectRequest, ProjectManager};
pub use error::{DaemonError, DaemonResult};
pub use gateway::{GatewayConfig, LlmGateway};
pub use runtime::{default_data_dir, run_daemon, DaemonConfig};
pub use store::DaemonStore;
