//! Async client for the daemon IPC endpoint.

use std::io;
use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::{
    GenericNamespaced,
    tokio::{Stream, prelude::*},
};
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::protocol::{ProtocolError, Request, Response, socket_name_for_root};

/// Default timeout applied to one daemon round trip.
pub const DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(60);

/// Errors returned while talking to the daemon.
#[derive(Debug, Error)]
pub enum DaemonError {
    /// No daemon is listening at the endpoint.
    #[error(
        "Packreap Graph daemon is not running at `{socket}` ({source}); start it with `packreap graph serve`"
    )]
    Unavailable {
        /// Endpoint that could not be reached.
        socket: String,
        /// Underlying connect error.
        #[source]
        source: io::Error,
    },
    /// The connection failed while exchanging a message.
    #[error("IPC error at `{socket}`: {source}")]
    Io {
        /// Endpoint involved in the failed exchange.
        socket: String,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The daemon did not answer within the client timeout.
    #[error("daemon request timed out after {timeout_ms} ms")]
    Timeout {
        /// Configured timeout in milliseconds.
        timeout_ms: u128,
    },
    /// The daemon sent a malformed response.
    #[error("invalid daemon response: {0}")]
    Protocol(String),
    /// The daemon handled the request but returned a domain error.
    #[error("{0}")]
    Remote(#[from] ProtocolError),
}

impl DaemonError {
    /// Whether the failure means no daemon was reachable at the endpoint.
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }
}

/// Async client bound to one local-socket endpoint.
#[derive(Debug, Clone)]
pub struct DaemonClient {
    socket_name: String,
    timeout: Duration,
}

impl DaemonClient {
    /// Create a client for an explicit IPC endpoint name.
    pub fn new(socket_name: impl Into<String>) -> Self {
        Self {
            socket_name: socket_name.into(),
            timeout: DEFAULT_CLIENT_TIMEOUT,
        }
    }

    /// Create a client for the default endpoint derived from `root`.
    pub fn for_root(root: &Path) -> Self {
        Self::new(socket_name_for_root(root))
    }

    /// Override the per-request timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Endpoint name this client connects to.
    pub fn socket_name(&self) -> &str {
        &self.socket_name
    }

    /// Send a request and return the raw wire response.
    pub async fn send(&self, request: &Request) -> Result<Response, DaemonError> {
        match tokio::time::timeout(self.timeout, self.round_trip(request)).await {
            Ok(result) => result,
            Err(_) => Err(DaemonError::Timeout {
                timeout_ms: self.timeout.as_millis(),
            }),
        }
    }

    /// Send a request, mapping a failure response into [`DaemonError::Remote`].
    pub async fn call(&self, request: &Request) -> Result<Value, DaemonError> {
        self.send(request)
            .await?
            .into_result()
            .map_err(DaemonError::Remote)
    }

    async fn round_trip(&self, request: &Request) -> Result<Response, DaemonError> {
        let socket = self.socket_name.clone();
        let name = socket
            .as_str()
            .to_ns_name::<GenericNamespaced>()
            .map_err(|source| DaemonError::Unavailable {
                socket: socket.clone(),
                source,
            })?;
        let stream = Stream::connect(name)
            .await
            .map_err(|source| DaemonError::Unavailable {
                socket: socket.clone(),
                source,
            })?;

        let (read_half, mut write_half) = tokio::io::split(stream);
        let mut payload = serde_json::to_vec(request)
            .map_err(|error| DaemonError::Protocol(format!("failed to encode request: {error}")))?;
        payload.push(b'\n');
        write_half
            .write_all(&payload)
            .await
            .map_err(|source| DaemonError::Io {
                socket: socket.clone(),
                source,
            })?;
        write_half.flush().await.map_err(|source| DaemonError::Io {
            socket: socket.clone(),
            source,
        })?;

        let mut reader = BufReader::new(read_half);
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|source| DaemonError::Io {
                socket: socket.clone(),
                source,
            })?;
        if read == 0 {
            return Err(DaemonError::Io {
                socket,
                source: io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "daemon closed the connection before responding",
                ),
            });
        }
        serde_json::from_str::<Response>(line.trim())
            .map_err(|error| DaemonError::Protocol(format!("failed to decode response: {error}")))
    }
}
