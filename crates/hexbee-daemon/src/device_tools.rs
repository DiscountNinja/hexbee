//! Device tool bus: server queues `device.*` work; Android executes and posts results.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::error::{DaemonError, DaemonResult};
use crate::gate::DaemonGate;
use crate::store::DaemonStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceToolStatus {
    Pending,
    Completed,
    Failed,
    Cancelled,
}

impl DeviceToolStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => Self::Pending,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceToolRequest {
    pub id: String,
    pub device_id: String,
    pub capability: String,
    pub payload: Value,
    pub status: DeviceToolStatus,
    pub project_id: Option<String>,
    pub work_order_id: Option<String>,
    pub result: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Capabilities Android may execute after broker grant/lock.
pub fn device_capabilities() -> &'static [&'static str] {
    &[
        "device.notify",
        "device.search_web",
        "device.sms.send",
        "device.sms.read",
        "device.call.place",
        "device.call.end",
    ]
}

pub fn is_device_capability(capability: &str) -> bool {
    device_capabilities().contains(&capability)
}

pub struct DeviceToolBus {
    store: Arc<DaemonStore>,
    gate: Arc<DaemonGate>,
}

impl DeviceToolBus {
    pub fn new(store: Arc<DaemonStore>, gate: Arc<DaemonGate>) -> Self {
        Self { store, gate }
    }

    /// After broker authorization, enqueue work for a paired Android device.
    pub fn enqueue(
        &self,
        device_id: &str,
        capability: &str,
        payload: Value,
        project_id: Option<&str>,
        work_order_id: Option<&str>,
    ) -> DaemonResult<DeviceToolRequest> {
        if !is_device_capability(capability) {
            return Err(DaemonError::Invalid(format!(
                "not a device capability: {capability}"
            )));
        }
        // Gate must already have allowed; re-check so callers cannot bypass.
        match self.gate.require_grant_or_lock(capability)? {
            "grant" | "program" | "lock" => {}
            other => {
                return Err(DaemonError::Denied(format!(
                    "{capability} unexpected kind {other}"
                )));
            }
        }
        let row = self.store.insert_device_tool_request(
            device_id,
            capability,
            &payload,
            project_id,
            work_order_id,
        )?;
        let _ = self.store.append_event(
            "device_tool.enqueued",
            Some(device_id),
            &json!({
                "id": row.id,
                "capability": capability,
                "payload": payload,
            }),
        );
        Ok(row)
    }

    pub fn pending_for_token(&self, pairing_token: &str) -> DaemonResult<Vec<DeviceToolRequest>> {
        let device = self
            .store
            .device_by_token(pairing_token)?
            .ok_or_else(|| DaemonError::Denied("invalid pairing token".into()))?;
        let _ = self.store.touch_device(&device.id);
        self.store.list_pending_device_tools(&device.id, 32)
    }

    pub fn complete(
        &self,
        request_id: &str,
        pairing_token: &str,
        ok: bool,
        output: Value,
    ) -> DaemonResult<DeviceToolRequest> {
        let device = self
            .store
            .device_by_token(pairing_token)?
            .ok_or_else(|| DaemonError::Denied("invalid pairing token".into()))?;
        let row = self
            .store
            .get_device_tool_request(request_id)?
            .ok_or_else(|| DaemonError::NotFound(format!("device tool {request_id}")))?;
        if row.device_id != device.id {
            return Err(DaemonError::Denied("tool request not for this device".into()));
        }
        if row.status != DeviceToolStatus::Pending {
            return Err(DaemonError::Invalid(format!(
                "tool request is {}",
                row.status.as_str()
            )));
        }
        let status = if ok {
            DeviceToolStatus::Completed
        } else {
            DeviceToolStatus::Failed
        };
        let updated = self
            .store
            .resolve_device_tool_request(request_id, status, Some(&output))?;
        let _ = self.store.append_event(
            if ok {
                "device_tool.completed"
            } else {
                "device_tool.failed"
            },
            Some(&device.id),
            &json!({
                "id": request_id,
                "capability": updated.capability,
                "output": output,
            }),
        );
        Ok(updated)
    }
}

/// Validate pair role strings used by the Android dual-mode app.
pub fn validate_device_role(role: &str) -> DaemonResult<()> {
    match role {
        "android_kiosk" | "android_client" | "device_sim" => Ok(()),
        other => Err(DaemonError::Invalid(format!(
            "unknown device role '{other}' (expected android_kiosk|android_client)"
        ))),
    }
}

