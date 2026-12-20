//! End-to-end tests for daemon state handling, IPC, and filesystem watching.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use interprocess::local_socket::{
    GenericNamespaced,
    tokio::{Stream, prelude::*},
};
use packreap_graph_core::{
    ContextResult, FileIndexStatus, FileRecord, ImpactResult, IndexStats, SkeletonResult, Symbol,
    SymbolKind,
};
use packreap_graph_daemon::{
    DaemonClient, DaemonConfig, DaemonError, DaemonState, DaemonStatus, Request, Response,
    ShutdownHandle, bind_listener, serve_listener, start_watcher,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::time::{sleep, timeout};

const RUST_LIB: &str = r#"pub mod util;

/// Greets a user.
pub fn greet(name: &str) -> String {
    util::format_name(name)
}

/// Runs the greeting flow.
pub fn run_all() -> String {
    greet("world")
}
"#;

const RUST_UTIL: &str = r#"/// Format a name for display.
pub fn format_name(name: &str) -> String {
    format!("hello {name}")
}
"#;

const TS_APP: &str = r#"import { helper } from "./util";

export function entry(): string {
    return helper();
}
"#;

const TS_UTIL: &str = r#"export function helper(): string {
    return "ok";
}
"#;

const DUP_A: &str = "pub fn shared() -> i32 { 1 }\n";
const DUP_B: &str = "pub fn shared() -> i32 { 2 }\n";

fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(path, content).expect("write fixture file");
}

fn fixture_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    write_file(&root, "src/lib.rs", RUST_LIB);
    write_file(&root, "src/util.rs", RUST_UTIL);
    write_file(&root, "src/a.rs", DUP_A);
    write_file(&root, "src/b.rs", DUP_B);
    write_file(&root, "web/app.ts", TS_APP);
    write_file(&root, "web/util.ts", TS_UTIL);
    write_file(&root, "target/generated.rs", "pub fn ignored_symbol() {}\n");
    write_file(&root, ".hidden/secret.rs", "pub fn hidden_symbol() {}\n");
    (dir, root)
}

fn unique_socket(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    format!("packreap-test-{tag}-{:x}", nanos)
}

fn decode<T: DeserializeOwned>(response: Response) -> T {
    let value = response.into_result().expect("request should succeed");
    serde_json::from_value(value).expect("response payload should decode")
}

fn decode_err(response: Response) -> packreap_graph_daemon::ProtocolError {
    assert!(!response.ok, "expected an error response");
    response
        .into_result()
        .expect_err("error response must carry an error")
}

#[tokio::test]
async fn state_serves_requests_and_caches_reads() {
    let (dir, root) = fixture_repo();
    let db_path = dir.path().join("graph.db");
    let mut config = DaemonConfig::for_root(&root);
    config.db_path = Some(db_path.clone());
    let state = DaemonState::new(config).expect("build daemon state");

    assert!(state.root().ends_with("repo"));
    assert!(state.root().join("src/lib.rs").is_file());
    assert_eq!(state.db_path(), db_path);
    assert!(state.socket_name().starts_with("packreap-"));

    // Liveness.
    let pong = state.handle(&Request::Ping).into_result().expect("ping");
    assert_eq!(pong["pong"], Value::Bool(true));

    // Status.
    let status: DaemonStatus = decode(state.handle(&Request::Status));
    assert_eq!(status.version, env!("CARGO_PKG_VERSION"));
    assert!(!status.watcher_active);
    assert_eq!(status.stats.files, 6);
    assert!(status.stats.symbols >= 6);
    assert!(status.cache_entries == 0);
    assert_eq!(status.root, state.root().display().to_string());

    // File listing excludes skipped and hidden directories.
    let files: Vec<FileRecord> = decode(state.handle(&Request::ListFiles));
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert!(paths.contains(&"src/lib.rs"));
    assert!(paths.contains(&"web/app.ts"));
    assert!(!paths.contains(&"target/generated.rs"));
    assert!(!paths.contains(&".hidden/secret.rs"));

    // Search with kind and limit filters.
    let hits: Vec<Symbol> = decode(state.handle(&Request::SearchSymbols {
        query: "run_all".to_string(),
        kind: Some(SymbolKind::Function),
        limit: Some(5),
    }));
    assert!(!hits.is_empty());
    assert_eq!(hits[0].qualified_name, "run_all");
    let limited: Vec<Symbol> = decode(state.handle(&Request::SearchSymbols {
        query: String::new(),
        kind: Some(SymbolKind::Function),
        limit: Some(1),
    }));
    assert_eq!(limited.len(), 1);
    let hidden: Vec<Symbol> = decode(state.handle(&Request::SearchSymbols {
        query: "ignored_symbol".to_string(),
        kind: None,
        limit: None,
    }));
    assert!(hidden.is_empty());

    // Resolve + ambiguity + hint disambiguation.
    let resolved: Symbol = decode(state.handle(&Request::ResolveSymbol {
        name: "greet".to_string(),
        file_hint: None,
    }));
    assert_eq!(resolved.file_path, "src/lib.rs");
    let ambiguous = decode_err(state.handle(&Request::ResolveSymbol {
        name: "shared".to_string(),
        file_hint: None,
    }));
    assert_eq!(ambiguous.code, "ambiguous_symbol");
    let candidates = ambiguous.data.as_ref().expect("ambiguity data")["candidates"]
        .as_array()
        .expect("candidate list");
    assert_eq!(candidates.len(), 2);
    let hinted: Symbol = decode(state.handle(&Request::ResolveSymbol {
        name: "shared".to_string(),
        file_hint: Some("src/b.rs".to_string()),
    }));
    assert_eq!(hinted.file_path, "src/b.rs");

    // Context + hot cache.
    let before_context: DaemonStatus = decode(state.handle(&Request::Status));
    let context_request = Request::AssembleContext {
        symbol: "greet".to_string(),
        file_hint: None,
        depth: Some(1),
    };
    let context: ContextResult = decode(state.handle(&context_request));
    assert_eq!(context.symbol.name, "greet");
    assert_eq!(context.depth, 1);
    assert!(
        context
            .content
            .contains("pub fn greet(name: &str) -> String")
    );
    assert!(context.content.contains("run_all"));
    assert!(context.token_count > 0);
    let first_status: DaemonStatus = decode(state.handle(&Request::Status));
    assert_eq!(first_status.cache_misses, before_context.cache_misses + 1);
    assert_eq!(first_status.cache_hits, before_context.cache_hits);
    assert_eq!(first_status.cache_entries, before_context.cache_entries + 1);

    let cached: ContextResult = decode(state.handle(&context_request));
    assert_eq!(cached.content, context.content);
    let second_status: DaemonStatus = decode(state.handle(&Request::Status));
    assert_eq!(second_status.cache_hits, first_status.cache_hits + 1);
    assert_eq!(second_status.cache_misses, first_status.cache_misses);

    // Skeleton hides function bodies.
    let skeleton: SkeletonResult = decode(state.handle(&Request::FileSkeleton {
        path: "src/lib.rs".to_string(),
    }));
    assert!(skeleton.content.starts_with("# src/lib.rs — rust"));
    assert!(
        skeleton
            .content
            .contains("[function] greet: pub fn greet(name: &str) -> String")
    );
    assert!(!skeleton.content.contains("util::format_name(name)"));
    assert!(!skeleton.content.contains("greet(\"world\")"));

    // Impact radius.
    let impact: ImpactResult = decode(state.handle(&Request::ImpactRadius {
        symbol: "format_name".to_string(),
        file_hint: None,
        depth: Some(2),
    }));
    assert_eq!(impact.depth, 2);
    assert!(
        impact
            .symbols
            .iter()
            .any(|entry| entry.symbol.qualified_name == "greet")
    );
    assert!(
        impact
            .symbols
            .iter()
            .any(|entry| entry.symbol.qualified_name == "run_all")
    );

    // Domain errors travel as structured wire errors.
    let missing = decode_err(state.handle(&Request::ResolveSymbol {
        name: "does_not_exist".to_string(),
        file_hint: None,
    }));
    assert_eq!(missing.code, "symbol_not_found");
    let missing_file = decode_err(state.handle(&Request::FileSkeleton {
        path: "src/missing.rs".to_string(),
    }));
    assert_eq!(missing_file.code, "file_not_indexed");
    let escape = decode_err(state.handle(&Request::FileSkeleton {
        path: "../escape.rs".to_string(),
    }));
    assert!(
        matches!(
            escape.code.as_str(),
            "path_outside_root" | "invalid_input" | "file_not_indexed"
        ),
        "unexpected traversal error: {escape}"
    );

    // Incremental single-file updates invalidate the cache generation.
    let generation_before = second_status.generation;
    write_file(
        &root,
        "src/added.rs",
        "pub fn freshly_added() -> i32 { 7 }\n",
    );
    let indexed: packreap_graph_core::FileIndexResult = decode(state.handle(&Request::IndexFile {
        path: "src/added.rs".to_string(),
    }));
    assert_eq!(indexed.status, FileIndexStatus::Indexed);
    let after_add: DaemonStatus = decode(state.handle(&Request::Status));
    assert_eq!(after_add.generation, generation_before + 1);
    assert_eq!(after_add.index_operations, 1);
    assert_eq!(after_add.cache_entries, 0);
    let added: Vec<Symbol> = decode(state.handle(&Request::SearchSymbols {
        query: "freshly_added".to_string(),
        kind: None,
        limit: None,
    }));
    assert_eq!(added.len(), 1);

    // A no-op full scan does not bump the generation.
    let stats: IndexStats = decode(state.handle(&Request::IndexAll));
    assert_eq!(stats.files_indexed, 0);
    assert_eq!(stats.files_unchanged, 7);
    let after_noop: DaemonStatus = decode(state.handle(&Request::Status));
    assert_eq!(after_noop.generation, after_add.generation);

    // Deletion through IndexFile removes rows and invalidates again.
    std::fs::remove_file(root.join("src/added.rs")).expect("remove added file");
    let removed: packreap_graph_core::FileIndexResult = decode(state.handle(&Request::IndexFile {
        path: "src/added.rs".to_string(),
    }));
    assert_eq!(removed.status, FileIndexStatus::Removed);
    let after_remove: DaemonStatus = decode(state.handle(&Request::Status));
    assert_eq!(after_remove.generation, after_add.generation + 1);
    let gone: Vec<Symbol> = decode(state.handle(&Request::SearchSymbols {
        query: "freshly_added".to_string(),
        kind: None,
        limit: None,
    }));
    assert!(gone.is_empty());

    // Unsupported files are ignored without touching the graph.
    write_file(&root, "README.md", "# docs\n");
    let ignored: packreap_graph_core::FileIndexResult = decode(state.handle(&Request::IndexFile {
        path: "README.md".to_string(),
    }));
    assert_eq!(ignored.status, FileIndexStatus::Ignored);
    let after_ignored: DaemonStatus = decode(state.handle(&Request::Status));
    assert_eq!(after_ignored.generation, after_remove.generation);
}

#[tokio::test]
async fn ipc_round_trip_raw_framing_and_shutdown() {
    let (dir, root) = fixture_repo();
    let socket = unique_socket("ipc");
    let mut config = DaemonConfig::for_root(&root);
    config.db_path = Some(dir.path().join("ipc.db"));
    config.socket_name = Some(socket.clone());
    let state = DaemonState::new(config).expect("build state");

    let listener = bind_listener(&socket).expect("bind listener");
    let shutdown = ShutdownHandle::new();
    let server = tokio::spawn(serve_listener(
        listener,
        Arc::clone(&state),
        shutdown.clone(),
    ));
    let client = DaemonClient::new(socket.clone()).with_timeout(Duration::from_secs(5));

    let status: DaemonStatus = decode(client.send(&Request::Status).await.expect("status"));
    assert_eq!(status.socket, socket);
    assert_eq!(status.stats.files, 6);

    let hits: Vec<Symbol> = decode(
        client
            .send(&Request::SearchSymbols {
                query: "entry".to_string(),
                kind: None,
                limit: None,
            })
            .await
            .expect("search"),
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].file_path, "web/app.ts");

    let pong = client.call(&Request::Ping).await.expect("ping");
    assert_eq!(pong["pong"], Value::Bool(true));

    // Raw framing: a malformed line yields an error response but keeps the
    // connection usable for the next request.
    let name = socket
        .as_str()
        .to_ns_name::<GenericNamespaced>()
        .expect("name");
    let stream = Stream::connect(name).await.expect("raw connect");
    let (read_half, mut write_half) = tokio::io::split(stream);
    write_half
        .write_all(b"this is not json\n{\"method\":\"ping\"}\n")
        .await
        .expect("write raw requests");
    write_half.flush().await.expect("flush");
    let mut lines = BufReader::new(read_half).lines();
    let first: Response =
        serde_json::from_str(&lines.next_line().await.expect("read").expect("line"))
            .expect("decode error response");
    assert!(!first.ok);
    assert_eq!(first.error.expect("error").code, "invalid_request");
    let second: Response =
        serde_json::from_str(&lines.next_line().await.expect("read").expect("line"))
            .expect("decode ping response");
    assert_eq!(
        second.into_result().expect("pong")["pong"],
        Value::Bool(true)
    );
    drop(lines);
    drop(write_half);

    // A Shutdown request replies first, then stops the listener.
    let reply = client
        .call(&Request::Shutdown)
        .await
        .expect("shutdown reply");
    assert_eq!(reply["shutting_down"], Value::Bool(true));
    timeout(Duration::from_secs(5), server)
        .await
        .expect("server exit timeout")
        .expect("server task")
        .expect("server result");

    // The endpoint is free again once the server has exited (Windows may need
    // a brief moment to release the named-pipe name).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let listener = loop {
        match bind_listener(&socket) {
            Ok(listener) => break listener,
            Err(error) if tokio::time::Instant::now() < deadline => {
                let _ = error;
                sleep(Duration::from_millis(25)).await;
            }
            Err(error) => panic!("rebind after shutdown failed: {error}"),
        }
    };
    drop(listener);
    let err = client.call(&Request::Ping).await.expect_err("no daemon");
    assert!(
        matches!(err, DaemonError::Unavailable { .. }) || matches!(err, DaemonError::Io { .. })
    );
}

#[tokio::test]
async fn watcher_reindexes_created_modified_and_removed_files() {
    let (dir, root) = fixture_repo();
    let socket = unique_socket("watch");
    let mut config = DaemonConfig::for_root(&root);
    config.db_path = Some(dir.path().join("watch.db"));
    config.socket_name = Some(socket.clone());
    let state = DaemonState::new(config).expect("build state");

    let listener = bind_listener(&socket).expect("bind listener");
    let shutdown = ShutdownHandle::new();
    let server = tokio::spawn(serve_listener(
        listener,
        Arc::clone(&state),
        shutdown.clone(),
    ));
    let watcher = start_watcher(Arc::clone(&state), Duration::from_millis(50)).expect("watcher");
    let client = DaemonClient::new(socket.clone()).with_timeout(Duration::from_secs(5));

    let status: DaemonStatus = decode(client.send(&Request::Status).await.expect("status"));
    assert!(status.watcher_active);
    let generation_initial = status.generation;

    // Create a new source file.
    let added_path = root.join("src/added.rs");
    write_file(
        &root,
        "src/added.rs",
        "pub fn added_symbol() -> i32 { 7 }\n",
    );
    wait_until("added_symbol indexed", || async {
        let hits: Vec<Symbol> = decode(
            client
                .send(&Request::SearchSymbols {
                    query: "added_symbol".to_string(),
                    kind: None,
                    limit: None,
                })
                .await
                .expect("search added"),
        );
        hits.len() == 1
    })
    .await;

    // Modify the file: the old symbol disappears and the new one appears.
    std::fs::write(&added_path, "pub fn renamed_symbol() -> i32 { 8 }\n").expect("modify file");
    wait_until("renamed_symbol indexed", || async {
        let created: Vec<Symbol> = decode(
            client
                .send(&Request::SearchSymbols {
                    query: "renamed_symbol".to_string(),
                    kind: None,
                    limit: None,
                })
                .await
                .expect("search renamed"),
        );
        let removed: Vec<Symbol> = decode(
            client
                .send(&Request::SearchSymbols {
                    query: "added_symbol".to_string(),
                    kind: None,
                    limit: None,
                })
                .await
                .expect("search old"),
        );
        created.len() == 1 && removed.is_empty()
    })
    .await;

    // Delete the file: its symbols and file record are removed.
    std::fs::remove_file(&added_path).expect("remove file");
    wait_until("deleted file removed", || async {
        let removed: Vec<Symbol> = decode(
            client
                .send(&Request::SearchSymbols {
                    query: "renamed_symbol".to_string(),
                    kind: None,
                    limit: None,
                })
                .await
                .expect("search deleted"),
        );
        let files: Vec<FileRecord> = decode(client.send(&Request::ListFiles).await.expect("files"));
        removed.is_empty() && !files.iter().any(|file| file.path == "src/added.rs")
    })
    .await;

    let after_changes: DaemonStatus = decode(client.send(&Request::Status).await.expect("status"));
    assert!(after_changes.generation > generation_initial);
    assert!(after_changes.index_operations >= 3);
    assert!(after_changes.last_event_at.is_some());
    assert!(after_changes.watcher_active);

    // Unsupported files and skipped directories never invalidate the cache.
    let generation_before_ignored = after_changes.generation;
    write_file(&root, "notes.txt", "not source code\n");
    write_file(&root, "target/generated_extra.rs", "pub fn skipped() {}\n");
    sleep(Duration::from_millis(400)).await;
    let after_ignored: DaemonStatus = decode(client.send(&Request::Status).await.expect("status"));
    assert_eq!(after_ignored.generation, generation_before_ignored);

    // Dropping the watcher marks it inactive without shutting down the server.
    drop(watcher);
    let after_drop: DaemonStatus = decode(client.send(&Request::Status).await.expect("status"));
    assert!(!after_drop.watcher_active);

    shutdown.shutdown();
    timeout(Duration::from_secs(5), server)
        .await
        .expect("server exit timeout")
        .expect("server task")
        .expect("server result");
}

#[tokio::test]
async fn watcher_reindexes_renamed_and_removed_directories() {
    let (dir, root) = fixture_repo();
    let socket = unique_socket("watch-dir");
    let mut config = DaemonConfig::for_root(&root);
    config.db_path = Some(dir.path().join("watch-dir.db"));
    config.socket_name = Some(socket.clone());
    let state = DaemonState::new(config).expect("build state");

    let listener = bind_listener(&socket).expect("bind listener");
    let shutdown = ShutdownHandle::new();
    let server = tokio::spawn(serve_listener(
        listener,
        Arc::clone(&state),
        shutdown.clone(),
    ));
    let watcher = start_watcher(Arc::clone(&state), Duration::from_millis(50)).expect("watcher");
    let client = DaemonClient::new(socket.clone()).with_timeout(Duration::from_secs(5));

    // Add a nested module directory and wait for the watcher to index it.
    write_file(
        &root,
        "src/group/mod.rs",
        "pub fn grouped_symbol() -> i32 { 1 }\n",
    );
    wait_until("grouped symbol indexed", || async {
        let hits: Vec<Symbol> = decode(
            client
                .send(&Request::SearchSymbols {
                    query: "grouped_symbol".to_string(),
                    kind: None,
                    limit: None,
                })
                .await
                .expect("search grouped"),
        );
        hits.len() == 1
            && hits[0].qualified_name == "grouped_symbol"
            && hits[0].file_path == "src/group/mod.rs"
    })
    .await;

    // Rename the whole directory: the old rows must move to the new path.
    std::fs::rename(root.join("src/group"), root.join("src/renamed")).expect("rename directory");
    wait_until("renamed directory indexed", || async {
        let hits: Vec<Symbol> = decode(
            client
                .send(&Request::SearchSymbols {
                    query: "grouped_symbol".to_string(),
                    kind: None,
                    limit: None,
                })
                .await
                .expect("search grouped after rename"),
        );
        hits.len() == 1 && hits[0].file_path == "src/renamed/mod.rs"
    })
    .await;

    // Remove the directory: the symbol disappears from the graph.
    std::fs::remove_dir_all(root.join("src/renamed")).expect("remove directory");
    wait_until("removed directory reconciled", || async {
        let hits: Vec<Symbol> = decode(
            client
                .send(&Request::SearchSymbols {
                    query: "grouped_symbol".to_string(),
                    kind: None,
                    limit: None,
                })
                .await
                .expect("search grouped after removal"),
        );
        hits.is_empty()
    })
    .await;

    drop(watcher);
    shutdown.shutdown();
    timeout(Duration::from_secs(5), server)
        .await
        .expect("server exit timeout")
        .expect("server task")
        .expect("server result");
}

#[tokio::test]
async fn client_reports_missing_daemon_as_unavailable() {
    let socket = unique_socket("missing");
    let client = DaemonClient::new(socket).with_timeout(Duration::from_secs(2));
    let error = client.call(&Request::Ping).await.expect_err("no daemon");
    assert!(error.is_unavailable(), "unexpected error: {error:?}");
    assert!(error.to_string().contains("packreap graph serve"));
}

async fn wait_until<F, Fut>(label: &str, mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if predicate().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for: {label}"
        );
        sleep(Duration::from_millis(50)).await;
    }
}
