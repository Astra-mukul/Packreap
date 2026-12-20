//! MCP JSON-RPC 2.0 server over newline-delimited stdio.
//!
//! Implements the Model Context Protocol lifecycle (`initialize`, `ping`),
//! tools (`tools/list`, `tools/call`), and read-only resources
//! (`resources/list`, `resources/templates/list`, `resources/read`). Each JSON
//! message is one line on the input stream; every request receives one
//! single-line JSON response, and notifications never receive a response.

use std::io;

use packreap_graph_daemon::Request;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::backend::{Backend, BackendError};
use crate::rpc::{RpcError, error_response, success_response};
use crate::tools;

/// MCP server name reported in `serverInfo`.
pub const SERVER_NAME: &str = "packreap";

/// Newest MCP protocol revision supported by this server.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-06-18";

/// MCP protocol revisions this server can negotiate.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const SERVER_INSTRUCTIONS: &str = "Packreap Graph maps this repository's symbols, calls, imports, and type relationships. \
Use search_symbols or get_file_skeleton to locate code, assemble_context before editing a symbol to get its exact \
source plus signature-only callers and callees, and get_impact_radius to see what a change may affect. Prefer these \
bounded tools over reading whole files, and call reindex if the index may be stale.";

/// JSON-RPC/MCP server generic over its request [`Backend`].
pub struct McpServer<B: Backend> {
    backend: B,
}

impl<B: Backend> McpServer<B> {
    /// Create a server that executes protocol requests through `backend`.
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    /// Access the underlying backend.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Parse and handle one newline-delimited message.
    ///
    /// Returns the JSON response object, or `None` when the input was a
    /// notification (or a batch containing only notifications) and must not
    /// be answered.
    pub async fn handle_line(&self, line: &str) -> Option<Value> {
        match serde_json::from_str::<Value>(line) {
            Ok(value) => self.handle_value(value).await,
            Err(error) => Some(error_response(
                Value::Null,
                &RpcError::parse_error(format!("invalid JSON: {error}")),
            )),
        }
    }

    /// Handle an already-parsed JSON value (single message or batch).
    pub async fn handle_value(&self, value: Value) -> Option<Value> {
        match value {
            Value::Array(items) => {
                if items.is_empty() {
                    return Some(error_response(
                        Value::Null,
                        &RpcError::invalid_request("empty batch"),
                    ));
                }
                let mut responses = Vec::new();
                for item in items {
                    if let Some(response) = self.handle_single(item).await {
                        responses.push(response);
                    }
                }
                (!responses.is_empty()).then_some(Value::Array(responses))
            }
            other => self.handle_single(other).await,
        }
    }

    async fn handle_single(&self, value: Value) -> Option<Value> {
        let Some(object) = value.as_object() else {
            return Some(error_response(
                Value::Null,
                &RpcError::invalid_request("JSON-RPC message must be a JSON object"),
            ));
        };
        let id_present = object.contains_key("id");
        let id = object.get("id").cloned().unwrap_or(Value::Null);

        // Responses from the client to server-initiated requests are ignored;
        // this server never sends requests of its own.
        let Some(method_value) = object.get("method") else {
            if object.contains_key("result") || object.contains_key("error") {
                return None;
            }
            return Some(error_response(
                id,
                &RpcError::invalid_request("missing `method` field"),
            ));
        };
        let Some(method) = method_value.as_str() else {
            return Some(error_response(
                id,
                &RpcError::invalid_request("`method` must be a string"),
            ));
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(error_response(
                id,
                &RpcError::invalid_request("`jsonrpc` must be \"2.0\""),
            ));
        }

        let params = object.get("params").cloned().unwrap_or(Value::Null);
        let outcome = self.dispatch(method, &params).await;

        if !id_present {
            // Notifications never receive a response, even when they fail.
            if let Err(error) = outcome {
                tracing::debug!(
                    method,
                    code = error.code,
                    message = %error.message,
                    "ignoring failed notification"
                );
            }
            return None;
        }

        Some(match outcome {
            Ok(result) => success_response(id, result),
            Err(error) => error_response(id, &error),
        })
    }

    async fn dispatch(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => Ok(self.initialize(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools::definitions() })),
            "tools/call" => self.tools_call(params).await,
            "resources/list" => Ok(json!({ "resources": resource_definitions() })),
            "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
            "resources/read" => self.resources_read(params).await,
            // Client notifications (initialized, cancelled, progress, ...).
            m if m.starts_with("notifications/") => Ok(Value::Null),
            other => Err(RpcError::method_not_found(other)),
        }
    }

    fn initialize(&self, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let protocol_version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
            requested
        } else {
            LATEST_PROTOCOL_VERSION
        };
        json!({
            "protocolVersion": protocol_version,
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false },
            },
            "serverInfo": {
                "name": SERVER_NAME,
                "title": "Packreap Graph",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions": SERVER_INSTRUCTIONS,
        })
    }

    async fn tools_call(&self, params: &Value) -> Result<Value, RpcError> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err(RpcError::invalid_params(
                "`tools/call` params must include a string `name`",
            ));
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !arguments.is_object() {
            return Err(RpcError::invalid_params(
                "`tools/call` arguments must be a JSON object",
            ));
        }
        let result = tools::call(&self.backend, name, &arguments).await?;
        Ok(result.to_json())
    }

    async fn resources_read(&self, params: &Value) -> Result<Value, RpcError> {
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            return Err(RpcError::invalid_params(
                "`resources/read` params must include a string `uri`",
            ));
        };
        let request = match uri {
            "packreap://status" => Request::Status,
            "packreap://files" => Request::ListFiles,
            other => return Err(RpcError::resource_not_found(other)),
        };
        let value = self
            .backend
            .execute(request)
            .await
            .map_err(rpc_error_from_backend)?;
        let text = serde_json::to_string_pretty(&value)
            .map_err(|error| RpcError::internal(format!("failed to encode resource: {error}")))?;
        Ok(json!({
            "contents": [
                {
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": text,
                }
            ]
        }))
    }
}

fn rpc_error_from_backend(error: BackendError) -> RpcError {
    match error {
        BackendError::Protocol(protocol) => {
            let mut rpc = RpcError::internal(protocol.to_string());
            rpc.data = protocol.data;
            rpc
        }
        BackendError::Transport(message) => RpcError::internal(message),
    }
}

fn resource_definitions() -> Vec<Value> {
    vec![
        json!({
            "uri": "packreap://status",
            "name": "daemon-status",
            "title": "Packreap Graph daemon status",
            "description": "Daemon health, watcher state, hot-cache counters, and graph statistics as JSON.",
            "mimeType": "application/json",
        }),
        json!({
            "uri": "packreap://files",
            "name": "indexed-files",
            "title": "Indexed files",
            "description": "Every indexed source file with language, hash, line count, token count, and index duration as JSON.",
            "mimeType": "application/json",
        }),
    ]
}

/// Serve newline-delimited MCP messages from `reader` to `writer`.
///
/// Runs until `reader` reaches end-of-file. Uses a generic stream pair so the
/// same loop backs real stdio and in-memory tests.
pub async fn serve_stream<R, W, B>(
    mut reader: R,
    mut writer: W,
    server: &McpServer<B>,
) -> io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
    B: Backend,
{
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        buffer.clear();
        let read = reader.read_until(b'\n', &mut buffer).await?;
        if read == 0 {
            break;
        }
        let line = match std::str::from_utf8(&buffer) {
            Ok(text) => text.trim(),
            Err(error) => {
                let response = error_response(
                    Value::Null,
                    &RpcError::parse_error(format!("invalid UTF-8: {error}")),
                );
                write_json_line(&mut writer, &response).await?;
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }
        if let Some(response) = server.handle_line(line).await {
            write_json_line(&mut writer, &response).await?;
        }
    }
    Ok(())
}

/// Serve MCP over the process's stdin/stdout, as expected by MCP stdio clients.
pub async fn serve_stdio<B: Backend>(backend: B) -> io::Result<()> {
    let server = McpServer::new(backend);
    let reader = tokio::io::BufReader::new(tokio::io::stdin());
    let writer = tokio::io::stdout();
    serve_stream(reader, writer, &server).await
}

async fn write_json_line<W: AsyncWrite + Unpin>(writer: &mut W, value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, BufReader, duplex};

    use super::*;
    use crate::backend::BridgeBackend;

    fn test_server(temp: &tempfile::TempDir) -> McpServer<BridgeBackend> {
        let root = temp.path().to_path_buf();
        // Point at an unreachable socket so tests exercise the in-process fallback.
        let backend = BridgeBackend::new(root, Some("packreap-test-does-not-exist".into()), true);
        McpServer::new(backend)
    }

    #[tokio::test]
    async fn initialize_ping_and_notifications() {
        let temp = tempfile::tempdir().expect("tempdir");
        let server = test_server(&temp);

        // Notifications produce no response.
        let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert!(server.handle_value(initialized).await.is_none());

        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }
        });
        let response = server.handle_value(init).await.expect("response");
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], 1);
        assert_eq!(response["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(response["result"]["serverInfo"]["name"], "packreap");
        assert!(response["result"]["capabilities"]["tools"].is_object());
        assert!(response["result"]["capabilities"]["resources"].is_object());

        // Unknown requested versions negotiate down to the latest supported one.
        let init_future = json!({
            "jsonrpc": "2.0",
            "id": "abc",
            "method": "initialize",
            "params": { "protocolVersion": "2030-01-01" }
        });
        let response = server.handle_value(init_future).await.expect("response");
        assert_eq!(response["id"], "abc");
        assert_eq!(
            response["result"]["protocolVersion"],
            LATEST_PROTOCOL_VERSION
        );

        let ping = json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" });
        let response = server.handle_value(ping).await.expect("ping response");
        assert_eq!(response["result"], json!({}));
    }

    #[tokio::test]
    async fn validation_and_protocol_errors() {
        let temp = tempfile::tempdir().expect("tempdir");
        let server = test_server(&temp);

        // Parse error.
        let response = server.handle_line("{not json").await.expect("parse error");
        assert_eq!(response["id"], Value::Null);
        assert_eq!(response["error"]["code"], RpcError::PARSE_ERROR);

        // Unknown method.
        let response = server
            .handle_value(json!({ "jsonrpc": "2.0", "id": 3, "method": "prompts/list" }))
            .await
            .expect("error");
        assert_eq!(response["error"]["code"], RpcError::METHOD_NOT_FOUND);

        // Unknown tool and invalid params are protocol errors.
        let response = server
            .handle_value(json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": { "name": "no_such_tool", "arguments": {} }
            }))
            .await
            .expect("error");
        assert_eq!(response["error"]["code"], RpcError::INVALID_PARAMS);

        let response = server
            .handle_value(json!({
                "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": { "name": "assemble_context", "arguments": {} }
            }))
            .await
            .expect("error");
        assert_eq!(response["error"]["code"], RpcError::INVALID_PARAMS);

        // Unknown resource.
        let response = server
            .handle_value(json!({
                "jsonrpc": "2.0", "id": 6, "method": "resources/read",
                "params": { "uri": "packreap://nope" }
            }))
            .await
            .expect("error");
        assert_eq!(response["error"]["code"], RpcError::RESOURCE_NOT_FOUND);

        // Batch with one request and one notification returns only the request response.
        let batch = json!([
            { "jsonrpc": "2.0", "method": "notifications/initialized" },
            { "jsonrpc": "2.0", "id": 7, "method": "ping" }
        ]);
        let response = server.handle_value(batch).await.expect("batch response");
        let items = response.as_array().expect("array");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], 7);

        // Empty batch is an invalid request.
        let response = server.handle_value(json!([])).await.expect("error");
        assert_eq!(response["error"]["code"], RpcError::INVALID_REQUEST);
    }

    #[tokio::test]
    async fn serve_stream_frames_messages_and_stops_at_eof() {
        let temp = tempfile::tempdir().expect("tempdir");
        let server = test_server(&temp);
        let (client_read, server_write) = duplex(64 * 1024);
        let (server_read, mut client_write) = duplex(64 * 1024);

        let task = tokio::spawn(async move {
            serve_stream(BufReader::new(server_read), server_write, &server).await
        });
        client_write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
                  {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\
                  \n",
            )
            .await
            .expect("write");
        client_write.shutdown().await.expect("shutdown");

        let mut lines = BufReader::new(client_read).lines();
        let line = lines.next_line().await.expect("read").expect("line");
        let response: Value = serde_json::from_str(&line).expect("json");
        assert_eq!(response["id"], 1);
        assert_eq!(response["result"], json!({}));
        assert!(lines.next_line().await.expect("eof").is_none());

        task.await.expect("join").expect("serve_stream");
    }
}
