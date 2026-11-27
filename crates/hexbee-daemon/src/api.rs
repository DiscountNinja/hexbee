//! Localhost HexBee API. Capability-gated mutations.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Multipart, Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;
use uuid::Uuid;

use crate::company::{CreateProjectRequest, ExecutionBroker, ProjectManager};
use crate::device_tools::{validate_device_role, DeviceToolBus};
use crate::doorbell::DoorbellHex;
use crate::error::DaemonError;
use crate::gate::DaemonGate;
use crate::jobs::{EnqueueJob, WorkerCapability};
use crate::runtime::DaemonHandle;
use crate::store::DaemonStore;

#[derive(Clone)]
pub struct ApiState {
    pub store: Arc<DaemonStore>,
    pub gate: Arc<DaemonGate>,
    pub doorbell: Arc<DoorbellHex>,
    pub company: Arc<ProjectManager>,
    pub device_tools: Arc<DeviceToolBus>,
    pub handle: DaemonHandle,
}

pub fn router(state: ApiState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/status", get(status))
        .route("/v1/events", get(list_events))
        .route("/v1/jobs", get(list_jobs).post(enqueue_job))
        .route("/v1/jobs/{id}/cancel", post(cancel_job))
        .route("/v1/workers", get(list_workers))
        .route("/v1/devices", get(list_devices).post(pair_device))
        .route("/v1/devices/doorbell", post(doorbell_event))
        .route("/v1/devices/upload", post(upload_clip))
        .route("/v1/media", get(list_media))
        .route("/v1/doorbell/talk", post(doorbell_talk))
        .route("/v1/doorbell/day-summary", post(day_summary))
        .route("/v1/grants/{capability}", get(get_grant).post(set_grant))
        .route("/v1/projects", get(list_projects).post(create_project))
        .route("/v1/projects/{id}", get(get_project))
        .route("/v1/projects/{id}/pause", post(pause_project))
        .route("/v1/projects/{id}/continue", post(continue_project))
        .route("/v1/projects/{id}/cancel", post(cancel_project))
        .route("/v1/projects/{id}/instructions", post(modify_instructions))
        .route("/v1/projects/{id}/work-orders", get(list_project_work_orders))
        .route("/v1/projects/{id}/questions", get(list_project_questions))
        .route("/v1/projects/{id}/answer", post(answer_project_question))
        .route("/v1/company/tick", post(company_tick))
        .route("/v1/company/tools", get(list_company_tools))
        .route("/v1/locks", get(list_locks))
        .route("/v1/locks/{id}/approve", post(approve_lock))
        .route("/v1/locks/{id}/deny", post(deny_lock))
        .route("/v1/devices/tools/pending", get(pending_device_tools))
        .route("/v1/devices/tools/{id}/result", post(device_tool_result))
        .route("/v1/devices/tools", post(enqueue_device_tool))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn health() -> impl IntoResponse {
    Json(json!({ "ok": true, "service": "hexbee-daemon" }))
}

async fn status(State(st): State<ApiState>) -> impl IntoResponse {
    let workers = st.store.list_workers().unwrap_or_default();
    let jobs = st.store.list_jobs(20).unwrap_or_default();
    let devices = st.store.list_devices().unwrap_or_default();
    let media_bytes = st.store.total_media_bytes().unwrap_or(0);
    let projects = st.store.list_projects(10).unwrap_or_default();
    let pending_locks = st.store.list_pending_locks(10).unwrap_or_default();
    Json(json!({
        "ok": true,
        "data_dir": st.store.data_dir().display().to_string(),
        "workers": workers,
        "recent_jobs": jobs,
        "devices": devices,
        "media_bytes": media_bytes,
        "recent_projects": projects,
        "pending_locks": pending_locks,
    }))
}

#[derive(Deserialize)]
struct LimitQuery {
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    50
}

async fn list_events(
    State(st): State<ApiState>,
    Query(q): Query<LimitQuery>,
) -> impl IntoResponse {
    match st.store.list_events(q.limit) {
        Ok(rows) => (StatusCode::OK, Json(json!({ "events": rows }))).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_jobs(
    State(st): State<ApiState>,
    Query(q): Query<LimitQuery>,
) -> impl IntoResponse {
    match st.store.list_jobs(q.limit) {
        Ok(rows) => (StatusCode::OK, Json(json!({ "jobs": rows }))).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct EnqueueBody {
    kind: String,
    #[serde(default)]
    payload: Value,
    required_capability: String,
    #[serde(default = "default_priority")]
    priority: i64,
}

fn default_priority() -> i64 {
    100
}

async fn enqueue_job(State(st): State<ApiState>, Json(body): Json<EnqueueBody>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    let Some(cap) = WorkerCapability::parse(&body.required_capability) else {
        return err_response(DaemonError::Invalid(format!(
            "unknown capability {}",
            body.required_capability
        )));
    };
    match st.store.enqueue_job(EnqueueJob {
        kind: body.kind,
        payload: body.payload,
        required_capability: cap,
        priority: body.priority,
        not_before: Utc::now(),
        max_attempts: 3,
        depends_on: None,
    }) {
        Ok(job) => (StatusCode::CREATED, Json(json!({ "job": job }))).into_response(),
        Err(e) => err_response(e),
    }
}

async fn cancel_job(State(st): State<ApiState>, Path(id): Path<String>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.handle.cancel_job(&id).await {
        Ok(()) => Json(json!({ "cancelled": id })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_workers(State(st): State<ApiState>) -> impl IntoResponse {
    match st.store.list_workers() {
        Ok(rows) => Json(json!({ "workers": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_devices(State(st): State<ApiState>) -> impl IntoResponse {
    match st.store.list_devices() {
        Ok(rows) => Json(json!({ "devices": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct PairBody {
    name: String,
    #[serde(default = "default_role")]
    role: String,
}

fn default_role() -> String {
    "android_kiosk".into()
}

async fn pair_device(State(st): State<ApiState>, Json(body): Json<PairBody>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    if let Err(e) = validate_device_role(&body.role) {
        return err_response(e);
    }
    let token = Uuid::new_v4().to_string();
    match st.store.register_device(&body.name, &body.role, &token) {
        Ok(dev) => (StatusCode::CREATED, Json(json!({ "device": dev }))).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct DoorbellBody {
    pairing_token: String,
    #[serde(default)]
    note: Option<String>,
}

async fn doorbell_event(
    State(st): State<ApiState>,
    Json(body): Json<DoorbellBody>,
) -> impl IntoResponse {
    let device = match st.store.device_by_token(&body.pairing_token) {
        Ok(Some(d)) => d,
        Ok(None) => return err_response(DaemonError::Denied("invalid pairing token".into())),
        Err(e) => return err_response(e),
    };
    let _ = st.store.touch_device(&device.id);
    match st
        .doorbell
        .handle_press(&device.id, None, 0, 10)
    {
        Ok(res) => {
            if let Some(note) = body.note {
                let _ = st.store.append_event(
                    "doorbell.note",
                    Some(&device.id),
                    &json!({ "note": note }),
                );
            }
            Json(json!({ "result": res })).into_response()
        }
        Err(e) => err_response(e),
    }
}

async fn upload_clip(State(st): State<ApiState>, mut multipart: Multipart) -> impl IntoResponse {
    let mut token: Option<String> = None;
    let mut priority: i64 = 10;
    let mut bytes: Option<Vec<u8>> = None;
    let mut filename = format!("{}.bin", Uuid::new_v4());

    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "pairing_token" => {
                token = field.text().await.ok();
            }
            "priority" => {
                if let Ok(t) = field.text().await {
                    priority = t.parse().unwrap_or(10);
                }
            }
            "file" | "clip" => {
                if let Some(fname) = field.file_name().map(|s| s.to_string()) {
                    filename = fname;
                }
                bytes = field.bytes().await.ok().map(|b| b.to_vec());
            }
            _ => {}
        }
    }

    let Some(token) = token else {
        return err_response(DaemonError::Invalid("pairing_token required".into()));
    };
    let device = match st.store.device_by_token(&token) {
        Ok(Some(d)) => d,
        Ok(None) => return err_response(DaemonError::Denied("invalid pairing token".into())),
        Err(e) => return err_response(e),
    };
    let Some(data) = bytes else {
        return err_response(DaemonError::Invalid("clip file required".into()));
    };
    let _ = st.store.touch_device(&device.id);

    let safe_name = filename.replace(['/', '\\'], "_");
    let dest: PathBuf = st
        .store
        .media_dir()
        .join(format!("{}-{}", device.id, safe_name));
    if let Err(e) = std::fs::write(&dest, &data) {
        return err_response(DaemonError::Io(e));
    }

    match st.doorbell.handle_press(
        &device.id,
        Some(&dest.to_string_lossy()),
        data.len() as u64,
        priority,
    ) {
        Ok(res) => Json(json!({ "result": res, "path": dest.display().to_string() })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_media(
    State(st): State<ApiState>,
    Query(q): Query<LimitQuery>,
) -> impl IntoResponse {
    match st.store.list_media(q.limit) {
        Ok(rows) => Json(json!({ "media": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct TalkBody {
    pairing_token: String,
    guest_line: String,
}

async fn doorbell_talk(State(st): State<ApiState>, Json(body): Json<TalkBody>) -> impl IntoResponse {
    let device = match st.store.device_by_token(&body.pairing_token) {
        Ok(Some(d)) => d,
        Ok(None) => return err_response(DaemonError::Denied("invalid pairing token".into())),
        Err(e) => return err_response(e),
    };
    match st.doorbell.enqueue_talk_reply(&device.id, &body.guest_line) {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct DaySummaryBody {
    #[serde(default = "today")]
    day: String,
}

fn today() -> String {
    Utc::now().date_naive().to_string()
}

async fn day_summary(
    State(st): State<ApiState>,
    Json(body): Json<DaySummaryBody>,
) -> impl IntoResponse {
    match st.doorbell.enqueue_day_summary(&body.day) {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn get_grant(
    State(st): State<ApiState>,
    Path(capability): Path<String>,
) -> impl IntoResponse {
    match st.store.grant_kind(&capability) {
        Ok(kind) => Json(json!({ "capability": capability, "kind": kind })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct SetGrantBody {
    kind: String,
}

async fn set_grant(
    State(st): State<ApiState>,
    Path(capability): Path<String>,
    Json(body): Json<SetGrantBody>,
) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.store.set_grant(&capability, &body.kind) {
        Ok(()) => Json(json!({ "capability": capability, "kind": body.kind })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn create_project(
    State(st): State<ApiState>,
    Json(body): Json<CreateProjectRequest>,
) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.create_project(body) {
        Ok(project) => (StatusCode::CREATED, Json(json!({ "project": project }))).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_projects(
    State(st): State<ApiState>,
    Query(q): Query<LimitQuery>,
) -> impl IntoResponse {
    match st.store.list_projects(q.limit) {
        Ok(rows) => Json(json!({ "projects": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn get_project(State(st): State<ApiState>, Path(id): Path<String>) -> impl IntoResponse {
    match st.store.get_project(&id) {
        Ok(Some(p)) => {
            let wos = st.store.list_work_orders(&id).unwrap_or_default();
            Json(json!({ "project": p, "work_orders": wos })).into_response()
        }
        Ok(None) => err_response(DaemonError::NotFound(format!("project {id}"))),
        Err(e) => err_response(e),
    }
}

async fn pause_project(State(st): State<ApiState>, Path(id): Path<String>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.pause_project(&id) {
        Ok(p) => Json(json!({ "project": p })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn continue_project(State(st): State<ApiState>, Path(id): Path<String>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.continue_project(&id) {
        Ok(p) => Json(json!({ "project": p })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn cancel_project(State(st): State<ApiState>, Path(id): Path<String>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.cancel_project(&id) {
        Ok(p) => Json(json!({ "project": p })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct InstructionsBody {
    note: String,
}

async fn modify_instructions(
    State(st): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<InstructionsBody>,
) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.modify_instructions(&id, &body.note) {
        Ok(p) => Json(json!({ "project": p })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_project_work_orders(
    State(st): State<ApiState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match st.store.list_work_orders(&id) {
        Ok(rows) => Json(json!({ "work_orders": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn company_tick(State(st): State<ApiState>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.tick() {
        Ok(n) => Json(json!({ "ticked_projects": n })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_company_tools() -> impl IntoResponse {
    Json(json!({ "tools": ExecutionBroker::catalog() }))
}

async fn list_locks(
    State(st): State<ApiState>,
    Query(q): Query<LimitQuery>,
) -> impl IntoResponse {
    match st.store.list_pending_locks(q.limit) {
        Ok(rows) => Json(json!({ "locks": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn approve_lock(State(st): State<ApiState>, Path(id): Path<String>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.broker().approve_lock(&id) {
        Ok(result) => Json(json!({ "approved": id, "result": result })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn deny_lock(State(st): State<ApiState>, Path(id): Path<String>) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st.company.broker().deny_lock(&id) {
        Ok(result) => Json(json!({ "denied": id, "result": result })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn list_project_questions(
    State(st): State<ApiState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match st.store.list_questions(&id) {
        Ok(rows) => Json(json!({ "questions": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct AnswerBody {
    question_id: String,
    answer: String,
}

async fn answer_project_question(
    State(st): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    match st
        .company
        .answer_question(&id, &body.question_id, &body.answer)
    {
        Ok(p) => Json(json!({ "project": p })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct PairingQuery {
    pairing_token: String,
}

async fn pending_device_tools(
    State(st): State<ApiState>,
    Query(q): Query<PairingQuery>,
) -> impl IntoResponse {
    match st.device_tools.pending_for_token(&q.pairing_token) {
        Ok(rows) => Json(json!({ "tools": rows })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct DeviceToolResultBody {
    pairing_token: String,
    #[serde(default = "default_true")]
    ok: bool,
    #[serde(default)]
    output: Value,
}

fn default_true() -> bool {
    true
}

async fn device_tool_result(
    State(st): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<DeviceToolResultBody>,
) -> impl IntoResponse {
    match st
        .device_tools
        .complete(&id, &body.pairing_token, body.ok, body.output)
    {
        Ok(row) => Json(json!({ "tool": row })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct EnqueueDeviceToolBody {
    device_id: String,
    capability: String,
    #[serde(default)]
    payload: Value,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    work_order_id: Option<String>,
}

async fn enqueue_device_tool(
    State(st): State<ApiState>,
    Json(body): Json<EnqueueDeviceToolBody>,
) -> impl IntoResponse {
    if let Err(e) = st.gate.require("daemon.admin") {
        return err_response(e);
    }
    // Lock-class capabilities still enqueue only after operator unlock path;
    // for admin enqueue we require grant-or-lock kind present, then create a
    // lock request when kind is lock so approve remains the release valve.
    match st.gate.require_grant_or_lock(&body.capability) {
        Ok("grant") | Ok("program") => {}
        Ok("lock") => {
            // Stage lock with exact payload; do not run on device until approved.
            match st.store.create_lock_request(
                body.project_id.as_deref(),
                body.work_order_id.as_deref(),
                &body.capability,
                &json!({
                    "tool_id": format!("device.{}", body.capability.trim_start_matches("device.")),
                    "device_id": body.device_id,
                    "arguments": body.payload,
                    "device_enqueue": true,
                }),
            ) {
                Ok(lock) => {
                    return (
                        StatusCode::ACCEPTED,
                        Json(json!({
                            "lock": lock,
                            "note": "approve lock to enqueue device tool",
                        })),
                    )
                        .into_response();
                }
                Err(e) => return err_response(e),
            }
        }
        Ok(_) | Err(_) => {
            if let Err(e) = st.gate.require(&body.capability) {
                return err_response(e);
            }
        }
    }
    match st.device_tools.enqueue(
        &body.device_id,
        &body.capability,
        body.payload,
        body.project_id.as_deref(),
        body.work_order_id.as_deref(),
    ) {
        Ok(row) => (StatusCode::CREATED, Json(json!({ "tool": row }))).into_response(),
        Err(e) => err_response(e),
    }
}

fn err_response(e: DaemonError) -> axum::response::Response {
    let status = match &e {
        DaemonError::Denied(_) => StatusCode::FORBIDDEN,
        DaemonError::NotFound(_) => StatusCode::NOT_FOUND,
        DaemonError::Invalid(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": e.to_string() }))).into_response()
}

#[derive(Debug, Serialize)]
pub struct ClientStatus {
    pub ok: bool,
}
