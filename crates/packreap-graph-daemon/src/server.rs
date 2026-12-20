//! Tokio local-socket IPC server.
//!
//! Clients connect to a namespaced local socket (Windows named pipe, Unix
//! abstract namespace) and exchange newline-delimited JSON [`Request`] and
//! [`Response`] messages. Database work runs on the blocking thread pool so
//! the async runtime stays responsive.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use interprocess::local_socket::{
    GenericNamespaced, ListenerOptions,
    tokio::{Listener, Stream, prelude::*},
};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::protocol::{MAX_REQUEST_LINE_BYTES, ProtocolError, Request, Response};
use crate::state::DaemonState;

/// Cloneable handle used to request a clean server shutdown.
#[derive(Debug, Clone)]
pub struct ShutdownHandle {
    tx: watch::Sender<bool>,
}

impl ShutdownHandle {
    /// Create a handle with no pending shutdown request.
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(false);
        Self { tx }
    }

    /// Request shutdown; all receivers observe `true` and the accept loop exits.
    pub fn shutdown(&self) {
        self.tx.send_replace(true);
    }

    /// Whether shutdown has been requested.
    pub fn is_shutdown(&self) -> bool {
        *self.tx.borrow()
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.tx.subscribe()
    }
}

impl Default for ShutdownHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// Bind the local-socket listener for `socket_name`.
///
/// Fails when another live listener already owns the endpoint, which prevents
/// accidentally starting two daemons for the same project.
pub fn bind_listener(socket_name: &str) -> io::Result<Listener> {
    let name = socket_name.to_ns_name::<GenericNamespaced>()?;
    ListenerOptions::new().name(name).create_tokio()
}

/// Accept IPC connections until `shutdown` is triggered.
///
/// Each connection is handled on its own task and may process any number of
/// sequential request/response pairs. A [`Request::Shutdown`] request replies
/// first and then triggers `shutdown`.
pub async fn serve_listener(
    listener: Listener,
    state: Arc<DaemonState>,
    shutdown: ShutdownHandle,
) -> anyhow::Result<()> {
    let mut rx = shutdown.subscribe();
    info!(socket = %state.socket_name(), "IPC listener ready");
    loop {
        tokio::select! {
            biased;
            () = wait_for_shutdown(&mut rx) => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok(stream) => {
                        let state = Arc::clone(&state);
                        let shutdown = shutdown.clone();
                        tokio::spawn(async move {
                            if let Err(error) = handle_connection(stream, state, shutdown).await {
                                debug!(error = %error, "IPC connection closed with an error");
                            }
                        });
                    }
                    Err(error) => {
                        warn!(error = %error, "failed to accept IPC connection");
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            }
        }
    }
    info!("IPC listener stopped");
    Ok(())
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

async fn handle_connection(
    stream: Stream,
    state: Arc<DaemonState>,
    shutdown: ShutdownHandle,
) -> io::Result<()> {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let mut rx = shutdown.subscribe();
    let mut line = String::new();

    loop {
        line.clear();
        let bytes_read = tokio::select! {
            biased;
            () = wait_for_shutdown(&mut rx) => break,
            result = reader.read_line(&mut line) => result?,
        };
        if bytes_read == 0 {
            break;
        }
        if line.len() > MAX_REQUEST_LINE_BYTES {
            let response = Response::failure(ProtocolError::new(
                "invalid_request",
                format!("request line exceeds {MAX_REQUEST_LINE_BYTES} bytes"),
            ));
            let _ = write_response(&mut write_half, &response).await;
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (response, shutdown_after) = match serde_json::from_str::<Request>(trimmed) {
            Ok(request) => {
                let shutdown_after = request.is_shutdown();
                let worker_state = Arc::clone(&state);
                let response = tokio::task::spawn_blocking(move || worker_state.handle(&request))
                    .await
                    .unwrap_or_else(|error| {
                        Response::failure(ProtocolError::new(
                            "internal_error",
                            format!("request handler failed: {error}"),
                        ))
                    });
                (response, shutdown_after)
            }
            Err(error) => (
                Response::failure(ProtocolError::new(
                    "invalid_request",
                    format!("invalid request: {error}"),
                )),
                false,
            ),
        };

        write_response(&mut write_half, &response).await?;
        if shutdown_after {
            shutdown.shutdown();
            break;
        }
    }
    Ok(())
}

async fn write_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: &Response,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(response).map_err(io::Error::other)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}
