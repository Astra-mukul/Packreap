use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::compressor::formatter::OutputFormat;

#[derive(Parser, Debug)]
#[command(
    name = "packreap",
    version,
    about = "Low-memory repository cleaner and context packer for AI coding agents"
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
