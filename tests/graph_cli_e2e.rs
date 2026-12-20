//! End-to-end tests for the Packreap `graph` and `mcp` commands: one-shot CLI
//! queries without a daemon, and a real daemon + MCP stdio bridge + watcher.

mod support;

use std::future::Future;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use packreap_graph_core::{FileRecord, Symbol};
use packreap_graph_daemon::{DaemonClient, DaemonStatus, Request};
use serde_json::{json, Value};
use support::{fixture_repo, run_cli, stderr, stdout, unique_socket, write_file};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::time::{sleep, timeout, Instant};

struct DaemonProcess {
    child: Child,
    socket: String,
}

impl DaemonProcess {
    fn spawn(root: &Path, socket: &str, extra_args: &[&str]) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_packreap"))
            .arg("graph")
            .arg("--root")
            .arg(root)
            .arg("--socket")
            .arg(socket)
            .arg("serve")
            .args(extra_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn daemon process");
        Self {
            child,
            socket: socket.to_string(),
        }
    }

    async fn wait_ready(&mut self) {
        let client =
            DaemonClient::new(self.socket.clone()).with_timeout(Duration::from_millis(500));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match client.call(&Request::Ping).await {
                Ok(_) => return,
                Err(error) => {
                    if let Some(status) = self.child.try_wait().expect("daemon try_wait") {
                        panic!("daemon exited before becoming ready: {status}");
                    }
                    assert!(
                        Instant::now() < deadline,
                        "daemon did not become ready: {error}"
                    );
                    sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    async fn wait_for_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait().expect("daemon try_wait") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not exit after shutdown"
            );
            sleep(Duration::from_millis(25)).await;
        }
    }
}

impl Drop for DaemonProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct McpProcess {
    child: tokio::process::Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl McpProcess {
    fn spawn(root: &Path, socket: &str) -> Self {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_packreap"))
            .arg("mcp")
            .arg("--root")
            .arg(root)
            .arg("--socket")
            .arg(socket)
            .arg("--no-fallback")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn MCP process");
        let stdin = child.stdin.take().expect("MCP stdin");
        let stdout = child.stdout.take().expect("MCP stdout");
        Self {
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
        }
    }

    async fn send(&mut self, message: &Value) {
        let mut line = serde_json::to_string(message).expect("serialize MCP message");
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .expect("write MCP message");
        self.stdin.flush().await.expect("flush MCP message");
    }

    async fn recv(&mut self) -> Value {
        let line = timeout(Duration::from_secs(20), self.lines.next_line())
            .await
            .expect("MCP response timeout")
            .expect("read MCP response")
            .expect("MCP response line");
        serde_json::from_str(&line).expect("MCP response JSON")
    }

    async fn close(self) {
        let Self {
            mut child,
            stdin,
            lines,
        } = self;
        drop(stdin);
        drop(lines);
        let status = timeout(Duration::from_secs(15), child.wait())
            .await
            .expect("MCP exit timeout")
            .expect("MCP wait");
        assert!(status.success(), "MCP process exited with {status}");
    }
}

async fn wait_until<F, Fut>(label: &str, mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if predicate().await {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {label}");
        sleep(Duration::from_millis(75)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_one_shot_commands_work_without_a_daemon() {
    let (_dir, root) = fixture_repo();
    let socket = unique_socket("cli-offline");

    // Status and shutdown report the missing daemon without failing.
    let output = run_cli(&root, &socket, &["status"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).is_empty());
    assert!(stderr(&output).contains("not running"));

    let output = run_cli(&root, &socket, &["shutdown"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("not running"));

    // Search with JSON output.
    let output = run_cli(&root, &socket, &["search", "greet", "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let hits: Vec<Symbol> = serde_json::from_slice(&output.stdout).expect("search JSON");
    assert!(hits
        .iter()
        .any(|symbol| symbol.name == "greet" && symbol.file_path == "src/lib.rs"));

    // Search text output with kind and limit.
    let output = run_cli(
        &root,
        &socket,
        &["search", "", "--kind", "function", "--limit", "2"],
    );
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("2 indexed symbol(s)"));

    // Context text and JSON.
    let output = run_cli(&root, &socket, &["context", "greet"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("<context symbol=\"greet\""));
    assert!(text.contains("pub fn greet(name: &str) -> String"));
    assert!(text.contains("run_all"));

    let output = run_cli(&root, &socket, &["context", "greet", "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let context: Value = serde_json::from_slice(&output.stdout).expect("context JSON");
    assert_eq!(context["symbol"]["qualified_name"], "greet");
    assert_eq!(context["depth"], 1);

    // Skeleton text.
    let output = run_cli(&root, &socket, &["skeleton", "src/lib.rs"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("# src/lib.rs — rust"));
    assert!(!text.contains("util::format_name(name)"));

    // Impact JSON and text.
    let output = run_cli(
        &root,
        &socket,
        &["impact", "format_name", "--depth", "2", "--json"],
    );
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let impact: Value = serde_json::from_slice(&output.stdout).expect("impact JSON");
    let affected: Vec<&str> = impact["symbols"]
        .as_array()
        .expect("impacted symbols")
        .iter()
        .filter_map(|entry| entry["symbol"]["qualified_name"].as_str())
        .collect();
    assert!(affected.contains(&"run_all"));

    let output = run_cli(&root, &socket, &["impact", "format_name"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("<impact symbol=\"format_name\""));

    // Files listing excludes skipped and hidden directories.
    let output = run_cli(&root, &socket, &["files"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("src/lib.rs"));
    assert!(text.contains("rust"));
    assert!(!text.contains("target/generated.rs"));
    assert!(!text.contains(".hidden/secret.rs"));

    let output = run_cli(&root, &socket, &["files", "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let files: Vec<FileRecord> = serde_json::from_slice(&output.stdout).expect("files JSON");
    assert_eq!(files.len(), 6);

    // Incremental full scan and single-file reindex through the one-shot index.
    let output = run_cli(&root, &socket, &["index", "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let stats: Value = serde_json::from_slice(&output.stdout).expect("index JSON");
    assert_eq!(stats["files_indexed"], 0);
    assert!(stats["files_unchanged"].as_u64().expect("unchanged") >= 6);

    let output = run_cli(&root, &socket, &["index", "--file", "src/lib.rs"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("unchanged"));

    // A missing file is ignored without touching the graph.
    let output = run_cli(&root, &socket, &["index", "--file", "src/new.rs", "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let ignored: Value = serde_json::from_slice(&output.stdout).expect("index JSON");
    assert_eq!(ignored["status"], "ignored");

    // Domain errors surface as a non-zero exit with a readable message.
    let output = run_cli(&root, &socket, &["context", "no_such_symbol_xyz"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("symbol_not_found"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn binary_daemon_mcp_bridge_and_watcher_end_to_end() {
    let (_dir, root) = fixture_repo();
    let socket = unique_socket("e2e");
    let mut daemon = DaemonProcess::spawn(&root, &socket, &[]);
    daemon.wait_ready().await;

    // The CLI status command talks to the live daemon.
    let output = run_cli(&root, &socket, &["status", "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let status: DaemonStatus = serde_json::from_slice(&output.stdout).expect("status JSON");
    assert_eq!(status.socket, socket);
    assert!(status.watcher_active);
    assert_eq!(status.stats.files, 6);
    assert!(Path::new(&status.root).ends_with("repo"));

    let output = run_cli(&root, &socket, &["files", "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let files: Vec<FileRecord> = serde_json::from_slice(&output.stdout).expect("files JSON");
    assert_eq!(files.len(), 6);

    // The MCP stdio bridge reaches the same daemon.
    let mut mcp = McpProcess::spawn(&root, &socket);
    mcp.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "packreap-e2e", "version": "0" }
        }
    }))
    .await;
    let initialize = mcp.recv().await;
    assert_eq!(initialize["id"], 1);
    assert_eq!(initialize["result"]["serverInfo"]["name"], "packreap");
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await;

    mcp.send(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "assemble_context",
            "arguments": { "symbol": "greet" }
        }
    }))
    .await;
    let context = mcp.recv().await;
    assert_eq!(context["id"], 2);
    assert_eq!(context["result"]["isError"], false);
    let context_text = context["result"]["content"][0]["text"]
        .as_str()
        .expect("context text");
    assert!(context_text.contains("<context symbol=\"greet\""));
    assert!(context_text.contains("pub fn greet(name: &str) -> String"));

    mcp.send(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "index_status", "arguments": {} }
    }))
    .await;
    let status_tool = mcp.recv().await;
    assert_eq!(status_tool["id"], 3);
    assert_eq!(status_tool["result"]["isError"], false);
    let structured = &status_tool["result"]["structuredContent"];
    assert_eq!(structured["socket"], socket);
    assert_eq!(structured["watcher_active"], true);
    assert_eq!(structured["stats"]["files"], 6);

    mcp.send(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "resources/read",
        "params": { "uri": "packreap://files" }
    }))
    .await;
    let files_resource = mcp.recv().await;
    let files_text = files_resource["result"]["contents"][0]["text"]
        .as_str()
        .expect("files resource text");
    let records: Vec<FileRecord> = serde_json::from_str(files_text).expect("files resource JSON");
    assert_eq!(records.len(), 6);
    assert!(!records
        .iter()
        .any(|record| record.path == "target/generated.rs"));

    // The daemon watcher picks up a newly created source file.
    let client = DaemonClient::new(socket.clone()).with_timeout(Duration::from_secs(5));
    write_file(
        &root,
        "src/watched.rs",
        "pub fn watched_from_disk() -> i32 { 42 }\n",
    );
    wait_until("watched symbol indexed", || async {
        let value = client
            .call(&Request::SearchSymbols {
                query: "watched_from_disk".to_string(),
                kind: None,
                limit: None,
            })
            .await
            .expect("search watched symbol");
        let symbols: Vec<Symbol> = serde_json::from_value(value).expect("symbols");
        symbols
            .iter()
            .any(|symbol| symbol.qualified_name == "watched_from_disk")
    })
    .await;

    // The MCP bridge observes the watcher update (proving cache invalidation
    // and IPC freshness, not a stale in-process fallback).
    mcp.send(&json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "search_symbols",
            "arguments": { "query": "watched_from_disk" }
        }
    }))
    .await;
    let watched = mcp.recv().await;
    assert_eq!(watched["id"], 5);
    assert_eq!(watched["result"]["isError"], false);
    assert!(watched["result"]["content"][0]["text"]
        .as_str()
        .expect("watched text")
        .contains("src/watched.rs"));

    // Renaming the symbol on disk replaces the old graph entry.
    std::fs::write(
        root.join("src/watched.rs"),
        "pub fn watched_renamed() -> i32 { 43 }\n",
    )
    .expect("rewrite watched file");
    wait_until("renamed symbol indexed", || async {
        let new = client
            .call(&Request::SearchSymbols {
                query: "watched_renamed".to_string(),
                kind: None,
                limit: None,
            })
            .await
            .expect("search renamed symbol");
        let old = client
            .call(&Request::SearchSymbols {
                query: "watched_from_disk".to_string(),
                kind: None,
                limit: None,
            })
            .await
            .expect("search old symbol");
        let new_symbols: Vec<Symbol> = serde_json::from_value(new).expect("new symbols");
        let old_symbols: Vec<Symbol> = serde_json::from_value(old).expect("old symbols");
        new_symbols
            .iter()
            .any(|symbol| symbol.qualified_name == "watched_renamed")
            && old_symbols.is_empty()
    })
    .await;

    mcp.close().await;

    // The CLI shutdown command stops the daemon gracefully.
    let output = run_cli(&root, &socket, &["shutdown"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("shutdown requested"));
    let status = daemon.wait_for_exit().await;
    assert!(status.success(), "daemon exit status: {status}");

    // Once the process is gone, the endpoint is unreachable.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let error = DaemonClient::new(socket.clone())
            .with_timeout(Duration::from_millis(500))
            .call(&Request::Ping)
            .await
            .expect_err("daemon endpoint should be gone");
        if error.is_unavailable() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "daemon endpoint still reachable: {error}"
        );
        sleep(Duration::from_millis(50)).await;
    }

    let output = run_cli(&root, &socket, &["status"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("not running"));
}
