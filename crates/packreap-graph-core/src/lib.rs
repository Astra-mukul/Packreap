//! # packreap-graph-core
//!
//! The storage and analysis engine behind Packreap Graph:
//!
//! - [`parser`] extracts symbols, call/hierarchy references, and imports from Rust,
//!   TypeScript/TSX, and Python using Tree-sitter queries.
//! - [`db`] persists the file hashes, symbols, adjacency edges, and imports in
//!   SQLite (WAL + FTS5).
//! - [`indexer`] performs incremental, BLAKE3-addressed indexing.
//! - [`context`] assembles token-dense, surgical context for AI coding agents.
//!
//! All public types are `Send + Sync` and serializable so the daemon, MCP bridge,
//! and GUI can share one domain model.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod context;
pub mod db;
mod error;
pub mod indexer;
pub mod model;
pub mod parser;
mod resolver;

pub use context::{
    ContextResult, ImpactResult, ImpactedFile, ImpactedSymbol, MAX_CONTEXT_DEPTH, SkeletonResult,
    assemble_context, format_impact, get_file_skeleton, get_impact_radius,
};
pub use db::GraphDb;
pub use error::CoreError;
pub use indexer::{FileIndexResult, FileIndexStatus, IndexStats, Indexer, IndexerConfig};
pub use model::{
    Edge, EdgeType, FileRecord, GraphStats, ImportRecord, Language, Symbol, SymbolKind,
    estimate_tokens, token_savings_percent,
};
