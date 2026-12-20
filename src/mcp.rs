//! MCP stdio server entry point for `packreap mcp`.

use anyhow::{Context as _, Result};
use packreap_graph_mcp::{serve_stdio, BridgeBackend};

use crate::cli::McpArgs;
use crate::graph::{build_runtime, init_tracing, resolve_root};

/// Run the MCP JSON-RPC server over stdin/stdout until the client closes input.
pub fn run_mcp(args: McpArgs) -> Result<()> {
    init_tracing("warn");
    let root = resolve_root(args.root.as_deref())?;
    let backend = BridgeBackend::new(root, args.socket, !args.no_fallback);
    let runtime = build_runtime()?;
    runtime
        .block_on(serve_stdio(backend))
        .context("MCP stdio bridge failed")
}
