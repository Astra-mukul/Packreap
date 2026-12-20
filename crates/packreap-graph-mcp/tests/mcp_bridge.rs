//! In-process MCP bridge tests: local fallback, daemon preference, and error shaping.

mod support;

use std::sync::Arc;
use std::time::Duration;

use packreap_graph_core::FileRecord;
use packreap_graph_daemon::{
    DaemonClient, DaemonConfig, DaemonState, DaemonStatus, Request, ShutdownHandle, bind_listener,
    serve_listener,
};
use packreap_graph_mcp::{BridgeBackend, McpServer};
use serde_json::{Value, json};
use support::{fixture_repo, unique_socket, write_file};
use tokio::time::timeout;

type TestServer = McpServer<BridgeBackend>;

fn fallback_server(root: &std::path::Path, socket: String) -> TestServer {
    McpServer::new(BridgeBackend::new(root.to_path_buf(), Some(socket), true))
}

async fn request(server: &TestServer, id: u64, method: &str, params: Value) -> Value {
    server
        .handle_value(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await
        .unwrap_or_else(|| panic!("expected a response for `{method}`"))
}

async fn call_tool(server: &TestServer, id: u64, name: &str, arguments: Value) -> Value {
    request(
        server,
        id,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
    .await
}

fn result_text(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .expect("tool result text")
}

#[tokio::test]
async fn fallback_serves_tools_without_a_daemon() {
    let (_dir, root) = fixture_repo();
    let server = fallback_server(&root, unique_socket("fallback-tools"));

    // The complete tool catalog is advertised.
    let list = request(&server, 1, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "assemble_context",
            "get_file_skeleton",
            "search_symbols",
            "get_impact_radius",
            "index_status",
            "reindex",
        ]
    );

    // Search by name returns compact symbol records.
    let search = call_tool(&server, 2, "search_symbols", json!({ "query": "greet" })).await;
    assert_eq!(search["result"]["isError"], false);
    assert!(result_text(&search).contains("src/lib.rs"));
    let structured = &search["result"]["structuredContent"];
    assert_eq!(structured["query"], "greet");
    let symbols = structured["symbols"].as_array().expect("symbols");
    assert_eq!(
        structured["count"].as_u64().expect("count") as usize,
        symbols.len()
    );
    assert!(symbols.iter().any(|symbol| {
        symbol["qualified_name"] == "greet"
            && symbol["file_path"] == "src/lib.rs"
            && symbol["kind"] == "function"
    }));

    // Kind filter.
    let structs = call_tool(
        &server,
        3,
        "search_symbols",
        json!({ "query": "", "kind": "struct" }),
    )
    .await;
    let structs = structs["result"]["structuredContent"]["symbols"]
        .as_array()
        .expect("struct symbols");
    assert!(!structs.is_empty());
    assert!(structs.iter().all(|symbol| symbol["kind"] == "struct"));
    assert!(structs.iter().any(|symbol| symbol["name"] == "Config"));

    // Limit is applied.
    let limited = call_tool(
        &server,
        4,
        "search_symbols",
        json!({ "query": "", "kind": "function", "limit": 2 }),
    )
    .await;
    assert_eq!(
        limited["result"]["structuredContent"]["symbols"]
            .as_array()
            .expect("limited symbols")
            .len(),
        2
    );

    // Context contains exact source plus caller signatures.
    let context = call_tool(&server, 5, "assemble_context", json!({ "symbol": "greet" })).await;
    assert_eq!(context["result"]["isError"], false);
    let text = result_text(&context);
    assert!(text.contains("<context symbol=\"greet\""));
    assert!(text.contains("pub fn greet(name: &str) -> String"));
    assert!(text.contains("run_all"));
    let structured = &context["result"]["structuredContent"];
    assert_eq!(structured["symbol"]["qualified_name"], "greet");
    assert_eq!(structured["depth"], 1);
    assert!(structured["token_count"].as_u64().expect("tokens") > 0);

    // Skeleton omits bodies.
    let skeleton = call_tool(
        &server,
        6,
        "get_file_skeleton",
        json!({ "path": "src/lib.rs" }),
    )
    .await;
    assert_eq!(skeleton["result"]["isError"], false);
    let text = result_text(&skeleton);
    assert!(text.starts_with("# src/lib.rs — rust"));
    assert!(text.contains("greet"));
    assert!(!text.contains("util::format_name(name)"));
    assert_eq!(
        skeleton["result"]["structuredContent"]["file"]["language"],
        "rust"
    );

    // Impact radius includes transitive callers.
    let impact = call_tool(
        &server,
        7,
        "get_impact_radius",
        json!({ "symbol": "format_name", "depth": 2 }),
    )
    .await;
    assert_eq!(impact["result"]["isError"], false);
    let structured = &impact["result"]["structuredContent"];
    assert_eq!(structured["depth"], 2);
    let affected: Vec<&str> = structured["symbols"]
        .as_array()
        .expect("impacted symbols")
        .iter()
        .filter_map(|entry| entry["symbol"]["qualified_name"].as_str())
        .collect();
    assert!(affected.contains(&"greet"));
    assert!(affected.contains(&"run_all"));
    assert!(result_text(&impact).contains("format_name"));

    // Status reports the local fallback graph.
    let status = call_tool(&server, 8, "index_status", json!({})).await;
    assert_eq!(status["result"]["isError"], false);
    let structured = &status["result"]["structuredContent"];
    assert_eq!(structured["stats"]["files"], 6);
    assert_eq!(structured["watcher_active"], false);
    assert!(result_text(&status).contains("Packreap Graph daemon v"));
}

#[tokio::test]
async fn fallback_reindex_and_error_shaping() {
    let (_dir, root) = fixture_repo();
    let server = fallback_server(&root, unique_socket("fallback-reindex"));

    // A full scan is incremental and skips unchanged files.
    let full = call_tool(&server, 1, "reindex", json!({})).await;
    assert_eq!(full["result"]["isError"], false);
    let stats = &full["result"]["structuredContent"];
    assert_eq!(stats["files_indexed"], 0);
    assert!(stats["files_unchanged"].as_u64().expect("unchanged") >= 6);
    assert!(result_text(&full).contains("Indexed 0 of"));

    // A single unchanged file.
    let single = call_tool(&server, 2, "reindex", json!({ "path": "src/lib.rs" })).await;
    assert_eq!(single["result"]["isError"], false);
    assert_eq!(single["result"]["structuredContent"]["status"], "unchanged");
    assert!(result_text(&single).contains("unchanged"));

    // Modify one file and reindex it through the fallback backend.
    write_file(
        &root,
        "src/util.rs",
        "/// Format a name for display.\npub fn format_name(name: &str) -> String {\n    format!(\"hi {name}\")\n}\n\npub fn extra_helper() -> i32 { 1 }\n",
    );
    let changed = call_tool(&server, 3, "reindex", json!({ "path": "src/util.rs" })).await;
    assert_eq!(changed["result"]["isError"], false);
    assert_eq!(changed["result"]["structuredContent"]["status"], "indexed");
    assert!(
        changed["result"]["structuredContent"]["symbols"]
            .as_u64()
            .expect("symbols")
            >= 2
    );

    // Domain failures become tool errors, not JSON-RPC errors.
    let missing = call_tool(
        &server,
        4,
        "assemble_context",
        json!({ "symbol": "no_such_symbol_xyz" }),
    )
    .await;
    assert_eq!(missing["result"]["isError"], true);
    assert!(result_text(&missing).contains("symbol_not_found"));

    let missing_file = call_tool(
        &server,
        5,
        "get_file_skeleton",
        json!({ "path": "src/missing.rs" }),
    )
    .await;
    assert_eq!(missing_file["result"]["isError"], true);
    assert!(result_text(&missing_file).contains("file_not_indexed"));

    // Parameter validation and unknown tools are JSON-RPC errors.
    let empty_args = call_tool(&server, 6, "assemble_context", json!({})).await;
    assert_eq!(empty_args["error"]["code"], -32602);

    let bad_kind = call_tool(
        &server,
        7,
        "search_symbols",
        json!({ "query": "x", "kind": "bogus" }),
    )
    .await;
    assert_eq!(bad_kind["error"]["code"], -32602);

    let unknown = call_tool(&server, 8, "not_a_tool", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32602);

    let bad_arguments = request(
        &server,
        9,
        "tools/call",
        json!({ "name": "index_status", "arguments": [] }),
    )
    .await;
    assert_eq!(bad_arguments["error"]["code"], -32602);
}

#[tokio::test]
async fn fallback_resources_and_notifications() {
    let (_dir, root) = fixture_repo();
    let server = fallback_server(&root, unique_socket("fallback-resources"));

    // Notifications never receive a response.
    let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert!(server.handle_value(notification).await.is_none());

    let list = request(&server, 1, "resources/list", json!({})).await;
    let resources = list["result"]["resources"].as_array().expect("resources");
    let uris: Vec<&str> = resources
        .iter()
        .filter_map(|resource| resource["uri"].as_str())
        .collect();
    assert_eq!(uris, vec!["packreap://status", "packreap://files"]);

    let templates = request(&server, 2, "resources/templates/list", json!({})).await;
    assert_eq!(templates["result"]["resourceTemplates"], json!([]));

    let status = request(
        &server,
        3,
        "resources/read",
        json!({ "uri": "packreap://status" }),
    )
    .await;
    assert_eq!(
        status["result"]["contents"][0]["mimeType"],
        "application/json"
    );
    let status_text = status["result"]["contents"][0]["text"]
        .as_str()
        .expect("status text");
    let status_value: DaemonStatus = serde_json::from_str(status_text).expect("status JSON");
    assert_eq!(status_value.stats.files, 6);
    assert!(!status_value.watcher_active);

    let files = request(
        &server,
        4,
        "resources/read",
        json!({ "uri": "packreap://files" }),
    )
    .await;
    let files_text = files["result"]["contents"][0]["text"]
        .as_str()
        .expect("files text");
    let records: Vec<FileRecord> = serde_json::from_str(files_text).expect("files JSON");
    assert_eq!(records.len(), 6);
    assert!(records.iter().any(|record| record.path == "src/lib.rs"));
    assert!(
        !records
            .iter()
            .any(|record| record.path == "target/generated.rs")
    );
    assert!(
        !records
            .iter()
            .any(|record| record.path == ".hidden/secret.rs")
    );

    let missing = request(
        &server,
        5,
        "resources/read",
        json!({ "uri": "packreap://nope" }),
    )
    .await;
    assert_eq!(missing["error"]["code"], -32002);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_prefers_running_daemon_and_reports_transport_failures() {
    let (dir, root) = fixture_repo();
    let socket = unique_socket("daemon");
    let mut config = DaemonConfig::for_root(&root);
    config.db_path = Some(dir.path().join("bridge.db"));
    config.socket_name = Some(socket.clone());
    let state = DaemonState::new(config).expect("daemon state");

    let listener = bind_listener(&socket).expect("bind listener");
    let shutdown = ShutdownHandle::new();
    let server_task = tokio::spawn(serve_listener(
        listener,
        Arc::clone(&state),
        shutdown.clone(),
    ));

    let server = McpServer::new(BridgeBackend::new(
        root.clone(),
        Some(socket.clone()),
        false,
    ));

    // The status payload proves the request was served by the daemon.
    let status = call_tool(&server, 1, "index_status", json!({})).await;
    assert_eq!(status["result"]["isError"], false);
    let structured = &status["result"]["structuredContent"];
    assert_eq!(structured["socket"], socket);
    assert_eq!(structured["watcher_active"], false);
    assert_eq!(structured["stats"]["files"], 6);

    // Repeated context reads hit the daemon hot cache.
    let first = call_tool(&server, 2, "assemble_context", json!({ "symbol": "greet" })).await;
    let second = call_tool(&server, 3, "assemble_context", json!({ "symbol": "greet" })).await;
    assert_eq!(
        first["result"]["structuredContent"]["content"],
        second["result"]["structuredContent"]["content"]
    );
    let daemon_status: DaemonStatus = serde_json::from_value(
        state
            .handle(&Request::Status)
            .into_result()
            .expect("daemon status"),
    )
    .expect("decode status");
    assert!(
        daemon_status.cache_misses >= 1,
        "cache misses: {}",
        daemon_status.cache_misses
    );
    assert!(
        daemon_status.cache_hits >= 1,
        "cache hits: {}",
        daemon_status.cache_hits
    );
    assert!(daemon_status.cache_entries >= 1);

    // Shut the daemon down through the same IPC endpoint.
    let client = DaemonClient::new(socket.clone()).with_timeout(Duration::from_secs(5));
    let reply = client
        .call(&Request::Shutdown)
        .await
        .expect("shutdown reply");
    assert_eq!(reply["shutting_down"], true);
    timeout(Duration::from_secs(5), server_task)
        .await
        .expect("server exit timeout")
        .expect("server task")
        .expect("server result");

    // With fallback disabled, a missing daemon becomes a tool error and a
    // JSON-RPC internal error for resources.
    let offline = McpServer::new(BridgeBackend::new(root, Some(socket), false));
    let status = call_tool(&offline, 4, "index_status", json!({})).await;
    assert_eq!(status["result"]["isError"], true);
    assert!(result_text(&status).contains("Packreap Graph backend error"));

    let resource = request(
        &offline,
        5,
        "resources/read",
        json!({ "uri": "packreap://status" }),
    )
    .await;
    assert_eq!(resource["error"]["code"], -32603);
    assert!(
        resource["error"]["message"]
            .as_str()
            .expect("error message")
            .contains("not running")
    );
}
