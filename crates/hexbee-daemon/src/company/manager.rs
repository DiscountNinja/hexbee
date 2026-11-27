//! Rust Project Manager: planning, subdivision authority, review escalation, Q&A.
//! Execution lifecycle lives in ExecutionBroker.

use std::sync::Arc;

use chrono::Utc;
use serde_json::{json, Value};
use tracing::warn;

use crate::error::{DaemonError, DaemonResult};
use crate::gate::DaemonGate;
use crate::store::DaemonStore;

use super::broker::ExecutionBroker;
use super::organs::{assemble_propose, intake_propose, plan_propose, review_propose};
use super::types::{
    CreateProjectRequest, EscalationKind, PlannerProposal, Project, ProjectComplexity,
    ProjectStatus, ProjectUsage, Seat, SubdivisionRequest, WorkOrder, WorkOrderStatus,
};

pub struct ProjectManager {
    store: Arc<DaemonStore>,
    broker: ExecutionBroker,
}

impl ProjectManager {
    pub fn new(store: Arc<DaemonStore>, gate: Arc<DaemonGate>) -> Self {
        let broker = ExecutionBroker::new(store.clone(), gate);
        Self { store, broker }
    }

    pub fn broker(&self) -> &ExecutionBroker {
        &self.broker
    }

    pub fn create_project(&self, req: CreateProjectRequest) -> DaemonResult<Project> {
        let objective = req.objective.trim().to_string();
        if objective.is_empty() {
            return Err(DaemonError::Invalid("objective required".into()));
        }
        let intake = intake_propose(&objective);
        let budget = req.budget.unwrap_or_default();
        let mut project = self.store.insert_project(
            &objective,
            intake.complexity,
            budget,
            ProjectUsage::default(),
        )?;
        let _ = self.store.append_event(
            "project.created",
            None,
            &json!({
                "project_id": project.id,
                "objective": objective,
                "complexity": intake.complexity.as_str(),
            }),
        );

        if !intake.questions.is_empty() {
            for q in &intake.questions {
                self.store
                    .insert_question(&project.id, q, &json!({ "source": "intake" }))?;
            }
            project.status = ProjectStatus::BlockedUser;
            project.updated_at = Utc::now();
            self.store.update_project(&project)?;
            let _ = self.store.append_event(
                "project.clarify",
                None,
                &json!({
                    "project_id": project.id,
                    "questions": intake.questions,
                }),
            );
            return Ok(project);
        }

        let seeded = match intake.complexity {
            ProjectComplexity::Simple => {
                let wo = self.store.insert_work_order(NewWorkOrder {
                    project_id: &project.id,
                    parent_work_order_id: None,
                    objective: &objective,
                    expected_output: &intake.expected_deliverable,
                    context: json!({}),
                    required_capabilities: vec!["company.execute".into()],
                    constraints: json!({}),
                    depends_on: vec![],
                    acceptance_criteria: intake.acceptance_criteria,
                    depth: 0,
                    max_attempts: project.budget.max_retries,
                    status: WorkOrderStatus::Pending,
                    assignee_seat: Some(Seat::Execute),
                })?;
                self.emit_wo(&wo, "wo.created");
                Ok(())
            }
            ProjectComplexity::Complex => self.decompose_root(&project),
        };
        if let Err(e) = seeded {
            let _ = self.cancel_project(&project.id);
            return Err(e);
        }
        Ok(project)
    }

    fn decompose_root(&self, project: &Project) -> DaemonResult<()> {
        let proposal = plan_propose(&project.objective);
        self.materialize_proposal(project, None, 0, &proposal)
    }

    fn materialize_proposal(
        &self,
        project: &Project,
        parent_wo_id: Option<&str>,
        depth: u32,
        proposal: &PlannerProposal,
    ) -> DaemonResult<()> {
        if proposal.children.is_empty() {
            return Err(DaemonError::Invalid("planner produced no children".into()));
        }
        if proposal.children.len() as u32 > project.budget.max_active_work_orders {
            return Err(DaemonError::Invalid(
                "planner exceeded max_active_work_orders".into(),
            ));
        }
        let mut created: Vec<WorkOrder> = Vec::new();
        for (i, child) in proposal.children.iter().enumerate() {
            if child.objective.trim().is_empty() {
                return Err(DaemonError::Invalid(format!(
                    "planner child {i} has empty objective"
                )));
            }
            let dep_ids: Vec<String> = child
                .depends_on_indices
                .iter()
                .filter_map(|idx| created.get(*idx).map(|w| w.id.clone()))
                .collect();
            let wo = self.store.insert_work_order(NewWorkOrder {
                project_id: &project.id,
                parent_work_order_id: parent_wo_id,
                objective: &child.objective,
                expected_output: &child.expected_output,
                context: json!({ "from_planner": true }),
                required_capabilities: if child.required_capabilities.is_empty() {
                    vec!["company.execute".into()]
                } else {
                    child.required_capabilities.clone()
                },
                constraints: json!({}),
                depends_on: dep_ids,
                acceptance_criteria: if child.acceptance_criteria.is_empty() {
                    vec!["non_empty_artifact".into()]
                } else {
                    child.acceptance_criteria.clone()
                },
                depth,
                max_attempts: project.budget.max_retries,
                status: WorkOrderStatus::Pending,
                assignee_seat: Some(Seat::Execute),
            })?;
            self.emit_wo(&wo, "wo.created");
            created.push(wo);
        }
        let _ = self.store.append_event(
            "project.decomposed",
            None,
            &json!({
                "project_id": project.id,
                "parent_work_order_id": parent_wo_id,
                "child_count": created.len(),
            }),
        );
        Ok(())
    }

    /// PM-only: evaluate worker subdivision request and create children or reject.
    pub fn evaluate_subdivision(
        &self,
        project: &Project,
        wo: &WorkOrder,
        request: &SubdivisionRequest,
    ) -> DaemonResult<SubdivisionDecision> {
        let next_depth = wo.depth + 1;
        if next_depth > project.budget.max_depth {
            return Ok(SubdivisionDecision::Rejected {
                reason: "max_depth exceeded".into(),
            });
        }
        if request.proposed.children.is_empty() {
            return Ok(SubdivisionDecision::Rejected {
                reason: "empty proposal".into(),
            });
        }
        if request.proposed.children.len() as u32 > project.budget.max_active_work_orders {
            return Ok(SubdivisionDecision::Rejected {
                reason: "exceeds max_active_work_orders".into(),
            });
        }
        for (i, c) in request.proposed.children.iter().enumerate() {
            if c.objective.trim().is_empty() {
                return Ok(SubdivisionDecision::Rejected {
                    reason: format!("child {i} empty objective"),
                });
            }
        }
        self.materialize_proposal(project, Some(&wo.id), next_depth, &request.proposed)?;
        let mut parent = wo.clone();
        parent.status = WorkOrderStatus::Blocked;
        parent.block_reason = Some("waiting on child work orders".into());
        parent.updated_at = Utc::now();
        if let Some(obj) = parent.context.as_object_mut() {
            obj.remove("subdivision_request");
        }
        parent.history.push(json!({
            "event": "subdivision_accepted",
            "rationale": request.rationale,
            "at": parent.updated_at.to_rfc3339(),
        }));
        self.store.update_work_order(&parent)?;
        self.emit_wo(&parent, "wo.subdivision_accepted");
        Ok(SubdivisionDecision::Accepted)
    }

    pub fn pause_project(&self, project_id: &str) -> DaemonResult<Project> {
        let mut p = self.require_project(project_id)?;
        if p.status.is_terminal() {
            return Err(DaemonError::Invalid("project already terminal".into()));
        }
        p.paused = true;
        p.status = ProjectStatus::Paused;
        p.updated_at = Utc::now();
        self.store.update_project(&p)?;
        let _ = self
            .store
            .append_event("project.paused", None, &json!({ "project_id": project_id }));
        Ok(p)
    }

    pub fn continue_project(&self, project_id: &str) -> DaemonResult<Project> {
        let mut p = self.require_project(project_id)?;
        if p.status.is_terminal() {
            return Err(DaemonError::Invalid("project already terminal".into()));
        }
        if !self.store.unanswered_questions(project_id)?.is_empty() {
            return Err(DaemonError::Invalid(
                "cannot continue while questions unanswered".into(),
            ));
        }
        p.paused = false;
        p.status = ProjectStatus::Active;
        p.updated_at = Utc::now();
        self.store.update_project(&p)?;
        let _ = self.store.append_event(
            "project.continued",
            None,
            &json!({ "project_id": project_id }),
        );
        Ok(p)
    }

    pub fn cancel_project(&self, project_id: &str) -> DaemonResult<Project> {
        let mut p = self.require_project(project_id)?;
        p.status = ProjectStatus::Cancelled;
        p.paused = true;
        p.updated_at = Utc::now();
        self.store.update_project(&p)?;
        for mut wo in self.store.list_work_orders(project_id)? {
            if !matches!(
                wo.status,
                WorkOrderStatus::Accepted | WorkOrderStatus::Cancelled
            ) {
                wo.status = WorkOrderStatus::Cancelled;
                wo.updated_at = Utc::now();
                self.store.update_work_order(&wo)?;
            }
        }
        let _ = self.store.append_event(
            "project.cancelled",
            None,
            &json!({ "project_id": project_id }),
        );
        Ok(p)
    }

    pub fn modify_instructions(&self, project_id: &str, note: &str) -> DaemonResult<Project> {
        let mut p = self.require_project(project_id)?;
        let mut ctx = if p.context.is_object() {
            p.context.clone()
        } else {
            json!({})
        };
        ctx.as_object_mut()
            .unwrap()
            .insert("operator_note".into(), json!(note));
        p.context = ctx;
        p.updated_at = Utc::now();
        self.store.update_project(&p)?;
        let _ = self.store.append_event(
            "project.instructions",
            None,
            &json!({
                "project_id": project_id,
                "note": note,
                "original_objective": p.objective,
            }),
        );
        Ok(p)
    }

    pub fn answer_question(
        &self,
        project_id: &str,
        question_id: &str,
        answer: &str,
    ) -> DaemonResult<Project> {
        let q = self.store.answer_question(question_id, answer)?;
        if q.project_id != project_id {
            return Err(DaemonError::Invalid("question/project mismatch".into()));
        }
        let mut p = self.require_project(project_id)?;
        let mut ctx = if p.context.is_object() {
            p.context.clone()
        } else {
            json!({})
        };
        let answers = ctx
            .as_object_mut()
            .unwrap()
            .entry("answers")
            .or_insert_with(|| json!([]));
        if let Some(arr) = answers.as_array_mut() {
            arr.push(json!({
                "question_id": question_id,
                "prompt": q.prompt,
                "answer": answer,
            }));
        }
        p.context = ctx;
        p.updated_at = Utc::now();

        let remaining = self.store.unanswered_questions(project_id)?;
        if remaining.is_empty() {
            let had_work = !self.store.list_work_orders(project_id)?.is_empty();
            p.status = ProjectStatus::Active;
            p.paused = false;
            self.store.update_project(&p)?;
            if !had_work && p.complexity == ProjectComplexity::Complex {
                self.decompose_root(&p)?;
            }
            // Unblock WOs waiting on clarification
            for mut wo in self.store.list_work_orders(project_id)? {
                if wo.block_reason.as_deref() == Some("awaiting_clarification") {
                    wo.status = WorkOrderStatus::Active;
                    wo.block_reason = None;
                    if let Some(obj) = wo.context.as_object_mut() {
                        obj.remove("pending_questions");
                    }
                    wo.updated_at = Utc::now();
                    self.store.update_work_order(&wo)?;
                }
            }
            let _ = self.store.append_event(
                "project.clarify_resolved",
                None,
                &json!({ "project_id": project_id }),
            );
        } else {
            self.store.update_project(&p)?;
        }
        Ok(p)
    }

    pub fn tick(&self) -> DaemonResult<usize> {
        let mut actions = 0;
        let projects = self.store.list_projects(64)?;
        for project in projects {
            if project.paused || project.status == ProjectStatus::Paused {
                continue;
            }
            if project.status.is_terminal() {
                continue;
            }
            // BlockedUser: only process answers externally; still allow no-op tick
            if project.status == ProjectStatus::BlockedUser {
                continue;
            }
            if let Err(e) = self.tick_project(&project) {
                warn!(project_id = %project.id, error = %e, "company tick failed");
                let _ = self.store.append_event(
                    "project.tick_error",
                    None,
                    &json!({ "project_id": project.id, "error": e.to_string() }),
                );
            } else {
                actions += 1;
            }
        }
        Ok(actions)
    }

    fn tick_project(&self, project: &Project) -> DaemonResult<()> {
        self.process_subdivision_requests(project)?;
        self.process_clarification_requests(project)?;

        match self.broker.tick_execution(project) {
            Ok(()) => {}
            Err(DaemonError::Invalid(msg))
                if msg.contains("max_wall_ms")
                    || msg.contains("max_model_calls")
                    || msg.contains("max_tool_calls") =>
            {
                return self.fail_project(project, &msg);
            }
            Err(e) => return Err(e),
        }

        // Reviews + escalation (PM owns)
        let orders = self.store.list_work_orders(&project.id)?;
        for wo in orders
            .iter()
            .filter(|w| w.status == WorkOrderStatus::Review)
        {
            self.run_review(project, wo)?;
        }

        self.maybe_complete_project(project)?;
        Ok(())
    }

    fn process_subdivision_requests(&self, project: &Project) -> DaemonResult<()> {
        let orders = self.store.list_work_orders(&project.id)?;
        for wo in orders {
            if wo.block_reason.as_deref() != Some("subdivision_pending") {
                continue;
            }
            let Some(req_val) = wo.context.get("subdivision_request").cloned() else {
                continue;
            };
            let Ok(request) = serde_json::from_value::<SubdivisionRequest>(req_val) else {
                let mut wo = wo;
                wo.status = WorkOrderStatus::Active;
                wo.block_reason = None;
                wo.history.push(json!({
                    "event": "subdivision_rejected",
                    "reason": "malformed request",
                    "at": Utc::now().to_rfc3339(),
                }));
                wo.updated_at = Utc::now();
                self.store.update_work_order(&wo)?;
                continue;
            };
            match self.evaluate_subdivision(project, &wo, &request)? {
                SubdivisionDecision::Accepted => {}
                SubdivisionDecision::Rejected { reason } => {
                    let mut wo = wo;
                    wo.status = WorkOrderStatus::Active;
                    wo.block_reason = None;
                    if let Some(obj) = wo.context.as_object_mut() {
                        obj.remove("subdivision_request");
                    }
                    wo.history.push(json!({
                        "event": "subdivision_rejected",
                        "reason": reason,
                        "at": Utc::now().to_rfc3339(),
                    }));
                    wo.updated_at = Utc::now();
                    self.store.update_work_order(&wo)?;
                    self.emit_wo(&wo, "wo.subdivision_rejected");
                }
            }
        }
        Ok(())
    }

    fn process_clarification_requests(&self, project: &Project) -> DaemonResult<()> {
        let orders = self.store.list_work_orders(&project.id)?;
        for wo in orders {
            if wo.block_reason.as_deref() != Some("awaiting_clarification") {
                continue;
            }
            let Some(qs) = wo.context.get("pending_questions").and_then(|v| v.as_array()) else {
                continue;
            };
            // Only enqueue once
            if !self.store.unanswered_questions(&project.id)?.is_empty() {
                let mut p = project.clone();
                p.status = ProjectStatus::BlockedUser;
                p.updated_at = Utc::now();
                self.store.update_project(&p)?;
                continue;
            }
            for q in qs {
                if let Some(prompt) = q.as_str() {
                    self.store.insert_question(
                        &project.id,
                        prompt,
                        &json!({ "work_order_id": wo.id, "source": "mid_flight" }),
                    )?;
                }
            }
            let mut p = self.require_project(&project.id)?;
            p.status = ProjectStatus::BlockedUser;
            p.updated_at = Utc::now();
            self.store.update_project(&p)?;
            let _ = self.store.append_event(
                "project.clarify",
                None,
                &json!({ "project_id": project.id, "work_order_id": wo.id }),
            );
        }
        Ok(())
    }

    fn run_review(&self, project: &Project, wo: &WorkOrder) -> DaemonResult<()> {
        let review = review_propose(wo, &wo.artifacts);
        let mut wo = wo.clone();
        wo.review = Some(review.clone());
        wo.updated_at = Utc::now();
        if review.accepted {
            wo.status = WorkOrderStatus::Accepted;
            wo.history.push(json!({
                "event": "accepted",
                "quality_score": review.quality_score,
                "rubric_tags": review.rubric_tags,
                "at": wo.updated_at.to_rfc3339(),
            }));
            self.store.update_work_order(&wo)?;
            self.emit_wo(&wo, "wo.accepted");
            let _ = self.store.append_event(
                "review.accepted",
                None,
                &json!({
                    "project_id": project.id,
                    "work_order_id": wo.id,
                    "quality_score": review.quality_score,
                    "rubric_tags": review.rubric_tags,
                }),
            );
        } else {
            let _ = self.store.append_event(
                "review.rejected",
                None,
                &json!({
                    "project_id": project.id,
                    "work_order_id": wo.id,
                    "notes": review.notes,
                    "quality_score": review.quality_score,
                }),
            );
            if wo.attempts + 1 >= wo.max_attempts {
                self.escalate_after_review(project, &wo, &review.notes)?;
            } else {
                wo.attempts += 1;
                wo.status = WorkOrderStatus::Active;
                wo.assignee_seat = Some(Seat::Execute);
                wo.history.push(json!({
                    "event": "revision",
                    "attempt": wo.attempts,
                    "at": wo.updated_at.to_rfc3339(),
                }));
                self.store.update_work_order(&wo)?;
                self.store.bump_project_retries(&project.id, 1)?;
                self.emit_wo(&wo, "wo.revision");
            }
        }
        Ok(())
    }

    fn escalate_after_review(
        &self,
        project: &Project,
        wo: &WorkOrder,
        notes: &str,
    ) -> DaemonResult<()> {
        let already_redecomposed = wo.history.iter().any(|h| {
            h.get("event").and_then(|e| e.as_str()) == Some("escalation")
                && h.get("kind").and_then(|k| k.as_str()) == Some("redecompose")
        });

        let kind = if !already_redecomposed
            && (wo.objective.to_lowercase().contains(" and ")
                || wo.objective.len() > 40
                || wo.objective.to_lowercase().starts_with("subdivide:"))
        {
            EscalationKind::Redecompose
        } else if self.store.unanswered_questions(&project.id)?.is_empty() {
            EscalationKind::AskUser
        } else {
            EscalationKind::DeclareFailed
        };

        let _ = self.store.append_event(
            "wo.escalated",
            None,
            &json!({
                "project_id": project.id,
                "work_order_id": wo.id,
                "kind": kind.as_str(),
                "notes": notes,
            }),
        );

        match kind {
            EscalationKind::Redecompose => {
                let proposal = plan_propose(&wo.objective);
                let next_depth = wo.depth + 1;
                if next_depth > project.budget.max_depth
                    || proposal.children.len() < 2
                    || proposal.children.len() as u32 > project.budget.max_active_work_orders
                {
                    return self.escalate_ask_or_fail(project, wo, notes);
                }
                self.materialize_proposal(project, Some(&wo.id), next_depth, &proposal)?;
                let mut wo = wo.clone();
                wo.status = WorkOrderStatus::Blocked;
                wo.block_reason = Some("waiting on child work orders".into());
                wo.history.push(json!({
                    "event": "escalation",
                    "kind": kind.as_str(),
                    "at": Utc::now().to_rfc3339(),
                }));
                wo.updated_at = Utc::now();
                self.store.update_work_order(&wo)?;
            }
            EscalationKind::AskUser => {
                self.store.insert_question(
                    &project.id,
                    &format!(
                        "Review exhausted for '{}'. How should we proceed? ({notes})",
                        wo.objective
                    ),
                    &json!({ "work_order_id": wo.id, "source": "review_escalation" }),
                )?;
                let mut wo = wo.clone();
                wo.status = WorkOrderStatus::Blocked;
                wo.block_reason = Some("awaiting_clarification".into());
                wo.history.push(json!({
                    "event": "escalation",
                    "kind": kind.as_str(),
                    "at": Utc::now().to_rfc3339(),
                }));
                wo.updated_at = Utc::now();
                self.store.update_work_order(&wo)?;
                let mut p = self.require_project(&project.id)?;
                p.status = ProjectStatus::BlockedUser;
                p.updated_at = Utc::now();
                self.store.update_project(&p)?;
            }
            EscalationKind::DeclareFailed
            | EscalationKind::DeclareBlocked
            | EscalationKind::Replan
            | EscalationKind::Reassign => {
                let mut wo = wo.clone();
                wo.status = WorkOrderStatus::Failed;
                wo.block_reason = Some(notes.to_string());
                wo.history.push(json!({
                    "event": "escalation",
                    "kind": kind.as_str(),
                    "at": Utc::now().to_rfc3339(),
                }));
                wo.updated_at = Utc::now();
                self.store.update_work_order(&wo)?;
                self.emit_wo(&wo, "wo.failed");
            }
        }
        Ok(())
    }

    fn escalate_ask_or_fail(
        &self,
        project: &Project,
        wo: &WorkOrder,
        notes: &str,
    ) -> DaemonResult<()> {
        if self.store.unanswered_questions(&project.id)?.is_empty() {
            self.store.insert_question(
                &project.id,
                &format!(
                    "Could not re-decompose '{}'. How should we proceed?",
                    wo.objective
                ),
                &json!({ "work_order_id": wo.id, "notes": notes }),
            )?;
            let mut wo = wo.clone();
            wo.status = WorkOrderStatus::Blocked;
            wo.block_reason = Some("awaiting_clarification".into());
            wo.updated_at = Utc::now();
            self.store.update_work_order(&wo)?;
            let mut p = self.require_project(&project.id)?;
            p.status = ProjectStatus::BlockedUser;
            p.updated_at = Utc::now();
            self.store.update_project(&p)?;
        } else {
            let mut wo = wo.clone();
            wo.status = WorkOrderStatus::Failed;
            wo.block_reason = Some(notes.to_string());
            wo.updated_at = Utc::now();
            self.store.update_work_order(&wo)?;
            self.emit_wo(&wo, "wo.failed");
        }
        Ok(())
    }

    fn maybe_complete_project(&self, project: &Project) -> DaemonResult<()> {
        let mut orders = self.store.list_work_orders(&project.id)?;
        if orders.is_empty() {
            return Ok(());
        }

        let mut changed = true;
        while changed {
            changed = false;
            let failed_ids: Vec<String> = orders
                .iter()
                .filter(|w| {
                    matches!(
                        w.status,
                        WorkOrderStatus::Failed | WorkOrderStatus::Cancelled
                    )
                })
                .map(|w| w.id.clone())
                .collect();
            for wo in orders.iter_mut() {
                if !matches!(
                    wo.status,
                    WorkOrderStatus::Pending | WorkOrderStatus::Blocked | WorkOrderStatus::Active
                ) {
                    continue;
                }
                if wo.depends_on.iter().any(|d| failed_ids.contains(d)) {
                    wo.status = WorkOrderStatus::Cancelled;
                    wo.block_reason = Some("dependency failed or cancelled".into());
                    wo.updated_at = Utc::now();
                    self.store.update_work_order(wo)?;
                    self.emit_wo(wo, "wo.cancelled");
                    changed = true;
                }
            }
            if changed {
                orders = self.store.list_work_orders(&project.id)?;
            }
        }

        let all_terminal = orders.iter().all(|w| {
            matches!(
                w.status,
                WorkOrderStatus::Accepted | WorkOrderStatus::Failed | WorkOrderStatus::Cancelled
            )
        });
        if !all_terminal {
            for mut parent in orders
                .iter()
                .filter(|w| w.status == WorkOrderStatus::Blocked)
                .cloned()
            {
                if parent.block_reason.as_deref() != Some("waiting on child work orders") {
                    continue;
                }
                let children: Vec<_> = orders
                    .iter()
                    .filter(|c| c.parent_work_order_id.as_deref() == Some(parent.id.as_str()))
                    .collect();
                if children.is_empty() {
                    continue;
                }
                if children
                    .iter()
                    .all(|c| c.status == WorkOrderStatus::Accepted)
                {
                    let arts: Vec<Value> = children.iter().map(|c| c.artifacts.clone()).collect();
                    parent.artifacts = assemble_propose(&parent.objective, &arts);
                    parent.status = WorkOrderStatus::Review;
                    parent.block_reason = None;
                    parent.updated_at = Utc::now();
                    self.store.update_work_order(&parent)?;
                }
            }
            return Ok(());
        }

        let accepted: Vec<_> = orders
            .iter()
            .filter(|w| w.status == WorkOrderStatus::Accepted && w.parent_work_order_id.is_none())
            .collect();
        let failed = orders
            .iter()
            .any(|w| w.status == WorkOrderStatus::Failed && w.parent_work_order_id.is_none());
        let any_accepted = !accepted.is_empty();

        let mut p = self.require_project(&project.id)?;
        if failed && any_accepted {
            p.status = ProjectStatus::Partial;
        } else if failed {
            p.status = ProjectStatus::Failed;
        } else {
            let arts: Vec<Value> = accepted.iter().map(|w| w.artifacts.clone()).collect();
            p.deliverable = Some(assemble_propose(&p.objective, &arts));
            let min_q = accepted
                .iter()
                .filter_map(|w| w.review.as_ref().map(|r| r.quality_score))
                .fold(1.0_f64, f64::min);
            p.status = if min_q < 0.85 {
                ProjectStatus::CompletedLimited
            } else {
                ProjectStatus::CompletedOk
            };
        }
        p.updated_at = Utc::now();
        self.store.update_project(&p)?;
        let _ = self.store.append_event(
            "project.completed",
            None,
            &json!({
                "project_id": p.id,
                "status": p.status.as_str(),
                "deliverable": p.deliverable,
            }),
        );
        Ok(())
    }

    fn fail_project(&self, project: &Project, reason: &str) -> DaemonResult<()> {
        let mut p = self.require_project(&project.id)?;
        p.status = ProjectStatus::Failed;
        p.updated_at = Utc::now();
        self.store.update_project(&p)?;
        let _ = self.store.append_event(
            "project.failed",
            None,
            &json!({ "project_id": p.id, "reason": reason }),
        );
        Ok(())
    }

    fn require_project(&self, id: &str) -> DaemonResult<Project> {
        self.store
            .get_project(id)?
            .ok_or_else(|| DaemonError::NotFound(format!("project {id}")))
    }

    fn emit_wo(&self, wo: &WorkOrder, kind: &str) {
        let _ = self.store.append_event(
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
}

#[derive(Debug, Clone)]
pub enum SubdivisionDecision {
    Accepted,
    Rejected { reason: String },
}

pub struct NewWorkOrder<'a> {
    pub project_id: &'a str,
    pub parent_work_order_id: Option<&'a str>,
    pub objective: &'a str,
    pub expected_output: &'a str,
    pub context: Value,
    pub required_capabilities: Vec<String>,
    pub constraints: Value,
    pub depends_on: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub depth: u32,
    pub max_attempts: u32,
    pub status: WorkOrderStatus,
    pub assignee_seat: Option<Seat>,
}
