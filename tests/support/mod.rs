//! Shared fixtures and helpers for Packreap Graph integration tests.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const RUST_LIB: &str = r#"pub mod util;

/// Greets a user.
pub fn greet(name: &str) -> String {
    util::format_name(name)
}

/// Runs the greeting flow.
pub fn run_all() -> String {
    greet("world")
}

/// Runtime configuration.
pub struct Config {
    pub retries: usize,
}
"#;

pub const RUST_UTIL: &str = r#"/// Format a name for display.
pub fn format_name(name: &str) -> String {
    format!("hello {name}")
}
"#;

pub const TS_APP: &str = r#"import { helper } from "./util";

export function entry(): string {
    return helper();
}
"#;

pub const TS_UTIL: &str = r#"export function helper(): string {
    return "ok";
}
"#;

pub const PY_APP: &str = r#"from util import helper


def py_entry() -> str:
    return helper()
"#;

pub const PY_UTIL: &str = r#"def helper() -> str:
    return "ok"
"#;

/// Write a project-relative file, creating parent directories.
pub fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture directory");
    }
    std::fs::write(path, content).expect("write fixture file");
}

/// Build a small multi-language repository used by the tests.
///
/// Six supported source files are indexed; `target/`, `.hidden/`, and a
/// Markdown file must be ignored by the indexer.
pub fn fixture_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    write_file(&root, "src/lib.rs", RUST_LIB);
    write_file(&root, "src/util.rs", RUST_UTIL);
    write_file(&root, "web/app.ts", TS_APP);
    write_file(&root, "web/util.ts", TS_UTIL);
    write_file(&root, "py/app.py", PY_APP);
    write_file(&root, "py/util.py", PY_UTIL);
    write_file(
        &root,
        "target/generated.rs",
        "pub fn ignored_symbol() -> i32 { 0 }\n",
    );
    write_file(
        &root,
        ".hidden/secret.rs",
        "pub fn hidden_symbol() -> i32 { 0 }\n",
    );
    write_file(&root, "README.md", "# fixture\n");
    (dir, root)
}

/// Unique namespaced local-socket endpoint for one test.
pub fn unique_socket(tag: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    format!(
        "packreap-test-{tag}-{}-{nanos}-{sequence}",
        std::process::id()
    )
}

/// Run the compiled `packreap` binary with `graph --root ... --socket ...` flags.
pub fn run_cli(root: &Path, socket: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_packreap"))
        .arg("graph")
        .arg("--root")
        .arg(root)
        .arg("--socket")
        .arg(socket)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run packreap binary")
}

/// Captured standard output as lossy UTF-8.
pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Captured standard error as lossy UTF-8.
pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
