use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use ignore::WalkBuilder;

use super::filter::{relative_slash_path, GlobMatcher};

/// Canonical artifact directory names handled by `packreap`.
pub const ARTIFACT_NAMES: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "venv",
    ".next",
    "dist",
    "build",
    "__pycache__",
    ".gradle",
];

const LOCKFILES: &[&str] = &[
    "package-lock.json",
    "Cargo.lock",
    "yarn.lock",
    "pnpm-lock.yaml",
    "poetry.lock",
    "uv.lock",
];

const BINARY_EXTENSIONS: &[&str] = &[
    "7z", "avi", "bin", "class", "db", "dll", "dylib", "exe", "gif", "gz", "ico", "jar", "jpeg",
    "jpg", "mov", "mp3", "mp4", "pdf", "png", "rar", "so", "sqlite", "tgz", "ttf", "webm", "webp",
    "woff", "woff2", "zip",
];

/// Default per-file read cap: large enough for normal source files, small
/// enough to keep peak memory bounded on a 4 GB machine.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub max_file_bytes: u64,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub skip_paths: Vec<PathBuf>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            include: Vec::new(),
            exclude: Vec::new(),
            skip_paths: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ScanStats {
    pub skipped_binary: usize,
    pub skipped_lockfile: usize,
    pub skipped_minified: usize,
    pub skipped_oversized: usize,
    pub skipped_excluded: usize,
    pub skipped_output: usize,
    pub skipped_unreadable: usize,
}

#[derive(Debug, Default)]
pub struct SourceScan {
    pub files: Vec<SourceFile>,
    pub stats: ScanStats,
}

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub path: PathBuf,
    pub size: u64,
}

/// Check project context for an artifact candidate directory.
/// Generic names (`target/`, `build/`, `dist/`) must sit next to a plausible
/// project manifest; unambiguous names (`node_modules`, `.venv`, ...) are
/// always accepted.
pub fn verify_artifact_identity(dir: &Path, kind: &str) -> bool {
    match kind {
        "node_modules" | ".venv" | "venv" | "__pycache__" | ".gradle" | ".next" => true,
        "target" => sibling_is_file(dir, "Cargo.toml"),
        "build" | "dist" => {
            sibling_is_file(dir, "package.json")
                || sibling_is_file(dir, "pyproject.toml")
                || sibling_is_file(dir, "CMakeLists.txt")
        }
        _ => false,
    }
}

fn sibling_is_file(dir: &Path, name: &str) -> bool {
    match dir.parent() {
        Some(parent) => parent.join(name).is_file(),
        None => false,
    }
}

fn is_lockfile(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(|s| LOCKFILES.contains(&s))
        .unwrap_or(false)
}

fn is_minified(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.ends_with(".min.js") || s.ends_with(".min.css"))
        .unwrap_or(false)
}

fn has_binary_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| BINARY_EXTENSIONS.contains(&s.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_binary(path: &Path) -> bool {
    if has_binary_extension(path) {
        return true;
    }

    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return true, // unreadable → treat as skip
    };
    let mut buf = [0u8; 1024];
    let n = match file.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return true,
    };
    buf[..n].contains(&0)
}

/// Parallel `.gitignore`-aware source walker with filtering and skip stats.
pub fn scan_source_with_options(root: &Path, opts: &ScanOptions) -> Result<SourceScan> {
    let include = Arc::new(GlobMatcher::new(&opts.include)?);
    let exclude = Arc::new(GlobMatcher::new(&opts.exclude)?);
    let skip_paths = Arc::new(opts.skip_paths.clone());
    let max_file_bytes = opts.max_file_bytes;

    let results: Mutex<Vec<SourceFile>> = Mutex::new(Vec::new());
    let stats: Mutex<ScanStats> = Mutex::new(ScanStats::default());
    let root_buf = root.to_path_buf();

    let exclude_for_filter = Arc::clone(&exclude);
    let root_for_filter = root_buf.clone();
    let mut builder = WalkBuilder::new(root);
    builder.standard_filters(true).filter_entry(move |entry| {
        if matches!(entry.file_name().to_str(), Some(".git" | ".packreap")) {
            return false;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if !is_dir || entry.path() == root_for_filter {
            return true;
        }

        let rel = relative_slash_path(entry.path(), &root_for_filter);
        let name = entry.file_name().to_string_lossy();
        if exclude_for_filter
            .as_ref()
            .as_ref()
            .is_some_and(|matcher| matcher.is_match(&rel, &name))
        {
            return false;
        }

        if let Some(name) = entry.file_name().to_str() {
            if ARTIFACT_NAMES.contains(&name) && verify_artifact_identity(entry.path(), name) {
                return false;
            }
        }
        true
    });

    builder.build_parallel().run(|| {
        let include = Arc::clone(&include);
        let exclude = Arc::clone(&exclude);
        let skip_paths = Arc::clone(&skip_paths);
        let results = &results;
        let stats = &stats;
        let root = &root_buf;

        Box::new(move |result| {
            let entry = match result {
                Ok(e) => e,
                Err(_) => return ignore::WalkState::Continue,
            };
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return ignore::WalkState::Continue;
            }

            let path = entry.path();
            let rel = relative_slash_path(path, root);
            let name = entry.file_name().to_string_lossy();

            if skip_paths.iter().any(|skip| skip == path) {
                stats.lock().expect("scan stats poisoned").skipped_output += 1;
                return ignore::WalkState::Continue;
            }
            if let Some(matcher) = include.as_ref() {
                if !matcher.is_match(&rel, &name) {
                    stats.lock().expect("scan stats poisoned").skipped_excluded += 1;
                    return ignore::WalkState::Continue;
                }
            }
            if let Some(matcher) = exclude.as_ref() {
                if matcher.is_match(&rel, &name) {
                    stats.lock().expect("scan stats poisoned").skipped_excluded += 1;
                    return ignore::WalkState::Continue;
                }
            }
            if is_lockfile(path) {
                stats.lock().expect("scan stats poisoned").skipped_lockfile += 1;
                return ignore::WalkState::Continue;
            }
            if is_minified(path) {
                stats.lock().expect("scan stats poisoned").skipped_minified += 1;
                return ignore::WalkState::Continue;
            }

            let size = match entry.metadata() {
                Ok(meta) => meta.len(),
                Err(_) => {
                    stats
                        .lock()
                        .expect("scan stats poisoned")
                        .skipped_unreadable += 1;
                    return ignore::WalkState::Continue;
                }
            };
            if size > max_file_bytes {
                stats.lock().expect("scan stats poisoned").skipped_oversized += 1;
                return ignore::WalkState::Continue;
            }
            if size > 0 && is_binary(path) {
                stats.lock().expect("scan stats poisoned").skipped_binary += 1;
                return ignore::WalkState::Continue;
            }

            results
                .lock()
                .expect("source collector poisoned")
                .push(SourceFile {
                    path: path.to_path_buf(),
                    size,
                });
            ignore::WalkState::Continue
        })
    });

    let files = results.into_inner().expect("source collector poisoned");
    let stats = stats.into_inner().expect("scan stats poisoned");
    Ok(SourceScan { files, stats })
}

/// Compatibility wrapper for callers that only need the file list.
pub fn scan_source(root: &Path) -> Vec<SourceFile> {
    scan_source_with_options(root, &ScanOptions::default())
        .map(|scan| scan.files)
        .unwrap_or_default()
}
