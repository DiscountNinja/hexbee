//! Company-layer types: projects, work orders, budgets, seats, review.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Department seat a worker wears for a work order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seat {
    Intake,
    Plan,
    Execute,
    Review,
    Assemble,
}

impl Seat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Intake => "intake",
            Self::Plan => "plan",
            Self::Execute => "execute",
            Self::Review => "review",
            Self::Assemble => "assemble",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "intake" => Self::Intake,
            "plan" => Self::Plan,
            "execute" => Self::Execute,
            "review" => Self::Review,
            "assemble" => Self::Assemble,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkOrderStatus {
    Pending,
    Active,
    Blocked,
    Review,
    Accepted,
    Failed,
    Cancelled,
}

impl WorkOrderStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Blocked => "blocked",
            Self::Review => "review",
            Self::Accepted => "accepted",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => Self::Pending,
            "active" => Self::Active,
            "blocked" => Self::Blocked,
            "review" => Self::Review,
            "accepted" => Self::Accepted,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    Active,
    Paused,
    CompletedOk,
    CompletedLimited,
    Partial,
    BlockedUser,
    Failed,
    Cancelled,
}

impl ProjectStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::CompletedOk => "completed_ok",
            Self::CompletedLimited => "completed_limited",
            Self::Partial => "partial",
            Self::BlockedUser => "blocked_user",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "active" => Self::Active,
            "paused" => Self::Paused,
            "completed_ok" => Self::CompletedOk,
            "completed_limited" => Self::CompletedLimited,
            "partial" => Self::Partial,
            "blocked_user" => Self::BlockedUser,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::CompletedOk
                | Self::CompletedLimited
                | Self::Partial
                | Self::Failed
                | Self::Cancelled
        )
    }
}

/// Scalable guardrails — raise for harder projects, never unlimited by accident.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectBudget {
    pub max_depth: u32,
    pub max_active_work_orders: u32,
    pub max_retries: u32,
    pub max_wall_ms: u64,
    pub max_model_calls: u32,
    pub max_tool_calls: u32,
}

impl Default for ProjectBudget {
    fn default() -> Self {
        Self {
            max_depth: 4,
            max_active_work_orders: 8,
            max_retries: 3,
            max_wall_ms: 3_600_000,
            max_model_calls: 64,
            max_tool_calls: 128,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectUsage {
    pub model_calls: u32,
    pub tool_calls: u32,
    pub retries: u32,
}

impl Default for ProjectUsage {
    fn default() -> Self {
        Self {
            model_calls: 0,
            tool_calls: 0,
            retries: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    /// Immutable original user objective.
    pub objective: String,
    pub status: ProjectStatus,
    pub paused: bool,
    pub budget: ProjectBudget,
    pub usage: ProjectUsage,
    pub deliverable: Option<Value>,
    pub complexity: ProjectComplexity,
    /// Mutable shared context (answers, notes). Does not rewrite `objective`.
    #[serde(default)]
    pub context: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectComplexity {
    Simple,
    Complex,
}

impl ProjectComplexity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Complex => "complex",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "simple" => Self::Simple,
            "complex" => Self::Complex,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkOrder {
    pub id: String,
    pub project_id: String,
    pub parent_work_order_id: Option<String>,
    pub objective: String,
    pub expected_output: String,
    pub context: Value,
    pub required_capabilities: Vec<String>,
    pub constraints: Value,
    /// Work order ids that must be accepted before this one may become active.
    pub depends_on: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub assignee_seat: Option<Seat>,
    pub status: WorkOrderStatus,
    pub depth: u32,
    pub attempts: u32,
    pub max_attempts: u32,
    pub history: Vec<Value>,
    pub artifacts: Value,
    pub review: Option<ReviewRecord>,
    pub block_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewRecord {
    pub accepted: bool,
    pub quality_score: f64,
    pub rubric_tags: Vec<String>,
    pub notes: String,
    pub reviewer_seat: Seat,
    pub reviewed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub objective: String,
    #[serde(default)]
    pub budget: Option<ProjectBudget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockRequestRow {
    pub id: String,
    pub project_id: Option<String>,
    pub work_order_id: Option<String>,
    pub capability: String,
    pub payload: Value,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub result: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub id: String,
    pub capability: String,
    pub description: String,
    pub input_schema: Value,
    pub local: bool,
    pub risk: ToolRisk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRisk {
    Low,
    Medium,
    High,
}

impl ToolRisk {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannerProposal {
    pub children: Vec<ProposedWorkOrder>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposedWorkOrder {
    pub objective: String,
    pub expected_output: String,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub depends_on_indices: Vec<usize>,
    #[serde(default)]
    pub required_capabilities: Vec<String>,
}

/// Worker recommends structure; PM alone creates work orders.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubdivisionRequest {
    pub parent_wo_id: String,
    pub rationale: String,
    pub proposed: PlannerProposal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    GrantedExecuted,
    PendingApproval,
    Denied,
    ApprovedExecuted,
    ApprovalDenied,
}

impl ToolOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GrantedExecuted => "granted_executed",
            Self::PendingApproval => "pending_approval",
            Self::Denied => "denied",
            Self::ApprovedExecuted => "approved_executed",
            Self::ApprovalDenied => "approval_denied",
        }
    }
}

/// Uniform broker result always returned to the worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub tool_id: String,
    pub capability: String,
    pub outcome: ToolOutcome,
    pub output: Option<Value>,
    pub lock_id: Option<String>,
    pub reason: Option<String>,
    pub retryable: bool,
    /// True for Denied / ApprovalDenied — worker should try an alternate approach.
    pub adapt_hint: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscalationKind {
    Replan,
    Reassign,
    Redecompose,
    AskUser,
    DeclareBlocked,
    DeclareFailed,
}

impl EscalationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replan => "replan",
            Self::Reassign => "reassign",
            Self::Redecompose => "redecompose",
            Self::AskUser => "ask_user",
            Self::DeclareBlocked => "declare_blocked",
            Self::DeclareFailed => "declare_failed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectQuestion {
    pub id: String,
    pub project_id: String,
    pub prompt: String,
    pub context: Value,
    pub answer: Option<String>,
    pub created_at: DateTime<Utc>,
    pub answered_at: Option<DateTime<Utc>>,
}
