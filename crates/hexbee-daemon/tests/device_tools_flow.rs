//! Device tool bus: enqueue → pending poll → result commit.

use std::sync::Arc;

use hexbee_daemon::device_tools::DeviceToolBus;
use hexbee_daemon::gate::DaemonGate;
use hexbee_daemon::store::DaemonStore;
use serde_json::json;

#[test]
fn notify_grant_enqueues_and_device_completes() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DaemonStore::open(dir.path()).unwrap());
    let gate = Arc::new(DaemonGate::new(store.clone()));
    let bus = DeviceToolBus::new(store.clone(), gate);

    let device = store
        .register_device("phone-1", "android_client", "token-1")
        .unwrap();

    let req = bus
        .enqueue(
            &device.id,
            "device.notify",
            json!({ "title": "Door", "body": "Someone pressed" }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(req.status.as_str(), "pending");

    let pending = bus.pending_for_token("token-1").unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].capability, "device.notify");

    let done = bus
        .complete(&req.id, "token-1", true, json!({ "shown": true }))
        .unwrap();
    assert_eq!(done.status.as_str(), "completed");
    assert!(store
        .list_pending_device_tools(&device.id, 10)
        .unwrap()
        .is_empty());
}

#[test]
fn sms_send_is_lock_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DaemonStore::open(dir.path()).unwrap());
    assert_eq!(
        store.grant_kind("device.sms.send").unwrap().as_deref(),
        Some("lock")
    );
    assert_eq!(
        store.grant_kind("device.call.place").unwrap().as_deref(),
        Some("lock")
    );
}

#[test]
fn broker_catalog_lists_device_tools() {
    use hexbee_daemon::company::ExecutionBroker;
    let tools = ExecutionBroker::catalog();
    assert!(tools.iter().any(|t| t.capability == "device.sms.send"));
    assert!(tools.iter().any(|t| t.capability == "device.notify"));
}
