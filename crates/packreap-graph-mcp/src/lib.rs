//! # packreap-graph-mcp
//!
//! The bridge between AI coding agents and the Packreap Graph daemon:
//!
//! - [`backend::BridgeBackend`] sends protocol requests to the running daemon
//!   over local IPC and lazily falls back to an in-process index when no daemon
//!   is reachable.
//! - [`server::McpServer`] speaks MCP JSON-RPC 2.0 over newline-delimited
//!   stdio, exposing six tools (`assemble_context`, `get_file_skeleton`,
//!   `search_symbols`, `get_impact_radius`, `index_status`, `reindex`) and two
//!   read-only resources (`packreap://status`, `packreap://files`).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod backend;
mod rpc;
pub mod server;
mod tools;

pub use backend::{Backend, BackendError, BridgeBackend};
pub use server::{
    LATEST_PROTOCOL_VERSION, McpServer, SERVER_NAME, SUPPORTED_PROTOCOL_VERSIONS, serve_stdio,
    serve_stream,
};
pub use tools::{format_file_index, format_index_stats, format_symbol_list};
