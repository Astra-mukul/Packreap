//! Shared daemon state: database, incremental indexer, hot cache, and counters.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use packreap_graph_core::{
    CoreError, FileIndexStatus, GraphDb, Indexer, IndexerConfig, assemble_context,
    get_file_skeleton, get_impact_radius,
};
use serde::Serialize;
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::cache::HotCache;
use crate::protocol::{
    DaemonStatus, PROTOCOL_VERSION, ProtocolError, Request, Response, socket_name_for_root,
};

/// Default debounce window for filesystem watcher events, in milliseconds.
pub const DEFAULT_DEBOUNCE_MS: u64 = 250;

/// Directory (relative to the project root) holding the default database.
pub const DEFAULT_DB_DIR: &str = ".packreap";

/// File name of the default database inside [`DEFAULT_DB_DIR`].
pub const DEFAULT_DB_FILE: &str = "graph.db";

/// Default number of rows returned by `SearchSymbols` when no limit is given.
const DEFAULT_SEARCH_LIMIT: usize = 20;

/// Default traversal depth for context and impact requests.
const DEFAULT_TRAVERSAL_DEPTH: usize = 1;

/// Configuration for constructing a [`DaemonState`] or running the daemon.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Project root directory to index and watch.
    pub root: PathBuf,
    /// SQLite database path. Relative paths resolve against `root`; when
    /// omitted, `<root>/.packreap/graph.db` is used.
    pub db_path: Option<PathBuf>,
    /// Explicit IPC endpoint name. When omitted, a stable name derived from
    /// the project root is used (see [`socket_name_for_root`]).
    pub socket_name: Option<String>,
    /// Debounce window for filesystem watcher events.
    pub debounce: Duration,
    /// Walk/indexing settings passed to the core indexer.
    pub indexer: IndexerConfig,
}

impl DaemonConfig {
    /// Create a default configuration for a project root.
    pub fn for_root(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            db_path: None,
            socket_name: None,
            debounce: Duration::from_millis(DEFAULT_DEBOUNCE_MS),
            indexer: IndexerConfig::default(),
        }
    }
}

/// Live daemon state shared by the IPC server and the filesystem watcher.
///
/// All request handling goes through [`DaemonState::handle`], which serves
/// cacheable read requests from the hot cache and executes everything else
/// against the core database and indexer.
pub struct DaemonState {
    root: PathBuf,
    db_path: PathBuf,
    socket_name: String,
    db: Arc<GraphDb>,
    indexer: Indexer,
    cache: HotCache,
    started: Instant,
    started_at: i64,
    watcher_active: AtomicBool,
    last_event_at: AtomicI64,
    index_operations: AtomicU64,
}

impl DaemonState {
    /// Open the database, build the indexer, and run the initial incremental
    /// index of the project root.
    pub fn new(config: DaemonConfig) -> Result<Arc<Self>> {
        let root = canonicalize_root(&config.root)?;
        let db_path = resolve_db_path(&root, config.db_path.as_deref());
        let socket_name = config
            .socket_name
            .unwrap_or_else(|| socket_name_for_root(&root));

        let db = Arc::new(
            GraphDb::open(&db_path)
                .with_context(|| format!("failed to open database `{}`", db_path.display()))?,
        );
        let indexer = Indexer::with_config(&root, Arc::clone(&db), config.indexer)
            .with_context(|| format!("failed to initialize indexer for `{}`", root.display()))?;

        let started = Instant::now();
        let initial = indexer
            .index_all()
            .with_context(|| format!("initial index of `{}` failed", root.display()))?;
        if let Some(first) = initial.errors.first() {
            warn!(
                errors = initial.errors.len(),
                first_error = %first,
                "initial index completed with file-level errors"
            );
        }
        info!(
            files_scanned = initial.files_scanned,
            files_indexed = initial.files_indexed,
            files_unchanged = initial.files_unchanged,
            files_removed = initial.files_removed,
            files_ignored = initial.files_ignored,
            duration_ms = initial.duration_ms,
            "initial index complete"
        );

        Ok(Arc::new(Self {
            root,
            db_path,
            socket_name,
            db,
            indexer,
            cache: HotCache::new(),
            started,
            started_at: unix_timestamp(),
            watcher_active: AtomicBool::new(false),
            last_event_at: AtomicI64::new(0),
            index_operations: AtomicU64::new(0),
        }))
    }

    /// Canonical project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolved SQLite database path.
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// IPC endpoint name this state is served on.
    pub fn socket_name(&self) -> &str {
        &self.socket_name
    }

    /// Shared database handle.
    pub fn db(&self) -> &Arc<GraphDb> {
        &self.db
    }

    /// Indexer bound to this project root.
    pub fn indexer(&self) -> &Indexer {
        &self.indexer
    }

    /// Mark whether the filesystem watcher is currently running.
    pub fn set_watcher_active(&self, active: bool) {
        self.watcher_active.store(active, Ordering::Relaxed);
    }

    /// Execute one request and wrap the outcome in a wire [`Response`].
    ///
    /// Cacheable read requests are served from the hot cache when possible;
    /// results are only cached if the graph generation has not changed since
    /// the query started.
    pub fn handle(&self, request: &Request) -> Response {
        if !is_cacheable(request) {
            return match self.dispatch(request) {
                Ok(value) => Response::success(value),
                Err(error) => Response::failure(error),
            };
        }

        if let Some(hit) = self.cache.get(request) {
            return Response::success(hit);
        }
        let generation = self.cache.generation();
        match self.dispatch(request) {
            Ok(value) => {
                self.cache
                    .insert(generation, request.clone(), value.clone());
                Response::success(value)
            }
            Err(error) => Response::failure(error),
        }
    }

    /// Build a status snapshot from live counters and graph statistics.
    pub fn status(&self) -> Result<DaemonStatus, CoreError> {
        let stats = self.db.stats()?;
        let cache = self.cache.stats();
        let last_event = self.last_event_at.load(Ordering::Relaxed);
        Ok(DaemonStatus {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: PROTOCOL_VERSION,
            pid: std::process::id(),
            root: self.root.display().to_string(),
            db_path: self.db_path.display().to_string(),
            socket: self.socket_name.clone(),
            started_at: self.started_at,
            uptime_ms: duration_ms_u64(self.started.elapsed()),
            watcher_active: self.watcher_active.load(Ordering::Relaxed),
            generation: cache.generation,
            index_operations: self.index_operations.load(Ordering::Relaxed),
            last_event_at: (last_event != 0).then_some(last_event),
            cache_entries: cache.entries,
            cache_hits: cache.hits,
            cache_misses: cache.misses,
            stats,
        })
    }

    /// Record that a watcher batch was received (updates `last_event_at`).
    pub(crate) fn note_watch_batch(&self) {
        self.last_event_at
            .store(unix_timestamp(), Ordering::Relaxed);
    }

    /// Record that the graph changed: drop cached responses and bump counters.
    pub(crate) fn note_graph_changed(&self) {
        self.cache.invalidate();
        self.index_operations.fetch_add(1, Ordering::Relaxed);
    }

    fn dispatch(&self, request: &Request) -> Result<Value, ProtocolError> {
        match request {
            Request::Ping => Ok(json!({
                "pong": true,
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "protocol_version": PROTOCOL_VERSION,
            })),
            Request::Status => {
                let status = self.status().map_err(|e| ProtocolError::from_core(&e))?;
                encode(status)
            }
            Request::ListFiles => {
                let files = self
                    .db
                    .all_files()
                    .map_err(|e| ProtocolError::from_core(&e))?;
                encode(files)
            }
            Request::IndexAll => {
                let stats = self
                    .indexer
                    .index_all()
                    .map_err(|e| ProtocolError::from_core(&e))?;
                if stats.files_indexed > 0 || stats.files_removed > 0 {
                    self.note_graph_changed();
                }
                encode(stats)
            }
            Request::IndexFile { path } => {
                let result = self
                    .indexer
                    .index_file(path)
                    .map_err(|e| ProtocolError::from_core(&e))?;
                if matches!(
                    result.status,
                    FileIndexStatus::Indexed | FileIndexStatus::Removed
                ) {
                    self.note_graph_changed();
                }
                encode(result)
            }
            Request::SearchSymbols { query, kind, limit } => {
                let symbols = self
                    .db
                    .search_symbols(query, *kind, limit.unwrap_or(DEFAULT_SEARCH_LIMIT))
                    .map_err(|e| ProtocolError::from_core(&e))?;
                encode(symbols)
            }
            Request::ResolveSymbol { name, file_hint } => {
                let symbol = self
                    .db
                    .resolve_symbol(name, file_hint.as_deref())
                    .map_err(|e| ProtocolError::from_core(&e))?;
                encode(symbol)
            }
            Request::AssembleContext {
                symbol,
                file_hint,
                depth,
            } => {
                let result = assemble_context(
                    &self.db,
                    symbol,
                    file_hint.as_deref(),
                    depth.unwrap_or(DEFAULT_TRAVERSAL_DEPTH),
                )
                .map_err(|e| ProtocolError::from_core(&e))?;
                encode(result)
            }
            Request::FileSkeleton { path } => {
                let result =
                    get_file_skeleton(&self.db, path).map_err(|e| ProtocolError::from_core(&e))?;
                encode(result)
            }
            Request::ImpactRadius {
                symbol,
                file_hint,
                depth,
            } => {
                let result = get_impact_radius(
                    &self.db,
                    symbol,
                    file_hint.as_deref(),
                    depth.unwrap_or(DEFAULT_TRAVERSAL_DEPTH),
                )
                .map_err(|e| ProtocolError::from_core(&e))?;
                encode(result)
            }
            Request::Shutdown => Ok(json!({ "shutting_down": true })),
        }
    }
}

fn is_cacheable(request: &Request) -> bool {
    matches!(
        request,
        Request::SearchSymbols { .. }
            | Request::AssembleContext { .. }
            | Request::FileSkeleton { .. }
            | Request::ImpactRadius { .. }
    )
}

fn encode<T: Serialize>(value: T) -> Result<Value, ProtocolError> {
    serde_json::to_value(value).map_err(|error| {
        ProtocolError::new(
            "internal_error",
            format!("failed to encode response: {error}"),
        )
    })
}

fn resolve_db_path(root: &Path, configured: Option<&Path>) -> PathBuf {
    match configured {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        Some(path) => root.join(path),
        None => root.join(DEFAULT_DB_DIR).join(DEFAULT_DB_FILE),
    }
}

fn canonicalize_root(root: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(root)
        .with_context(|| format!("project root `{}` is not accessible", root.display()))?;
    if !canonical.is_dir() {
        bail!("project root `{}` is not a directory", canonical.display());
    }
    Ok(strip_verbatim(&canonical))
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn duration_ms_u64(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
