use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ignore::WalkBuilder;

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

pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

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

fn is_binary(path: &Path) -> bool {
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

/// Parallel `.gitignore`-aware source walker.
/// Skips lockfiles, minified bundles, binaries, artifact dirs, and `.git`.
pub fn scan_source(root: &Path) -> Vec<SourceFile> {
    let results: Mutex<Vec<SourceFile>> = Mutex::new(Vec::new());

    let mut builder = WalkBuilder::new(root);
    builder.standard_filters(true).filter_entry(|entry| {
        if entry.file_name() == std::ffi::OsStr::new(".git") {
            return false;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            if let Some(name) = entry.file_name().to_str() {
                if ARTIFACT_NAMES.contains(&name) && verify_artifact_identity(entry.path(), name) {
                    return false;
                }
            }
        }
        true
    });

    builder.build_parallel().run(|| {
        Box::new(|result| {
            let entry = match result {
                Ok(e) => e,
                Err(_) => return ignore::WalkState::Continue,
            };
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            if is_lockfile(path) || is_minified(path) {
                return ignore::WalkState::Continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if size > MAX_FILE_BYTES {
                return ignore::WalkState::Continue;
            }
            if size > 0 && is_binary(path) {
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

    results.into_inner().expect("source collector poisoned")
}
