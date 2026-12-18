use std::cmp::Reverse;
use std::path::Path;
use std::time::SystemTime;

use humansize::{format_size, DECIMAL};
use serde::Serialize;

use crate::scanner::artifacts;

#[derive(Debug, Clone, Default)]
pub struct CleanOptions {
    pub min_age_days: Option<u64>,
    pub dry_run: bool,
    pub permanent: bool,
    /// Artifact directory names or globs that must not be touched.
    pub exclude_dirs: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CleanedArtifact {
    pub path: String,
    pub kind: String,
    pub size_bytes: u64,
    pub size_human: String,
    pub status: String,
}

#[derive(Debug, Serialize)]
pub struct CleanResult {
    pub total_freed_bytes: u64,
    pub total_freed_human: String,
    pub artifacts: Vec<CleanedArtifact>,
    pub errors: Vec<String>,
}

pub fn execute_clean(root: &Path, opts: &CleanOptions) -> CleanResult {
    let found = match artifacts::scan_artifacts_with_excludes(root, &opts.exclude_dirs) {
        Ok(found) => found,
        Err(e) => {
            return CleanResult {
                total_freed_bytes: 0,
                total_freed_human: format_size(0u64, DECIMAL),
                artifacts: Vec::new(),
                errors: vec![format!("{e:#}")],
            };
        }
    };

    let now = SystemTime::now();
    let mut filtered: Vec<_> = found
        .into_iter()
        .filter(|a| match opts.min_age_days {
            Some(days) => match now.duration_since(a.latest_mtime) {
                Ok(age) => age.as_secs() >= days.saturating_mul(86_400),
                Err(_) => true,
            },
            None => true,
        })
        .collect();

    // Reclaim the biggest wins first and surface them at the top of reports.
    filtered.sort_by_key(|a| Reverse(a.size_bytes));

    let mut total_freed = 0u64;
    let mut cleaned: Vec<CleanedArtifact> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for artifact in &filtered {
        let size_human = format_size(artifact.size_bytes, DECIMAL);

        if opts.dry_run {
            total_freed = total_freed.saturating_add(artifact.size_bytes);
            cleaned.push(CleanedArtifact {
                path: crate::paths::display_path(&artifact.path),
                kind: artifact.kind.to_string(),
                size_bytes: artifact.size_bytes,
                size_human,
                status: "would_delete".to_string(),
            });
            continue;
        }

        let result = if opts.permanent {
            std::fs::remove_dir_all(&artifact.path).map_err(|e| e.to_string())
        } else {
            trash::delete(&artifact.path).map_err(|e| e.to_string())
        };

        match result {
            Ok(()) => {
                total_freed = total_freed.saturating_add(artifact.size_bytes);
                cleaned.push(CleanedArtifact {
                    path: crate::paths::display_path(&artifact.path),
                    kind: artifact.kind.to_string(),
                    size_bytes: artifact.size_bytes,
                    size_human,
                    status: "deleted".to_string(),
                });
            }
            Err(e) => {
                // Locked or in-use files must not abort the remaining cleanup.
                errors.push(format!(
                    "{}: {}",
                    crate::paths::display_path(&artifact.path),
                    e
                ));
            }
        }
    }

    CleanResult {
        total_freed_bytes: total_freed,
        total_freed_human: format_size(total_freed, DECIMAL),
        artifacts: cleaned,
        errors,
    }
}
