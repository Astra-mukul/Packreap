use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use packreap_graph_core::SymbolKind;

use crate::compressor::formatter::OutputFormat;

#[derive(Parser, Debug)]
#[command(
    name = "packreap",
    version,
    about = "Low-memory repository toolkit: pack context, audit secrets, clean artifacts, and index code graphs for AI agents",
    long_about = "Packreap prepares repositories for AI coding agents. It packs secret-redacted context bundles, audits repositories before sharing, safely cleans build artifacts, and maintains a local code graph (AST index, daemon, and MCP server) for surgical symbol-level context."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Remove multi-language build artifacts safely (trash by default)
    Clean(CleanArgs),
    /// Pack repository context for AI agents with secret redaction
    Pack(PackArgs),
    /// Audit a repository for leaked secrets, build artifacts, and oversized files
    Check(CheckArgs),
    /// Query and manage the local code graph (daemon, symbols, context, impact)
    Graph(GraphArgs),
    /// Run the MCP stdio server so AI agents can query the code graph
    Mcp(McpArgs),
}

#[derive(Args, Debug)]
pub struct CleanArgs {
    /// Root path to scan
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Only remove artifacts whose newest file is older than N days
    #[arg(long)]
    pub min_age: Option<u64>,

    /// Report what would be deleted without deleting
    #[arg(long)]
    pub dry_run: bool,

    /// Permanently delete instead of moving to the OS trash
    #[arg(long)]
    pub permanent: bool,

    /// Protect matching artifact directories (repeatable name or glob)
    #[arg(long, value_name = "NAME_OR_GLOB")]
    pub exclude_dir: Vec<String>,

    /// Emit a JSON summary
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct PackArgs {
    /// Root path to scan
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Token budget (approximate o200k_base estimate)
    #[arg(long, default_value_t = 100_000)]
    pub budget: usize,

    /// Skeletonize every included file
    #[arg(long)]
    pub skeleton: bool,

    /// Disable secret / PII redaction (NOT recommended)
    #[arg(long)]
    pub no_redact: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = OutputFormat::Xml)]
    pub format: OutputFormat,

    /// Write the packed context to a file (instead of clipboard/stdout)
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Do not copy the packed context to the system clipboard
    #[arg(long)]
    pub no_clipboard: bool,

    /// Only include matching paths (repeatable glob)
    #[arg(long, value_name = "GLOB")]
    pub include: Vec<String>,

    /// Skip matching paths (repeatable glob)
    #[arg(long, value_name = "GLOB")]
    pub exclude: Vec<String>,

    /// Skip files larger than this size (bytes or e.g. 512KB, 1MB)
    #[arg(
        long,
        value_name = "BYTES_OR_SIZE",
        default_value = "1MB",
        value_parser = parse_size_arg
    )]
    pub max_file_size: u64,

    /// Show skipped-file and filtering details
    #[arg(long, visible_alias = "verbose")]
    pub stats: bool,
}

#[derive(Args, Debug)]
pub struct CheckArgs {
    /// Root path to scan
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Only include matching paths (repeatable glob)
    #[arg(long, value_name = "GLOB")]
    pub include: Vec<String>,

    /// Skip matching paths (repeatable glob)
    #[arg(long, value_name = "GLOB")]
    pub exclude: Vec<String>,

    /// Skip files larger than this size (bytes or e.g. 512KB, 1MB)
    #[arg(
        long,
        value_name = "BYTES_OR_SIZE",
        default_value = "1MB",
        value_parser = parse_size_arg
    )]
    pub max_file_size: u64,

    /// Emit a JSON report
    #[arg(long)]
    pub json: bool,

    /// Exit with status 1 when any secret is detected
    #[arg(long)]
    pub fail_on_secrets: bool,

    /// Exit with status 1 unless the repository is completely ready
    #[arg(long)]
    pub strict: bool,
}

/// Global options for the `graph` command family.
#[derive(Args, Debug, Clone, Default)]
pub struct GraphGlobals {
    /// Project root directory (defaults to the current directory)
    #[arg(long, global = true, env = "PACKREAP_GRAPH_ROOT", value_name = "DIR")]
    pub root: Option<PathBuf>,

    /// Override the daemon IPC endpoint name (defaults to a hash of the project root)
    #[arg(
        long,
        global = true,
        env = "PACKREAP_GRAPH_SOCKET",
        value_name = "NAME"
    )]
    pub socket: Option<String>,
}

#[derive(Args, Debug, Clone)]
pub struct GraphArgs {
    #[command(flatten)]
    pub globals: GraphGlobals,

    #[command(subcommand)]
    pub command: GraphCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum GraphCommand {
    /// Run the Packreap Graph daemon in the foreground (watcher, hot cache, IPC server)
    Serve(GraphServeArgs),
    /// Show daemon status and graph statistics
    Status(GraphOutputArgs),
    /// Incrementally index the repository (or one file with --file)
    Index(GraphIndexArgs),
    /// Print exact source for a symbol plus signature-only callers/callees
    Context(GraphContextArgs),
    /// Print the signature-only outline of an indexed file
    Skeleton(GraphSkeletonArgs),
    /// Show symbols and files affected by changing a symbol
    Impact(GraphImpactArgs),
    /// Search indexed symbols by name, qualified name, signature, or doc comment
    Search(GraphSearchArgs),
    /// List indexed source files
    Files(GraphOutputArgs),
    /// Ask a running daemon to shut down
    Shutdown,
}

#[derive(Args, Debug, Clone)]
pub struct GraphServeArgs {
    /// SQLite database path (defaults to <root>/.packreap/graph.db)
    #[arg(long, env = "PACKREAP_GRAPH_DB", value_name = "PATH")]
    pub db: Option<PathBuf>,

    /// Filesystem watcher debounce window in milliseconds (minimum 10)
    #[arg(
        long,
        env = "PACKREAP_GRAPH_DEBOUNCE_MS",
        default_value_t = packreap_graph_daemon::DEFAULT_DEBOUNCE_MS,
        value_name = "MS"
    )]
    pub debounce_ms: u64,

    /// Disable the filesystem watcher (serve IPC queries only)
    #[arg(long)]
    pub no_watch: bool,
}

#[derive(Args, Debug, Clone, Default)]
pub struct GraphOutputArgs {
    /// Print raw JSON instead of formatted text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct GraphIndexArgs {
    /// Index a single file (project-relative or absolute inside the root) instead of the whole repository
    #[arg(long, value_name = "PATH")]
    pub file: Option<String>,

    /// Print raw JSON instead of formatted text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct GraphContextArgs {
    /// Symbol name or qualified name
    pub symbol: String,

    /// Project-relative file hint to disambiguate same-named symbols
    #[arg(long)]
    pub file_hint: Option<String>,

    /// Caller/callee traversal depth (clamped to 0..=3)
    #[arg(long, default_value_t = 1)]
    pub depth: usize,

    /// Print raw JSON instead of formatted text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct GraphSkeletonArgs {
    /// Project-relative path of the indexed file
    pub path: String,

    /// Print raw JSON instead of formatted text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct GraphImpactArgs {
    /// Symbol name or qualified name
    pub symbol: String,

    /// Project-relative file hint to disambiguate same-named symbols
    #[arg(long)]
    pub file_hint: Option<String>,

    /// Traversal depth (clamped to 1..=3)
    #[arg(long, default_value_t = 1)]
    pub depth: usize,

    /// Print raw JSON instead of formatted text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct GraphSearchArgs {
    /// Query text; an empty string lists symbols alphabetically
    #[arg(default_value = "")]
    pub query: String,

    /// Optional symbol kind filter
    #[arg(long, value_parser = parse_symbol_kind)]
    pub kind: Option<SymbolKind>,

    /// Maximum number of symbols to return (1-100)
    #[arg(long, default_value_t = 20)]
    pub limit: usize,

    /// Print raw JSON instead of formatted text
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct McpArgs {
    /// Project root directory (defaults to the current directory)
    #[arg(long, env = "PACKREAP_GRAPH_ROOT", value_name = "DIR")]
    pub root: Option<PathBuf>,

    /// Override the daemon IPC endpoint name (defaults to a hash of the project root)
    #[arg(long, env = "PACKREAP_GRAPH_SOCKET", value_name = "NAME")]
    pub socket: Option<String>,

    /// Return errors when the daemon is not running instead of using an in-process fallback index
    #[arg(long)]
    pub no_fallback: bool,
}

fn parse_symbol_kind(value: &str) -> Result<SymbolKind, String> {
    value.parse::<SymbolKind>()
}

/// Parse a byte count with optional binary suffix: 1024, 512KB, 1MB, 2GiB.
pub fn parse_size_arg(value: &str) -> Result<u64, String> {
    let raw = value.trim();
    if raw.is_empty() {
        return Err("size must not be empty".to_string());
    }

    let lower = raw.to_ascii_lowercase();
    const UNITS: [(&str, u64); 12] = [
        ("gib", 1 << 30),
        ("gb", 1 << 30),
        ("g", 1 << 30),
        ("mib", 1 << 20),
        ("mb", 1 << 20),
        ("m", 1 << 20),
        ("kib", 1 << 10),
        ("kb", 1 << 10),
        ("k", 1 << 10),
        ("bytes", 1),
        ("byte", 1),
        ("b", 1),
    ];

    let (number, multiplier) = UNITS
        .iter()
        .find_map(|(suffix, multiplier)| {
            lower
                .strip_suffix(suffix)
                .map(|number| (number.trim(), *multiplier))
        })
        .unwrap_or((lower.as_str(), 1));

    let number: f64 = number
        .parse()
        .map_err(|_| format!("invalid size: {value}"))?;
    if !number.is_finite() || number <= 0.0 {
        return Err(format!("size must be greater than zero: {value}"));
    }

    let bytes = number * multiplier as f64;
    if bytes > u64::MAX as f64 {
        return Err(format!("size is too large: {value}"));
    }
    Ok(bytes.round() as u64)
}
