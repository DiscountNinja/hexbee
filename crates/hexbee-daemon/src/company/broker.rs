//! Execution broker: tools, dispatch, concurrency, budgets, timeouts, retries.
//! The AI decides what it wants; Rust decides whether it is allowed and scheduled.

use std::sync::Arc;

use chrono::Utc;
use serde_json::{json, Value};

use crate::error::{DaemonError, DaemonResult};
use crate::gate::DaemonGate;
use crate::store::DaemonStore;

use super::organs::{execute_propose, ToolRequestProposal};
use super::types::{
    Project, Seat, ToolDescriptor, ToolExecutionResult, ToolOutcome, ToolRisk, WorkOrder,
    WorkOrderStatus,
};

pub struct ExecutionBroker {
    store: Arc<DaemonStore>,
    gate: Arc<DaemonGate>,
}

impl ExecutionBroker {
    pub fn new(store: Arc<DaemonStore>, gate: Arc<DaemonGate>) -> Self {
        Self { store, gate }
    }

    pub fn catalog() -> Vec<ToolDescriptor> {
        let mut tools = vec![
            ToolDescriptor {
                id: "local.echo".into(),
                capability: "company.tool.echo".into(),
                description: "Echo a message into the work-order artifact path".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "message": { "type": "string" } },
                    "required": ["message"]
                }),
                local: true,
                risk: ToolRisk::Low,
            },
            ToolDescriptor {
                id: "local.write_artifact".into(),
                capability: "company.tool.write_artifact".into(),
                description: "Write structured content as a local artifact".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "content": { "type": "string" } },
                    "required": ["content"]
                }),
                local: true,
                risk: ToolRisk::Low,
            },
            ToolDescriptor {
                id: "local.proc_exec".into(),
                capability: "proc.exec".into(),
                description: "Run a subprocess (hard lock; Phase 2 endgame build capacity)".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "command": { "type": "string" } },
                    "required": ["command"]
                }),
                local: true,
                risk: ToolRisk::High,
            },
            ToolDescriptor {
                id: "local.fs_write".into(),
                capability: "fs.write_outside_campaign".into(),
                description: "Write a file outside the campaign tree (hard lock)".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }),
                local: true,
                risk: ToolRisk::High,
            },
        ];
        // Android-executed PA / greeter tools (queued to device after grant/lock).
        for (id, cap, desc, risk) in [
            (
                "device.notify",
                "device.notify",
                "Local notification on paired Android",
                ToolRisk::Low,
            ),
            (
                "device.search_web",
                "device.search_web",
                "Device-side web search / result digest",
                ToolRisk::Medium,
            ),
            (
                "device.sms.send",
                "device.sms.send",
                "Send SMS via Android (hard lock — exact To/body on approve)",
                ToolRisk::High,
            ),
            (
                "device.sms.read",
                "device.sms.read",
                "Read SMS via Android",
                ToolRisk::Medium,
            ),
            (
                "device.call.place",
                "device.call.place",
                "Place call via Android dialer (hard lock — number on approve)",
                ToolRisk::High,
            ),
            (
                "device.call.end",
                "device.call.end",
                "End in-progress call on Android",
                ToolRisk::Medium,
            ),
        ] {
            tools.push(ToolDescriptor {
                id: id.into(),
                capability: cap.into(),
                description: desc.into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "device_id": { "type": "string" },
                        "arguments": { "type": "object" }
                    },
                    "required": ["device_id"]
                }),
                local: false,
                risk,
            });
        }
        if let Ok(servers) = hexbee_mcp::load_servers_default() {
            for s in servers {
                let cap = hexbee_mcp::capability_for_server(&s.id);
                tools.push(ToolDescriptor {
                    id: format!("mcp.{}", s.id),
                    capability: cap,
                    description: format!(
                        "MCP server '{}' ({}); tool name+args in payload",
                        s.id, s.command
                    ),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "tool": { "type": "string" },
                            "arguments": { "type": "object" }
                        },
                        "required": ["tool"]
                    }),
                    local: false,
                    risk: ToolRisk::High,
                });
            }
        }
        tools
    }

    pub fn discover_for_assignment(&self, required: &[String]) -> Vec<ToolDescriptor> {
        let all = Self::catalog();
        if required.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|t| required.iter().any(|r| r == &t.capability || r == &t.id))
            .collect()
    }

    /// Company execution tick: budgets, dispatch, run seats, lock resume (adapt path).
    pub fn tick_execution(&self, project: &Project) -> DaemonResult<()> {
        if project.paused || project.status.is_terminal() {
            return Ok(());
        }
        if project.status == super::types::ProjectStatus::BlockedUser {
            return Ok(());
        }

        let elapsed_ms = (Utc::now() - project.created_at).num_milliseconds().max(0) as u64;
        if elapsed_ms > project.budget.max_wall_ms {
            return Err(DaemonError::Invalid("max_wall_ms exceeded".into()));
        }
        if project.usage.model_calls >= project.budget.max_model_calls {
            return Err(DaemonError::Invalid("max_model_calls exceeded".into()));
        }
        if project.usage.tool_calls >= project.budget.max_tool_calls {
            return Err(DaemonError::Invalid("max_tool_calls exceeded".into()));
        }

        self.resume_after_locks(project)?;
        self.dispatch_ready(project)?;

        let orders = self.store.list_work_orders(&project.id)?;
        for wo in orders
            .iter()
            .filter(|w| w.status == WorkOrderStatus::Active)
        {
            self.run_active_work_order(project, wo)?;
        }

        self.detect_stalls(project)?;
        Ok(())
    }

    fn dispatch_ready(&self, project: &Project) -> DaemonResult<()> {
        let orders = self.store.list_work_orders(&project.id)?;
        let active_count = orders
            .iter()
            .filter(|w| {
                matches!(
                    w.status,
                    WorkOrderStatus::Active | WorkOrderStatus::Review | WorkOrderStatus::Blocked
                )
            })
            .count() as u32;

        let mut activated = 0u32;
        for wo in orders.iter().filter(|w| w.status == WorkOrderStatus::Pending) {
            if !deps_satisfied(wo, &orders) {
                continue;
            }
            if active_count + activated >= project.budget.max_active_work_orders {
                break;
            }
            self.activate_work_order(wo)?;
            activated += 1;
        }
        Ok(())
    }

    fn activate_work_order(&self, wo: &WorkOrder) -> DaemonResult<()> {
        let mut wo = wo.clone();
        wo.status = WorkOrderStatus::Active;
        wo.assignee_seat = Some(Seat::Execute);
        wo.updated_at = Utc::now();
        wo.history.push(json!({
            "event": "assigned",
            "seat": "execute",
            "at": wo.updated_at.to_rfc3339(),
        }));
        self.store.update_work_order(&wo)?;
        emit_wo(&self.store, &wo, "wo.assigned");
        Ok(())
    }

    fn run_active_work_order(&self, project: &Project, wo: &WorkOrder) -> DaemonResult<()> {
        let prior = prior_outcomes_from_history(wo);
        let proposal = execute_propose(wo, &[], &prior);

        if let Some(questions) = &proposal.needs_clarification {
            let mut wo = wo.clone();
            wo.status = WorkOrderStatus::Blocked;
            wo.block_reason = Some("awaiting_clarification".into());
            wo.updated_at = Utc::now();
            wo.history.push(json!({
                "event": "needs_clarification",
                "questions": questions,
                "cannot_adapt": proposal.cannot_adapt,
                "at": wo.updated_at.to_rfc3339(),
            }));
            // Stash prompts for PM to enqueue
            let mut ctx = wo.context.clone();
            if !ctx.is_object() {
                ctx = json!({});
            }
            ctx.as_object_mut()
                .unwrap()
                .insert("pending_questions".into(), json!(questions));
            wo.context = ctx;
            self.store.update_work_order(&wo)?;
            emit_wo(&self.store, &wo, "wo.blocked");
            return Ok(());
        }

        let mut tool_results: Vec<Value> = Vec::new();
        let mut outcomes: Vec<ToolExecutionResult> = prior;

        if !proposal.tool_requests.is_empty() {
            for req in &proposal.tool_requests {
                let result = self.submit(&project.id, &wo.id, req)?;
                let mut wo = wo.clone();
                wo.history.push(json!({
                    "event": "tool_result",
                    "result": result,
                    "at": Utc::now().to_rfc3339(),
                }));
                match result.outcome {
                    ToolOutcome::GrantedExecuted | ToolOutcome::ApprovedExecuted => {
                        if let Some(out) = &result.output {
                            tool_results.push(out.clone());
                        }
                        outcomes.push(result);
                        wo.updated_at = Utc::now();
                        self.store.update_work_order(&wo)?;
                    }
                    ToolOutcome::PendingApproval => {
                        wo.status = WorkOrderStatus::Blocked;
                        wo.block_reason = Some(format!(
                            "waiting lock {}",
                            result.lock_id.as_deref().unwrap_or("?")
                        ));
                        wo.updated_at = Utc::now();
                        outcomes.push(result);
                        self.store.update_work_order(&wo)?;
                        emit_wo(&self.store, &wo, "wo.blocked");
                        return Ok(());
                    }
                    ToolOutcome::Denied | ToolOutcome::ApprovalDenied => {
                        // Adapt path: stay Active, fold result, re-propose without terminating.
                        outcomes.push(result);
                        wo.status = WorkOrderStatus::Active;
                        wo.block_reason = None;
                        wo.updated_at = Utc::now();
                        self.store.update_work_order(&wo)?;
                        let adapted = execute_propose(&wo, &tool_results, &outcomes);
                        return self.finish_or_signal(project, &wo, adapted, &tool_results, &outcomes);
                    }
                }
            }
        }

        let finished = execute_propose(wo, &tool_results, &outcomes);
        self.finish_or_signal(project, wo, finished, &tool_results, &outcomes)
    }

    fn finish_or_signal(
        &self,
        _project: &Project,
        wo: &WorkOrder,
        proposal: super::organs::ExecuteProposal,
        tool_results: &[Value],
        outcomes: &[ToolExecutionResult],
    ) -> DaemonResult<()> {
        if let Some(questions) = &proposal.needs_clarification {
            let mut wo = wo.clone();
            wo.status = WorkOrderStatus::Blocked;
            wo.block_reason = Some("awaiting_clarification".into());
            wo.updated_at = Utc::now();
            let mut ctx = if wo.context.is_object() {
                wo.context.clone()
            } else {
                json!({})
            };
            ctx.as_object_mut()
                .unwrap()
                .insert("pending_questions".into(), json!(questions));
            wo.context = ctx;
            wo.history.push(json!({
                "event": "needs_clarification",
                "questions": questions,
                "cannot_adapt": proposal.cannot_adapt,
                "tool_outcomes": outcomes,
                "at": wo.updated_at.to_rfc3339(),
            }));
            self.store.update_work_order(&wo)?;
            emit_wo(&self.store, &wo, "wo.blocked");
            return Ok(());
        }

        if proposal.needs_subdivision {
            let mut wo = wo.clone();
            wo.status = WorkOrderStatus::Blocked;
            wo.block_reason = Some("subdivision_pending".into());
            wo.updated_at = Utc::now();
            let mut ctx = if wo.context.is_object() {
                wo.context.clone()
            } else {
                json!({})
            };
            ctx.as_object_mut().unwrap().insert(
                "subdivision_request".into(),
                json!({
                    "parent_wo_id": wo.id,
                    "rationale": proposal.subdivision_rationale.clone().unwrap_or_else(|| "too large".into()),
                    "proposed": proposal.subdivision,
                }),
            );
            wo.context = ctx;
            wo.history.push(json!({
                "event": "subdivision_requested",
                "rationale": proposal.subdivision_rationale,
                "at": wo.updated_at.to_rfc3339(),
            }));
            self.store.update_work_order(&wo)?;
            emit_wo(&self.store, &wo, "wo.subdivision_requested");
            return Ok(());
        }

        let artifact = if proposal.artifact.as_object().map(|o| !o.is_empty()).unwrap_or(false)
            || proposal.artifact.get("text").is_some()
        {
            proposal.artifact
        } else if !tool_results.is_empty() {
            execute_propose(wo, tool_results, outcomes).artifact
        } else {
            proposal.artifact
        };

        let mut wo = wo.clone();
        wo.artifacts = artifact;
        wo.status = WorkOrderStatus::Review;
        wo.assignee_seat = Some(Seat::Review);
        wo.updated_at = Utc::now();
        wo.history.push(json!({
            "event": "submitted_review",
            "at": wo.updated_at.to_rfc3339(),
        }));
        self.store.update_work_order(&wo)?;
        emit_wo(&self.store, &wo, "wo.review");
        Ok(())
    }

    pub fn submit(
        &self,
        project_id: &str,
        work_order_id: &str,
        req: &ToolRequestProposal,
    ) -> DaemonResult<ToolExecutionResult> {
        let base = |outcome: ToolOutcome,
                    output: Option<Value>,
                    lock_id: Option<String>,
                    reason: Option<String>| {
            let adapt_hint = matches!(
                outcome,
                ToolOutcome::Denied | ToolOutcome::ApprovalDenied
            );
            ToolExecutionResult {
                tool_id: req.tool_id.clone(),
                capability: req.capability.clone(),
                outcome,
                output,
                lock_id,
                reason,
                retryable: adapt_hint,
                adapt_hint,
            }
        };

        let Some(tool) = Self::catalog().into_iter().find(|t| t.id == req.tool_id) else {
            return Ok(base(
                ToolOutcome::Denied,
                None,
                None,
                Some(format!("unknown tool {}", req.tool_id)),
            ));
        };
        if tool.capability != req.capability {
            return Ok(base(
                ToolOutcome::Denied,
                None,
                None,
                Some(format!(
                    "capability mismatch: tool {} expects {}",
                    tool.id, tool.capability
                )),
            ));
        }
        if let Err(e) = validate_args(&tool, &req.arguments) {
            return Ok(base(
                ToolOutcome::Denied,
                None,
                None,
                Some(e.to_string()),
            ));
        }

        let _ = self.store.append_event(
            "tool.requested",
            None,
            &json!({
                "project_id": project_id,
                "work_order_id": work_order_id,
                "tool_id": req.tool_id,
                "capability": req.capability,
                "arguments": req.arguments,
            }),
        );

        match self.gate.require_grant_or_lock(&req.capability) {
            Ok("grant") | Ok("program") => {
                let result = if crate::device_tools::is_device_capability(&req.capability) {
                    enqueue_device_tool_staged(&self.store, project_id, work_order_id, req)?
                } else {
                    execute_local(&tool, &req.arguments)?
                };
                self.store.bump_project_tool_calls(project_id, 1)?;
                let _ = self.store.append_event(
                    "tool.executed",
                    None,
                    &json!({
                        "project_id": project_id,
                        "work_order_id": work_order_id,
                        "tool_id": req.tool_id,
                        "result": result,
                    }),
                );
                Ok(base(
                    ToolOutcome::GrantedExecuted,
                    Some(result),
                    None,
                    None,
                ))
            }
            Ok("lock") => {
                let lock = self.store.create_lock_request(
                    Some(project_id),
                    Some(work_order_id),
                    &req.capability,
                    &json!({
                        "tool_id": req.tool_id,
                        "arguments": req.arguments,
                        "device_enqueue": crate::device_tools::is_device_capability(&req.capability),
                        "device_id": req.arguments.get("device_id"),
                    }),
                )?;
                let _ = self.store.append_event(
                    "lock.waiting",
                    None,
                    &json!({
                        "lock_id": lock.id,
                        "project_id": project_id,
                        "work_order_id": work_order_id,
                        "capability": req.capability,
                    }),
                );
                Ok(base(
                    ToolOutcome::PendingApproval,
                    None,
                    Some(lock.id),
                    Some("awaiting operator approval".into()),
                ))
            }
            Ok(other) => Ok(base(
                ToolOutcome::Denied,
                None,
                None,
                Some(format!("unexpected grant kind {other}")),
            )),
            Err(e) => {
                let _ = self.store.append_event(
                    "tool.denied",
                    None,
                    &json!({
                        "project_id": project_id,
                        "work_order_id": work_order_id,
                        "capability": req.capability,
                        "reason": e.to_string(),
                    }),
                );
                Ok(base(
                    ToolOutcome::Denied,
                    None,
                    None,
                    Some(e.to_string()),
                ))
            }
        }
    }

    pub fn approve_lock(&self, lock_id: &str) -> DaemonResult<ToolExecutionResult> {
        let lock = self
            .store
            .get_lock_request(lock_id)?
            .ok_or_else(|| DaemonError::NotFound(format!("lock {lock_id}")))?;
        if lock.status != "pending" {
            return Err(DaemonError::Invalid(format!(
                "lock {lock_id} is {}",
                lock.status
            )));
        }
        let tool_id = lock
            .payload
            .get("tool_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| DaemonError::Invalid("lock payload missing tool_id".into()))?
            .to_string();
        let args = lock
            .payload
            .get("arguments")
            .cloned()
            .unwrap_or(Value::Null);
        let tool = Self::catalog()
            .into_iter()
            .find(|t| t.id == tool_id)
            .ok_or_else(|| DaemonError::Invalid(format!("unknown tool {tool_id}")))?;
        if tool.capability != lock.capability {
            return Err(DaemonError::Invalid("lock capability mismatch".into()));
        }
        validate_args(&tool, &args)?;
        let output = if crate::device_tools::is_device_capability(&lock.capability) {
            let device_id = args
                .get("device_id")
                .and_then(|v| v.as_str())
                .or_else(|| {
                    lock.payload
                        .get("device_id")
                        .and_then(|v| v.as_str())
                })
                .ok_or_else(|| DaemonError::Invalid("device_id required".into()))?;
            let queued = self.store.insert_device_tool_request(
                device_id,
                &lock.capability,
                args.get("arguments").unwrap_or(&args),
                lock.project_id.as_deref(),
                lock.work_order_id.as_deref(),
            )?;
            json!({
                "output": format!("enqueued device tool {}", queued.id),
                "device_tool_id": queued.id,
                "queued": true,
            })
        } else {
            execute_local(&tool, &args)?
        };
        if let Some(pid) = &lock.project_id {
            self.store.bump_project_tool_calls(pid, 1)?;
        }
        self.store
            .resolve_lock_request(lock_id, "approved", Some(&output))?;
        let result = ToolExecutionResult {
            tool_id,
            capability: lock.capability.clone(),
            outcome: ToolOutcome::ApprovedExecuted,
            output: Some(output.clone()),
            lock_id: Some(lock_id.to_string()),
            reason: None,
            retryable: false,
            adapt_hint: false,
        };
        let _ = self.store.append_event(
            "lock.approved",
            None,
            &json!({ "lock_id": lock_id, "result": result }),
        );
        // Resume worker: mark WO active with tool result in history
        if let Some(wo_id) = &lock.work_order_id {
            if let Some(mut wo) = self.store.get_work_order(wo_id)? {
                if wo.status == WorkOrderStatus::Blocked {
                    wo.status = WorkOrderStatus::Active;
                    wo.block_reason = None;
                    wo.history.push(json!({
                        "event": "tool_result",
                        "result": result,
                        "at": Utc::now().to_rfc3339(),
                    }));
                    wo.updated_at = Utc::now();
                    self.store.update_work_order(&wo)?;
                }
            }
        }
        Ok(result)
    }

    pub fn deny_lock(&self, lock_id: &str) -> DaemonResult<ToolExecutionResult> {
        let lock = self
            .store
            .get_lock_request(lock_id)?
            .ok_or_else(|| DaemonError::NotFound(format!("lock {lock_id}")))?;
        if lock.status != "pending" {
            return Err(DaemonError::Invalid(format!(
                "lock {lock_id} is {}",
                lock.status
            )));
        }
        let tool_id = lock
            .payload
            .get("tool_id")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let result = ToolExecutionResult {
            tool_id,
            capability: lock.capability.clone(),
            outcome: ToolOutcome::ApprovalDenied,
            output: None,
            lock_id: Some(lock_id.to_string()),
            reason: Some("operator denied".into()),
            retryable: true,
            adapt_hint: true,
        };
        self.store
            .resolve_lock_request(lock_id, "denied", Some(&json!({ "denied": true })))?;
        let _ = self.store.append_event(
            "lock.denied",
            None,
            &json!({ "lock_id": lock_id, "result": result }),
        );
        // Resume worker for adaptation — do not fail the WO.
        if let Some(wo_id) = &lock.work_order_id {
            if let Some(mut wo) = self.store.get_work_order(wo_id)? {
                if wo.status == WorkOrderStatus::Blocked {
                    wo.status = WorkOrderStatus::Active;
                    wo.block_reason = None;
                    wo.history.push(json!({
                        "event": "tool_result",
                        "result": result,
                        "at": Utc::now().to_rfc3339(),
                    }));
                    wo.updated_at = Utc::now();
                    self.store.update_work_order(&wo)?;
                }
            }
        }
        Ok(result)
    }

    fn resume_after_locks(&self, _project: &Project) -> DaemonResult<()> {
        // approve_lock / deny_lock already resume WO to Active; next tick runs them.
        Ok(())
    }

    fn detect_stalls(&self, project: &Project) -> DaemonResult<()> {
        let now = Utc::now();
        for wo in self.store.list_work_orders(&project.id)? {
            if wo.status != WorkOrderStatus::Blocked {
                continue;
            }
            let age = (now - wo.updated_at).num_seconds();
            if age > 3600 {
                let _ = self.store.append_event(
                    "wo.stalled",
                    None,
                    &json!({
                        "project_id": project.id,
                        "work_order_id": wo.id,
                        "age_seconds": age,
                        "block_reason": wo.block_reason,
                    }),
                );
            }
        }
        Ok(())
    }
}

fn deps_satisfied(wo: &WorkOrder, all: &[WorkOrder]) -> bool {
    for dep_id in &wo.depends_on {
        let Some(dep) = all.iter().find(|w| w.id == *dep_id) else {
            return false;
        };
        if dep.status != WorkOrderStatus::Accepted {
            return false;
        }
    }
    true
}

fn prior_outcomes_from_history(wo: &WorkOrder) -> Vec<ToolExecutionResult> {
    wo.history
        .iter()
        .filter(|h| h.get("event").and_then(|e| e.as_str()) == Some("tool_result"))
        .filter_map(|h| {
            h.get("result")
                .and_then(|r| serde_json::from_value::<ToolExecutionResult>(r.clone()).ok())
        })
        .collect()
}

fn emit_wo(store: &DaemonStore, wo: &WorkOrder, kind: &str) {
    let _ = store.append_event(
        kind,
        None,
        &json!({
            "project_id": wo.project_id,
            "work_order_id": wo.id,
            "status": wo.status.as_str(),
            "objective": wo.objective,
            "seat": wo.assignee_seat.map(|s| s.as_str()),
        }),
    );
}

fn validate_args(tool: &ToolDescriptor, args: &Value) -> DaemonResult<()> {
    let Some(obj) = args.as_object() else {
        return Err(DaemonError::Invalid(format!(
            "tool {} args must be an object",
            tool.id
        )));
    };
    let required = tool
        .input_schema
        .get("required")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    for key in required {
        let Some(name) = key.as_str() else { continue };
        if !obj.contains_key(name) {
            return Err(DaemonError::Invalid(format!(
                "tool {} missing required arg '{name}'",
                tool.id
            )));
        }
    }
    Ok(())
}

fn execute_local(tool: &ToolDescriptor, args: &Value) -> DaemonResult<Value> {
    match tool.id.as_str() {
        "local.echo" => {
            let message = args
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(json!({ "output": message, "tool": "local.echo" }))
        }
        "local.write_artifact" => {
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(json!({ "output": content, "tool": "local.write_artifact" }))
        }
        "local.proc_exec" => {
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(json!({
                "output": format!("[staged proc.exec] {command}"),
                "tool": "local.proc_exec",
                "executed": false,
                "staged": true,
            }))
        }
        "local.fs_write" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(json!({
                "output": format!("[staged fs.write] {path} ({} bytes)", content.len()),
                "tool": "local.fs_write",
                "path": path,
                "executed": false,
                "staged": true,
            }))
        }
        id if id.starts_with("mcp.") => {
            let tool_name = args
                .get("tool")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(json!({
                "output": format!("[staged mcp call] {id} tool={tool_name}"),
                "tool": id,
                "mcp_tool": tool_name,
                "executed": false,
                "staged": true,
            }))
        }
        id if id.starts_with("device.") => Ok(json!({
            "output": format!("[device tool must enqueue] {id}"),
            "tool": id,
            "queued": false,
        })),
        other => Err(DaemonError::Invalid(format!("no executor for {other}"))),
    }
}

fn enqueue_device_tool_staged(
    store: &DaemonStore,
    project_id: &str,
    work_order_id: &str,
    req: &ToolRequestProposal,
) -> DaemonResult<Value> {
    let device_id = req
        .arguments
        .get("device_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| DaemonError::Invalid("device_id required for device tools".into()))?;
    let args = req
        .arguments
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| req.arguments.clone());
    let queued = store.insert_device_tool_request(
        device_id,
        &req.capability,
        &args,
        Some(project_id),
        Some(work_order_id),
    )?;
    Ok(json!({
        "output": format!("enqueued device tool {}", queued.id),
        "device_tool_id": queued.id,
        "queued": true,
        "capability": req.capability,
    }))
}
