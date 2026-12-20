//! Pre-flight repository audit used by `packreap check` and the desktop Check tab.
//!
//! The audit streams source files through the same filters as `pack`, counts
//! heuristic tokens, and locates secret-like values by rule and line without
//! ever copying or displaying the matched secret. It also reports build
//! artifacts that `clean` can reclaim.

use std::io::Read;
use std::path::Path;
use std::time::Instant;

use anyhow::Result;
use humansize::{format_size, DECIMAL};
use rayon::prelude::*;
use serde::Serialize;

use crate::compressor::tokenizer;
use crate::paths::display_path;
use crate::scanner::artifacts;
use crate::scanner::filter::relative_slash_path;
use crate::scanner::source::{self, DEFAULT_MAX_FILE_BYTES};
use crate::security::redact::Redactor;

/// Overall readiness of a repository for sharing with an AI assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    /// No secrets, artifacts, or oversized files were found.
    Ready,
    /// No secrets were found, but cleanup or size warnings remain.
    Review,
    /// At least one secret-like value was detected.
    Blocked,
}

impl CheckStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Review => "review",
            Self::Blocked => "blocked",
        }
    }
}

/// One secret match location; the matched value is intentionally omitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretLocation {
    pub rule: String,
    pub line: u32,
}

/// Secret findings for a single source file.
#[derive(Debug, Clone, Serialize)]
pub struct FileSecrets {
    pub path: String,
    pub count: usize,
    pub rules: Vec<String>,
    pub hits: Vec<SecretLocation>,
}

/// Reclaimable artifact discovered during the audit.
#[derive(Debug, Clone, Serialize)]
pub struct ArtifactFinding {
    pub path: String,
    pub kind: String,
    pub size_bytes: u64,
    pub size_human: String,
}

/// Inputs controlling a `check` run.
#[derive(Debug, Clone)]
pub struct CheckOptions {
    pub max_file_bytes: u64,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            include: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

/// Result of auditing a repository.
#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub root: String,
    pub status: CheckStatus,
    pub files_scanned: usize,
    pub input_bytes: u64,
    pub input_tokens: usize,
    pub secret_count: usize,
    pub secret_files: Vec<FileSecrets>,
    pub secret_types: Vec<String>,
    pub artifact_count: usize,
    pub artifact_bytes: u64,
    pub artifact_bytes_human: String,
    pub artifacts: Vec<ArtifactFinding>,
    pub skipped_binary: usize,
    pub skipped_lockfile: usize,
    pub skipped_minified: usize,
    pub skipped_oversized: usize,
    pub skipped_excluded: usize,
    pub skipped_unreadable: usize,
    pub duration_ms: f64,
}

struct FileAudit {
    tokens: usize,
    secrets: Option<FileSecrets>,
}

/// Audit `root` without modifying any files.
pub fn run_check(root: &Path, opts: &CheckOptions) -> Result<CheckReport> {
    let started = Instant::now();
    let scan = source::scan_source_with_options(
        root,
        &source::ScanOptions {
            max_file_bytes: opts.max_file_bytes,
            include: opts.include.clone(),
            exclude: opts.exclude.clone(),
            skip_paths: Vec::new(),
        },
    )?;

    let mut files = scan.files;
    files.sort_by(|a, b| a.path.cmp(&b.path));

    let redactor = Redactor::new();
    let audits: Vec<FileAudit> = files
        .par_iter()
        .map(|file| {
            let Some(text) = read_text_limited(&file.path, opts.max_file_bytes) else {
                return FileAudit {
                    tokens: 0,
                    secrets: None,
                };
            };
            let tokens = tokenizer::estimate_tokens(&text);
            let hits = redactor.hits(&text);
            if hits.is_empty() {
                return FileAudit {
                    tokens,
                    secrets: None,
                };
            }

            let mut rules: Vec<String> = Vec::new();
            let mut locations: Vec<SecretLocation> = Vec::with_capacity(hits.len());
            for hit in hits {
                let rule = hit.rule.to_string();
                if !rules.contains(&rule) {
                    rules.push(rule.clone());
                }
                locations.push(SecretLocation {
                    rule,
                    line: hit.line,
                });
            }
            FileAudit {
                tokens,
                secrets: Some(FileSecrets {
                    path: relative_slash_path(&file.path, root),
                    count: locations.len(),
                    rules,
                    hits: locations,
                }),
            }
        })
        .collect();

    let mut input_tokens = 0usize;
    let mut secret_files: Vec<FileSecrets> = Vec::new();
    let mut secret_count = 0usize;
    let mut secret_types: Vec<String> = Vec::new();
    for audit in audits {
        input_tokens = input_tokens.saturating_add(audit.tokens);
        if let Some(file_secrets) = audit.secrets {
            secret_count += file_secrets.count;
            for rule in &file_secrets.rules {
                if !secret_types.contains(rule) {
                    secret_types.push(rule.clone());
                }
            }
            secret_files.push(file_secrets);
        }
    }

    let mut artifact_findings: Vec<ArtifactFinding> =
        artifacts::scan_artifacts_with_excludes(root, &[])
            .unwrap_or_default()
            .into_iter()
            .map(|artifact| ArtifactFinding {
                path: display_path(&artifact.path),
                kind: artifact.kind.to_string(),
                size_bytes: artifact.size_bytes,
                size_human: format_size(artifact.size_bytes, DECIMAL),
            })
            .collect();
    artifact_findings.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.path.cmp(&b.path))
    });
    let artifact_count = artifact_findings.len();
    let artifact_bytes: u64 = artifact_findings
        .iter()
        .map(|artifact| artifact.size_bytes)
        .sum();

    let status = if secret_count > 0 {
        CheckStatus::Blocked
    } else if artifact_count > 0 || scan.stats.skipped_oversized > 0 {
        CheckStatus::Review
    } else {
        CheckStatus::Ready
    };

    let duration_ms = (started.elapsed().as_secs_f64() * 1_000_000.0).round() / 1000.0;

    Ok(CheckReport {
        root: display_path(root),
        status,
        files_scanned: files.len(),
        input_bytes: files.iter().map(|file| file.size).sum(),
        input_tokens,
        secret_count,
        secret_files,
        secret_types,
        artifact_count,
        artifact_bytes,
        artifact_bytes_human: format_size(artifact_bytes, DECIMAL),
        artifacts: artifact_findings,
        skipped_binary: scan.stats.skipped_binary,
        skipped_lockfile: scan.stats.skipped_lockfile,
        skipped_minified: scan.stats.skipped_minified,
        skipped_oversized: scan.stats.skipped_oversized,
        skipped_excluded: scan.stats.skipped_excluded,
        skipped_unreadable: scan.stats.skipped_unreadable,
        duration_ms,
    })
}

fn read_text_limited(path: &Path, max_file_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_file_bytes {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let capacity = usize::try_from(meta.len()).unwrap_or(0);
    let mut text = String::with_capacity(capacity);
    file.take(max_file_bytes.saturating_add(1))
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > max_file_bytes {
        None
    } else {
        Some(text)
    }
}
