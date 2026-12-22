//! Debounced filesystem watcher driving incremental single-file reindexing.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};
use packreap_graph_core::{FileIndexStatus, Indexer, Language};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::state::DaemonState;

/// Keeps the debounced watcher alive; dropping it stops watching and indexing.
pub struct WatcherHandle {
    state: Arc<DaemonState>,
    task: tokio::task::JoinHandle<()>,
    _debouncer: Debouncer<RecommendedWatcher>,
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.task.abort();
        self.state.set_watcher_active(false);
    }
}

/// Start watching `state.root()` recursively and incrementally reindex changed
/// source files after `debounce`.
///
/// Must be called from within a Tokio runtime; the watcher worker is spawned
/// onto it. Event batches are filtered through the same hidden/skip-directory
/// rules as the core indexer, and heavy reindexing runs on the blocking pool.
pub fn start_watcher(state: Arc<DaemonState>, debounce: Duration) -> Result<WatcherHandle> {
    let (tx, mut rx) = mpsc::unbounded_channel::<DebounceEventResult>();
    let mut debouncer = new_debouncer(debounce, tx)
        .map_err(|error| anyhow::anyhow!("failed to start filesystem watcher: {error}"))?;
    debouncer
        .watcher()
        .watch(state.root(), RecursiveMode::Recursive)
        .with_context(|| format!("failed to watch `{}`", state.root().display()))?;

    state.set_watcher_active(true);
    let worker_state = Arc::clone(&state);
    let task = tokio::spawn(async move {
        while let Some(outcome) = rx.recv().await {
            match outcome {
                Ok(batch) => {
                    worker_state.note_watch_batch();
                    apply_batch(Arc::clone(&worker_state), batch).await;
                }
                Err(error) => warn!(error = %error, "filesystem watcher reported an error"),
            }
        }
    });

    info!(root = %state.root().display(), "filesystem watcher started");
    Ok(WatcherHandle {
        state,
        task,
        _debouncer: debouncer,
    })
}

async fn apply_batch(state: Arc<DaemonState>, batch: DebouncedEventBatch) {
    let (paths, rescan) = match batch {
        DebouncedEventBatch::Events(events) => (
            events
                .into_iter()
                .map(|event| event.path)
                .collect::<Vec<_>>(),
            false,
        ),
        DebouncedEventBatch::Rescan => (Vec::new(), true),
        // `DebouncedEventBatch` is non-exhaustive; treat unknown variants as a
        // request to rescan so the index never drifts.
        _ => (Vec::new(), true),
    };

    let mut candidates: BTreeSet<PathBuf> = BTreeSet::new();
    let mut full_scan = rescan;
    for path in paths {
        if path.is_dir() {
            // A newly created directory may carry files whose individual events
            // were coalesced; an incremental full walk is cheap and complete.
            full_scan = true;
            continue;
        }
        if is_relevant_path(&state, &path) {
            candidates.insert(path);
        } else if is_directory_event_affecting_index(&state, &path) {
            // A removed or renamed directory is reported without a source-file
            // extension; if indexed files lived under it, run a full scan so
            // their rows are removed or moved to the new location.
            full_scan = true;
        }
    }
    if !full_scan && candidates.is_empty() {
        return;
    }

    let indexer = state.indexer().clone();
    let candidate_list: Vec<PathBuf> = candidates.into_iter().collect();
    let outcome =
        tokio::task::spawn_blocking(move || apply_paths(&indexer, &candidate_list, full_scan))
            .await;

    match outcome {
        Ok(summary) => {
            if summary.changed {
                state.note_graph_changed();
            }
            debug!(
                files_considered = summary.considered,
                files_indexed = summary.indexed,
                files_removed = summary.removed,
                errors = summary.errors,
                full_scan,
                "watcher batch applied"
            );
        }
        Err(error) => warn!(error = %error, "watcher reindex task failed"),
    }
}

#[derive(Debug, Default)]
struct BatchSummary {
    considered: usize,
    indexed: usize,
    removed: usize,
    errors: usize,
    changed: bool,
}

fn apply_paths(indexer: &Indexer, paths: &[PathBuf], full_scan: bool) -> BatchSummary {
    let mut summary = BatchSummary::default();
    if full_scan {
        match indexer.index_all() {
            Ok(stats) => {
                summary.considered = stats.files_scanned;
                summary.indexed = stats.files_indexed;
                summary.removed = stats.files_removed;
                summary.errors = stats.errors.len();
                summary.changed = stats.files_indexed > 0 || stats.files_removed > 0;
            }
            Err(error) => {
                summary.errors += 1;
                warn!(error = %error, "watcher full scan failed");
            }
        }
        return summary;
    }

    for path in paths {
        summary.considered += 1;
        match indexer.index_file(path) {
            Ok(result) => match result.status {
                FileIndexStatus::Indexed => {
                    summary.indexed += 1;
                    summary.changed = true;
                }
                FileIndexStatus::Removed => {
                    summary.removed += 1;
                    summary.changed = true;
                }
                FileIndexStatus::Unchanged | FileIndexStatus::Ignored => {}
            },
            Err(error) => {
                summary.errors += 1;
                debug!(path = %path.display(), error = %error, "failed to index changed file");
            }
        }
    }
    summary
}

/// Whether a path reported by the watcher should drive incremental indexing.
///
/// Mirrors the indexer walk rules: only supported source languages inside the
/// project root, never the database files themselves, never hidden entries
/// (unless configured), and never configured skip directories.
fn is_relevant_path(state: &DaemonState, path: &Path) -> bool {
    if is_database_artifact(state.db_path(), path) {
        return false;
    }
    let Ok(relative) = path.strip_prefix(state.root()) else {
        return false;
    };
    let config = state.indexer().config();
    let mut saw_component = false;
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name == ".packreap" {
                    return false;
                }
                if !config.include_hidden && name.starts_with('.') {
                    return false;
                }
                if config
                    .skip_directories
                    .iter()
                    .any(|skip| skip.eq_ignore_ascii_case(&name))
                {
                    return false;
                }
                saw_component = true;
            }
            _ => return false,
        }
    }
    saw_component && Language::from_path(relative).is_some()
}

/// Whether an event for a non-source path may refer to a directory that owns
/// indexed files (for example a removed or renamed directory).
///
/// `notify` reports directory renames and removals as a single event for the
/// directory path, which has no source extension. When indexed files live
/// beneath that path, a full incremental scan reconciles the graph.
fn is_directory_event_affecting_index(state: &DaemonState, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(state.root()) else {
        return false;
    };
    let config = state.indexer().config();
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name == ".packreap" {
                    return false;
                }
                if !config.include_hidden && name.starts_with('.') {
                    return false;
                }
                if config
                    .skip_directories
                    .iter()
                    .any(|skip| skip.eq_ignore_ascii_case(&name))
                {
                    return false;
                }
                parts.push(name.into_owned());
            }
            _ => return false,
        }
    }
    if parts.is_empty() {
        return false;
    }
    let prefix = format!("{}/", parts.join("/"));
    match state.db().all_files() {
        Ok(files) => files.iter().any(|file| file.path.starts_with(&prefix)),
        // If the index cannot be inspected, prefer a rescan over stale rows.
        Err(_) => true,
    }
}

fn is_database_artifact(db_path: &Path, path: &Path) -> bool {
    if path == db_path {
        return true;
    }
    let (Some(parent), Some(file_name), Some(db_name)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
        db_path.file_name().and_then(|name| name.to_str()),
    ) else {
        return false;
    };
    if parent != db_path.parent().unwrap_or_else(|| Path::new("")) {
        return false;
    }
    let Some(suffix) = file_name.strip_prefix(db_name) else {
        return false;
    };
    matches!(suffix, "" | "-wal" | "-shm" | "-journal")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::DaemonConfig;

    #[test]
    fn database_artifacts_are_rejected() {
        let root = Path::new("/repo");
        let db = root.join(".packreap").join("graph.db");
        assert!(is_database_artifact(&db, &db));
        assert!(is_database_artifact(
            &db,
            &root.join(".packreap/graph.db-wal")
        ));
        assert!(is_database_artifact(
            &db,
            &root.join(".packreap/graph.db-shm")
        ));
        assert!(is_database_artifact(
            &db,
            &root.join(".packreap/graph.db-journal")
        ));
        assert!(!is_database_artifact(&db, &root.join(".packreap/other.db")));
        assert!(!is_database_artifact(&db, &root.join("src/db.rs")));
    }

    #[test]
    fn directory_events_only_rescan_when_indexed_files_are_affected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("src/nested")).expect("create fixture dir");
        std::fs::write(root.join("src/nested/mod.rs"), "pub fn nested() {}\n")
            .expect("write source file");
        std::fs::write(root.join("README.md"), "# docs\n").expect("write readme");

        let mut config = DaemonConfig::for_root(&root);
        config.db_path = Some(dir.path().join("graph.db"));
        let state = DaemonState::new(config).expect("build daemon state");

        // The daemon canonicalizes its root (macOS `/var` and Windows short
        // paths resolve differently), and watcher events carry those canonical
        // paths, so assert against the state's root rather than the temp path.
        let root = state.root().to_path_buf();
        assert!(is_directory_event_affecting_index(
            &state,
            &root.join("src/nested")
        ));
        assert!(is_directory_event_affecting_index(
            &state,
            &root.join("src")
        ));
        assert!(!is_directory_event_affecting_index(
            &state,
            &root.join("src/other")
        ));
        assert!(!is_directory_event_affecting_index(
            &state,
            &root.join("target")
        ));
        assert!(!is_directory_event_affecting_index(
            &state,
            &root.join(".git")
        ));
        assert!(!is_directory_event_affecting_index(
            &state,
            &dir.path().join("outside")
        ));
        assert!(!is_directory_event_affecting_index(&state, state.db_path()));
    }
}
