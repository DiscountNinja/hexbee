//! Company spine adjustments: subdivision request, uniform tool results,
//! broker lifecycle, review escalation, intake + mid-flight Q&A.

use std::sync::Arc;

use hexbee_daemon::company::{
    CreateProjectRequest, ExecutionBroker, ProjectBudget, ProjectManager, ProjectStatus,
    ToolOutcome, WorkOrderStatus,
};
use hexbee_daemon::gate::DaemonGate;
use hexbee_daemon::store::DaemonStore;

fn manager(dir: &std::path::Path) -> (Arc<DaemonStore>, ProjectManager) {
    let store = Arc::new(DaemonStore::open(dir).unwrap());
    let gate = Arc::new(DaemonGate::new(store.clone()));
    let pm = ProjectManager::new(store.clone(), gate);
    (store, pm)
}

fn tick_until_terminal(store: &DaemonStore, pm: &ProjectManager, id: &str, max: usize) {
    for _ in 0..max {
        let _ = pm.tick();
        let p = store.get_project(id).unwrap().unwrap();
        if p.status.is_terminal() {
            return;
        }
        if p.status == ProjectStatus::BlockedUser {
            return;
        }
    }
}

#[test]
fn simple_echo_project_completes_with_review() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "echo: hello company".into(),
            budget: None,
        })
        .unwrap();

    tick_until_terminal(&store, &pm, &project.id, 8);

    let done = store.get_project(&project.id).unwrap().unwrap();
    assert!(
        matches!(
            done.status,
            ProjectStatus::CompletedOk | ProjectStatus::CompletedLimited
        ),
        "status={:?}",
        done.status
    );
    let wos = store.list_work_orders(&project.id).unwrap();
    assert_eq!(wos[0].status, WorkOrderStatus::Accepted);
    assert!(wos[0].review.as_ref().unwrap().accepted);
}

#[test]
fn complex_precise_plan_decomposes_with_deps() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "plan: echo: outline and then echo: summary".into(),
            budget: None,
        })
        .unwrap();
    assert_ne!(project.status, ProjectStatus::BlockedUser);

    let wos = store.list_work_orders(&project.id).unwrap();
    assert_eq!(wos.len(), 2);
    assert!(wos[1].depends_on.contains(&wos[0].id));

    tick_until_terminal(&store, &pm, &project.id, 16);
    let done = store.get_project(&project.id).unwrap().unwrap();
    assert!(done.status.is_terminal(), "status={:?}", done.status);
}

#[test]
fn worker_subdivision_request_pm_creates_children() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "subdivide: echo: part-a and then echo: part-b".into(),
            budget: None,
        })
        .unwrap();

    // First ticks: activate → subdivision_pending → PM creates children
    for _ in 0..12 {
        pm.tick().unwrap();
        let wos = store.list_work_orders(&project.id).unwrap();
        if wos.len() >= 3 {
            break;
        }
    }
    let wos = store.list_work_orders(&project.id).unwrap();
    assert!(
        wos.len() >= 3,
        "expected parent + children, got {}",
        wos.len()
    );
    assert!(wos.iter().any(|w| {
        w.history
            .iter()
            .any(|h| h.get("event").and_then(|e| e.as_str()) == Some("subdivision_requested"))
    }));
    assert!(wos.iter().any(|w| {
        w.history
            .iter()
            .any(|h| h.get("event").and_then(|e| e.as_str()) == Some("subdivision_accepted"))
    }));

    tick_until_terminal(&store, &pm, &project.id, 20);
    let done = store.get_project(&project.id).unwrap().unwrap();
    assert!(done.status.is_terminal(), "status={:?}", done.status);
}

#[test]
fn tool_echo_through_broker() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "tool:echo broker-ok".into(),
            budget: None,
        })
        .unwrap();

    tick_until_terminal(&store, &pm, &project.id, 8);
    let done = store.get_project(&project.id).unwrap().unwrap();
    assert!(done.status.is_terminal());
    assert!(done.usage.tool_calls >= 1);
    assert!(store
        .list_events(40)
        .unwrap()
        .iter()
        .any(|e| e.kind == "tool.executed"));
}

#[test]
fn deny_tool_worker_adapts_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    // Deny proc.exec entirely so submit returns Denied (not lock).
    store.set_grant("proc.exec", "deny").unwrap();

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "tool:exec boom-command".into(),
            budget: None,
        })
        .unwrap();

    tick_until_terminal(&store, &pm, &project.id, 12);
    let done = store.get_project(&project.id).unwrap().unwrap();
    assert!(
        matches!(
            done.status,
            ProjectStatus::CompletedOk | ProjectStatus::CompletedLimited
        ),
        "status={:?}",
        done.status
    );
    let text = done
        .deliverable
        .as_ref()
        .and_then(|d| d.get("text"))
        .and_then(|t| t.as_str())
        .unwrap_or("");
    assert!(
        text.contains("Adapted without exec"),
        "deliverable={text}"
    );
    let wos = store.list_work_orders(&project.id).unwrap();
    assert!(wos[0].history.iter().any(|h| {
        h.get("event").and_then(|e| e.as_str()) == Some("tool_result")
            && h.get("result")
                .and_then(|r| r.get("outcome"))
                .and_then(|o| o.as_str())
                == Some(ToolOutcome::Denied.as_str())
    }));
}

#[test]
fn high_risk_tool_blocks_on_lock_then_approves() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "tool:exec echo hi".into(),
            budget: None,
        })
        .unwrap();

    for _ in 0..4 {
        pm.tick().unwrap();
    }

    let wos = store.list_work_orders(&project.id).unwrap();
    assert_eq!(wos[0].status, WorkOrderStatus::Blocked);
    let locks = store.list_pending_locks(10).unwrap();
    assert_eq!(locks.len(), 1);

    let result = pm.broker().approve_lock(&locks[0].id).unwrap();
    assert_eq!(result.outcome, ToolOutcome::ApprovedExecuted);
    assert_eq!(result.output.as_ref().unwrap()["staged"], true);

    tick_until_terminal(&store, &pm, &project.id, 12);
    let done = store.get_project(&project.id).unwrap().unwrap();
    assert!(done.status.is_terminal(), "status={:?}", done.status);
}

#[test]
fn deny_lock_resumes_worker_for_adaptation() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "tool:exec boom".into(),
            budget: None,
        })
        .unwrap();

    for _ in 0..4 {
        pm.tick().unwrap();
    }
    let locks = store.list_pending_locks(10).unwrap();
    assert!(!locks.is_empty());
    let denied = pm.broker().deny_lock(&locks[0].id).unwrap();
    assert_eq!(denied.outcome, ToolOutcome::ApprovalDenied);
    assert!(denied.adapt_hint);

    tick_until_terminal(&store, &pm, &project.id, 12);
    let done = store.get_project(&project.id).unwrap().unwrap();
    assert!(
        matches!(
            done.status,
            ProjectStatus::CompletedOk | ProjectStatus::CompletedLimited
        ),
        "status={:?}",
        done.status
    );
}

#[test]
fn pause_and_continue() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "echo: paused-work".into(),
            budget: None,
        })
        .unwrap();

    pm.pause_project(&project.id).unwrap();
    pm.tick().unwrap();
    assert_eq!(
        store.get_project(&project.id).unwrap().unwrap().status,
        ProjectStatus::Paused
    );

    pm.continue_project(&project.id).unwrap();
    tick_until_terminal(&store, &pm, &project.id, 8);
    assert!(store
        .get_project(&project.id)
        .unwrap()
        .unwrap()
        .status
        .is_terminal());
}

#[test]
fn budget_depth_limit_rejects_runaway_planner_fanout() {
    let dir = tempfile::tempdir().unwrap();
    let (_store, pm) = manager(dir.path());

    let mut budget = ProjectBudget::default();
    budget.max_active_work_orders = 1;

    let err = pm
        .create_project(CreateProjectRequest {
            objective: "plan: echo: one and then echo: two and then echo: three".into(),
            budget: Some(budget),
        })
        .unwrap_err();
    assert!(err.to_string().contains("max_active_work_orders"));
}

#[test]
fn ambiguous_complex_blocks_on_intake_questions() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "clarify: organize the quarterly mess".into(),
            budget: None,
        })
        .unwrap();
    assert_eq!(project.status, ProjectStatus::BlockedUser);
    let qs = store.list_questions(&project.id).unwrap();
    assert!(!qs.is_empty());

    for q in &qs {
        pm.answer_question(&project.id, &q.id, "Deliver a short markdown brief")
            .unwrap();
    }
    let after = store.get_project(&project.id).unwrap().unwrap();
    assert_eq!(after.status, ProjectStatus::Active);
    assert!(!store.list_work_orders(&project.id).unwrap().is_empty());
}

#[test]
fn mid_flight_ask_blocks_then_answer_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "ask: Which format should the note use?".into(),
            budget: None,
        })
        .unwrap();

    for _ in 0..4 {
        pm.tick().unwrap();
        if store.get_project(&project.id).unwrap().unwrap().status == ProjectStatus::BlockedUser {
            break;
        }
    }
    assert_eq!(
        store.get_project(&project.id).unwrap().unwrap().status,
        ProjectStatus::BlockedUser
    );
    let qs = store.unanswered_questions(&project.id).unwrap();
    assert!(!qs.is_empty());
    pm.answer_question(&project.id, &qs[0].id, "plain text")
        .unwrap();

    // After answer, WO becomes active again; stub may re-ask unless we change objective.
    // Context should record the answer.
    let p = store.get_project(&project.id).unwrap().unwrap();
    assert!(p.context.get("answers").is_some());
}

#[test]
fn review_exhaustion_escalates_to_user() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());

    let mut budget = ProjectBudget::default();
    budget.max_retries = 1;

    let project = pm
        .create_project(CreateProjectRequest {
            objective: "reject: doomed".into(),
            budget: Some(budget),
        })
        .unwrap();

    for _ in 0..16 {
        pm.tick().unwrap();
        let p = store.get_project(&project.id).unwrap().unwrap();
        if p.status == ProjectStatus::BlockedUser
            || store
                .list_events(80)
                .unwrap()
                .iter()
                .any(|e| e.kind == "wo.escalated")
        {
            break;
        }
    }
    assert!(
        store
            .list_events(80)
            .unwrap()
            .iter()
            .any(|e| e.kind == "wo.escalated"),
        "expected wo.escalated"
    );
}

#[test]
fn tool_catalog_includes_endgame_build_tools() {
    let tools = ExecutionBroker::catalog();
    assert!(tools.iter().any(|t| t.capability == "proc.exec"));
    assert!(tools
        .iter()
        .any(|t| t.capability == "fs.write_outside_campaign"));
}

#[test]
fn cancel_project_marks_open_work_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (store, pm) = manager(dir.path());
    let project = pm
        .create_project(CreateProjectRequest {
            objective: "echo: will-cancel".into(),
            budget: None,
        })
        .unwrap();
    pm.cancel_project(&project.id).unwrap();
    assert_eq!(
        store.get_project(&project.id).unwrap().unwrap().status,
        ProjectStatus::Cancelled
    );
}
