//! End-to-end tests for `packreap check` and the redaction scan helpers.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use packreap::check::{run_check, CheckOptions, CheckStatus};
use packreap::security::redact::Redactor;
use serde_json::Value;
use tempfile::tempdir;

const FAKE_OPENAI_KEY: &str = "sk-abcdefghijklmnopqrstuvwxyz012345";
const FAKE_ENV_SECRET: &str = "supersecret123";

fn run_check_cli(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_packreap"))
        .arg("check")
        .arg(root)
        .args(args)
        .output()
        .expect("run packreap check")
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture dir");
    }
    fs::write(path, content).expect("write fixture");
}

fn blocked_repo() -> tempfile::TempDir {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    write(
        &root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    );
    write(
        &root.join("src/main.rs"),
        &format!("const LEAK: &str = \"{FAKE_OPENAI_KEY}\";\nAPI_KEY={FAKE_ENV_SECRET}\n"),
    );
    write(&root.join("target/debug/blob.bin"), "artifact bytes");
    dir
}

fn review_repo() -> tempfile::TempDir {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    write(
        &root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    );
    write(&root.join("src/main.rs"), "fn main() {}\n");
    write(&root.join("target/debug/blob.bin"), "artifact bytes");
    dir
}

fn ready_repo() -> tempfile::TempDir {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    write(
        &root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    );
    write(&root.join("src/main.rs"), "fn main() {}\n");
    dir
}

#[test]
fn check_json_reports_findings_without_leaking_values() {
    let dir = blocked_repo();
    let output = run_check_cli(dir.path(), &["--json"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert!(!stdout.contains(FAKE_OPENAI_KEY), "secret value leaked");
    assert!(!stdout.contains(FAKE_ENV_SECRET), "secret value leaked");

    let report: Value = serde_json::from_str(&stdout).expect("valid JSON report");
    assert_eq!(report["status"], "blocked");
    assert_eq!(report["secret_count"], 2);
    assert_eq!(report["secret_files"][0]["path"], "src/main.rs");
    assert_eq!(report["artifact_count"], 1);
    assert!(report["artifacts"][0]["path"]
        .as_str()
        .expect("artifact path")
        .replace('\\', "/")
        .ends_with("target"));
    let hits = report["secret_files"][0]["hits"]
        .as_array()
        .expect("hits array");
    let openai = hits
        .iter()
        .find(|hit| hit["rule"] == "OPENAI_OR_STRIPE_KEY")
        .expect("openai hit");
    assert_eq!(openai["line"], 1);
    let env = hits
        .iter()
        .find(|hit| hit["rule"] == "ENV_SECRET")
        .expect("env hit");
    assert_eq!(env["line"], 2);
}

#[test]
fn check_human_output_and_failure_flags() {
    let dir = blocked_repo();
    let output = run_check_cli(dir.path(), &[]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("BLOCKED"));
    assert!(stdout.contains("src/main.rs:1"));
    assert!(stdout.contains("src/main.rs:2"));
    assert!(stdout.contains("OPENAI_OR_STRIPE_KEY"));
    assert!(!stdout.contains(FAKE_OPENAI_KEY));
    assert!(!stdout.contains(FAKE_ENV_SECRET));

    let failed = run_check_cli(dir.path(), &["--fail-on-secrets"]);
    assert_eq!(failed.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("2 secret(s) detected"));

    let strict = run_check_cli(dir.path(), &["--strict"]);
    assert_eq!(strict.status.code(), Some(1));
}

#[test]
fn check_review_and_ready_strict_modes() {
    let review = review_repo();
    let output = run_check_cli(review.path(), &["--json"]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).expect("report");
    assert_eq!(report["status"], "review");
    assert_eq!(report["secret_count"], 0);
    assert_eq!(report["artifact_count"], 1);

    let strict = run_check_cli(review.path(), &["--strict"]);
    assert_eq!(strict.status.code(), Some(1));

    let ready = ready_repo();
    let output = run_check_cli(ready.path(), &["--strict"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value =
        serde_json::from_slice(&run_check_cli(ready.path(), &["--json"]).stdout).expect("report");
    assert_eq!(report["status"], "ready");
    assert_eq!(report["files_scanned"], 2);
}

#[test]
fn check_respects_exclude_globs_and_size_limit() {
    let dir = blocked_repo();
    let report = run_check(
        dir.path(),
        &CheckOptions {
            exclude: vec!["src/**".to_string()],
            ..CheckOptions::default()
        },
    )
    .expect("check succeeds");
    assert_eq!(report.status, CheckStatus::Review);
    assert_eq!(report.secret_count, 0);
    assert_eq!(report.files_scanned, 1);

    let report = run_check(
        dir.path(),
        &CheckOptions {
            max_file_bytes: 8,
            ..CheckOptions::default()
        },
    )
    .expect("check succeeds");
    assert_eq!(report.secret_count, 0);
    assert!(report.skipped_oversized >= 2);
}

#[test]
fn redactor_scan_and_hits_match_redaction_counts() {
    let redactor = Redactor::new();
    let input = format!("safe line\nlet key = \"{FAKE_OPENAI_KEY}\";\nAPI_KEY={FAKE_ENV_SECRET}\n");
    let scan = redactor.scan(&input);
    let redacted = redactor.redact(&input);
    assert_eq!(scan.count, redacted.count);
    assert_eq!(scan.count, 2);
    assert_eq!(scan.types.len(), 2);

    let hits = redactor.hits(&input);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].line, 2);
    assert_eq!(hits[0].rule, "OPENAI_OR_STRIPE_KEY");
    assert_eq!(hits[1].line, 3);
    assert_eq!(hits[1].rule, "ENV_SECRET");
    assert!(redactor.hits("nothing to see\n").is_empty());
}
