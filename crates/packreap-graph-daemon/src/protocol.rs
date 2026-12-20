//! Wire protocol shared by the daemon, the CLI/MCP bridge, and the GUI.
//!
//! Messages are newline-delimited JSON. A [`Request`] is sent as one JSON object
//! tagged with a `"method"` field; the daemon answers with one [`Response`]
//! carrying either a `result` payload or a structured [`ProtocolError`].

use std::fmt;
use std::path::Path;

use packreap_graph_core::{CoreError, GraphStats, SymbolKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Version of the daemon IPC protocol.
pub const PROTOCOL_VERSION: u32 = 1;

/// Prefix used for derived local-socket endpoints.
pub const DEFAULT_SOCKET_PREFIX: &str = "packreap";

/// Maximum accepted length of a single request line, in bytes.
pub const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Compute the stable local-socket endpoint name for a project root.
///
/// The name is derived from the canonical, normalized root path so that every
/// client started in (or pointed at) the same repository finds the same daemon
/// without any configuration. Windows paths are compared case-insensitively.
pub fn socket_name_for_root(root: &Path) -> String {
    let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let normalized = normalize_root(&canonical);
    let hash = blake3::hash(normalized.as_bytes()).to_hex().to_string();
    format!("{DEFAULT_SOCKET_PREFIX}-{}", &hash[..16])
}

fn normalize_root(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let trimmed = text.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// A client request understood by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Request {
    /// Liveness probe.
    Ping,
    /// Daemon metadata, cache statistics, and graph statistics.
    Status,
    /// Every indexed file record, ordered by path.
    ListFiles,
    /// Incremental walk of the whole project (hashes skip unchanged files).
    IndexAll,
    /// Incrementally index or remove one project-relative or in-root file path.
    IndexFile {
        /// File path, relative to the project root or absolute inside it.
        path: String,
    },
    /// Full-text symbol search.
    SearchSymbols {
        /// Query text; empty lists symbols alphabetically.
        query: String,
        /// Optional symbol kind filter (`function`, `method`, ...).
        #[serde(default)]
        kind: Option<SymbolKind>,
        /// Maximum rows to return (clamped to `1..=100` by the core, default 20).
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Resolve one symbol name (optionally disambiguated by a file hint).
    ResolveSymbol {
        /// Symbol name or qualified name.
        name: String,
        /// Optional project-relative file path hint.
        #[serde(default)]
        file_hint: Option<String>,
    },
    /// Assemble surgical context for one symbol.
    AssembleContext {
        /// Symbol name or qualified name.
        symbol: String,
        /// Optional project-relative file path hint.
        #[serde(default)]
        file_hint: Option<String>,
        /// Caller/callee traversal depth (default 1, clamped to `0..=3`).
        #[serde(default)]
        depth: Option<usize>,
    },
    /// Signature-only outline of one indexed file.
    FileSkeleton {
        /// Project-relative file path.
        path: String,
    },
    /// Blast-radius analysis for one symbol.
    ImpactRadius {
        /// Symbol name or qualified name.
        symbol: String,
        /// Optional project-relative file path hint.
        #[serde(default)]
        file_hint: Option<String>,
        /// Traversal depth (default 1, clamped to `1..=3`).
        #[serde(default)]
        depth: Option<usize>,
    },
    /// Ask the daemon to exit cleanly.
    Shutdown,
}

impl Request {
    /// Whether this request asks the daemon to shut down after replying.
    pub fn is_shutdown(&self) -> bool {
        matches!(self, Self::Shutdown)
    }
}

/// Structured error carried by a failed [`Response`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProtocolError {
    /// Stable machine-readable error code (for example `symbol_not_found`).
    pub code: String,
    /// Human-readable explanation.
    pub message: String,
    /// Optional structured details (candidate symbols, paths, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl ProtocolError {
    /// Create an error with a code and message.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }

    /// Attach structured details to the error.
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    /// Map a [`CoreError`] into a wire error, preserving ambiguity details.
    pub fn from_core(error: &CoreError) -> Self {
        match error {
            CoreError::InvalidInput(message) => Self::new("invalid_input", message.clone()),
            CoreError::PathOutsideRoot { path, root } => {
                Self::new("path_outside_root", error.to_string())
                    .with_data(json!({ "path": path, "root": root }))
            }
            CoreError::AmbiguousSymbol {
                name,
                hint,
                candidates,
            } => Self::new("ambiguous_symbol", error.to_string()).with_data(json!({
                "name": name,
                "hint": hint,
                "candidates": candidates,
            })),
            CoreError::SymbolNotFound { name } => {
                Self::new("symbol_not_found", error.to_string()).with_data(json!({ "name": name }))
            }
            CoreError::FileNotIndexed(path) => {
                Self::new("file_not_indexed", error.to_string()).with_data(json!({ "path": path }))
            }
            CoreError::SourceUnavailable { path, reason } => {
                Self::new("source_unavailable", error.to_string())
                    .with_data(json!({ "path": path, "reason": reason }))
            }
            CoreError::RootNotConfigured => Self::new("root_not_configured", error.to_string()),
            CoreError::Io(_) => Self::new("io_error", error.to_string()),
            CoreError::Sqlite(_) => Self::new("database_error", error.to_string()),
            CoreError::TreeSitter(_) => Self::new("parse_error", error.to_string()),
        }
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ProtocolError {}

/// Reply to one [`Request`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// `true` when the request succeeded and `result` is populated.
    pub ok: bool,
    /// JSON payload on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Error details on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProtocolError>,
}

impl Response {
    /// Build a successful response from any serializable payload.
    pub fn success(result: impl Serialize) -> Self {
        match serde_json::to_value(result) {
            Ok(value) => Self {
                ok: true,
                result: Some(value),
                error: None,
            },
            Err(error) => Self::failure(ProtocolError::new(
                "serialization_error",
                format!("failed to serialize response: {error}"),
            )),
        }
    }

    /// Build a failed response.
    pub fn failure(error: ProtocolError) -> Self {
        Self {
            ok: false,
            result: None,
            error: Some(error),
        }
    }

    /// Convert into the success payload or the carried wire error.
    pub fn into_result(self) -> Result<Value, ProtocolError> {
        if self.ok {
            Ok(self.result.unwrap_or(Value::Null))
        } else {
            Err(self.error.unwrap_or_else(|| {
                ProtocolError::new("internal_error", "daemon returned an unspecified error")
            }))
        }
    }
}

/// Snapshot of daemon health, cache counters, and graph statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    /// Daemon crate version.
    pub version: String,
    /// IPC protocol version.
    pub protocol_version: u32,
    /// Operating-system process id.
    pub pid: u32,
    /// Canonical project root.
    pub root: String,
    /// SQLite database path.
    pub db_path: String,
    /// Local-socket endpoint name.
    pub socket: String,
    /// Unix timestamp (seconds) when the daemon finished loading state.
    pub started_at: i64,
    /// Milliseconds elapsed since startup.
    pub uptime_ms: u64,
    /// Whether the filesystem watcher is currently running.
    pub watcher_active: bool,
    /// Cache generation; increments every time the graph changes.
    pub generation: u64,
    /// Number of indexing operations that changed the graph since startup.
    pub index_operations: u64,
    /// Unix timestamp (seconds) of the last watcher batch, if any.
    pub last_event_at: Option<i64>,
    /// Number of cached hot-path results.
    pub cache_entries: usize,
    /// Hot-cache hits since startup.
    pub cache_hits: u64,
    /// Hot-cache misses since startup.
    pub cache_misses: u64,
    /// Underlying graph statistics.
    pub stats: GraphStats,
}

impl DaemonStatus {
    /// Render a compact, human-readable status block for CLI and MCP output.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Packreap Graph daemon v{} (protocol v{})\n",
            self.version, self.protocol_version
        ));
        out.push_str(&format!("  root:         {}\n", self.root));
        out.push_str(&format!("  socket:       {}\n", self.socket));
        out.push_str(&format!("  database:     {}\n", self.db_path));
        out.push_str(&format!(
            "  process:      pid {}, uptime {:.1}s\n",
            self.pid,
            self.uptime_ms as f64 / 1000.0
        ));
        out.push_str(&format!(
            "  watcher:      {}\n",
            if self.watcher_active {
                "active"
            } else {
                "disabled"
            }
        ));
        out.push_str(&format!("  files:        {}\n", self.stats.files));
        out.push_str(&format!(
            "  symbols:      {} ({} tokens)\n",
            self.stats.symbols, self.stats.total_symbol_tokens
        ));
        out.push_str(&format!(
            "  edges:        {} ({} resolved)\n",
            self.stats.edges, self.stats.resolved_edges
        ));
        out.push_str(&format!("  imports:      {}\n", self.stats.imports));
        out.push_str(&format!(
            "  file tokens:  {}\n",
            self.stats.total_file_tokens
        ));
        match self.stats.last_index_ms {
            Some(ms) => out.push_str(&format!("  last index:   {ms:.3} ms\n")),
            None => out.push_str("  last index:   n/a\n"),
        }
        out.push_str(&format!(
            "  cache:        {} entries, {} hits, {} misses (generation {})\n",
            self.cache_entries, self.cache_hits, self.cache_misses, self.generation
        ));
        out.push_str(&format!(
            "  reindexes:    {} graph-changing operations\n",
            self.index_operations
        ));
        match self.last_event_at {
            Some(ts) => out.push_str(&format!("  last event:   unix {ts}\n")),
            None => out.push_str("  last event:   none\n"),
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trips_through_tagged_json() {
        let request = Request::AssembleContext {
            symbol: "renderUser".to_string(),
            file_hint: Some("web/src/user.ts".to_string()),
            depth: Some(2),
        };
        let encoded = serde_json::to_value(&request).expect("serialize");
        assert_eq!(encoded["method"], "assemble_context");
        let decoded: Request = serde_json::from_value(encoded).expect("deserialize");
        assert_eq!(decoded, request);
    }

    #[test]
    fn defaults_allow_minimal_request_objects() {
        let request: Request =
            serde_json::from_value(json!({ "method": "file_skeleton", "path": "src/lib.rs" }))
                .expect("deserialize");
        assert_eq!(
            request,
            Request::FileSkeleton {
                path: "src/lib.rs".to_string()
            }
        );

        let search: Request = serde_json::from_value(json!({
            "method": "search_symbols",
            "query": "graph"
        }))
        .expect("deserialize");
        assert_eq!(
            search,
            Request::SearchSymbols {
                query: "graph".to_string(),
                kind: None,
                limit: None,
            }
        );
    }

    #[test]
    fn response_helpers_round_trip() {
        let ok = Response::success(json!({ "pong": true }));
        assert!(ok.ok);
        assert_eq!(ok.into_result().expect("ok"), json!({ "pong": true }));

        let failed = Response::failure(ProtocolError::new("symbol_not_found", "missing"));
        let err = failed.into_result().expect_err("error");
        assert_eq!(err.code, "symbol_not_found");
    }

    #[test]
    fn socket_name_is_stable_and_root_scoped() {
        let dir_a = tempfile::tempdir().expect("tempdir");
        let dir_b = tempfile::tempdir().expect("tempdir");
        let name_a = socket_name_for_root(dir_a.path());
        assert_eq!(name_a, socket_name_for_root(dir_a.path()));
        assert!(name_a.starts_with("packreap-"));
        assert_ne!(name_a, socket_name_for_root(dir_b.path()));
    }
}
