//! Wires control plane: store, scheduler, dispatcher, result channel, workers, API.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::api::{router, ApiState};
use crate::commit::ResultCommitter;
use crate::company::ProjectManager;
use crate::device_tools::DeviceToolBus;
use crate::dispatcher::Dispatcher;
use crate::doorbell::DoorbellHex;
use crate::error::{DaemonError, DaemonResult};
use crate::gate::DaemonGate;
use crate::gateway::{GatewayConfig, LlmGateway};
use crate::result_channel::ResultMessage;
use crate::scheduler::Scheduler;
use crate::store::DaemonStore;
use crate::workers::WorkerPool;

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub gateway: GatewayConfig,
    pub tick_ms: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        let data_dir = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("hexbee")
            .join("daemon");
        Self {
            data_dir,
            bind: "127.0.0.1:7420".parse().expect("bind"),
            gateway: GatewayConfig::default(),
            tick_ms: 250,
        }
    }
}

#[derive(Clone)]
pub struct DaemonHandle {
    store: Arc<DaemonStore>,
    cancel_tx: mpsc::Sender<String>,
}

impl DaemonHandle {
    pub async fn cancel_job(&self, job_id: &str) -> DaemonResult<()> {
        self.store.request_cancel(job_id)?;
        self.cancel_tx
            .send(job_id.to_string())
            .await
            .map_err(|_| DaemonError::Msg("cancel channel closed".into()))
    }
}

pub async fn run_daemon(config: DaemonConfig) -> DaemonResult<()> {
    let store = Arc::new(DaemonStore::open(&config.data_dir)?);
    let gate = Arc::new(DaemonGate::new(store.clone()));
    let doorbell = Arc::new(DoorbellHex::new(store.clone(), gate.clone()));
    let company = Arc::new(ProjectManager::new(store.clone(), gate.clone()));
    let device_tools = Arc::new(DeviceToolBus::new(store.clone(), gate.clone()));
    let gateway = Arc::new(LlmGateway::new(config.gateway.clone()));
    let scheduler = Scheduler::new(store.clone());
    let dispatcher = Dispatcher::new(store.clone());
    let committer = ResultCommitter::new(store.clone());

    let (results_tx, mut results_rx) = mpsc::channel::<ResultMessage>(256);
    let (work_tx, work_rx) = mpsc::channel(64);
    let (cancel_tx, cancel_rx) = mpsc::channel::<String>(32);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let handle = DaemonHandle {
        store: store.clone(),
        cancel_tx: cancel_tx.clone(),
    };

    let pool = Arc::new(WorkerPool::new(
        store.clone(),
        gateway.clone(),
        results_tx.clone(),
    ));
    let pool_run = pool.clone();
    tokio::spawn(async move {
        pool_run.run_loop(work_rx, cancel_rx).await;
    });

    // Result channel consumer → validate-and-commit
    let committer_store = store.clone();
    tokio::spawn(async move {
        let committer = ResultCommitter::new(committer_store);
        while let Some(msg) = results_rx.recv().await {
            if let Err(e) = committer.apply(msg) {
                warn!(error = %e, "result commit failed");
            }
        }
    });

    // Scheduler → dispatcher → workers tick; company manager on same cadence
    let tick_store = store.clone();
    let tick_company = company.clone();
    let tick_ms = config.tick_ms;
    let work_tx_tick = work_tx.clone();
    tokio::spawn(async move {
        let scheduler = Scheduler::new(tick_store.clone());
        let dispatcher = Dispatcher::new(tick_store);
        let mut interval = tokio::time::interval(Duration::from_millis(tick_ms));
        loop {
            interval.tick().await;
            if let Err(e) = tick_company.tick() {
                warn!(error = %e, "company manager tick failed");
            }
            match scheduler.tick(16) {
                Ok(ready) if !ready.is_empty() => match dispatcher.place(&ready) {
                    Ok(placements) => {
                        for p in placements {
                            if work_tx_tick.send(p).await.is_err() {
                                return;
                            }
                        }
                    }
                    Err(e) => warn!(error = %e, "dispatch failed"),
                },
                Ok(_) => {}
                Err(e) => warn!(error = %e, "scheduler tick failed"),
            }
        }
    });

    // Heartbeats
    let pool_hb = pool.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            pool_hb.heartbeat().await;
        }
    });

    let api_state = ApiState {
        store: store.clone(),
        gate,
        doorbell,
        company,
        device_tools,
        handle,
    };
    let app = router(api_state);
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    info!(
        addr = %config.bind,
        data_dir = %config.data_dir.display(),
        "hexbee daemon listening"
    );

    // Ctrl-C
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = shutdown_tx.send(());
    });

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
            info!("daemon shutting down");
        })
        .await
        .map_err(|e| DaemonError::Msg(e.to_string()))?;

    let _ = (scheduler, dispatcher, committer);
    Ok(())
}

pub fn default_data_dir() -> PathBuf {
    DaemonConfig::default().data_dir
}
