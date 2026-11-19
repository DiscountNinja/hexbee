//! Daemon-owned SQLite. Workers never open this database.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use uuid::Uuid;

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
