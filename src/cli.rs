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
}
