//! # packreap-graph-daemon
//!
//! Background engine for Packreap Graph:
//!
//! - [`state::DaemonState`] owns the SQLite graph, the incremental indexer, and
//!   a generation-stamped hot cache of read-heavy responses.
//! - [`watcher`] debounces filesystem events and incrementally reindexes only
//!   the files that changed (or run a cheap incremental full scan when events
//!   were missed).
//! - [`server`] exposes newline-delimited JSON IPC over a namespaced local
//!   socket (Windows named pipe / Unix abstract socket).
//! - [`client::DaemonClient`] is the async client used by the CLI, MCP bridge,
//!   and GUI.
//!
//! The IPC endpoint is derived from the canonical project root, so several
//! repositories can each run their own daemon without configuration.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod cache;
pub mod client;
pub mod daemon;
pub mod protocol;
pub mod server;
pub mod state;
pub mod watcher;

pub use client::{DEFAULT_CLIENT_TIMEOUT, DaemonClient, DaemonError};
pub use daemon::{Daemon, run_daemon};
pub use protocol::{
    DEFAULT_SOCKET_PREFIX, DaemonStatus, MAX_REQUEST_LINE_BYTES, PROTOCOL_VERSION, ProtocolError,
    Request, Response, socket_name_for_root,
};
pub use server::{ShutdownHandle, bind_listener, serve_listener};
pub use state::{DEFAULT_DB_DIR, DEFAULT_DB_FILE, DEFAULT_DEBOUNCE_MS, DaemonConfig, DaemonState};
pub use watcher::{WatcherHandle, start_watcher};
