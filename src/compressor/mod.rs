pub mod formatter;
pub mod skeleton;
pub mod tokenizer;

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::scanner::source;
use crate::security::redact::Redactor;

use formatter::{OutputFormat, PackFile, PackResult};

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

/// Lower = higher priority.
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
    ) {
        return 1;
    }

    if rel_path.starts_with("src/")
        || rel_path.starts_with("lib/")
        || rel_path.starts_with("app/")
        || rel_path.starts_with("crates/")
    {
        return 2;
    }

    if rel_path.starts_with("tests/")
        || rel_path.starts_with("test/")
        || rel_path.starts_with("__tests__/")
        || rel_path.contains(".test.")
        || rel_path.contains(".spec.")
    {
        return 4;
    }

    3
}

/// Read a UTF-8 source file without ever pulling more than `MAX_FILE_BYTES`
/// into memory, even if the file grew after the initial scan.
fn read_text_limited(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > source::MAX_FILE_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let capacity = usize::try_from(meta.len()).unwrap_or(0);
    let mut text = String::with_capacity(capacity);
    file.take(source::MAX_FILE_BYTES.saturating_add(1))
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > source::MAX_FILE_BYTES {
        None
    } else {
        Some(text)
    }
}

/// Stream-pack a repository: scan → sort by priority → read/redact/skeleton →
/// enforce budget. Only files that fit are held in memory.
pub fn pack(root: &Path, budget: usize, force_skeleton: bool, no_redact: bool) -> PackResult {
    let redactor = Redactor::new();
    let sources = source::scan_source(root);

    let mut candidates: Vec<(u8, String, PathBuf)> = sources
        .into_iter()
        .map(|sf| {
            let rel = relative_path(&sf.path, root);
            let prio = file_priority(&rel);
            (prio, rel, sf.path)
        })
        .collect();

    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let input_files = candidates.len();
    let mut files: Vec<PackFile> = Vec::new();
    let mut total_tokens = 0usize;
    let mut secrets_redacted = 0usize;
    let mut secrets_types: Vec<&'static str> = Vec::new();
    let mut skeleton_count = 0usize;
    let mut dropped_count = 0usize;

    for (prio, rel, abs) in candidates {
        if total_tokens >= budget {
            break;
        }

        let raw = match read_text_limited(&abs) {
            Some(s) => s,
            None => {
                dropped_count += 1;
                continue;
            }
        };

        let (redacted_text, redact_count, redact_types) = if no_redact {
            (raw, 0usize, Vec::new())
        } else {
            let r = redactor.redact(&raw);
            (r.text, r.count, r.types)
        };
        secrets_redacted += redact_count;
        for t in redact_types {
            if !secrets_types.contains(&t) {
                secrets_types.push(t);
            }
        }

        let (content, is_skel, tokens) = if force_skeleton {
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
            if total_tokens + raw_tokens <= budget {
                (redacted_text, false, raw_tokens)
            } else {
                match skeleton::skeletonize_if_smaller(&redacted_text, &abs) {
                    Some(skel) => {
                        let skel_tokens = tokenizer::estimate_tokens(&skel);
                        if total_tokens + skel_tokens <= budget {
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

        if total_tokens + tokens > budget {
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

    PackResult {
        files,
        total_tokens,
        secrets_redacted,
        secrets_types,
        skeleton_count,
        dropped_count,
        input_files,
    }
}

/// Convenience: full render for the requested format.
pub fn render(result: &PackResult, format: OutputFormat) -> String {
    let tree = formatter::render_tree(result.files.iter().map(|f| f.path.as_str()));
    formatter::format_output(&result.files, &tree, format)
}
