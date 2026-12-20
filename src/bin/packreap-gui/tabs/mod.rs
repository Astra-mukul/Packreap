pub mod check;
pub mod clean;
pub mod graph;
pub mod pack;

use std::path::{Path, PathBuf};

use packreap::paths::display_path;

/// Initial source folder shown by tabs that start from the process directory.
pub(crate) fn initial_root_input() -> String {
    std::env::current_dir()
        .map(|dir| display_path(&dir.canonicalize().unwrap_or(dir)))
        .unwrap_or_default()
}

/// Validate a folder input and return its canonical path.
pub(crate) fn validate_root(input: &str) -> Result<PathBuf, String> {
    if input.is_empty() {
        return Err("Choose a source folder first.".to_string());
    }
    let path = Path::new(input);
    if !path.exists() {
        return Err(format!("Source folder does not exist: {input}"));
    }
    if !path.is_dir() {
        return Err(format!("Source path is not a folder: {input}"));
    }
    path.canonicalize()
        .map_err(|error| format!("Could not open {input}: {error}"))
}

/// Split comma, semicolon, or newline separated globs into trimmed entries.
pub(crate) fn parse_globs(input: &str) -> Vec<String> {
    input
        .split([',', ';', '\n', '\r'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Folder name for compact labels, falling back to the trimmed path.
pub(crate) fn folder_label(input: &str) -> String {
    Path::new(input.trim())
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "repository".to_string())
}

/// Accept a dropped file or folder and return its directory.
pub(crate) fn dropped_directory(path: &Path) -> Option<PathBuf> {
    if path.is_dir() {
        Some(path.to_path_buf())
    } else if path.is_file() {
        path.parent().map(Path::to_path_buf)
    } else {
        None
    }
}
