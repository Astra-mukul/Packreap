//! Request backends for the MCP bridge.
//!
//! [`BridgeBackend`] always tries the running daemon over local IPC first.
//! When no daemon is reachable and local fallback is allowed, it lazily builds
//! an in-process [`DaemonState`] so the MCP server still works out of the box
//! (for example when an editor launches `packreap mcp` on its own).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use packreap_graph_daemon::{
    DaemonClient, DaemonConfig, DaemonError, DaemonState, ProtocolError, Request,
};
use serde_json::Value;
use tokio::sync::OnceCell;

/// Failure returned by a [`Backend`] execution.
#[derive(Debug, Clone)]
pub enum BackendError {
    /// The daemon answered with a structured domain or protocol error.
    Protocol(ProtocolError),
    /// The request could not be delivered or executed (transport, timeout,
    /// or local fallback startup failure).
    Transport(String),
}

impl BackendError {
    /// Human-readable message used in MCP tool error results.
    pub fn message(&self) -> String {
        match self {
            Self::Protocol(error) => error.to_string(),
            Self::Transport(message) => format!("Packreap Graph backend error: {message}"),
        }
    }

    /// Structured protocol details when the error came from the daemon.
    pub fn protocol(&self) -> Option<&ProtocolError> {
        match self {
            Self::Protocol(error) => Some(error),
            Self::Transport(_) => None,
        }
    }
}

impl From<DaemonError> for BackendError {
    fn from(error: DaemonError) -> Self {
        match error {
            DaemonError::Remote(protocol) => Self::Protocol(protocol),
            other => Self::Transport(other.to_string()),
        }
    }
}

/// Request execution backend used by the MCP server.
pub trait Backend: Send + Sync + 'static {
    /// Execute one daemon protocol request and return its JSON result.
    fn execute(&self, request: Request)
    -> impl Future<Output = Result<Value, BackendError>> + Send;
}

/// Backend that prefers the daemon IPC endpoint and falls back in-process.
pub struct BridgeBackend {
    client: DaemonClient,
    root: PathBuf,
    allow_local_fallback: bool,
    local: OnceCell<Arc<DaemonState>>,
}

impl BridgeBackend {
    /// Create a backend for `root`.
    ///
    /// When `socket_name` is `None`, the client targets the default endpoint
    /// derived from `root`. When `allow_local_fallback` is `true`, requests
    /// that find no daemon are served by a lazily built in-process index.
    pub fn new(root: PathBuf, socket_name: Option<String>, allow_local_fallback: bool) -> Self {
        let client = match socket_name {
            Some(name) => DaemonClient::new(name),
            None => DaemonClient::for_root(&root),
        };
        Self {
            client,
            root,
            allow_local_fallback,
            local: OnceCell::new(),
        }
    }

    /// The IPC client tried first for every request.
    pub fn client(&self) -> &DaemonClient {
        &self.client
    }

    /// Project root used for the in-process fallback index.
    pub fn root(&self) -> &Path {
        &self.root
    }

    async fn execute_inner(&self, request: Request) -> Result<Value, BackendError> {
        match self.client.call(&request).await {
            Ok(value) => Ok(value),
            Err(DaemonError::Unavailable { socket, source }) if self.allow_local_fallback => {
                tracing::debug!(
                    %socket,
                    %source,
                    "daemon unavailable; using in-process fallback index"
                );
                self.execute_local(request).await
            }
            Err(error) => Err(BackendError::from(error)),
        }
    }

    async fn execute_local(&self, request: Request) -> Result<Value, BackendError> {
        let state = self.local_state().await?;
        let response = tokio::task::spawn_blocking(move || state.handle(&request))
            .await
            .map_err(|error| {
                BackendError::Transport(format!("in-process request task failed: {error}"))
            })?;
        response.into_result().map_err(BackendError::Protocol)
    }

    async fn local_state(&self) -> Result<Arc<DaemonState>, BackendError> {
        let root = self.root.clone();
        self.local
            .get_or_try_init(|| async move {
                let state = tokio::task::spawn_blocking(move || {
                    DaemonState::new(DaemonConfig::for_root(root))
                })
                .await
                .map_err(|error| {
                    BackendError::Transport(format!("in-process startup task failed: {error}"))
                })?
                .map_err(|error| {
                    BackendError::Transport(format!("in-process fallback index failed: {error:#}"))
                })?;
                Ok::<Arc<DaemonState>, BackendError>(state)
            })
            .await
            .cloned()
    }
}

impl Backend for BridgeBackend {
    async fn execute(&self, request: Request) -> Result<Value, BackendError> {
        self.execute_inner(request).await
    }
}
