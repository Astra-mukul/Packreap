use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ignore::WalkBuilder;
use rayon::prelude::*;

use crate::scanner::source::{verify_artifact_identity, ARTIFACT_NAMES};

#[derive(Debug, Clone)]
pub struct ArtifactMatch {
    pub path: PathBuf,
    pub kind: &'static str,
    pub size_bytes: u64,
    pub latest_mtime: SystemTime,
}

fn artifact_kind(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    if ARTIFACT_NAMES.contains(&name) {
        // Return the canonical slice element so 'static lifetime is preserved.
        for k in ARTIFACT_NAMES {
            if *k == name {
                return Some(k);
            }
        }
    }
    None
}

/// Scan `root` for build artifacts, verifying project context, and compute
/// recursive byte sizes + newest mtime in parallel.
pub fn scan_artifacts(root: &Path) -> Vec<ArtifactMatch> {
    let matches: Arc<Mutex<Vec<(PathBuf, &'static str)>>> = Arc::new(Mutex::new(Vec::new()));
    let matches_for_filter = Arc::clone(&matches);
    let root_buf = root.to_path_buf();

    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false) // include .venv and .gradle
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .ignore(false)
        .parents(false)
        .filter_entry(move |entry| {
            if entry.file_name() == std::ffi::OsStr::new(".git") {
                return false;
            }
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if !is_dir {
                return true;
            }
            if entry.path() == root_buf {
                return true;
            }
            let kind = match artifact_kind(entry.path()) {
                Some(k) => k,
                None => return true,
            };
            if verify_artifact_identity(entry.path(), kind) {
                matches_for_filter
                    .lock()
                    .expect("artifact collector poisoned")
                    .push((entry.path().to_path_buf(), kind));
                return false; // prune descent
            }
            true
        });

    let walker = builder.build_parallel();
    walker.run(|| Box::new(|_entry| ignore::WalkState::Continue));

    let collected = {
        let mut guard = matches.lock().expect("artifact collector poisoned");
        std::mem::take(&mut *guard)
    };

    collected
        .into_par_iter()
        .map(|(path, kind)| {
            let (size_bytes, latest_mtime) = compute_dir_stats(&path);
            ArtifactMatch {
                path,
                kind,
                size_bytes,
                latest_mtime,
            }
        })
        .collect()
}

/// Recursively sum file sizes and find the newest mtime under `root`.
fn compute_dir_stats(root: &Path) -> (u64, SystemTime) {
    let mut total: u64 = 0;
    let mut latest: SystemTime = UNIX_EPOCH;

    for entry in WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .ignore(false)
        .parents(false)
        .build()
        .flatten()
    {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
            if let Ok(m) = meta.modified() {
                if m > latest {
                    latest = m;
                }
            }
        }
    }
    (total, latest)
}
