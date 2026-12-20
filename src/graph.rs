//! `packreap graph` commands: daemon lifecycle plus direct graph queries.
//!
//! Query and index commands talk to a running daemon over local IPC first and
//! fall back to a one-shot in-process index when no daemon is reachable.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _, Result};
use packreap_graph_core::{
    format_impact, ContextResult, FileIndexResult, FileRecord, ImpactResult, IndexStats,
    SkeletonResult, Symbol,
};
use packreap_graph_daemon::{
    run_daemon, DaemonClient, DaemonConfig, DaemonError, DaemonState, DaemonStatus, Request,
};
use packreap_graph_mcp::{format_file_index, format_index_stats, format_symbol_list};
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::cli::{
    GraphCommand, GraphContextArgs, GraphGlobals, GraphImpactArgs, GraphIndexArgs, GraphSearchArgs,
    GraphServeArgs, GraphSkeletonArgs,
};

/// Initialize stderr tracing once for graph/MCP commands.
pub fn init_tracing(default_filter: &str) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_filter));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .try_init();
}

/// Build the small multi-threaded runtime used only by async graph/MCP commands.
pub fn build_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("packreap-graph")
        .enable_all()
        .build()
        .context("failed to start async runtime")
}

/// Resolve and validate a project root directory.
pub fn resolve_root(root: Option<&Path>) -> Result<PathBuf> {
    let candidate = match root {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir().context("failed to determine the current directory")?,
    };
    let canonical = std::fs::canonicalize(&candidate)
        .with_context(|| format!("project root `{}` is not accessible", candidate.display()))?;
    if !canonical.is_dir() {
        bail!("project root `{}` is not a directory", canonical.display());
    }
    Ok(canonical)
}

/// Execute one `packreap graph` invocation.
pub fn run_graph(globals: GraphGlobals, command: GraphCommand) -> Result<()> {
    let default_filter = match command {
        GraphCommand::Serve(_) => "info",
        _ => "warn",
    };
    init_tracing(default_filter);
    let root = resolve_root(globals.root.as_deref())?;
    let socket = globals.socket;
    let runtime = build_runtime()?;
    runtime.block_on(run_graph_async(root, socket, command))
}

async fn run_graph_async(
    root: PathBuf,
    socket: Option<String>,
    command: GraphCommand,
) -> Result<()> {
    match command {
        GraphCommand::Serve(args) => run_serve(&root, socket, args).await,
        GraphCommand::Status(output) => run_status(&root, socket, output.json).await,
        GraphCommand::Shutdown => run_shutdown(&root, socket).await,
        GraphCommand::Index(args) => run_index(&root, socket, args).await,
        GraphCommand::Context(args) => run_context(&root, socket, args).await,
        GraphCommand::Skeleton(args) => run_skeleton(&root, socket, args).await,
        GraphCommand::Impact(args) => run_impact(&root, socket, args).await,
        GraphCommand::Search(args) => run_search(&root, socket, args).await,
        GraphCommand::Files(output) => run_files(&root, socket, output.json).await,
    }
}

async fn run_serve(root: &Path, socket: Option<String>, args: GraphServeArgs) -> Result<()> {
    let mut config = DaemonConfig::for_root(root);
    config.db_path = args.db;
    config.socket_name = socket;
    config.debounce = Duration::from_millis(args.debounce_ms.max(10));
    run_daemon(config, !args.no_watch).await
}

async fn run_status(root: &Path, socket: Option<String>, json: bool) -> Result<()> {
    let client = client_for(root, socket);
    match client.call(&Request::Status).await {
        Ok(value) => {
            if json {
                print_json(&value)
            } else {
                let status: DaemonStatus = serde_json::from_value(value)?;
                print_block(&status.summary());
                Ok(())
            }
        }
        Err(DaemonError::Unavailable { .. }) => {
            eprintln!(
                "Packreap Graph daemon is not running for {} (socket `{}`).",
                root.display(),
                client.socket_name()
            );
            eprintln!(
                "Start it with `packreap graph --root {} serve`.",
                root.display()
            );
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

async fn run_shutdown(root: &Path, socket: Option<String>) -> Result<()> {
    let client = client_for(root, socket);
    match client.call(&Request::Shutdown).await {
        Ok(_) => {
            println!("Packreap Graph daemon shutdown requested.");
            Ok(())
        }
        Err(DaemonError::Unavailable { .. }) => {
            eprintln!(
                "Packreap Graph daemon is not running for {}.",
                root.display()
            );
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

async fn run_index(root: &Path, socket: Option<String>, args: GraphIndexArgs) -> Result<()> {
    let local = OnceCell::new();
    let is_full_scan = args.file.is_none();
    let request = match args.file {
        Some(path) => Request::IndexFile { path },
        None => Request::IndexAll,
    };
    let value = execute(root, socket, &local, &request).await?;
    if args.json {
        return print_json(&value);
    }
    if is_full_scan {
        let stats: IndexStats = serde_json::from_value(value)?;
        print_block(&format_index_stats(&stats));
    } else {
        let result: FileIndexResult = serde_json::from_value(value)?;
        print_block(&format_file_index(&result));
    }
    Ok(())
}

async fn run_context(root: &Path, socket: Option<String>, args: GraphContextArgs) -> Result<()> {
    let local = OnceCell::new();
    let request = Request::AssembleContext {
        symbol: args.symbol,
        file_hint: args.file_hint,
        depth: Some(args.depth),
    };
    let value = execute(root, socket, &local, &request).await?;
    if args.json {
        return print_json(&value);
    }
    let result: ContextResult = serde_json::from_value(value)?;
    print_block(&result.content);
    Ok(())
}

async fn run_skeleton(root: &Path, socket: Option<String>, args: GraphSkeletonArgs) -> Result<()> {
    let local = OnceCell::new();
    let request = Request::FileSkeleton { path: args.path };
    let value = execute(root, socket, &local, &request).await?;
    if args.json {
        return print_json(&value);
    }
    let result: SkeletonResult = serde_json::from_value(value)?;
    print_block(&result.content);
    Ok(())
}

async fn run_impact(root: &Path, socket: Option<String>, args: GraphImpactArgs) -> Result<()> {
    let local = OnceCell::new();
    let request = Request::ImpactRadius {
        symbol: args.symbol,
        file_hint: args.file_hint,
        depth: Some(args.depth),
    };
    let value = execute(root, socket, &local, &request).await?;
    if args.json {
        return print_json(&value);
    }
    let result: ImpactResult = serde_json::from_value(value)?;
    print_block(&format_impact(&result));
    Ok(())
}

async fn run_search(root: &Path, socket: Option<String>, args: GraphSearchArgs) -> Result<()> {
    let local = OnceCell::new();
    let request = Request::SearchSymbols {
        query: args.query.clone(),
        kind: args.kind,
        limit: Some(args.limit),
    };
    let value = execute(root, socket, &local, &request).await?;
    if args.json {
        return print_json(&value);
    }
    let symbols: Vec<Symbol> = serde_json::from_value(value)?;
    print_block(&format_symbol_list(&args.query, &symbols));
    Ok(())
}

async fn run_files(root: &Path, socket: Option<String>, json: bool) -> Result<()> {
    let local = OnceCell::new();
    let value = execute(root, socket, &local, &Request::ListFiles).await?;
    if json {
        return print_json(&value);
    }
    let files: Vec<FileRecord> = serde_json::from_value(value)?;
    if files.is_empty() {
        print_block("No indexed files.");
        return Ok(());
    }
    let mut text = String::new();
    for (index, file) in files.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str(&format!(
            "{}  {}  {} lines  {} tokens",
            file.path,
            file.language.as_str(),
            file.line_count,
            file.token_count
        ));
    }
    print_block(&text);
    Ok(())
}

fn client_for(root: &Path, socket: Option<String>) -> DaemonClient {
    match socket {
        Some(name) => DaemonClient::new(name),
        None => DaemonClient::for_root(root),
    }
}

/// Execute a read/index request against the daemon, falling back to a one-shot
/// in-process index when no daemon is reachable.
async fn execute(
    root: &Path,
    socket: Option<String>,
    local: &OnceCell<Arc<DaemonState>>,
    request: &Request,
) -> Result<Value> {
    let client = client_for(root, socket);
    match client.call(request).await {
        Ok(value) => Ok(value),
        Err(DaemonError::Unavailable { .. }) => {
            tracing::debug!(
                socket = client.socket_name(),
                "daemon unavailable; using one-shot in-process index"
            );
            let state = local_state(local, root).await?;
            let request = request.clone();
            let response = tokio::task::spawn_blocking(move || state.handle(&request))
                .await
                .context("in-process request task failed")?;
            response.into_result().map_err(|error| anyhow!("{error}"))
        }
        Err(error) => Err(error.into()),
    }
}

async fn local_state(local: &OnceCell<Arc<DaemonState>>, root: &Path) -> Result<Arc<DaemonState>> {
    local
        .get_or_try_init(|| async {
            let root = root.to_path_buf();
            let state =
                tokio::task::spawn_blocking(move || DaemonState::new(DaemonConfig::for_root(root)))
                    .await
                    .context("in-process startup task failed")??;
            Ok::<Arc<DaemonState>, anyhow::Error>(state)
        })
        .await
        .cloned()
}

fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn print_block(text: &str) {
    print!("{text}");
    if !text.ends_with('\n') {
        println!();
    }
}
