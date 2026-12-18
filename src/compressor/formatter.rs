use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use clap::ValueEnum;

use crate::scanner::source::ScanStats;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Xml,
    Markdown,
}

#[derive(Debug, Clone)]
pub struct PackFile {
    pub path: String,
    pub content: String,
    pub tokens: usize,
    pub is_skeleton: bool,
    pub priority: u8,
}

#[derive(Debug, Default)]
pub struct PackResult {
    pub files: Vec<PackFile>,
    pub total_tokens: usize,
    pub secrets_redacted: usize,
    pub secrets_types: Vec<&'static str>,
    pub skeleton_count: usize,
    pub dropped_count: usize,
    pub input_files: usize,
    pub scan_stats: ScanStats,
}

#[derive(Default)]
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: BTreeSet<String>,
}

fn insert_path(root: &mut DirNode, path: &str) {
    let mut parts = path.split('/').filter(|s| !s.is_empty()).peekable();
    let mut node = root;
    while let Some(part) = parts.next() {
        if parts.peek().is_some() {
            node = node.dirs.entry(part.to_string()).or_default();
        } else {
            node.files.insert(part.to_string());
        }
    }
}

enum EntryRef<'a> {
    Dir(&'a str, &'a DirNode),
    File(&'a str),
}

fn render_node(node: &DirNode, prefix: &mut String, out: &mut String) {
    let mut entries: Vec<EntryRef> = Vec::with_capacity(node.dirs.len() + node.files.len());
    for (name, child) in &node.dirs {
        entries.push(EntryRef::Dir(name.as_str(), child));
    }
    for name in &node.files {
        entries.push(EntryRef::File(name.as_str()));
    }
    entries.sort_by(|a, b| {
        let a_dir = matches!(a, EntryRef::Dir(..));
        let b_dir = matches!(b, EntryRef::Dir(..));
        b_dir.cmp(&a_dir).then_with(|| {
            let an = match a {
                EntryRef::Dir(n, _) | EntryRef::File(n) => *n,
            };
            let bn = match b {
                EntryRef::Dir(n, _) | EntryRef::File(n) => *n,
            };
            an.cmp(bn)
        })
    });

    let total = entries.len();
    for (idx, entry) in entries.iter().enumerate() {
        let is_last = idx + 1 == total;
        let connector = if is_last { "└── " } else { "├── " };
        match entry {
            EntryRef::Dir(name, child) => {
                out.push_str(prefix.as_str());
                out.push_str(connector);
                out.push_str(name);
                out.push_str("/\n");
                let prefix_len = prefix.len();
                prefix.push_str(if is_last { "    " } else { "│   " });
                render_node(child, prefix, out);
                prefix.truncate(prefix_len);
            }
            EntryRef::File(name) => {
                out.push_str(prefix.as_str());
                out.push_str(connector);
                out.push_str(name);
                out.push('\n');
            }
        }
    }
}

pub fn render_tree<'a>(paths: impl IntoIterator<Item = &'a str>) -> String {
    let mut root = DirNode::default();
    for p in paths {
        insert_path(&mut root, p);
    }
    let mut out = String::new();
    out.push_str(".\n");
    let mut prefix = String::new();
    render_node(&root, &mut prefix, &mut out);
    out
}

fn push_escaped_xml(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

fn push_escaped_attr(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

fn markdown_fence_for(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("");
    match ext {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" => "python",
        "go" => "go",
        "json" => "json",
        "toml" => "toml",
        "md" => "markdown",
        "yml" | "yaml" => "yaml",
        "sh" | "bash" => "bash",
        "html" => "html",
        "css" => "css",
        _ => "",
    }
}

fn content_capacity(files: &[PackFile], tree: &str) -> usize {
    files
        .iter()
        .map(|f| f.content.len() + f.path.len() + 96)
        .sum::<usize>()
        .saturating_add(tree.len())
        .saturating_add(64)
}

pub fn format_output(files: &[PackFile], tree: &str, format: OutputFormat) -> String {
    match format {
        OutputFormat::Xml => {
            let mut out = String::with_capacity(content_capacity(files, tree));
            out.push_str("<repo_context>\n");
            out.push_str("<tree>\n");
            push_escaped_xml(&mut out, tree);
            out.push_str("</tree>\n");
            out.push_str("<files>\n");
            for f in files {
                out.push_str("<file path=\"");
                push_escaped_attr(&mut out, &f.path);
                out.push_str("\" tokens=\"");
                write!(out, "{}", f.tokens).expect("writing to String cannot fail");
                out.push_str("\" skeleton=\"");
                out.push_str(if f.is_skeleton { "true" } else { "false" });
                out.push_str("\">\n");
                push_escaped_xml(&mut out, &f.content);
                out.push_str("\n</file>\n");
            }
            out.push_str("</files>\n");
            out.push_str("</repo_context>\n");
            out
        }
        OutputFormat::Markdown => {
            let mut out = String::with_capacity(content_capacity(files, tree));
            out.push_str("# Repository Context\n\n");
            out.push_str("## Directory Tree\n\n```\n");
            out.push_str(tree);
            out.push_str("```\n\n");
            out.push_str("## Files\n\n");
            for f in files {
                out.push_str("### `");
                out.push_str(&f.path);
                out.push_str("` (");
                write!(out, "{}", f.tokens).expect("writing to String cannot fail");
                out.push_str(" tokens, skeleton: ");
                out.push_str(if f.is_skeleton { "true" } else { "false" });
                out.push_str(")\n\n");
                let fence = markdown_fence_for(&f.path);
                out.push_str("```");
                out.push_str(fence);
                out.push('\n');
                out.push_str(&f.content);
                if !f.content.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("```\n\n");
            }
            out
        }
    }
}
