use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::Parser;

use packreap::cli::{CleanArgs, Cli, Commands, PackArgs};
use packreap::{cleaner, compressor};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Clean(args) => {
            run_clean(args);
            Ok(())
        }
        Commands::Pack(args) => run_pack(args),
    }
}

fn validate_root(path: &Path) -> anyhow::Result<PathBuf> {
    if !path.exists() {
        anyhow::bail!("path does not exist: {}", path.display());
    }
    if !path.is_dir() {
        anyhow::bail!("path is not a directory: {}", path.display());
    }
    Ok(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
}

fn run_clean(args: CleanArgs) {
    let root = match validate_root(&args.path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };

    let opts = cleaner::CleanOptions {
        min_age_days: args.min_age,
        dry_run: args.dry_run,
        permanent: args.permanent,
    };

    let result = cleaner::execute_clean(&root, &opts);

    if args.json {
        match serde_json::to_string_pretty(&result) {
            Ok(s) => println!("{s}"),
            Err(e) => eprintln!("error serializing JSON: {e}"),
        }
        return;
    }

    println!(
        "packreap clean — {} artifact(s) found, {} total",
        result.artifacts.len(),
        result.total_freed_human
    );
    for a in &result.artifacts {
        println!(
            "  [{}] {}  ({})  {}",
            a.status, a.kind, a.size_human, a.path
        );
    }
    if !result.errors.is_empty() {
        eprintln!("\n{} error(s):", result.errors.len());
        for e in &result.errors {
            eprintln!("  {e}");
        }
    }
    if args.dry_run {
        println!("\n(dry-run — nothing was deleted)");
    }
}

fn run_pack(args: PackArgs) -> anyhow::Result<()> {
    let root = validate_root(&args.path)?;
    let t0 = Instant::now();

    let result = compressor::pack(&root, args.budget, args.skeleton, args.no_redact);

    let formatted = compressor::render(&result, args.format);
    let elapsed = t0.elapsed();

    let mut delivered_to: &str = "stdout";
    if let Some(out_path) = &args.out {
        std::fs::write(out_path, &formatted)?;
        delivered_to = "file";
    } else if !args.no_clipboard {
        match copy_to_clipboard(&formatted) {
            Ok(()) => {
                delivered_to = "clipboard";
                println!("Packed context copied to system clipboard.");
            }
            Err(msg) => {
                println!("Clipboard unavailable ({msg}); writing to stdout.");
                std::io::stdout().write_all(formatted.as_bytes())?;
                delivered_to = "stdout";
            }
        }
    } else {
        std::io::stdout().write_all(formatted.as_bytes())?;
    }

    let files_kept = result.files.len();

    eprintln!("\npackreap pack summary:");
    eprintln!("  files packed:       {}", files_kept);
    eprintln!("  input files:        {}", result.input_files);
    eprintln!("  skeletonized:       {}", result.skeleton_count);
    eprintln!("  dropped (budget):   {}", result.dropped_count);
    eprintln!(
        "  tokens:             {} / {}",
        result.total_tokens, args.budget
    );
    eprintln!(
        "  secrets redacted:   {}{}",
        result.secrets_redacted,
        if result.secrets_types.is_empty() {
            String::new()
        } else {
            format!(" ({})", result.secrets_types.join(", "))
        }
    );
    eprintln!("  delivered to:       {}", delivered_to);
    eprintln!(
        "  elapsed:            {:.2}s  ({} files/s)",
        elapsed.as_secs_f64(),
        if elapsed.as_secs_f64() > 0.0 {
            (result.input_files as f64 / elapsed.as_secs_f64()) as u64
        } else {
            0
        }
    );

    Ok(())
}

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_text(text.to_string()).map_err(|e| e.to_string())
}
