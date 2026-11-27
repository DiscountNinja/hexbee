//! Company spine: projects, work orders, manager loop, execution broker, seats.

pub mod broker;
pub mod manager;
pub mod organs;
pub mod types;

pub use broker::ExecutionBroker;
pub use manager::{NewWorkOrder, ProjectManager, SubdivisionDecision};
pub use types::*;
