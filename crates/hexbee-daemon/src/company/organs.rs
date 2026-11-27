//! Company seats propose; Rust commits. Deterministic organs for tests + stubs for LLM.

use serde_json::{json, Value};

use super::types::{
    PlannerProposal, ProjectComplexity, ProposedWorkOrder, ReviewRecord, Seat, ToolExecutionResult,
    ToolOutcome, WorkOrder,
};

/// Intake: classify complexity, deliverable, and optional clarify questions.
pub fn intake_propose(objective: &str) -> IntakeProposal {
    let lower = objective.to_lowercase();
    // subdivide: is a single worker assignment that *requests* children — not PM root decompose.
    let complex = !lower.starts_with("subdivide:")
        && (lower.starts_with("plan:")
            || lower.starts_with("multi:")
            || lower.starts_with("clarify:")
            || lower.contains(" and then ")
            || lower.contains("; then ")
            || objective.matches(" and ").count() >= 2);
    let questions = if complex {
        intake_clarify_questions(objective)
    } else {
        vec![]
    };
    IntakeProposal {
        complexity: if complex {
            ProjectComplexity::Complex
        } else {
            ProjectComplexity::Simple
        },
        expected_deliverable: if complex {
            "assembled results from child work orders".into()
        } else {
            format!("result for: {objective}")
        },
        acceptance_criteria: if lower.starts_with("reject:") {
            vec!["always_reject".into(), "non_empty_artifact".into()]
        } else {
            vec!["non_empty_artifact".into(), "matches_objective".into()]
        },
        questions,
    }
}

/// Ambiguous complex objectives ask; precise `echo:` / `tool:` steps skip Q&A.
fn intake_clarify_questions(objective: &str) -> Vec<String> {
    let lower = objective.to_lowercase();
    if lower.starts_with("clarify:") {
        return vec![
            "What is the concrete deliverable for this objective?".into(),
            "What constraints or acceptance criteria should apply?".into(),
        ];
    }
    let body = objective
        .strip_prefix("plan:")
        .or_else(|| objective.strip_prefix("PLAN:"))
        .or_else(|| objective.strip_prefix("multi:"))
        .or_else(|| objective.strip_prefix("MULTI:"))
        .unwrap_or(objective)
        .trim();
    let parts: Vec<&str> = if body.contains(" and then ") {
        body.split(" and then ").map(str::trim).collect()
    } else if body.contains("; then ") {
        body.split("; then ").map(str::trim).collect()
    } else {
        body.split(" and ").map(str::trim).collect()
    };
    let precise = parts.iter().all(|p| {
        let p = p.to_lowercase();
        p.starts_with("echo:")
            || p.starts_with("note:")
            || p.starts_with("tool:")
            || p.starts_with("subdivide:")
    });
    if precise && parts.len() >= 2 {
        return vec![];
    }
    if parts.len() >= 2 && precise {
        return vec![];
    }
    // Vague multi-step or single vague complex objective
    if !precise {
        return vec![
            format!("What should the final deliverable look like for: {body}?"),
            "Any hard constraints (paths, tools, formats) we must respect?".into(),
        ];
    }
    vec![]
}

#[derive(Debug, Clone)]
pub struct IntakeProposal {
    pub complexity: ProjectComplexity,
    pub expected_deliverable: String,
    pub acceptance_criteria: Vec<String>,
    pub questions: Vec<String>,
}

/// Planner organ: propose child work orders (validated by manager).
pub fn plan_propose(objective: &str) -> PlannerProposal {
    let body = objective
        .strip_prefix("plan:")
        .or_else(|| objective.strip_prefix("PLAN:"))
        .or_else(|| objective.strip_prefix("multi:"))
        .or_else(|| objective.strip_prefix("MULTI:"))
        .or_else(|| objective.strip_prefix("clarify:"))
        .or_else(|| objective.strip_prefix("CLARIFY:"))
        .or_else(|| objective.strip_prefix("subdivide:"))
        .or_else(|| objective.strip_prefix("SUBDIVIDE:"))
        .unwrap_or(objective)
        .trim();

    let parts: Vec<&str> = if body.contains(" and then ") {
        body.split(" and then ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else if body.contains("; then ") {
        body.split("; then ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else if body.contains(';') {
        body.split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        body.split(" and ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    };

    if parts.len() < 2 {
        return PlannerProposal {
            children: vec![ProposedWorkOrder {
                objective: body.to_string(),
                expected_output: format!("result for: {body}"),
                acceptance_criteria: vec!["non_empty_artifact".into()],
                depends_on_indices: vec![],
                required_capabilities: vec!["company.execute".into()],
            }],
        };
    }

    let children = parts
        .iter()
        .enumerate()
        .map(|(i, part)| ProposedWorkOrder {
            objective: (*part).to_string(),
            expected_output: format!("result for: {part}"),
            acceptance_criteria: vec!["non_empty_artifact".into()],
            depends_on_indices: if i == 0 { vec![] } else { vec![i - 1] },
            required_capabilities: vec!["company.execute".into()],
        })
        .collect();

    PlannerProposal { children }
}

/// Execute seat: produce an artifact, request tools/subdivision, or adapt after denials.
pub fn execute_propose(
    wo: &WorkOrder,
    tool_results: &[Value],
    prior_tool_outcomes: &[ToolExecutionResult],
) -> ExecuteProposal {
    let obj = wo.objective.trim();
    let lower = obj.to_lowercase();

    // Worker detects oversized task → recommend subdivision (PM creates WOs).
    if lower.starts_with("subdivide:") {
        let proposed = plan_propose(obj);
        return ExecuteProposal {
            artifact: json!({}),
            needs_subdivision: true,
            subdivision: Some(proposed),
            subdivision_rationale: Some("objective marked subdivide: — too large for one seat".into()),
            tool_requests: vec![],
            needs_clarification: None,
            cannot_adapt: false,
            model_calls: 0,
        };
    }

    // Successful tool results already in hand — finish without re-requesting.
    let executed: Vec<Value> = prior_tool_outcomes
        .iter()
        .filter(|r| {
            matches!(
                r.outcome,
                ToolOutcome::GrantedExecuted | ToolOutcome::ApprovedExecuted
            )
        })
        .filter_map(|r| r.output.clone())
        .collect();
    if !executed.is_empty() || !tool_results.is_empty() {
        let merged: Vec<Value> = if !tool_results.is_empty() {
            tool_results.to_vec()
        } else {
            executed
        };
        let text = merged
            .iter()
            .filter_map(|v| v.get("output").and_then(|o| o.as_str()).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n");
        return ExecuteProposal {
            artifact: json!({
                "text": text,
                "objective": obj,
                "work_order_id": wo.id,
            }),
            needs_subdivision: false,
            subdivision: None,
            subdivision_rationale: None,
            tool_requests: vec![],
            needs_clarification: None,
            cannot_adapt: false,
            model_calls: 0,
        };
    }

    // Adapt after denied / approval-denied tools.
    let denied = prior_tool_outcomes.iter().any(|r| {
        matches!(
            r.outcome,
            ToolOutcome::Denied | ToolOutcome::ApprovalDenied
        )
    });
    if denied {
        if let Some(adapted) = adapt_after_deny(obj, prior_tool_outcomes) {
            return adapted;
        }
        return ExecuteProposal {
            artifact: json!({}),
            needs_subdivision: false,
            subdivision: None,
            subdivision_rationale: None,
            tool_requests: vec![],
            needs_clarification: Some(vec![format!(
                "Restricted tool denied for '{obj}'. What alternate approach should we take?"
            )]),
            cannot_adapt: true,
            model_calls: 0,
        };
    }

    if lower.starts_with("ask:") {
        let q = obj["ask:".len()..].trim().to_string();
        return ExecuteProposal {
            artifact: json!({}),
            needs_subdivision: false,
            subdivision: None,
            subdivision_rationale: None,
            tool_requests: vec![],
            needs_clarification: Some(vec![if q.is_empty() {
                "Need clarification to proceed.".into()
            } else {
                q
            }]),
            cannot_adapt: false,
            model_calls: 0,
        };
    }

    let text = if let Some(rest) = obj.strip_prefix("echo:") {
        rest.trim().to_string()
    } else if let Some(rest) = obj.strip_prefix("reject:") {
        // Still produce an artifact; review criterion always_reject forces escalation path.
        rest.trim().to_string()
    } else if let Some(rest) = obj.strip_prefix("note:") {
        format!("Note: {}", rest.trim())
    } else if !tool_results.is_empty() {
        tool_results
            .iter()
            .filter_map(|v| {
                v.get("output")
                    .and_then(|o| o.as_str())
                    .map(str::to_string)
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        format!("Completed: {obj}")
    };

    ExecuteProposal {
        artifact: json!({
            "text": text,
            "objective": obj,
            "work_order_id": wo.id,
        }),
        needs_subdivision: false,
        subdivision: None,
        subdivision_rationale: None,
        tool_requests: suggest_tools(obj),
        needs_clarification: None,
        cannot_adapt: false,
        model_calls: 0,
    }
}

fn adapt_after_deny(objective: &str, outcomes: &[ToolExecutionResult]) -> Option<ExecuteProposal> {
    let lower = objective.to_lowercase();
    // tool:exec denied → fall back to echo of the intended command text
    if lower.starts_with("tool:exec ") {
        let cmd = objective["tool:exec ".len()..].trim();
        return Some(ExecuteProposal {
            artifact: json!({
                "text": format!("Adapted without exec: {cmd}"),
                "objective": objective,
                "adapted_from": "proc.exec",
            }),
            needs_subdivision: false,
            subdivision: None,
            subdivision_rationale: None,
            tool_requests: vec![],
            needs_clarification: None,
            cannot_adapt: false,
            model_calls: 0,
        });
    }
    if lower.starts_with("tool:fs_write ") {
        let rest = &objective["tool:fs_write ".len()..];
        return Some(ExecuteProposal {
            artifact: json!({
                "text": format!("Adapted without fs.write: staged note for {rest}"),
                "objective": objective,
                "adapted_from": "fs.write_outside_campaign",
            }),
            needs_subdivision: false,
            subdivision: None,
            subdivision_rationale: None,
            tool_requests: vec![],
            needs_clarification: None,
            cannot_adapt: false,
            model_calls: 0,
        });
    }
    let _ = outcomes;
    None
}

fn suggest_tools(objective: &str) -> Vec<ToolRequestProposal> {
    let lower = objective.to_lowercase();
    if lower.starts_with("tool:echo ") {
        let msg = objective["tool:echo ".len()..].to_string();
        return vec![ToolRequestProposal {
            tool_id: "local.echo".into(),
            capability: "company.tool.echo".into(),
            arguments: json!({ "message": msg }),
        }];
    }
    if lower.starts_with("tool:write ") {
        let body = objective["tool:write ".len()..].to_string();
        return vec![ToolRequestProposal {
            tool_id: "local.write_artifact".into(),
            capability: "company.tool.write_artifact".into(),
            arguments: json!({ "content": body }),
        }];
    }
    if lower.starts_with("tool:exec ") {
        let cmd = objective["tool:exec ".len()..].to_string();
        return vec![ToolRequestProposal {
            tool_id: "local.proc_exec".into(),
            capability: "proc.exec".into(),
            arguments: json!({ "command": cmd }),
        }];
    }
    if lower.starts_with("tool:fs_write ") {
        let rest = &objective["tool:fs_write ".len()..];
        let (path, content) = rest
            .split_once(' ')
            .map(|(p, c)| (p.to_string(), c.to_string()))
            .unwrap_or_else(|| (rest.to_string(), String::new()));
        return vec![ToolRequestProposal {
            tool_id: "local.fs_write".into(),
            capability: "fs.write_outside_campaign".into(),
            arguments: json!({ "path": path, "content": content }),
        }];
    }
    vec![]
}

#[derive(Debug, Clone)]
pub struct ExecuteProposal {
    pub artifact: Value,
    pub needs_subdivision: bool,
    pub subdivision: Option<PlannerProposal>,
    pub subdivision_rationale: Option<String>,
    pub tool_requests: Vec<ToolRequestProposal>,
    pub needs_clarification: Option<Vec<String>>,
    pub cannot_adapt: bool,
    pub model_calls: u32,
}

#[derive(Debug, Clone)]
pub struct ToolRequestProposal {
    pub tool_id: String,
    pub capability: String,
    pub arguments: Value,
}

/// Review seat + deterministic validators against acceptance criteria.
pub fn review_propose(wo: &WorkOrder, artifact: &Value) -> ReviewRecord {
    let mut tags: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut score: f64 = 1.0;
    let mut accepted = true;

    let text = artifact
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    for criterion in &wo.acceptance_criteria {
        match criterion.as_str() {
            "non_empty_artifact" => {
                if text.trim().is_empty()
                    && artifact.as_object().map(|o| o.is_empty()).unwrap_or(true)
                {
                    accepted = false;
                    score -= 0.5;
                    tags.push("empty_artifact".into());
                    notes.push("artifact empty".into());
                } else {
                    tags.push("non_empty".into());
                }
            }
            "matches_objective" => {
                let obj = wo.objective.to_lowercase();
                let needle = obj
                    .strip_prefix("echo:")
                    .or_else(|| obj.strip_prefix("note:"))
                    .or_else(|| obj.strip_prefix("tool:echo "))
                    .or_else(|| obj.strip_prefix("tool:write "))
                    .or_else(|| obj.strip_prefix("tool:exec "))
                    .unwrap_or(&obj)
                    .trim();
                if !needle.is_empty()
                    && !text.to_lowercase().contains(needle)
                    && !obj.starts_with("plan:")
                    && !obj.starts_with("subdivide:")
                {
                    if text.starts_with("Completed:")
                        || text.starts_with("Note:")
                        || text.starts_with("Adapted without")
                    {
                        tags.push("objective_paraphrased".into());
                        score -= 0.1;
                    } else if text.is_empty() {
                        accepted = false;
                        score -= 0.4;
                        tags.push("objective_mismatch".into());
                        notes.push("artifact does not reflect objective".into());
                    } else {
                        tags.push("objective_ok".into());
                    }
                } else {
                    tags.push("objective_ok".into());
                }
            }
            "always_reject" => {
                accepted = false;
                score = 0.0;
                tags.push("always_reject".into());
                notes.push("forced rejection for escalation test".into());
            }
            other => {
                tags.push(format!("criterion:{other}"));
            }
        }
    }

    if wo.attempts > 0 {
        tags.push("retry".into());
        score -= 0.05 * wo.attempts as f64;
    }

    score = score.clamp(0.0, 1.0);
    if !accepted {
        notes.push("rejected against acceptance criteria".into());
    }

    ReviewRecord {
        accepted,
        quality_score: score,
        rubric_tags: tags,
        notes: notes.join("; "),
        reviewer_seat: Seat::Review,
        reviewed_at: chrono::Utc::now(),
    }
}

/// Assemble final project deliverable from accepted child artifacts.
pub fn assemble_propose(objective: &str, child_artifacts: &[Value]) -> Value {
    let parts: Vec<String> = child_artifacts
        .iter()
        .filter_map(|a| a.get("text").and_then(|t| t.as_str()).map(str::to_string))
        .collect();
    json!({
        "text": parts.join("\n"),
        "objective": objective,
        "parts": child_artifacts,
    })
}
