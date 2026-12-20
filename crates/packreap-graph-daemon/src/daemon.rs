//! Daemon lifecycle: state construction, listener binding, watching, and run loop.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use interprocess::local_socket::tokio::Listener;
use tracing::info;

use crate::server::{self, ShutdownHandle};
use crate::state::{DaemonConfig, DaemonState};
use crate::watcher::{WatcherHandle, start_watcher};

/// High-level daemon handle: owns state and knows how to bind and watch.
pub struct Daemon {
    state: Arc<DaemonState>,
    debounce: Duration,
}

impl Daemon {
    /// Build daemon state, running the initial incremental index.
    ///
    /// This performs blocking filesystem and SQLite work; async callers should
    /// run it via [`tokio::task::spawn_blocking`] (as [`run_daemon`] does).
    pub fn new(config: DaemonConfig) -> Result<Self> {
        let debounce = config.debounce;
        let state = DaemonState::new(config)?;
        Ok(Self { state, debounce })
    }

    /// Shared daemon state.
    pub fn state(&self) -> &Arc<DaemonState> {
        &self.state
    }

    /// IPC endpoint name.
    pub fn socket_name(&self) -> &str {
        self.state.socket_name()
    }

    /// Bind the local-socket listener for this daemon's endpoint.
    ///
    /// Returns a contextual error when another live daemon already owns the
    /// endpoint.
    pub fn bind(&self) -> Result<Listener> {
        server::bind_listener(self.socket_name()).with_context(|| {
            format!(
                "failed to bind IPC endpoint `{}` (is another Packreap Graph daemon already running for this project?)",
                self.socket_name()
            )
        })
    }

    /// Start the debounced recursive filesystem watcher for the project root.
    pub fn start_watcher(&self) -> Result<WatcherHandle> {
        start_watcher(Arc::clone(&self.state), self.debounce)
    }
}

/// Run the daemon in the foreground until interrupted (Ctrl-C) or asked to
/// shut down through a [`crate::protocol::Request::Shutdown`] request.
///
/// Builds state on the blocking pool, binds the IPC listener, starts the
/// watcher when `watch` is `true`, and serves clients until shutdown.
pub async fn run_daemon(config: DaemonConfig, watch: bool) -> Result<()> {
    let daemon = tokio::task::spawn_blocking(move || Daemon::new(config))
        .await
        .context("daemon startup task failed")??;
    let listener = daemon.bind()?;
    let _watcher = if watch {
        Some(daemon.start_watcher()?)
    } else {
        None
    };

    info!(
        root = %daemon.state().root().display(),
        socket = %daemon.socket_name(),
        db = %daemon.state().db_path().display(),
        watcher = watch,
        "packreap graph daemon ready"
    );

    let shutdown = ShutdownHandle::new();
    let signal_handle = shutdown.clone();
    let signal_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("interrupt received; shutting down");
            signal_handle.shutdown();
        }
    });

    let result = server::serve_listener(listener, Arc::clone(daemon.state()), shutdown).await;
    signal_task.abort();
    result?;
    info!("packreap graph daemon stopped");
    Ok(())
}
