//! Incremental, BLAKE3-addressed repository indexing.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use walkdir::{DirEntry, WalkDir};

use crate::db::GraphDb;
use crate::error::CoreError;
use crate::model::{FileRecord, Language};
use crate::parser::parse_source;

/// Default per-file size guard (2 MiB). Larger files are skipped.
pub const DEFAULT_MAX_FILE_SIZE_BYTES: u64 = 2 * 1024 * 1024;

/// Tuning knobs for repository walks. Defaults skip build outputs, dependency
/// directories, VCS data, and hidden entries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexerConfig {
    /// Maximum file size to index. `0` disables the limit.
    pub max_file_size_bytes: u64,
    /// Directory names skipped during full repository walks.
    pub skip_directories: Vec<String>,
    /// Whether hidden files/directories (leading `.`) are traversed.
    pub include_hidden: bool,
}

impl Default for IndexerConfig {
    fn default() -> Self {
        Self {
            max_file_size_bytes: DEFAULT_MAX_FILE_SIZE_BYTES,
            skip_directories: [
                ".git",
                ".hg",
                ".svn",
                ".packreap",
                ".venv",
                ".cache",
                ".next",
                ".nuxt",
                ".svelte-kit",
                ".tox",
                ".mypy_cache",
                ".pytest_cache",
                ".ruff_cache",
                ".idea",
                ".vscode",
                "node_modules",
                "target",
                "dist",
                "build",
                "out",
                "vendor",
                "venv",
                "__pycache__",
                "coverage",
                "Pods",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            include_hidden: false,
        }
    }
}

/// Outcome of indexing one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileIndexStatus {
    /// The file was parsed and its graph rows were replaced.
    Indexed,
    /// The BLAKE3 hash matched the stored hash; no parsing was needed.
    Unchanged,
    /// The file no longer exists and its rows were removed.
    Removed,
    /// The path is unsupported, too large, or does not exist in the index.
    Ignored,
}

/// Result of an incremental single-file operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileIndexResult {
    /// Project-relative path.
    pub path: String,
    /// Detected language, when known.
    pub language: Option<Language>,
    /// Operation outcome.
    pub status: FileIndexStatus,
    /// Number of symbols indexed (when `Indexed`).
    pub symbols: usize,
    /// Number of call/hierarchy edges indexed (when `Indexed`).
    pub edges: usize,
    /// Number of imported bindings indexed (when `Indexed`).
    pub imports: usize,
    /// Wall-clock duration of this operation in milliseconds.
    pub duration_ms: f64,
    /// Human-readable reason for `Ignored` outcomes.
    pub reason: Option<String>,
}

/// Aggregate result of a full (incremental) repository walk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IndexStats {
    /// Supported-language files encountered.
    pub files_scanned: usize,
    /// Files parsed and stored.
    pub files_indexed: usize,
    /// Files skipped because their hash was unchanged.
    pub files_unchanged: usize,
    /// Indexed files that disappeared from disk and were removed.
    pub files_removed: usize,
    /// Files skipped due to the size guard.
    pub files_ignored: usize,
    /// Symbols inserted across indexed files.
    pub symbols_indexed: usize,
    /// Raw call/hierarchy edges inserted across indexed files.
    pub edges_indexed: usize,
    /// Import bindings inserted across indexed files.
    pub imports_indexed: usize,
    /// Total wall-clock duration in milliseconds.
    pub duration_ms: f64,
    /// Non-fatal per-file or walk errors.
    pub errors: Vec<String>,
}

/// Incremental indexer bound to a project root and a shared [`GraphDb`].
#[derive(Clone)]
pub struct Indexer {
    root: PathBuf,
    db: Arc<GraphDb>,
    config: IndexerConfig,
}

impl Indexer {
    /// Create an indexer for `root` using the default [`IndexerConfig`].
    pub fn new(root: impl AsRef<Path>, db: Arc<GraphDb>) -> Result<Self, CoreError> {
        Self::with_config(root, db, IndexerConfig::default())
    }

    /// Create an indexer with custom walk settings.
    pub fn with_config(
        root: impl AsRef<Path>,
        db: Arc<GraphDb>,
        config: IndexerConfig,
    ) -> Result<Self, CoreError> {
        let root = std::fs::canonicalize(root.as_ref())?;
        if !root.is_dir() {
            return Err(CoreError::InvalidInput(format!(
                "{} is not a directory",
                root.display()
            )));
        }
        let root = strip_windows_verbatim(&root);
        db.set_root(&root)?;
        Ok(Self { root, db, config })
    }

    /// Canonical project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Shared database handle.
    pub fn db(&self) -> &Arc<GraphDb> {
        &self.db
    }

    /// Active walk configuration.
    pub fn config(&self) -> &IndexerConfig {
        &self.config
    }

    /// Walk the repository, skip unchanged files by BLAKE3 hash, index new or
    /// modified files, remove deleted files, and resolve the graph once at the end.
    pub fn index_all(&self) -> Result<IndexStats, CoreError> {
        let started = Instant::now();
        let mut stats = IndexStats::default();
        let mut seen: HashSet<String> = HashSet::new();

        let walker = WalkDir::new(&self.root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| self.should_visit(entry));

        for entry in walker {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    stats.errors.push(format!("walk error: {error}"));
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let Some(language) = Language::from_path(entry.path()) else {
                continue;
            };
            let relative = match self.relative_from_absolute(entry.path()) {
                Ok(relative) => relative,
                Err(error) => {
                    stats
                        .errors
                        .push(format!("{}: {error}", entry.path().display()));
                    continue;
                }
            };
            // Mark as seen before reading so a transient read error never causes
            // a previously indexed file to be treated as deleted.
            seen.insert(relative.clone());
            stats.files_scanned += 1;

            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    stats.errors.push(format!("{relative}: {error}"));
                    continue;
                }
            };
            if self.exceeds_size_limit(metadata.len()) {
                stats.files_ignored += 1;
                continue;
            }
            let file_started = Instant::now();
            let bytes = match std::fs::read(entry.path()) {
                Ok(bytes) => bytes,
                Err(error) => {
                    stats.errors.push(format!("{relative}: {error}"));
                    continue;
                }
            };

            match self.index_bytes(&relative, language, bytes, file_started, false) {
                Ok(result) => match result.status {
                    FileIndexStatus::Indexed => {
                        stats.files_indexed += 1;
                        stats.symbols_indexed += result.symbols;
                        stats.edges_indexed += result.edges;
                        stats.imports_indexed += result.imports;
                    }
                    FileIndexStatus::Unchanged => stats.files_unchanged += 1,
                    _ => {}
                },
                Err(error) => stats.errors.push(format!("{relative}: {error}")),
            }
        }

        let indexed_paths = self.db.indexed_paths()?;
        let mut removed_any = false;
        for path in indexed_paths {
            if !seen.contains(&path) && self.db.remove_file_data(&path)? {
                stats.files_removed += 1;
                removed_any = true;
            }
        }

        if stats.files_indexed > 0 || removed_any {
            self.db.resolve_graph()?;
        }
        stats.duration_ms = elapsed_ms(started);
        self.db.set_last_index_ms(stats.duration_ms)?;
        Ok(stats)
    }

    /// Incrementally index or remove a single file (used by the daemon watcher).
    ///
    /// Returns `Ignored` for unsupported extensions, missing files that were never
    /// indexed, or files above the configured size guard.
    pub fn index_file(&self, path: impl AsRef<Path>) -> Result<FileIndexResult, CoreError> {
        let started = Instant::now();
        let relative = self.to_relative_path(path.as_ref())?;
        let language = Language::from_path(Path::new(&relative));
        let absolute = self.absolute_path(&relative);

        if !absolute.is_file() {
            let removed = self.db.remove_file_data(&relative)?;
            if removed {
                self.db.resolve_graph()?;
                let duration_ms = elapsed_ms(started);
                self.db.set_last_index_ms(duration_ms)?;
                return Ok(FileIndexResult {
                    path: relative,
                    language,
                    status: FileIndexStatus::Removed,
                    symbols: 0,
                    edges: 0,
                    imports: 0,
                    duration_ms,
                    reason: None,
                });
            }
            return Ok(FileIndexResult {
                path: relative,
                language,
                status: FileIndexStatus::Ignored,
                symbols: 0,
                edges: 0,
                imports: 0,
                duration_ms: elapsed_ms(started),
                reason: Some("file does not exist and is not indexed".to_string()),
            });
        }

        let Some(language) = language else {
            return Ok(FileIndexResult {
                path: relative,
                language: None,
                status: FileIndexStatus::Ignored,
                symbols: 0,
                edges: 0,
                imports: 0,
                duration_ms: elapsed_ms(started),
                reason: Some("unsupported file extension".to_string()),
            });
        };

        let metadata = std::fs::metadata(&absolute)?;
        if self.exceeds_size_limit(metadata.len()) {
            return Ok(FileIndexResult {
                path: relative,
                language: Some(language),
                status: FileIndexStatus::Ignored,
                symbols: 0,
                edges: 0,
                imports: 0,
                duration_ms: elapsed_ms(started),
                reason: Some(format!(
                    "file is {} bytes, above the {} byte limit",
                    metadata.len(),
                    self.config.max_file_size_bytes
                )),
            });
        }

        let bytes = std::fs::read(&absolute)?;
        let result = self.index_bytes(&relative, language, bytes, started, true)?;
        if matches!(
            result.status,
            FileIndexStatus::Indexed | FileIndexStatus::Removed
        ) {
            self.db.set_last_index_ms(result.duration_ms)?;
        }
        Ok(result)
    }

    /// Remove a file from the index by project-relative or absolute path.
    pub fn remove_file(&self, path: impl AsRef<Path>) -> Result<bool, CoreError> {
        let relative = self.to_relative_path(path.as_ref())?;
        let removed = self.db.remove_file_data(&relative)?;
        if removed {
            self.db.resolve_graph()?;
        }
        Ok(removed)
    }

    // -----------------------------------------------------------------------
    // Internals
    // -----------------------------------------------------------------------

    fn index_bytes(
        &self,
        relative: &str,
        language: Language,
        bytes: Vec<u8>,
        started: Instant,
        resolve_now: bool,
    ) -> Result<FileIndexResult, CoreError> {
        let hash = blake3::hash(&bytes).to_hex().to_string();
        if self.db.file_hash(relative)?.as_deref() == Some(hash.as_str()) {
            return Ok(FileIndexResult {
                path: relative.to_string(),
                language: Some(language),
                status: FileIndexStatus::Unchanged,
                symbols: 0,
                edges: 0,
                imports: 0,
                duration_ms: elapsed_ms(started),
                reason: None,
            });
        }

        let source = std::str::from_utf8(&bytes).map_err(|error| {
            CoreError::InvalidInput(format!("`{relative}` is not valid UTF-8: {error}"))
        })?;
        let parsed = parse_source(language, source)?;

        let index_ms = elapsed_ms(started);
        let record = FileRecord {
            path: relative.to_string(),
            hash,
            language,
            size_bytes: bytes.len() as u64,
            line_count: parsed.line_count,
            token_count: parsed.token_count,
            indexed_at: unix_timestamp(),
            index_ms,
        };
        let symbol_count = parsed.symbols.len();
        let edge_count = parsed.edges.len();
        let import_count = parsed.imports.len();

        self.db.replace_file_graph(&record, &parsed)?;
        if resolve_now {
            self.db.resolve_graph()?;
        }

        Ok(FileIndexResult {
            path: relative.to_string(),
            language: Some(language),
            status: FileIndexStatus::Indexed,
            symbols: symbol_count,
            edges: edge_count,
            imports: import_count,
            duration_ms: elapsed_ms(started),
            reason: None,
        })
    }

    fn should_visit(&self, entry: &DirEntry) -> bool {
        if entry.depth() == 0 {
            return true;
        }
        let Some(name) = entry.file_name().to_str() else {
            return true;
        };
        if entry.file_type().is_dir() {
            if !self.config.include_hidden && name.starts_with('.') {
                return false;
            }
            if self
                .config
                .skip_directories
                .iter()
                .any(|skip| skip.eq_ignore_ascii_case(name))
            {
                return false;
            }
        } else if !self.config.include_hidden && name.starts_with('.') {
            return false;
        }
        true
    }

    fn exceeds_size_limit(&self, size: u64) -> bool {
        self.config.max_file_size_bytes > 0 && size > self.config.max_file_size_bytes
    }

    fn absolute_path(&self, relative: &str) -> PathBuf {
        let mut path = self.root.clone();
        for segment in relative.split('/') {
            if !segment.is_empty() {
                path.push(segment);
            }
        }
        path
    }

    fn relative_from_absolute(&self, path: &Path) -> Result<String, CoreError> {
        let relative = path
            .strip_prefix(&self.root)
            .map_err(|_| CoreError::PathOutsideRoot {
                path: path.display().to_string(),
                root: self.root.display().to_string(),
            })?;
        normalize_relative_components(relative, &self.root)
    }

    fn to_relative_path(&self, path: &Path) -> Result<String, CoreError> {
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        let cleaned = if candidate.exists() {
            strip_windows_verbatim(&std::fs::canonicalize(&candidate)?)
        } else if let Some(parent) = candidate.parent() {
            if parent.exists() {
                let parent = strip_windows_verbatim(&std::fs::canonicalize(parent)?);
                match candidate.file_name() {
                    Some(name) => parent.join(name),
                    None => parent,
                }
            } else {
                lexical_normalize(&candidate)
            }
        } else {
            lexical_normalize(&candidate)
        };
        let relative =
            cleaned
                .strip_prefix(&self.root)
                .map_err(|_| CoreError::PathOutsideRoot {
                    path: path.display().to_string(),
                    root: self.root.display().to_string(),
                })?;
        normalize_relative_components(relative, &self.root)
    }
}

fn normalize_relative_components(relative: &Path, root: &Path) -> Result<String, CoreError> {
    let mut parts: Vec<String> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(segment) => {
                parts.push(segment.to_string_lossy().replace('\\', "/"));
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CoreError::PathOutsideRoot {
                    path: relative.display().to_string(),
                    root: root.display().to_string(),
                });
            }
        }
    }
    if parts.is_empty() {
        return Err(CoreError::InvalidInput(
            "path refers to the project root directory, not a file".to_string(),
        ));
    }
    Ok(parts.join("/"))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 1_000_000.0).round() / 1000.0
}

fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
