use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::Parser;

use packreap::cli::{CheckArgs, CleanArgs, Cli, Commands, GraphArgs, PackArgs};
use packreap::paths::display_path;
use packreap::{check, cleaner, compressor, graph, mcp};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Clean(args) => run_clean(args),
        Commands::Pack(args) => run_pack(args),
        Commands::Check(args) => {
            let passed = run_check(args)?;
            if !passed {
                let _ = std::io::stdout().flush();
                std::process::exit(1);
            }
            Ok(())
        }
        Commands::Graph(GraphArgs { globals, command }) => graph::run_graph(globals, command),
        Commands::Mcp(args) => mcp::run_mcp(args),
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

/// Resolve `--out` so it can be excluded from the scan even when the file does
/// not exist yet.
fn resolve_output_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match (parent.canonicalize(), path.file_name()) {
        (Ok(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

#[derive(Clone, Copy)]
struct Style {
    enabled: bool,
}

impl Style {
    fn detect(json: bool) -> Self {
        let enabled = !json
            && std::io::stdout().is_terminal()
            && std::io::stderr().is_terminal()
            && std::env::var_os("NO_COLOR").is_none();
        Self { enabled }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.enabled {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
}

fn group_digits(value: u64) -> String {
    let raw = value.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (index, ch) in raw.chars().enumerate() {
        if index > 0 && (raw.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn summary_row(style: Style, label: &str, value: &str) {
    let padded = format!("{label:<18}");
    eprintln!("  {} {}", style.paint("2", &padded), value);
}

fn run_clean(args: CleanArgs) -> anyhow::Result<()> {
    let root = validate_root(&args.path)?;
    let style = Style::detect(args.json);

    let opts = cleaner::CleanOptions {
        min_age_days: args.min_age,
        dry_run: args.dry_run,
        permanent: args.permanent,
        exclude_dirs: args.exclude_dir,
    };

    let result = cleaner::execute_clean(&root, &opts);

    if args.json {
        let json = serde_json::to_string_pretty(&result)?;
        println!("{json}");
        return Ok(());
    }

    println!("{}", style.paint("1;36", "packreap clean"));
    println!("  root: {}", display_path(&root));
    println!(
        "  {} artifact(s), {} reclaimable",
        result.artifacts.len(),
        result.total_freed_human
    );

    if !result.artifacts.is_empty() {
        let status_width = result
            .artifacts
            .iter()
            .map(|a| a.status.len())
            .max()
            .unwrap_or(6)
            .max(6);
        let kind_width = result
            .artifacts
            .iter()
            .map(|a| a.kind.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let size_width = result
            .artifacts
            .iter()
            .map(|a| a.size_human.len())
            .max()
            .unwrap_or(4)
            .max(4);

        println!();
        println!(
            "  {}  {}  {}  {}",
            style.paint("2", &format!("{:<status_width$}", "STATUS")),
            style.paint("2", &format!("{:<kind_width$}", "KIND")),
            style.paint("2", &format!("{:>size_width$}", "SIZE")),
            style.paint("2", "PATH")
        );

        for artifact in &result.artifacts {
            let code = match artifact.status.as_str() {
                "deleted" => "32",
                "would_delete" => "33",
                _ => "0",
            };
            let status = style.paint(code, &format!("{:<status_width$}", artifact.status));
            println!(
                "  {}  {:<kind_width$}  {:>size_width$}  {}",
                status, artifact.kind, artifact.size_human, artifact.path
            );
        }
    } else {
        println!("  no removable artifacts found");
    }

    if args.dry_run {
        println!();
        println!("{}", style.paint("33", "dry-run — nothing was deleted"));
    }

    if !result.errors.is_empty() {
        eprintln!();
        eprintln!(
            "{}",
            style.paint(
                "31",
                &format!("{} artifact(s) could not be removed:", result.errors.len())
            )
        );
        for error in &result.errors {
            eprintln!("  {error}");
        }
    }

    Ok(())
}

fn run_pack(args: PackArgs) -> anyhow::Result<()> {
    let root = validate_root(&args.path)?;
    let style = Style::detect(false);
    let started = Instant::now();

    let skip_paths: Vec<PathBuf> = args
        .out
        .as_deref()
        .map(resolve_output_path)
        .into_iter()
        .collect();

    let opts = compressor::PackOptions {
        budget: args.budget,
        force_skeleton: args.skeleton,
        no_redact: args.no_redact,
        max_file_bytes: args.max_file_size,
        include: args.include,
        exclude: args.exclude,
        skip_paths,
    };

    let result = compressor::pack_with_options(&root, &opts)?;
    let formatted = compressor::render(&result, args.format);
    let elapsed = started.elapsed();

    let delivered_to = if let Some(out_path) = &args.out {
        std::fs::write(out_path, &formatted)?;
        format!("file ({})", display_path(out_path))
    } else if !args.no_clipboard {
        match copy_to_clipboard(&formatted) {
            Ok(()) => {
                eprintln!("Packed context copied to the system clipboard.");
                "clipboard".to_string()
            }
            Err(msg) => {
                eprintln!("Clipboard unavailable ({msg}); writing to stdout.");
                std::io::stdout().write_all(formatted.as_bytes())?;
                "stdout".to_string()
            }
        }
    } else {
        std::io::stdout().write_all(formatted.as_bytes())?;
        "stdout".to_string()
    };

    let secrets = if result.secrets_types.is_empty() {
        group_digits(result.secrets_redacted as u64)
    } else {
        format!(
            "{} ({})",
            group_digits(result.secrets_redacted as u64),
            result.secrets_types.join(", ")
        )
    };

    eprintln!();
    eprintln!("{}", style.paint("1;36", "packreap pack"));
    summary_row(style, "root", &display_path(&root));
    summary_row(
        style,
        "files packed",
        &group_digits(result.files.len() as u64),
    );
    summary_row(
        style,
        "input files",
        &group_digits(result.input_files as u64),
    );
    summary_row(
        style,
        "skeletonized",
        &group_digits(result.skeleton_count as u64),
    );
    summary_row(style, "dropped", &group_digits(result.dropped_count as u64));
    summary_row(
        style,
        "tokens",
        &format!(
            "{} / {}",
            group_digits(result.total_tokens as u64),
            group_digits(args.budget as u64)
        ),
    );
    summary_row(style, "secrets redacted", &secrets);
    summary_row(style, "delivered to", &delivered_to);

    let files_per_second = if elapsed.as_secs_f64() > 0.0 {
        (result.input_files as f64 / elapsed.as_secs_f64()) as u64
    } else {
        0
    };
    summary_row(
        style,
        "elapsed",
        &format!(
            "{:.2}s ({} files/s)",
            elapsed.as_secs_f64(),
            files_per_second
        ),
    );

    if args.stats {
        let stats = result.scan_stats;
        eprintln!();
        eprintln!("{}", style.paint("1;36", "filter stats"));
        summary_row(
            style,
            "skipped binary",
            &group_digits(stats.skipped_binary as u64),
        );
        summary_row(
            style,
            "skipped lockfile",
            &group_digits(stats.skipped_lockfile as u64),
        );
        summary_row(
            style,
            "skipped minified",
            &group_digits(stats.skipped_minified as u64),
        );
        summary_row(
            style,
            "skipped oversized",
            &group_digits(stats.skipped_oversized as u64),
        );
        summary_row(
            style,
            "skipped excluded",
            &group_digits(stats.skipped_excluded as u64),
        );
        summary_row(
            style,
            "skipped output",
            &group_digits(stats.skipped_output as u64),
        );
        summary_row(
            style,
            "skipped unreadable",
            &group_digits(stats.skipped_unreadable as u64),
        );
    }

    Ok(())
}

fn run_check(args: CheckArgs) -> anyhow::Result<bool> {
    let root = validate_root(&args.path)?;
    let style = Style::detect(args.json);
    let opts = check::CheckOptions {
        max_file_bytes: args.max_file_size,
        include: args.include,
        exclude: args.exclude,
    };
    let report = check::run_check(&root, &opts)?;

    if args.json {
        let json = serde_json::to_string_pretty(&report)?;
        println!("{json}");
    } else {
        println!("{}", style.paint("1;36", "packreap check"));
        println!("  root: {}", display_path(&root));
        let status_code = match report.status {
            check::CheckStatus::Ready => "32",
            check::CheckStatus::Review => "33",
            check::CheckStatus::Blocked => "31",
        };
        println!(
            "  status: {}",
            style.paint(status_code, &report.status.label().to_uppercase())
        );
        println!(
            "  files scanned: {} (~{} tokens, {})",
            group_digits(report.files_scanned as u64),
            group_digits(report.input_tokens as u64),
            humansize::format_size(report.input_bytes, humansize::DECIMAL)
        );

        if report.secret_count == 0 {
            println!("  secrets: none detected");
        } else {
            let types = if report.secret_types.is_empty() {
                String::new()
            } else {
                format!(" ({})", report.secret_types.join(", "))
            };
            println!(
                "  {}",
                style.paint(
                    "31",
                    &format!(
                        "secrets: {} in {} file(s){}",
                        report.secret_count,
                        report.secret_files.len(),
                        types
                    )
                )
            );
            println!();
            println!("  {}", style.paint("2", "SECRET FINDINGS"));
            for file in &report.secret_files {
                for hit in &file.hits {
                    println!("  {}:{}  {}", file.path, hit.line, hit.rule);
                }
            }
        }

        if report.artifact_count == 0 {
            println!("  artifacts: none found");
        } else {
            println!(
                "  artifacts: {} ({} reclaimable)",
                report.artifact_count, report.artifact_bytes_human
            );
            for artifact in &report.artifacts {
                println!(
                    "  {}  {}  {}",
                    artifact.size_human, artifact.kind, artifact.path
                );
            }
        }

        let skipped_total = report.skipped_binary
            + report.skipped_lockfile
            + report.skipped_minified
            + report.skipped_oversized
            + report.skipped_excluded
            + report.skipped_unreadable;
        if skipped_total > 0 {
            println!();
            println!("{}", style.paint("1;36", "skipped files"));
            summary_row(
                style,
                "skipped binary",
                &group_digits(report.skipped_binary as u64),
            );
            summary_row(
                style,
                "skipped lockfile",
                &group_digits(report.skipped_lockfile as u64),
            );
            summary_row(
                style,
                "skipped minified",
                &group_digits(report.skipped_minified as u64),
            );
            summary_row(
                style,
                "skipped oversized",
                &group_digits(report.skipped_oversized as u64),
            );
            summary_row(
                style,
                "skipped excluded",
                &group_digits(report.skipped_excluded as u64),
            );
            summary_row(
                style,
                "skipped unreadable",
                &group_digits(report.skipped_unreadable as u64),
            );
        }

        println!();
        let message = match report.status {
            check::CheckStatus::Ready => "repository is ready to pack and share",
            check::CheckStatus::Review => "review cleanup warnings before sharing",
            check::CheckStatus::Blocked => {
                "secrets detected — redact or remove them before sharing"
            }
        };
        println!("{}", style.paint(status_code, message));
    }

    let failed = (args.fail_on_secrets && report.secret_count > 0)
        || (args.strict && report.status != check::CheckStatus::Ready);
    if failed {
        let reason = if report.secret_count > 0 {
            format!("{} secret(s) detected", report.secret_count)
        } else {
            "repository is not ready (see warnings)".to_string()
        };
        eprintln!("packreap check failed: {reason}");
    }
    Ok(!failed)
}

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_text(text.to_string()).map_err(|e| e.to_string())
}
