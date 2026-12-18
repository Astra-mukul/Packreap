pub mod formatter;
pub mod skeleton;
pub mod tokenizer;

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::Result;

use crate::scanner::source;
use crate::security::redact::Redactor;

use formatter::{OutputFormat, PackFile, PackResult};

/// Everything that controls a `pack` run. The defaults preserve the original
/// CLI behavior while keeping per-file memory bounded.
#[derive(Debug, Clone)]
pub struct PackOptions {
    pub budget: usize,
    pub force_skeleton: bool,
    pub no_redact: bool,
    pub max_file_bytes: u64,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// Absolute paths that must never be packed (for example `--out`).
    pub skip_paths: Vec<PathBuf>,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            budget: 100_000,
            force_skeleton: false,
            no_redact: false,
            max_file_bytes: source::DEFAULT_MAX_FILE_BYTES,
            include: Vec::new(),
            exclude: Vec::new(),
            skip_paths: Vec::new(),
        }
    }
}

/// Normalize `path` to a forward-slash relative path from `root`.
pub fn relative_path(path: &Path, root: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut parts: Vec<String> = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => parts.push("..".into()),
            _ => {}
        }
    }
    parts.join("/")
}

/// Lower = higher priority. Manifests and entry points are packed first,
/// followed by core source, docs/config, tests, and finally everything else.
pub fn file_priority(rel_path: &str) -> u8 {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let lower = name.to_ascii_lowercase();

    if matches!(
        lower.as_str(),
        "readme.md"
            | "readme"
            | "cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "go.mod"
            | "cmakelists.txt"
            | "makefile"
            | "dockerfile"
            | "compose.yml"
            | "compose.yaml"
            | "tsconfig.json"
            | "rust-toolchain.toml"
    ) {
        return 0;
    }

    if matches!(
        lower.as_str(),
        "main.rs"
            | "main.py"
            | "main.go"
            | "main.ts"
            | "main.js"
            | "main.tsx"
            | "main.jsx"
            | "lib.rs"
            | "lib.py"
            | "index.ts"
            | "index.js"
            | "index.tsx"
            | "index.jsx"
            | "app.ts"
            | "app.js"
            | "app.tsx"
            | "app.jsx"
            | "cli.rs"
            | "cli.py"
            | "server.rs"
            | "server.ts"
            | "server.js"
    ) {
        return 1;
    }

    if rel_path.starts_with("src/")
        || rel_path.starts_with("lib/")
        || rel_path.starts_with("app/")
        || rel_path.starts_with("crates/")
        || rel_path.starts_with("packages/")
        || rel_path.starts_with("internal/")
        || rel_path.starts_with("cmd/")
    {
        return 2;
    }

    if rel_path.starts_with("docs/")
        || lower.ends_with(".md")
        || matches!(
            lower.rsplit('.').next().unwrap_or(""),
            "toml" | "yaml" | "yml" | "json" | "ini" | "cfg" | "conf"
        )
    {
        return 3;
    }

    if rel_path.starts_with("tests/")
        || rel_path.starts_with("test/")
        || rel_path.starts_with("__tests__/")
        || rel_path.contains(".test.")
        || rel_path.contains(".spec.")
    {
        return 4;
    }

    5
}

/// Read a UTF-8 source file without ever pulling more than `max_file_bytes`
/// into memory, even if the file grew after the initial scan.
fn read_text_limited(path: &Path, max_file_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_file_bytes {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let capacity = usize::try_from(meta.len()).unwrap_or(0);
    let mut text = String::with_capacity(capacity);
    file.take(max_file_bytes.saturating_add(1))
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > max_file_bytes {
        None
    } else {
        Some(text)
    }
}

fn path_depth(rel_path: &str) -> usize {
    rel_path.bytes().filter(|b| *b == b'/').count()
}

/// Compatibility wrapper for callers that only need the original behavior.
pub fn pack(root: &Path, budget: usize, force_skeleton: bool, no_redact: bool) -> PackResult {
    pack_with_options(
        root,
        &PackOptions {
            budget,
            force_skeleton,
            no_redact,
            ..PackOptions::default()
        },
    )
    .unwrap_or_default()
}

/// Stream-pack a repository: scan → sort by priority → read/redact/skeleton →
/// enforce budget. Only files that fit are held in memory.
pub fn pack_with_options(root: &Path, opts: &PackOptions) -> Result<PackResult> {
    let redactor = Redactor::new();
    let scan = source::scan_source_with_options(
        root,
        &source::ScanOptions {
            max_file_bytes: opts.max_file_bytes,
            include: opts.include.clone(),
            exclude: opts.exclude.clone(),
            skip_paths: opts.skip_paths.clone(),
        },
    )?;

    let mut candidates: Vec<(u8, usize, String, PathBuf)> = scan
        .files
        .into_iter()
        .map(|sf| {
            let rel = relative_path(&sf.path, root);
            let prio = file_priority(&rel);
            let depth = path_depth(&rel);
            (prio, depth, rel, sf.path)
        })
        .collect();

    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let input_files = candidates.len();
    let mut files: Vec<PackFile> = Vec::new();
    let mut total_tokens = 0usize;
    let mut secrets_redacted = 0usize;
    let mut secrets_types: Vec<&'static str> = Vec::new();
    let mut skeleton_count = 0usize;
    let mut dropped_count = 0usize;

    for (index, (prio, _, rel, abs)) in candidates.into_iter().enumerate() {
        if total_tokens >= opts.budget {
            dropped_count += input_files - index;
            break;
        }

        let raw = match read_text_limited(&abs, opts.max_file_bytes) {
            Some(s) => s,
            None => {
                dropped_count += 1;
                continue;
            }
        };

        let (redacted_text, redact_count, redact_types) = if opts.no_redact {
            (raw, 0usize, Vec::new())
        } else {
            let r = redactor.redact_owned(raw);
            (r.text, r.count, r.types)
        };
        secrets_redacted += redact_count;
        for t in redact_types {
            if !secrets_types.contains(&t) {
                secrets_types.push(t);
            }
        }

        let (content, is_skel, tokens) = if opts.force_skeleton {
            match skeleton::skeletonize_if_smaller(&redacted_text, &abs) {
                Some(skel) => {
                    let t = tokenizer::estimate_tokens(&skel);
                    (skel, true, t)
                }
                None => {
                    let t = tokenizer::estimate_tokens(&redacted_text);
                    (redacted_text, false, t)
                }
            }
        } else {
            let raw_tokens = tokenizer::estimate_tokens(&redacted_text);
            if total_tokens + raw_tokens <= opts.budget {
                (redacted_text, false, raw_tokens)
            } else {
                match skeleton::skeletonize_if_smaller(&redacted_text, &abs) {
                    Some(skel) => {
                        let skel_tokens = tokenizer::estimate_tokens(&skel);
                        if total_tokens + skel_tokens <= opts.budget {
                            (skel, true, skel_tokens)
                        } else {
                            dropped_count += 1;
                            continue;
                        }
                    }
                    None => {
                        dropped_count += 1;
                        continue;
                    }
                }
            }
        };

        if total_tokens + tokens > opts.budget {
            dropped_count += 1;
            continue;
        }

        if is_skel {
            skeleton_count += 1;
        }
        total_tokens += tokens;
        files.push(PackFile {
            path: rel,
            content,
            tokens,
            is_skeleton: is_skel,
            priority: prio,
        });
    }

    Ok(PackResult {
        files,
        total_tokens,
        secrets_redacted,
        secrets_types,
        skeleton_count,
        dropped_count,
        input_files,
        scan_stats: scan.stats,
    })
}

/// Convenience: full render for the requested format.
pub fn render(result: &PackResult, format: OutputFormat) -> String {
    let tree = formatter::render_tree(result.files.iter().map(|f| f.path.as_str()));
    formatter::format_output(&result.files, &tree, format)
}
