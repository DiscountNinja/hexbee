//! Integration: enqueue → schedule → dispatch → worker → result channel → commit.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use hexbee_daemon::commit::ResultCommitter;
use hexbee_daemon::dispatcher::Dispatcher;
use hexbee_daemon::gateway::{GatewayConfig, LlmGateway};
use hexbee_daemon::jobs::{EnqueueJob, JobStatus, WorkerCapability};
use hexbee_daemon::result_channel::ResultMessage;
use hexbee_daemon::scheduler::Scheduler;
use hexbee_daemon::store::DaemonStore;
use hexbee_daemon::workers::WorkerPool;
use tokio::sync::mpsc;

#[tokio::test]
async fn encode_job_completes_via_result_channel() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DaemonStore::open(dir.path()).unwrap());
    let gateway = Arc::new(LlmGateway::new(GatewayConfig::default()));
    let (results_tx, mut results_rx) = mpsc::channel(32);
    let (work_tx, work_rx) = mpsc::channel(8);
    let (_cancel_tx, cancel_rx) = mpsc::channel(8);

    let pool = Arc::new(WorkerPool::new(store.clone(), gateway, results_tx));
    let pool_run = pool.clone();
    tokio::spawn(async move {
        pool_run.run_loop(work_rx, cancel_rx).await;
    });

    // Register workers via heartbeat
    pool.heartbeat().await;
    // Drain health messages
    let committer = ResultCommitter::new(store.clone());
    tokio::time::sleep(Duration::from_millis(50)).await;
    while let Ok(msg) = results_rx.try_recv() {
        committer.apply(msg).unwrap();
    }

    let src = dir.path().join("clip.bin");
    std::fs::write(&src, b"clip").unwrap();
    let job = store
        .enqueue_job(EnqueueJob {
            kind: "media.encode".into(),
            payload: serde_json::json!({ "path": src.display().to_string() }),
            required_capability: WorkerCapability::MediaEncode,
            priority: 100,
            not_before: Utc::now(),
            max_attempts: 3,
            depends_on: None,
        })
        .unwrap();

    let scheduler = Scheduler::new(store.clone());
    let dispatcher = Dispatcher::new(store.clone());
    let ready = scheduler.tick(8).unwrap();
    assert!(!ready.is_empty());
    let placements = dispatcher.place(&ready).unwrap();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].job.id, job.id);
    work_tx.send(placements[0].clone()).await.unwrap();

    let mut done = false;
    for _ in 0..40 {
        if let Ok(Some(msg)) =
            tokio::time::timeout(Duration::from_millis(100), results_rx.recv()).await
        {
            let is_done = matches!(msg, ResultMessage::TaskCompleted { .. });
            committer.apply(msg).unwrap();
            if is_done {
                done = true;
                break;
            }
        }
    }
    assert!(done, "expected TaskCompleted on result channel");
    let finished = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(finished.status, JobStatus::Succeeded);
}
