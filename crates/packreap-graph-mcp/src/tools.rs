//! MCP tool catalog, argument validation, and response shaping.

use packreap_graph_core::{
    ContextResult, FileIndexResult, ImpactResult, IndexStats, SkeletonResult, Symbol, SymbolKind,
    format_impact,
};
use packreap_graph_daemon::{DaemonStatus, Request};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::backend::{Backend, BackendError};
use crate::rpc::RpcError;

/// Tool execution outcome shaped for an MCP `tools/call` result.
pub(crate) struct ToolResult {
    pub text: String,
    pub structured: Option<Value>,
    pub is_error: bool,
}

impl ToolResult {
    fn ok(text: impl Into<String>, structured: Option<Value>) -> Self {
        Self {
            text: text.into(),
            structured,
            is_error: false,
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            text: message.into(),
            structured: None,
            is_error: true,
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut result = json!({
            "content": [ { "type": "text", "text": self.text } ],
            "isError": self.is_error,
        });
        if !self.is_error
            && let Some(structured) = &self.structured
        {
            result["structuredContent"] = structured.clone();
        }
        result
    }
}

/// Return the MCP tool definitions advertised by `tools/list`.
pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "assemble_context",
            "title": "Assemble surgical symbol context",
            "description": "Return the exact source of one symbol plus signature-only views of its callers and callees up to a bounded depth (clamped to 3). Use this before editing a function, method, type, or class instead of reading whole files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": {
                        "type": "string",
                        "description": "Symbol name or qualified name (for example `assemble_context` or `GraphDb::search_symbols`)."
                    },
                    "file_hint": {
                        "type": "string",
                        "description": "Optional project-relative path used to disambiguate symbols that share a name."
                    },
                    "depth": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 3,
                        "default": 1,
                        "description": "Caller/callee traversal depth (0-3; larger values are clamped to 3)."
                    }
                },
                "required": ["symbol"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "get_file_skeleton",
            "title": "Get file skeleton",
            "description": "Return a signature-only outline of one indexed file: header, import statements, and each symbol's kind, signature, and line span, without function bodies. A cheap way to understand a file before opening it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Project-relative path of the indexed file (for example `src/lib.rs`)."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "search_symbols",
            "title": "Search indexed symbols",
            "description": "Search indexed symbols by name, qualified name, signature, or doc comment. Returns compact symbol records (path, line span, kind, signature) with no source bodies.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search text; an empty string lists symbols alphabetically."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["function", "struct", "class", "interface", "method", "constant"],
                        "description": "Optional symbol kind filter."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 20,
                        "description": "Maximum number of symbols to return (1-100)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "get_impact_radius",
            "title": "Get change impact radius",
            "description": "Find symbols and files that may be affected if a symbol changes: callers, implementers, subclasses, and importers, found by reverse graph traversal up to a bounded depth (clamped to 1-3). Use it to plan and review edits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": {
                        "type": "string",
                        "description": "Symbol name or qualified name to analyze."
                    },
                    "file_hint": {
                        "type": "string",
                        "description": "Optional project-relative path used to disambiguate symbols that share a name."
                    },
                    "depth": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 3,
                        "default": 1,
                        "description": "Traversal depth (1-3; values are clamped to this range)."
                    }
                },
                "required": ["symbol"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "index_status",
            "title": "Get Packreap Graph index status",
            "description": "Report daemon health, watcher state, hot-cache counters, and graph statistics (files, symbols, edges, imports, token totals, last index duration).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "reindex",
            "title": "Reindex repository or file",
            "description": "Run an incremental full-repository scan (unchanged files are skipped by BLAKE3 hash) or reindex a single file. Use after bulk external changes or when the filesystem watcher is disabled or unavailable.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Single file to reindex (project-relative or absolute inside the root). Omit to scan the whole repository."
                    }
                },
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
    ]
}

/// Execute one tool call, returning a tool result or a JSON-RPC parameter error.
pub(crate) async fn call<B: Backend>(
    backend: &B,
    name: &str,
    arguments: &Value,
) -> Result<ToolResult, RpcError> {
    let args = arguments
        .as_object()
        .ok_or_else(|| RpcError::invalid_params("`arguments` must be a JSON object"))?;
    match name {
        "assemble_context" => tool_assemble_context(backend, args).await,
        "get_file_skeleton" => tool_get_file_skeleton(backend, args).await,
        "search_symbols" => tool_search_symbols(backend, args).await,
        "get_impact_radius" => tool_get_impact_radius(backend, args).await,
        "index_status" => tool_index_status(backend, args).await,
        "reindex" => tool_reindex(backend, args).await,
        other => Err(RpcError::invalid_params(format!("unknown tool `{other}`"))),
    }
}

async fn tool_assemble_context<B: Backend>(
    backend: &B,
    args: &Map<String, Value>,
) -> Result<ToolResult, RpcError> {
    let symbol = required_string(args, "symbol")?;
    let file_hint = optional_string(args, "file_hint")?;
    let depth = optional_usize(args, "depth")?;
    let value = match send(
        backend,
        Request::AssembleContext {
            symbol,
            file_hint,
            depth,
        },
    )
    .await
    {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    let result: ContextResult = decode(value.clone())?;
    Ok(ToolResult::ok(result.content, Some(value)))
}

async fn tool_get_file_skeleton<B: Backend>(
    backend: &B,
    args: &Map<String, Value>,
) -> Result<ToolResult, RpcError> {
    let path = required_string(args, "path")?;
    let value = match send(backend, Request::FileSkeleton { path }).await {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    let result: SkeletonResult = decode(value.clone())?;
    Ok(ToolResult::ok(result.content, Some(value)))
}

async fn tool_search_symbols<B: Backend>(
    backend: &B,
    args: &Map<String, Value>,
) -> Result<ToolResult, RpcError> {
    let query = match args.get("query") {
        Some(Value::String(query)) => query.trim().to_string(),
        Some(_) => {
            return Err(RpcError::invalid_params(
                "argument `query` must be a string",
            ));
        }
        None => {
            return Err(RpcError::invalid_params(
                "missing required argument `query`",
            ));
        }
    };
    let kind = optional_kind(args, "kind")?;
    let limit = optional_usize(args, "limit")?;
    let value = match send(
        backend,
        Request::SearchSymbols {
            query: query.clone(),
            kind,
            limit,
        },
    )
    .await
    {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    let symbols: Vec<Symbol> = decode(value)?;
    let text = format_symbol_list(&query, &symbols);
    let structured = json!({
        "query": query,
        "count": symbols.len(),
        "symbols": symbols,
    });
    Ok(ToolResult::ok(text, Some(structured)))
}

async fn tool_get_impact_radius<B: Backend>(
    backend: &B,
    args: &Map<String, Value>,
) -> Result<ToolResult, RpcError> {
    let symbol = required_string(args, "symbol")?;
    let file_hint = optional_string(args, "file_hint")?;
    let depth = optional_usize(args, "depth")?;
    let value = match send(
        backend,
        Request::ImpactRadius {
            symbol,
            file_hint,
            depth,
        },
    )
    .await
    {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    let result: ImpactResult = decode(value.clone())?;
    let text = format_impact(&result);
    Ok(ToolResult::ok(text, Some(value)))
}

async fn tool_index_status<B: Backend>(
    backend: &B,
    _args: &Map<String, Value>,
) -> Result<ToolResult, RpcError> {
    let value = match send(backend, Request::Status).await {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    let status: DaemonStatus = decode(value.clone())?;
    Ok(ToolResult::ok(status.summary(), Some(value)))
}

async fn tool_reindex<B: Backend>(
    backend: &B,
    args: &Map<String, Value>,
) -> Result<ToolResult, RpcError> {
    let single_file = match args.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(_)) => Some(required_string(args, "path")?),
        Some(_) => return Err(RpcError::invalid_params("argument `path` must be a string")),
    };

    if let Some(path) = single_file {
        let value = match send(backend, Request::IndexFile { path }).await {
            Ok(value) => value,
            Err(error) => return Ok(error),
        };
        let result: FileIndexResult = decode(value.clone())?;
        let text = format_file_index(&result);
        Ok(ToolResult::ok(text, Some(value)))
    } else {
        let value = match send(backend, Request::IndexAll).await {
            Ok(value) => value,
            Err(error) => return Ok(error),
        };
        let stats: IndexStats = decode(value.clone())?;
        let text = format_index_stats(&stats);
        Ok(ToolResult::ok(text, Some(value)))
    }
}

async fn send<B: Backend>(backend: &B, request: Request) -> Result<Value, ToolResult> {
    backend
        .execute(request)
        .await
        .map_err(|error| ToolResult::error(format_backend_error(&error)))
}

fn format_backend_error(error: &BackendError) -> String {
    error.message()
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value)
        .map_err(|error| RpcError::internal(format!("failed to decode backend result: {error}")))
}

fn required_string(args: &Map<String, Value>, key: &str) -> Result<String, RpcError> {
    match args.get(key) {
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(value.trim().to_string()),
        Some(Value::String(_)) => Err(RpcError::invalid_params(format!(
            "argument `{key}` must not be empty"
        ))),
        Some(_) => Err(RpcError::invalid_params(format!(
            "argument `{key}` must be a string"
        ))),
        None => Err(RpcError::invalid_params(format!(
            "missing required argument `{key}`"
        ))),
    }
}

fn optional_string(args: &Map<String, Value>, key: &str) -> Result<Option<String>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Some(_) => Err(RpcError::invalid_params(format!(
            "argument `{key}` must be a string"
        ))),
    }
}

fn optional_usize(args: &Map<String, Value>, key: &str) -> Result<Option<usize>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => {
            let value = number.as_u64().ok_or_else(|| {
                RpcError::invalid_params(format!("argument `{key}` must be a non-negative integer"))
            })?;
            usize::try_from(value)
                .map(Some)
                .map_err(|_| RpcError::invalid_params(format!("argument `{key}` is too large")))
        }
        Some(_) => Err(RpcError::invalid_params(format!(
            "argument `{key}` must be an integer"
        ))),
    }
}

fn optional_kind(args: &Map<String, Value>, key: &str) -> Result<Option<SymbolKind>, RpcError> {
    let Some(raw) = optional_string(args, key)? else {
        return Ok(None);
    };
    raw.parse::<SymbolKind>()
        .map(Some)
        .map_err(RpcError::invalid_params)
}

/// Format symbol search hits as compact text lines.
pub fn format_symbol_list(query: &str, symbols: &[Symbol]) -> String {
    // Re-exported by the crate root for the CLI's one-shot output.
    format_symbol_list_impl(query, symbols)
}

fn format_symbol_list_impl(query: &str, symbols: &[Symbol]) -> String {
    if symbols.is_empty() {
        return if query.is_empty() {
            "No symbols are indexed.".to_string()
        } else {
            format!("No symbols matched `{query}`.")
        };
    }
    let mut out = if query.is_empty() {
        format!("{} indexed symbol(s):", symbols.len())
    } else {
        format!("{} symbol(s) matching `{query}`:", symbols.len())
    };
    for symbol in symbols {
        out.push_str(&format!(
            "\n{}:{} [{}] {} — {}",
            symbol.file_path,
            symbol.start_line,
            symbol.kind.as_str(),
            symbol.qualified_name,
            symbol.signature
        ));
    }
    out
}

/// Format the outcome of a full incremental repository scan.
pub fn format_index_stats(stats: &IndexStats) -> String {
    format_index_stats_impl(stats)
}

fn format_index_stats_impl(stats: &IndexStats) -> String {
    let mut out = format!(
        "Indexed {} of {} scanned file(s): {} unchanged, {} removed, {} ignored; {} symbol(s), {} edge(s), {} import(s) in {:.3} ms.",
        stats.files_indexed,
        stats.files_scanned,
        stats.files_unchanged,
        stats.files_removed,
        stats.files_ignored,
        stats.symbols_indexed,
        stats.edges_indexed,
        stats.imports_indexed,
        stats.duration_ms
    );
    if !stats.errors.is_empty() {
        out.push_str(&format!(" {} error(s):", stats.errors.len()));
        for error in &stats.errors {
            out.push_str(&format!("\n  - {error}"));
        }
    }
    out
}

/// Format the outcome of a single-file incremental index operation.
pub fn format_file_index(result: &FileIndexResult) -> String {
    format_file_index_impl(result)
}

fn format_file_index_impl(result: &FileIndexResult) -> String {
    use packreap_graph_core::FileIndexStatus;

    match result.status {
        FileIndexStatus::Indexed => format!(
            "Indexed `{}`: {} symbol(s), {} edge(s), {} import(s) in {:.3} ms.",
            result.path, result.symbols, result.edges, result.imports, result.duration_ms
        ),
        FileIndexStatus::Unchanged => format!(
            "`{}` is unchanged; nothing to reindex ({:.3} ms).",
            result.path, result.duration_ms
        ),
        FileIndexStatus::Removed => format!(
            "Removed `{}` from the index in {:.3} ms.",
            result.path, result.duration_ms
        ),
        FileIndexStatus::Ignored => format!(
            "Skipped `{}`: {} ({:.3} ms).",
            result.path,
            result.reason.as_deref().unwrap_or("ignored"),
            result.duration_ms
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_exposes_expected_tools_with_schemas() {
        let tools = definitions();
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
        for tool in &tools {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(
                tool["description"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty())
            );
        }
    }

    #[test]
    fn argument_helpers_validate_types() {
        let args = json!({ "symbol": "  greet  ", "depth": 2, "kind": "method", "file_hint": "" });
        let args = args.as_object().expect("object");
        assert_eq!(required_string(args, "symbol").expect("symbol"), "greet");
        assert_eq!(optional_usize(args, "depth").expect("depth"), Some(2));
        assert_eq!(
            optional_kind(args, "kind").expect("kind"),
            Some(SymbolKind::Method)
        );
        assert_eq!(optional_string(args, "file_hint").expect("hint"), None);
        assert!(required_string(args, "path").is_err());

        let bad_kind = json!({ "kind": "bogus" });
        let bad_kind = bad_kind.as_object().expect("object");
        assert!(optional_kind(bad_kind, "kind").is_err());
        let bad_limit = json!({ "limit": -1 });
        let bad_limit = bad_limit.as_object().expect("object");
        assert!(optional_usize(bad_limit, "limit").is_err());
    }
}
