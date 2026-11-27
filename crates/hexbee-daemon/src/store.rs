//! Daemon-owned SQLite. Workers never open this database.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use uuid::Uuid;

use crate::company::manager::NewWorkOrder;
use crate::company::types::{
    LockRequestRow, Project, ProjectBudget, ProjectComplexity, ProjectQuestion, ProjectStatus,
    ProjectUsage, ReviewRecord, Seat, WorkOrder, WorkOrderStatus,
};
use crate::device_tools::{DeviceToolRequest, DeviceToolStatus};
use crate::error::{DaemonError, DaemonResult};
use crate::jobs::{EnqueueJob, JobRecord, JobStatus, WorkerCapability};

const SCHEMA: &str = r#"
PRAGMA journal_mode=WAL;
PRAGMA foreign_keys=ON;

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS events (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    device_id TEXT,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    required_capability TEXT NOT NULL,
    priority INTEGER NOT NULL,
    not_before TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 3,
    depends_on TEXT,
    assigned_worker TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_jobs_status_priority
    ON jobs(status, priority DESC, not_before);

CREATE TABLE IF NOT EXISTS media (
    id TEXT PRIMARY KEY NOT NULL,
    device_id TEXT,
    path TEXT NOT NULL,
    priority INTEGER NOT NULL DEFAULT 0,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    content_type TEXT,
    created_at TEXT NOT NULL,
    meta_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    pairing_token TEXT NOT NULL,
    last_seen TEXT,
    meta_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workers (
    id TEXT PRIMARY KEY NOT NULL,
    capabilities_json TEXT NOT NULL,
    busy INTEGER NOT NULL DEFAULT 0,
    overload INTEGER NOT NULL DEFAULT 0,
    last_heartbeat TEXT NOT NULL,
    detail TEXT
);

CREATE TABLE IF NOT EXISTS grants (
    capability TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    detail_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS job_progress (
    job_id TEXT PRIMARY KEY NOT NULL,
    worker_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    percent INTEGER,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY NOT NULL,
    objective TEXT NOT NULL,
    status TEXT NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0,
    complexity TEXT NOT NULL,
    budget_json TEXT NOT NULL,
    usage_json TEXT NOT NULL,
    deliverable_json TEXT,
    context_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_questions (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL,
    prompt TEXT NOT NULL,
    context_json TEXT NOT NULL DEFAULT '{}',
    answer TEXT,
    created_at TEXT NOT NULL,
    answered_at TEXT,
    FOREIGN KEY(project_id) REFERENCES projects(id)
);

CREATE INDEX IF NOT EXISTS idx_project_questions_project
    ON project_questions(project_id);

CREATE TABLE IF NOT EXISTS work_orders (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL,
    parent_work_order_id TEXT,
    objective TEXT NOT NULL,
    expected_output TEXT NOT NULL,
    context_json TEXT NOT NULL,
    required_capabilities_json TEXT NOT NULL,
    constraints_json TEXT NOT NULL,
    depends_on_json TEXT NOT NULL,
    acceptance_criteria_json TEXT NOT NULL,
    assignee_seat TEXT,
    status TEXT NOT NULL,
    depth INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 3,
    history_json TEXT NOT NULL,
    artifacts_json TEXT NOT NULL,
    review_json TEXT,
    block_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(project_id) REFERENCES projects(id)
);

CREATE INDEX IF NOT EXISTS idx_work_orders_project
    ON work_orders(project_id, status);

CREATE TABLE IF NOT EXISTS lock_requests (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT,
    work_order_id TEXT,
    capability TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL,
    result_json TEXT,
    created_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_lock_requests_status
    ON lock_requests(status, created_at);

CREATE TABLE IF NOT EXISTS device_tool_requests (
    id TEXT PRIMARY KEY NOT NULL,
    device_id TEXT NOT NULL,
    capability TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL,
    project_id TEXT,
    work_order_id TEXT,
    result_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_device_tools_device_status
    ON device_tool_requests(device_id, status, created_at);
"#;

pub struct DaemonStore {
    conn: Mutex<Connection>,
    data_dir: PathBuf,
}

impl DaemonStore {
    pub fn open(data_dir: impl AsRef<Path>) -> DaemonResult<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(data_dir.join("media"))?;
        std::fs::create_dir_all(data_dir.join("scratch"))?;
        let db_path = data_dir.join("hexbee.db");
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(SCHEMA)?;
        let store = Self {
            conn: Mutex::new(conn),
            data_dir,
        };
        store.seed_default_grants()?;
        Ok(store)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn media_dir(&self) -> PathBuf {
        self.data_dir.join("media")
    }

    fn lock(&self) -> DaemonResult<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| DaemonError::Msg("store lock poisoned".into()))
    }

    fn seed_default_grants(&self) -> DaemonResult<()> {
        let defaults = [
            ("media.write", "grant"),
            ("vision.complete", "grant"),
            ("talk.answer", "lock"),
            ("media.evict", "lock"),
            ("model.complete", "grant"),
            ("daemon.admin", "grant"),
            ("company.execute", "grant"),
            ("company.tool.echo", "grant"),
            ("company.tool.write_artifact", "grant"),
            // Endgame build capacity: registered, hard-locked until operator approves.
            ("proc.exec", "lock"),
            ("fs.write_outside_campaign", "lock"),
            // Android PA / greeter device tools (server authorizes; phone executes).
            ("device.notify", "grant"),
            ("device.search_web", "lock"),
            ("device.sms.send", "lock"),
            ("device.sms.read", "lock"),
            ("device.call.place", "lock"),
            ("device.call.end", "lock"),
            ("media.transcribe", "grant"),
        ];
        let conn = self.lock()?;
        for (cap, kind) in defaults {
            conn.execute(
                "INSERT OR IGNORE INTO grants(capability, kind) VALUES (?1, ?2)",
                params![cap, kind],
            )?;
        }
        Ok(())
    }

    pub fn grant_kind(&self, capability: &str) -> DaemonResult<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT kind FROM grants WHERE capability = ?1",
            params![capability],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_grant(&self, capability: &str, kind: &str) -> DaemonResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO grants(capability, kind) VALUES (?1, ?2)
             ON CONFLICT(capability) DO UPDATE SET kind = excluded.kind",
            params![capability, kind],
        )?;
        Ok(())
    }

    pub fn append_event(
        &self,
        kind: &str,
        device_id: Option<&str>,
        payload: &Value,
    ) -> DaemonResult<String> {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO events(id, kind, device_id, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, kind, device_id, payload.to_string(), now],
        )?;
        Ok(id)
    }

    pub fn list_events(&self, limit: usize) -> DaemonResult<Vec<EventRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, kind, device_id, payload_json, created_at
             FROM events ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(EventRow {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    device_id: r.get(2)?,
                    payload: serde_json::from_str(&r.get::<_, String>(3)?)
                        .unwrap_or(Value::Null),
                    created_at: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn enqueue_job(&self, job: EnqueueJob) -> DaemonResult<JobRecord> {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let status = if job.depends_on.is_some() {
            JobStatus::Pending
        } else if job.not_before <= now {
            JobStatus::Ready
        } else {
            JobStatus::Pending
        };
        let record = JobRecord {
            id: id.clone(),
            kind: job.kind,
            payload: job.payload,
            required_capability: job.required_capability,
            priority: job.priority,
            not_before: job.not_before,
            status,
            attempts: 0,
            max_attempts: job.max_attempts,
            depends_on: job.depends_on,
            assigned_worker: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        self.insert_job(&record)?;
        Ok(record)
    }

    fn insert_job(&self, job: &JobRecord) -> DaemonResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO jobs(
                id, kind, payload_json, required_capability, priority, not_before,
                status, attempts, max_attempts, depends_on, assigned_worker, last_error,
                created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                job.id,
                job.kind,
                job.payload.to_string(),
                job.required_capability.as_str(),
                job.priority,
                job.not_before.to_rfc3339(),
                job.status.as_str(),
                job.attempts,
                job.max_attempts,
                job.depends_on,
                job.assigned_worker,
                job.last_error,
                job.created_at.to_rfc3339(),
                job.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_job(&self, id: &str) -> DaemonResult<Option<JobRecord>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, kind, payload_json, required_capability, priority, not_before,
                    status, attempts, max_attempts, depends_on, assigned_worker, last_error,
                    created_at, updated_at
             FROM jobs WHERE id = ?1",
            params![id],
            row_to_job,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_jobs(&self, limit: usize) -> DaemonResult<Vec<JobRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, kind, payload_json, required_capability, priority, not_before,
                    status, attempts, max_attempts, depends_on, assigned_worker, last_error,
                    created_at, updated_at
             FROM jobs ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], row_to_job)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Promote pending jobs whose dependencies succeeded and whose not_before has passed.
    pub fn promote_ready_jobs(&self, now: DateTime<Utc>) -> DaemonResult<usize> {
        let conn = self.lock()?;
        let now_s = now.to_rfc3339();
        let mut stmt = conn.prepare(
            "SELECT id, depends_on FROM jobs WHERE status = 'pending'",
        )?;
        let pending: Vec<(String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut n = 0;
        for (id, dep) in pending {
            let dep_ok = match dep {
                None => true,
                Some(dep_id) => {
                    let status: Option<String> = conn
                        .query_row(
                            "SELECT status FROM jobs WHERE id = ?1",
                            params![dep_id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    matches!(status.as_deref(), Some("succeeded"))
                }
            };
            if !dep_ok {
                continue;
            }
            let not_before: String = conn.query_row(
                "SELECT not_before FROM jobs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            if not_before > now_s {
                continue;
            }
            conn.execute(
                "UPDATE jobs SET status = 'ready', updated_at = ?1 WHERE id = ?2",
                params![now_s, id],
            )?;
            n += 1;
        }
        Ok(n)
    }

    /// Ready jobs ordered by priority (scheduler output candidates).
    pub fn ready_jobs(&self, limit: usize) -> DaemonResult<Vec<JobRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, kind, payload_json, required_capability, priority, not_before,
                    status, attempts, max_attempts, depends_on, assigned_worker, last_error,
                    created_at, updated_at
             FROM jobs
             WHERE status = 'ready'
             ORDER BY priority DESC, created_at ASC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], row_to_job)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn mark_dispatched(&self, job_id: &str, worker_id: &str) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        let n = conn.execute(
            "UPDATE jobs SET status = 'dispatched', assigned_worker = ?1, updated_at = ?2,
                    attempts = attempts + 1
             WHERE id = ?3 AND status = 'ready'",
            params![worker_id, now, job_id],
        )?;
        if n == 0 {
            return Err(DaemonError::Invalid(format!(
                "job {job_id} not ready for dispatch"
            )));
        }
        Ok(())
    }

    pub fn mark_running(&self, job_id: &str) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE jobs SET status = 'running', updated_at = ?1 WHERE id = ?2",
            params![now, job_id],
        )?;
        Ok(())
    }

    pub fn mark_succeeded(&self, job_id: &str) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE jobs SET status = 'succeeded', updated_at = ?1, last_error = NULL WHERE id = ?2",
            params![now, job_id],
        )?;
        Ok(())
    }

    pub fn mark_failed(&self, job_id: &str, error: &str, retryable: bool) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        let (attempts, max_attempts): (u32, u32) = conn.query_row(
            "SELECT attempts, max_attempts FROM jobs WHERE id = ?1",
            params![job_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let status = if retryable && attempts < max_attempts {
            JobStatus::Ready
        } else if retryable {
            JobStatus::DeadLetter
        } else {
            JobStatus::Failed
        };
        conn.execute(
            "UPDATE jobs SET status = ?1, last_error = ?2, assigned_worker = NULL, updated_at = ?3
             WHERE id = ?4",
            params![status.as_str(), error, now, job_id],
        )?;
        Ok(())
    }

    pub fn mark_cancelled(&self, job_id: &str) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE jobs SET status = 'cancelled', updated_at = ?1 WHERE id = ?2",
            params![now, job_id],
        )?;
        Ok(())
    }

    pub fn request_cancel(&self, job_id: &str) -> DaemonResult<()> {
        // Soft cancel: mark cancelled if not finished; running workers must CancelAck.
        self.mark_cancelled(job_id)
    }

    pub fn set_progress(
        &self,
        job_id: &str,
        worker_id: &str,
        stage: &str,
        percent: Option<u8>,
    ) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO job_progress(job_id, worker_id, stage, percent, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(job_id) DO UPDATE SET
               worker_id = excluded.worker_id,
               stage = excluded.stage,
               percent = excluded.percent,
               updated_at = excluded.updated_at",
            params![job_id, worker_id, stage, percent.map(|p| p as i64), now],
        )?;
        Ok(())
    }

    pub fn upsert_worker(
        &self,
        worker_id: &str,
        capabilities: &[String],
        busy: bool,
        overload: bool,
        detail: Option<&str>,
    ) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let caps = serde_json::to_string(capabilities)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO workers(id, capabilities_json, busy, overload, last_heartbeat, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               capabilities_json = excluded.capabilities_json,
               busy = excluded.busy,
               overload = excluded.overload,
               last_heartbeat = excluded.last_heartbeat,
               detail = excluded.detail",
            params![
                worker_id,
                caps,
                busy as i64,
                overload as i64,
                now,
                detail
            ],
        )?;
        Ok(())
    }

    pub fn list_workers(&self) -> DaemonResult<Vec<WorkerRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, capabilities_json, busy, overload, last_heartbeat, detail FROM workers",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let caps: String = r.get(1)?;
                Ok(WorkerRow {
                    id: r.get(0)?,
                    capabilities: serde_json::from_str(&caps).unwrap_or_default(),
                    busy: r.get::<_, i64>(2)? != 0,
                    overload: r.get::<_, i64>(3)? != 0,
                    last_heartbeat: r.get(4)?,
                    detail: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn idle_workers_with(&self, cap: &WorkerCapability) -> DaemonResult<Vec<WorkerRow>> {
        let need = cap.as_str();
        Ok(self
            .list_workers()?
            .into_iter()
            .filter(|w| !w.busy && !w.overload && w.capabilities.iter().any(|c| c == need))
            .collect())
    }

    pub fn register_device(
        &self,
        name: &str,
        role: &str,
        pairing_token: &str,
    ) -> DaemonResult<DeviceRow> {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO devices(id, name, role, pairing_token, last_seen, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, name, role, pairing_token, now],
        )?;
        Ok(DeviceRow {
            id,
            name: name.to_string(),
            role: role.to_string(),
            pairing_token: pairing_token.to_string(),
            last_seen: Some(now.clone()),
            created_at: now,
        })
    }

    pub fn device_by_token(&self, token: &str) -> DaemonResult<Option<DeviceRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, role, pairing_token, last_seen, created_at
             FROM devices WHERE pairing_token = ?1",
            params![token],
            |r| {
                Ok(DeviceRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    pairing_token: r.get(3)?,
                    last_seen: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn touch_device(&self, device_id: &str) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE devices SET last_seen = ?1 WHERE id = ?2",
            params![now, device_id],
        )?;
        Ok(())
    }

    pub fn list_devices(&self) -> DaemonResult<Vec<DeviceRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, role, pairing_token, last_seen, created_at FROM devices",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(DeviceRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    pairing_token: r.get(3)?,
                    last_seen: r.get(4)?,
                    created_at: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn insert_media(
        &self,
        device_id: Option<&str>,
        path: &str,
        priority: i64,
        size_bytes: u64,
        content_type: Option<&str>,
        meta: &Value,
    ) -> DaemonResult<String> {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO media(id, device_id, path, priority, size_bytes, content_type, created_at, meta_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                device_id,
                path,
                priority,
                size_bytes as i64,
                content_type,
                now,
                meta.to_string()
            ],
        )?;
        Ok(id)
    }

    pub fn list_media(&self, limit: usize) -> DaemonResult<Vec<MediaRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, device_id, path, priority, size_bytes, content_type, created_at, meta_json
             FROM media ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(MediaRow {
                    id: r.get(0)?,
                    device_id: r.get(1)?,
                    path: r.get(2)?,
                    priority: r.get(3)?,
                    size_bytes: r.get::<_, i64>(4)? as u64,
                    content_type: r.get(5)?,
                    created_at: r.get(6)?,
                    meta: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or(Value::Null),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn total_media_bytes(&self) -> DaemonResult<u64> {
        let conn = self.lock()?;
        let sum: i64 = conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM media",
            [],
            |r| r.get(0),
        )?;
        Ok(sum as u64)
    }

    /// Evict lowest-priority oldest media until under `cap_bytes`. Returns evicted ids.
    pub fn evict_until_under(&self, cap_bytes: u64) -> DaemonResult<Vec<String>> {
        let mut evicted = Vec::new();
        loop {
            let total = self.total_media_bytes()?;
            if total <= cap_bytes {
                break;
            }
            let victim = {
                let conn = self.lock()?;
                conn.query_row(
                    "SELECT id, path FROM media ORDER BY priority ASC, created_at ASC LIMIT 1",
                    [],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
            };
            let Some((id, path)) = victim else {
                break;
            };
            let _ = std::fs::remove_file(&path);
            let conn = self.lock()?;
            conn.execute("DELETE FROM media WHERE id = ?1", params![id])?;
            evicted.push(id);
        }
        Ok(evicted)
    }

    // --- Company spine: projects / work orders / locks ---

    pub fn insert_project(
        &self,
        objective: &str,
        complexity: ProjectComplexity,
        budget: ProjectBudget,
        usage: ProjectUsage,
    ) -> DaemonResult<Project> {
        let now = Utc::now();
        let project = Project {
            id: Uuid::new_v4().to_string(),
            objective: objective.to_string(),
            status: ProjectStatus::Active,
            paused: false,
            budget,
            usage,
            deliverable: None,
            complexity,
            context: serde_json::json!({}),
            created_at: now,
            updated_at: now,
        };
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO projects(
                id, objective, status, paused, complexity, budget_json, usage_json,
                deliverable_json, context_json, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                project.id,
                project.objective,
                project.status.as_str(),
                project.paused as i64,
                project.complexity.as_str(),
                serde_json::to_string(&project.budget)?,
                serde_json::to_string(&project.usage)?,
                Option::<String>::None,
                project.context.to_string(),
                project.created_at.to_rfc3339(),
                project.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(project)
    }

    pub fn update_project(&self, project: &Project) -> DaemonResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE projects SET status=?2, paused=?3, complexity=?4, budget_json=?5,
             usage_json=?6, deliverable_json=?7, context_json=?8, updated_at=?9 WHERE id=?1",
            params![
                project.id,
                project.status.as_str(),
                project.paused as i64,
                project.complexity.as_str(),
                serde_json::to_string(&project.budget)?,
                serde_json::to_string(&project.usage)?,
                project
                    .deliverable
                    .as_ref()
                    .map(|d| d.to_string()),
                project.context.to_string(),
                project.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_project(&self, id: &str) -> DaemonResult<Option<Project>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, objective, status, paused, complexity, budget_json, usage_json,
                    deliverable_json, context_json, created_at, updated_at
             FROM projects WHERE id = ?1",
            params![id],
            row_to_project,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_projects(&self, limit: usize) -> DaemonResult<Vec<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, objective, status, paused, complexity, budget_json, usage_json,
                    deliverable_json, context_json, created_at, updated_at
             FROM projects ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], row_to_project)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn insert_question(
        &self,
        project_id: &str,
        prompt: &str,
        context: &Value,
    ) -> DaemonResult<ProjectQuestion> {
        let now = Utc::now();
        let q = ProjectQuestion {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            prompt: prompt.to_string(),
            context: context.clone(),
            answer: None,
            created_at: now,
            answered_at: None,
        };
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO project_questions(
                id, project_id, prompt, context_json, answer, created_at, answered_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                q.id,
                q.project_id,
                q.prompt,
                q.context.to_string(),
                Option::<String>::None,
                q.created_at.to_rfc3339(),
                Option::<String>::None,
            ],
        )?;
        Ok(q)
    }

    pub fn list_questions(&self, project_id: &str) -> DaemonResult<Vec<ProjectQuestion>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, prompt, context_json, answer, created_at, answered_at
             FROM project_questions WHERE project_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![project_id], row_to_question)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn unanswered_questions(&self, project_id: &str) -> DaemonResult<Vec<ProjectQuestion>> {
        Ok(self
            .list_questions(project_id)?
            .into_iter()
            .filter(|q| q.answer.is_none())
            .collect())
    }

    pub fn answer_question(
        &self,
        question_id: &str,
        answer: &str,
    ) -> DaemonResult<ProjectQuestion> {
        let now = Utc::now();
        let conn = self.lock()?;
        let updated = conn.execute(
            "UPDATE project_questions SET answer=?2, answered_at=?3 WHERE id=?1 AND answer IS NULL",
            params![question_id, answer, now.to_rfc3339()],
        )?;
        if updated == 0 {
            return Err(DaemonError::Invalid(format!(
                "question {question_id} missing or already answered"
            )));
        }
        drop(conn);
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, project_id, prompt, context_json, answer, created_at, answered_at
             FROM project_questions WHERE id = ?1",
            params![question_id],
            row_to_question,
        )
        .map_err(Into::into)
    }

    pub fn bump_project_tool_calls(&self, project_id: &str, n: u32) -> DaemonResult<()> {
        let mut p = self
            .get_project(project_id)?
            .ok_or_else(|| DaemonError::NotFound(format!("project {project_id}")))?;
        p.usage.tool_calls = p.usage.tool_calls.saturating_add(n);
        p.updated_at = Utc::now();
        self.update_project(&p)
    }

    pub fn bump_project_retries(&self, project_id: &str, n: u32) -> DaemonResult<()> {
        let mut p = self
            .get_project(project_id)?
            .ok_or_else(|| DaemonError::NotFound(format!("project {project_id}")))?;
        p.usage.retries = p.usage.retries.saturating_add(n);
        p.updated_at = Utc::now();
        self.update_project(&p)
    }

    pub fn insert_work_order(&self, new: NewWorkOrder<'_>) -> DaemonResult<WorkOrder> {
        let now = Utc::now();
        let wo = WorkOrder {
            id: Uuid::new_v4().to_string(),
            project_id: new.project_id.to_string(),
            parent_work_order_id: new.parent_work_order_id.map(|s| s.to_string()),
            objective: new.objective.to_string(),
            expected_output: new.expected_output.to_string(),
            context: new.context,
            required_capabilities: new.required_capabilities,
            constraints: new.constraints,
            depends_on: new.depends_on,
            acceptance_criteria: new.acceptance_criteria,
            assignee_seat: new.assignee_seat,
            status: new.status,
            depth: new.depth,
            attempts: 0,
            max_attempts: new.max_attempts,
            history: vec![],
            artifacts: Value::Null,
            review: None,
            block_reason: None,
            created_at: now,
            updated_at: now,
        };
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO work_orders(
                id, project_id, parent_work_order_id, objective, expected_output,
                context_json, required_capabilities_json, constraints_json, depends_on_json,
                acceptance_criteria_json, assignee_seat, status, depth, attempts, max_attempts,
                history_json, artifacts_json, review_json, block_reason, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)",
            params![
                wo.id,
                wo.project_id,
                wo.parent_work_order_id,
                wo.objective,
                wo.expected_output,
                wo.context.to_string(),
                serde_json::to_string(&wo.required_capabilities)?,
                wo.constraints.to_string(),
                serde_json::to_string(&wo.depends_on)?,
                serde_json::to_string(&wo.acceptance_criteria)?,
                wo.assignee_seat.map(|s| s.as_str().to_string()),
                wo.status.as_str(),
                wo.depth,
                wo.attempts,
                wo.max_attempts,
                serde_json::to_string(&wo.history)?,
                wo.artifacts.to_string(),
                Option::<String>::None,
                wo.block_reason,
                wo.created_at.to_rfc3339(),
                wo.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(wo)
    }

    pub fn update_work_order(&self, wo: &WorkOrder) -> DaemonResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE work_orders SET
                objective=?2, expected_output=?3, context_json=?4,
                required_capabilities_json=?5, constraints_json=?6, depends_on_json=?7,
                acceptance_criteria_json=?8, assignee_seat=?9, status=?10, depth=?11,
                attempts=?12, max_attempts=?13, history_json=?14, artifacts_json=?15,
                review_json=?16, block_reason=?17, updated_at=?18
             WHERE id=?1",
            params![
                wo.id,
                wo.objective,
                wo.expected_output,
                wo.context.to_string(),
                serde_json::to_string(&wo.required_capabilities)?,
                wo.constraints.to_string(),
                serde_json::to_string(&wo.depends_on)?,
                serde_json::to_string(&wo.acceptance_criteria)?,
                wo.assignee_seat.map(|s| s.as_str().to_string()),
                wo.status.as_str(),
                wo.depth,
                wo.attempts,
                wo.max_attempts,
                serde_json::to_string(&wo.history)?,
                wo.artifacts.to_string(),
                wo.review
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                wo.block_reason,
                wo.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_work_order(&self, id: &str) -> DaemonResult<Option<WorkOrder>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, project_id, parent_work_order_id, objective, expected_output,
                    context_json, required_capabilities_json, constraints_json, depends_on_json,
                    acceptance_criteria_json, assignee_seat, status, depth, attempts, max_attempts,
                    history_json, artifacts_json, review_json, block_reason, created_at, updated_at
             FROM work_orders WHERE id = ?1",
            params![id],
            row_to_work_order,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_work_orders(&self, project_id: &str) -> DaemonResult<Vec<WorkOrder>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, parent_work_order_id, objective, expected_output,
                    context_json, required_capabilities_json, constraints_json, depends_on_json,
                    acceptance_criteria_json, assignee_seat, status, depth, attempts, max_attempts,
                    history_json, artifacts_json, review_json, block_reason, created_at, updated_at
             FROM work_orders WHERE project_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![project_id], row_to_work_order)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn create_lock_request(
        &self,
        project_id: Option<&str>,
        work_order_id: Option<&str>,
        capability: &str,
        payload: &Value,
    ) -> DaemonResult<LockRequestRow> {
        let now = Utc::now();
        let row = LockRequestRow {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.map(|s| s.to_string()),
            work_order_id: work_order_id.map(|s| s.to_string()),
            capability: capability.to_string(),
            payload: payload.clone(),
            status: "pending".into(),
            created_at: now,
            resolved_at: None,
            result: None,
        };
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO lock_requests(
                id, project_id, work_order_id, capability, payload_json, status,
                result_json, created_at, resolved_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                row.id,
                row.project_id,
                row.work_order_id,
                row.capability,
                row.payload.to_string(),
                row.status,
                Option::<String>::None,
                row.created_at.to_rfc3339(),
                Option::<String>::None,
            ],
        )?;
        Ok(row)
    }

    pub fn get_lock_request(&self, id: &str) -> DaemonResult<Option<LockRequestRow>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, project_id, work_order_id, capability, payload_json, status,
                    result_json, created_at, resolved_at
             FROM lock_requests WHERE id = ?1",
            params![id],
            row_to_lock,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_lock_requests(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> DaemonResult<Vec<LockRequestRow>> {
        let conn = self.lock()?;
        if let Some(pid) = project_id {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, work_order_id, capability, payload_json, status,
                        result_json, created_at, resolved_at
                 FROM lock_requests WHERE project_id = ?1
                 ORDER BY created_at DESC LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![pid, limit as i64], row_to_lock)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, work_order_id, capability, payload_json, status,
                        result_json, created_at, resolved_at
                 FROM lock_requests ORDER BY created_at DESC LIMIT ?1",
            )?;
            let rows = stmt
                .query_map(params![limit as i64], row_to_lock)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        }
    }

    pub fn list_pending_locks(&self, limit: usize) -> DaemonResult<Vec<LockRequestRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, work_order_id, capability, payload_json, status,
                    result_json, created_at, resolved_at
             FROM lock_requests WHERE status = 'pending'
             ORDER BY created_at ASC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], row_to_lock)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn resolve_lock_request(
        &self,
        id: &str,
        status: &str,
        result: Option<&Value>,
    ) -> DaemonResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE lock_requests SET status=?2, result_json=?3, resolved_at=?4 WHERE id=?1",
            params![
                id,
                status,
                result.map(|v| v.to_string()),
                now,
            ],
        )?;
        Ok(())
    }

    pub fn insert_device_tool_request(
        &self,
        device_id: &str,
        capability: &str,
        payload: &Value,
        project_id: Option<&str>,
        work_order_id: Option<&str>,
    ) -> DaemonResult<DeviceToolRequest> {
        let now = Utc::now();
        let row = DeviceToolRequest {
            id: Uuid::new_v4().to_string(),
            device_id: device_id.to_string(),
            capability: capability.to_string(),
            payload: payload.clone(),
            status: DeviceToolStatus::Pending,
            project_id: project_id.map(|s| s.to_string()),
            work_order_id: work_order_id.map(|s| s.to_string()),
            result: None,
            created_at: now,
            updated_at: now,
        };
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO device_tool_requests(
                id, device_id, capability, payload_json, status, project_id, work_order_id,
                result_json, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                row.id,
                row.device_id,
                row.capability,
                row.payload.to_string(),
                row.status.as_str(),
                row.project_id,
                row.work_order_id,
                Option::<String>::None,
                row.created_at.to_rfc3339(),
                row.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(row)
    }

    pub fn get_device_tool_request(&self, id: &str) -> DaemonResult<Option<DeviceToolRequest>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, device_id, capability, payload_json, status, project_id, work_order_id,
                    result_json, created_at, updated_at
             FROM device_tool_requests WHERE id = ?1",
            params![id],
            row_to_device_tool,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_pending_device_tools(
        &self,
        device_id: &str,
        limit: usize,
    ) -> DaemonResult<Vec<DeviceToolRequest>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, device_id, capability, payload_json, status, project_id, work_order_id,
                    result_json, created_at, updated_at
             FROM device_tool_requests
             WHERE device_id = ?1 AND status = 'pending'
             ORDER BY created_at ASC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![device_id, limit as i64], row_to_device_tool)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn resolve_device_tool_request(
        &self,
        id: &str,
        status: DeviceToolStatus,
        result: Option<&Value>,
    ) -> DaemonResult<DeviceToolRequest> {
        let now = Utc::now();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE device_tool_requests SET status=?2, result_json=?3, updated_at=?4 WHERE id=?1",
            params![
                id,
                status.as_str(),
                result.map(|v| v.to_string()),
                now.to_rfc3339(),
            ],
        )?;
        drop(conn);
        self.get_device_tool_request(id)?
            .ok_or_else(|| DaemonError::NotFound(format!("device tool {id}")))
    }
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn row_to_project(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    let status: String = r.get(2)?;
    let complexity: String = r.get(4)?;
    let budget_json: String = r.get(5)?;
    let usage_json: String = r.get(6)?;
    let deliverable_json: Option<String> = r.get(7)?;
    let context_json: String = r.get(8)?;
    let created_at: String = r.get(9)?;
    let updated_at: String = r.get(10)?;
    Ok(Project {
        id: r.get(0)?,
        objective: r.get(1)?,
        status: ProjectStatus::parse(&status).unwrap_or(ProjectStatus::Active),
        paused: r.get::<_, i64>(3)? != 0,
        complexity: ProjectComplexity::parse(&complexity).unwrap_or(ProjectComplexity::Simple),
        budget: serde_json::from_str(&budget_json).unwrap_or_default(),
        usage: serde_json::from_str(&usage_json).unwrap_or_default(),
        deliverable: deliverable_json.and_then(|s| serde_json::from_str(&s).ok()),
        context: serde_json::from_str(&context_json).unwrap_or(Value::Null),
        created_at: parse_dt(&created_at),
        updated_at: parse_dt(&updated_at),
    })
}

fn row_to_question(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectQuestion> {
    let created_at: String = r.get(5)?;
    let answered_at: Option<String> = r.get(6)?;
    Ok(ProjectQuestion {
        id: r.get(0)?,
        project_id: r.get(1)?,
        prompt: r.get(2)?,
        context: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
        answer: r.get(4)?,
        created_at: parse_dt(&created_at),
        answered_at: answered_at.map(|s| parse_dt(&s)),
    })
}

fn row_to_work_order(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkOrder> {
    let status: String = r.get(11)?;
    let seat: Option<String> = r.get(10)?;
    let created_at: String = r.get(19)?;
    let updated_at: String = r.get(20)?;
    let review_json: Option<String> = r.get(17)?;
    Ok(WorkOrder {
        id: r.get(0)?,
        project_id: r.get(1)?,
        parent_work_order_id: r.get(2)?,
        objective: r.get(3)?,
        expected_output: r.get(4)?,
        context: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(Value::Null),
        required_capabilities: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
        constraints: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or(Value::Null),
        depends_on: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        acceptance_criteria: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        assignee_seat: seat.as_deref().and_then(Seat::parse),
        status: WorkOrderStatus::parse(&status).unwrap_or(WorkOrderStatus::Pending),
        depth: r.get::<_, i64>(12)? as u32,
        attempts: r.get::<_, i64>(13)? as u32,
        max_attempts: r.get::<_, i64>(14)? as u32,
        history: serde_json::from_str(&r.get::<_, String>(15)?).unwrap_or_default(),
        artifacts: serde_json::from_str(&r.get::<_, String>(16)?).unwrap_or(Value::Null),
        review: review_json.and_then(|s| serde_json::from_str::<ReviewRecord>(&s).ok()),
        block_reason: r.get(18)?,
        created_at: parse_dt(&created_at),
        updated_at: parse_dt(&updated_at),
    })
}

fn row_to_lock(r: &rusqlite::Row<'_>) -> rusqlite::Result<LockRequestRow> {
    let created_at: String = r.get(7)?;
    let resolved_at: Option<String> = r.get(8)?;
    let result_json: Option<String> = r.get(6)?;
    Ok(LockRequestRow {
        id: r.get(0)?,
        project_id: r.get(1)?,
        work_order_id: r.get(2)?,
        capability: r.get(3)?,
        payload: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
        status: r.get(5)?,
        created_at: parse_dt(&created_at),
        resolved_at: resolved_at.map(|s| parse_dt(&s)),
        result: result_json.and_then(|s| serde_json::from_str(&s).ok()),
    })
}

fn row_to_device_tool(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceToolRequest> {
    let status: String = r.get(4)?;
    let created_at: String = r.get(8)?;
    let updated_at: String = r.get(9)?;
    let result_json: Option<String> = r.get(7)?;
    Ok(DeviceToolRequest {
        id: r.get(0)?,
        device_id: r.get(1)?,
        capability: r.get(2)?,
        payload: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
        status: DeviceToolStatus::parse(&status).unwrap_or(DeviceToolStatus::Pending),
        project_id: r.get(5)?,
        work_order_id: r.get(6)?,
        result: result_json.and_then(|s| serde_json::from_str(&s).ok()),
        created_at: parse_dt(&created_at),
        updated_at: parse_dt(&updated_at),
    })
}

fn row_to_job(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobRecord> {
    let payload: String = r.get(2)?;
    let cap: String = r.get(3)?;
    let status: String = r.get(6)?;
    let not_before: String = r.get(5)?;
    let created_at: String = r.get(12)?;
    let updated_at: String = r.get(13)?;
    Ok(JobRecord {
        id: r.get(0)?,
        kind: r.get(1)?,
        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
        required_capability: WorkerCapability::parse(&cap).unwrap_or(WorkerCapability::LlmInfer),
        priority: r.get(4)?,
        not_before: DateTime::parse_from_rfc3339(&not_before)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        status: JobStatus::parse(&status).unwrap_or(JobStatus::Pending),
        attempts: r.get(7)?,
        max_attempts: r.get(8)?,
        depends_on: r.get(9)?,
        assigned_worker: r.get(10)?,
        last_error: r.get(11)?,
        created_at: DateTime::parse_from_rfc3339(&created_at)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        updated_at: DateTime::parse_from_rfc3339(&updated_at)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    })
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct EventRow {
    pub id: String,
    pub kind: String,
    pub device_id: Option<String>,
    pub payload: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkerRow {
    pub id: String,
    pub capabilities: Vec<String>,
    pub busy: bool,
    pub overload: bool,
    pub last_heartbeat: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    pub role: String,
    pub pairing_token: String,
    pub last_seen: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MediaRow {
    pub id: String,
    pub device_id: Option<String>,
    pub path: String,
    pub priority: i64,
    pub size_bytes: u64,
    pub content_type: Option<String>,
    pub created_at: String,
    pub meta: Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::WorkerCapability;
    use tempfile::tempdir;

    #[test]
    fn enqueue_and_ready() {
        let dir = tempdir().unwrap();
        let store = DaemonStore::open(dir.path()).unwrap();
        let job = store
            .enqueue_job(EnqueueJob {
                kind: "test".into(),
                payload: serde_json::json!({}),
                required_capability: WorkerCapability::MediaEncode,
                priority: 10,
                not_before: Utc::now(),
                max_attempts: 3,
                depends_on: None,
            })
            .unwrap();
        assert_eq!(job.status, JobStatus::Ready);
        let ready = store.ready_jobs(10).unwrap();
        assert_eq!(ready.len(), 1);
    }

    #[test]
    fn workers_never_needed_for_event_write() {
        let dir = tempdir().unwrap();
        let store = DaemonStore::open(dir.path()).unwrap();
        let id = store
            .append_event("doorbell.press", Some("dev1"), &serde_json::json!({"ok": true}))
            .unwrap();
        assert!(!id.is_empty());
        assert_eq!(store.list_events(5).unwrap().len(), 1);
    }
}
