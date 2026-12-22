//! Surgical context assembly, file skeletons, and blast-radius analysis.
//!
//! The assembler deliberately returns the three things an agent needs before it
//! edits code: the exact source of the symbol it asked about, signature-only
//! views of callers and callees up to a bounded depth, and a compact answer to
//! "what else is affected if I change this?".

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::GraphDb;
use crate::error::CoreError;
use crate::model::{
    EdgeType, FileRecord, ImportRecord, Language, Symbol, estimate_tokens, token_savings_percent,
};

/// Maximum BFS depth honored by [`assemble_context`] and [`get_impact_radius`].
///
/// Larger caller-supplied depths are clamped to this value so one request can
/// never walk the entire graph.
pub const MAX_CONTEXT_DEPTH: usize = 3;

/// Hard cap on signature-only caller/callee entries included in one context.
pub const MAX_CONTEXT_NEIGHBORS: usize = 40;

/// Hard cap on symbols and on files reported by one impact analysis.
pub const MAX_IMPACT_ENTRIES: usize = 200;

/// Result of [`assemble_context`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextResult {
    /// The resolved target symbol.
    pub symbol: Symbol,
    /// Token-dense XML-tagged Markdown payload for the agent.
    pub content: String,
    /// Symbols represented in `content` (target first, then callers, then callees).
    pub included_symbols: Vec<Symbol>,
    /// Callers reached within the effective depth.
    pub callers: Vec<Symbol>,
    /// Callees reached within the effective depth.
    pub callees: Vec<Symbol>,
    /// Effective traversal depth after clamping to [`MAX_CONTEXT_DEPTH`].
    pub depth: usize,
    /// Heuristic token count of `content`.
    pub token_count: u32,
    /// Heuristic token count of the full source files touched by this result.
    pub baseline_tokens: u32,
    /// Percentage of tokens saved compared to reading those files in full.
    pub savings_percent: f64,
}

/// Signature-only outline of one indexed source file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkeletonResult {
    /// File metadata for the outlined file.
    pub file: FileRecord,
    /// Distinct import statements, deduplicated by line and raw statement text.
    pub imports: Vec<ImportRecord>,
    /// Every indexed symbol in the file, ordered by start line.
    pub symbols: Vec<Symbol>,
    /// Token-dense payload listing imports and signatures without bodies.
    pub content: String,
    /// Heuristic token count of `content`.
    pub token_count: u32,
    /// Heuristic token count of the whole file.
    pub baseline_tokens: u32,
    /// Percentage of tokens saved compared to reading the whole file.
    pub savings_percent: f64,
}

/// One symbol affected by a change, discovered by [`get_impact_radius`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactedSymbol {
    /// The affected symbol.
    pub symbol: Symbol,
    /// 1-based hop distance from the target symbol.
    pub depth: usize,
    /// Reverse relationships that reach this symbol (never `IMPORTS`).
    pub relationships: Vec<EdgeType>,
}

/// One file affected by a change through an `IMPORTS` edge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactedFile {
    /// Project-relative path of the importing file.
    pub file_path: String,
    /// Language of the importing file, when known.
    pub language: Option<Language>,
    /// 1-based hop distance at which the file becomes affected.
    pub depth: usize,
    /// Qualified name of the changed or impacted symbol it imports.
    pub imported_symbol: String,
}

/// Blast-radius report returned by [`get_impact_radius`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactResult {
    /// The symbol whose change was analyzed.
    pub symbol: Symbol,
    /// Effective traversal depth after clamping to `1..=MAX_CONTEXT_DEPTH`.
    pub depth: usize,
    /// Affected symbols (callers, implementors, subclasses, transitively).
    pub symbols: Vec<ImpactedSymbol>,
    /// Affected files (direct and transitive importers of affected symbols).
    pub files: Vec<ImpactedFile>,
}

// ---------------------------------------------------------------------------
// Context assembly
// ---------------------------------------------------------------------------

/// Assemble the minimal, high-signal context needed to work on one symbol.
///
/// The result contains:
///
/// 1. the exact source slice of the target symbol (straight from disk),
/// 2. signature-only views of its callers and callees reached within `depth`
///    hops (clamped to [`MAX_CONTEXT_DEPTH`]), each tagged with the hop depth.
///
/// `file_hint` is an optional project-relative path used to disambiguate when
/// several symbols share `symbol_name`; ambiguous lookups without a resolving
/// hint return [`CoreError::AmbiguousSymbol`].
pub fn assemble_context(
    db: &GraphDb,
    symbol_name: &str,
    file_hint: Option<&str>,
    depth: usize,
) -> Result<ContextResult, CoreError> {
    let symbol = db.resolve_symbol(symbol_name, file_hint)?;
    let depth = depth.min(MAX_CONTEXT_DEPTH);

    let record = db
        .file_record(&symbol.file_path)?
        .ok_or_else(|| CoreError::FileNotIndexed(symbol.file_path.clone()))?;
    let exact_source =
        read_source_lines(db, &symbol.file_path, symbol.start_line, symbol.end_line)?;

    let (callers, callees) = collect_call_neighbors(db, &symbol, depth)?;
    let content = render_context(
        &symbol,
        record.language,
        &exact_source,
        &callers,
        &callees,
        depth,
    );

    let mut included_symbols = Vec::with_capacity(1 + callers.len() + callees.len());
    let mut included_ids: HashSet<i64> = HashSet::new();
    included_symbols.push(symbol.clone());
    included_ids.insert(symbol.id);
    for (neighbor, _) in callers.iter().chain(callees.iter()) {
        if included_ids.insert(neighbor.id) {
            included_symbols.push(neighbor.clone());
        }
    }

    let mut touched_files: Vec<String> = vec![symbol.file_path.clone()];
    for (neighbor, _) in callers.iter().chain(callees.iter()) {
        if !touched_files.contains(&neighbor.file_path) {
            touched_files.push(neighbor.file_path.clone());
        }
    }
    let baseline_tokens = baseline_tokens_for(db, &touched_files)?;
    let token_count = estimate_tokens(&content);

    Ok(ContextResult {
        symbol: symbol.clone(),
        content,
        included_symbols,
        callers: callers.into_iter().map(|(item, _)| item).collect(),
        callees: callees.into_iter().map(|(item, _)| item).collect(),
        depth,
        token_count,
        baseline_tokens,
        savings_percent: token_savings_percent(baseline_tokens, token_count),
    })
}

#[derive(Debug, Clone, Copy)]
enum Direction {
    Callers,
    Callees,
}

/// Neighbor symbols paired with the hop depth at which they were reached.
type NeighborHits = Vec<(Symbol, usize)>;

fn collect_call_neighbors(
    db: &GraphDb,
    target: &Symbol,
    depth: usize,
) -> Result<(NeighborHits, NeighborHits), CoreError> {
    let callers = bfs_neighbors(db, target, depth, Direction::Callers)?;
    let callees = bfs_neighbors(db, target, depth, Direction::Callees)?;
    Ok((callers, callees))
}

fn bfs_neighbors(
    db: &GraphDb,
    target: &Symbol,
    max_depth: usize,
    direction: Direction,
) -> Result<NeighborHits, CoreError> {
    let mut visited: HashSet<i64> = HashSet::new();
    visited.insert(target.id);
    let mut results: Vec<(Symbol, usize)> = Vec::new();
    let mut queue: VecDeque<(i64, usize)> = VecDeque::new();
    queue.push_back((target.id, 0));

    while let Some((current_id, current_depth)) = queue.pop_front() {
        if current_depth >= max_depth || results.len() >= MAX_CONTEXT_NEIGHBORS {
            continue;
        }
        let neighbors = match direction {
            Direction::Callers => db.callers_of(current_id)?,
            Direction::Callees => db.callees_of(current_id)?,
        };
        for neighbor in neighbors {
            if results.len() >= MAX_CONTEXT_NEIGHBORS {
                break;
            }
            if !visited.insert(neighbor.id) {
                continue;
            }
            let next_depth = current_depth + 1;
            let neighbor_id = neighbor.id;
            results.push((neighbor, next_depth));
            if next_depth < max_depth {
                queue.push_back((neighbor_id, next_depth));
            }
        }
    }

    Ok(results)
}

fn render_context(
    symbol: &Symbol,
    language: Language,
    exact_source: &str,
    callers: &[(Symbol, usize)],
    callees: &[(Symbol, usize)],
    depth: usize,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "<context symbol=\"{}\" qualified=\"{}\" kind=\"{}\" file=\"{}\" lines=\"{}-{}\" language=\"{}\" depth=\"{}\">\n",
        escape_xml_attr(&symbol.name),
        escape_xml_attr(&symbol.qualified_name),
        symbol.kind.as_str(),
        escape_xml_attr(&symbol.file_path),
        symbol.start_line,
        symbol.end_line,
        language.as_str(),
        depth,
    ));

    let fence = code_fence(exact_source);
    out.push_str(&format!(
        "<source language=\"{}\" file=\"{}\" start_line=\"{}\" end_line=\"{}\">\n{fence}{}\n{}\n{fence}\n</source>\n",
        language.fence_tag(),
        escape_xml_attr(&symbol.file_path),
        symbol.start_line,
        symbol.end_line,
        language.fence_tag(),
        exact_source,
    ));

    if let Some(doc) = symbol.doc_comment.as_deref() {
        out.push_str(&format!("<doc>{}</doc>\n", cdata(doc)));
    }

    push_neighbor_section(&mut out, "callers", "caller", callers);
    push_neighbor_section(&mut out, "callees", "callee", callees);
    out.push_str("</context>\n");
    out
}

fn push_neighbor_section(out: &mut String, section: &str, item: &str, entries: &[(Symbol, usize)]) {
    if entries.is_empty() {
        out.push_str(&format!("<{section} count=\"0\"/>\n"));
        return;
    }
    out.push_str(&format!("<{section} count=\"{}\">\n", entries.len()));
    for (symbol, depth) in entries {
        out.push_str(&format!(
            "<{item} name=\"{}\" qualified=\"{}\" kind=\"{}\" file=\"{}\" line=\"{}\" depth=\"{}\">{}</{item}>\n",
            escape_xml_attr(&symbol.name),
            escape_xml_attr(&symbol.qualified_name),
            symbol.kind.as_str(),
            escape_xml_attr(&symbol.file_path),
            symbol.start_line,
            depth,
            cdata(&symbol.signature),
        ));
    }
    out.push_str(&format!("</{section}>\n"));
}

fn baseline_tokens_for(db: &GraphDb, files: &[String]) -> Result<u32, CoreError> {
    let mut total: u32 = 0;
    for file in files {
        if let Some(record) = db.file_record(file)? {
            total = total.saturating_add(record.token_count);
        }
    }
    Ok(total)
}

// ---------------------------------------------------------------------------
// File skeleton
// ---------------------------------------------------------------------------

/// Return a signature-only skeleton of one indexed file.
///
/// Imports are collapsed to one entry per source statement (the `imports` table
/// stores one row per imported binding), and symbols are listed without their
/// bodies. `file_path` may be project-relative or an absolute path under the
/// configured project root.
pub fn get_file_skeleton(db: &GraphDb, file_path: &str) -> Result<SkeletonResult, CoreError> {
    let normalized = normalize_file_path(db, file_path)?;
    let record = db
        .file_record(&normalized)?
        .ok_or_else(|| CoreError::FileNotIndexed(normalized.clone()))?;

    let symbols = db.symbols_in_file(&record.path)?;
    let all_imports = db.imports_in_file(&record.path)?;
    let mut seen_statements: HashSet<(u32, String)> = HashSet::new();
    let mut imports: Vec<ImportRecord> = Vec::new();
    for import in all_imports {
        if seen_statements.insert((import.line, import.raw_text.clone())) {
            imports.push(import);
        }
    }

    let content = render_skeleton(&record, &imports, &symbols);
    let token_count = estimate_tokens(&content);
    let baseline_tokens = record.token_count;

    Ok(SkeletonResult {
        file: record,
        imports,
        symbols,
        content,
        token_count,
        baseline_tokens,
        savings_percent: token_savings_percent(baseline_tokens, token_count),
    })
}

/// Render a compact, line-oriented outline: header, deduplicated import
/// statements, then one line per symbol with its signature and no body.
fn render_skeleton(file: &FileRecord, imports: &[ImportRecord], symbols: &[Symbol]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# {} — {} · {} lines · {} tokens · {} symbols\n",
        file.path,
        file.language.as_str(),
        file.line_count,
        file.token_count,
        symbols.len(),
    ));

    if !imports.is_empty() {
        out.push_str("imports:\n");
        for import in imports {
            out.push_str(&format!(
                "L{}: {}\n",
                import.line,
                import.raw_text.replace(['\r', '\n'], " ")
            ));
        }
    }

    if !symbols.is_empty() {
        out.push_str("symbols:\n");
        for symbol in symbols {
            out.push_str(&format!(
                "L{}-{} [{}] {}: {}\n",
                symbol.start_line,
                symbol.end_line,
                symbol.kind.as_str(),
                symbol.qualified_name,
                symbol.signature,
            ));
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Impact radius
// ---------------------------------------------------------------------------

/// Compute what is affected if the named symbol changes.
///
/// Traversal walks reverse `CALLS`, `IMPLEMENTS`, and `EXTENDS` edges to find
/// dependent symbols, and reverse `IMPORTS` edges to find files that import any
/// affected symbol. Files are terminal: importing a file never pulls in the rest
/// of that file's symbols. `depth` is clamped to `1..=MAX_CONTEXT_DEPTH`.
pub fn get_impact_radius(
    db: &GraphDb,
    symbol_name: &str,
    file_hint: Option<&str>,
    depth: usize,
) -> Result<ImpactResult, CoreError> {
    let symbol = db.resolve_symbol(symbol_name, file_hint)?;
    let max_depth = depth.clamp(1, MAX_CONTEXT_DEPTH);

    let mut impacted_symbols: Vec<ImpactedSymbol> = Vec::new();
    let mut symbol_positions: HashMap<i64, usize> = HashMap::new();
    let mut impacted_files: Vec<ImpactedFile> = Vec::new();
    let mut file_depths: HashMap<String, usize> = HashMap::new();

    let mut queue: VecDeque<(Symbol, usize)> = VecDeque::new();
    queue.push_back((symbol.clone(), 0));

    while let Some((current, current_depth)) = queue.pop_front() {
        // Direct importers of `current` are affected at the next hop.
        let file_depth = current_depth + 1;
        if file_depth <= max_depth && impacted_files.len() < MAX_IMPACT_ENTRIES {
            for importer in db.incoming_importer_files(current.id)? {
                if importer == current.file_path || file_depths.contains_key(&importer) {
                    continue;
                }
                if impacted_files.len() >= MAX_IMPACT_ENTRIES {
                    break;
                }
                let language = db.file_record(&importer)?.map(|record| record.language);
                file_depths.insert(importer.clone(), file_depth);
                impacted_files.push(ImpactedFile {
                    file_path: importer,
                    language,
                    depth: file_depth,
                    imported_symbol: current.qualified_name.clone(),
                });
            }
        }

        if current_depth >= max_depth {
            continue;
        }
        let next_depth = current_depth + 1;

        for (dependent, edge_type) in db.incoming_dependents(current.id)? {
            if dependent.id == symbol.id {
                // The target itself is the origin of the radius, not a dependent.
                continue;
            }
            if let Some(&position) = symbol_positions.get(&dependent.id) {
                let entry = &mut impacted_symbols[position];
                if !entry.relationships.contains(&edge_type) {
                    entry.relationships.push(edge_type);
                }
                continue;
            }
            if impacted_symbols.len() >= MAX_IMPACT_ENTRIES {
                break;
            }
            symbol_positions.insert(dependent.id, impacted_symbols.len());
            impacted_symbols.push(ImpactedSymbol {
                symbol: dependent.clone(),
                depth: next_depth,
                relationships: vec![edge_type],
            });
            if next_depth < max_depth {
                queue.push_back((dependent, next_depth));
            }
        }
    }

    Ok(ImpactResult {
        symbol,
        depth: max_depth,
        symbols: impacted_symbols,
        files: impacted_files,
    })
}

/// Render an [`ImpactResult`] as compact XML-tagged Markdown for agents.
pub fn format_impact(result: &ImpactResult) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "<impact symbol=\"{}\" qualified=\"{}\" kind=\"{}\" file=\"{}\" line=\"{}\" depth=\"{}\" impacted_symbols=\"{}\" impacted_files=\"{}\">\n",
        escape_xml_attr(&result.symbol.name),
        escape_xml_attr(&result.symbol.qualified_name),
        result.symbol.kind.as_str(),
        escape_xml_attr(&result.symbol.file_path),
        result.symbol.start_line,
        result.depth,
        result.symbols.len(),
        result.files.len(),
    ));

    if result.symbols.is_empty() {
        out.push_str("<impacted_symbols count=\"0\"/>\n");
    } else {
        out.push_str(&format!(
            "<impacted_symbols count=\"{}\">\n",
            result.symbols.len()
        ));
        for item in &result.symbols {
            let via = item
                .relationships
                .iter()
                .map(|relationship| relationship.as_str())
                .collect::<Vec<_>>()
                .join(",");
            out.push_str(&format!(
                "<impacted_symbol qualified=\"{}\" name=\"{}\" kind=\"{}\" file=\"{}\" line=\"{}\" depth=\"{}\" via=\"{}\">{}</impacted_symbol>\n",
                escape_xml_attr(&item.symbol.qualified_name),
                escape_xml_attr(&item.symbol.name),
                item.symbol.kind.as_str(),
                escape_xml_attr(&item.symbol.file_path),
                item.symbol.start_line,
                item.depth,
                via,
                cdata(&item.symbol.signature),
            ));
        }
        out.push_str("</impacted_symbols>\n");
    }

    if result.files.is_empty() {
        out.push_str("<impacted_files count=\"0\"/>\n");
    } else {
        out.push_str(&format!(
            "<impacted_files count=\"{}\">\n",
            result.files.len()
        ));
        for file in &result.files {
            let language = file.language.map(Language::as_str).unwrap_or("unknown");
            out.push_str(&format!(
                "<impacted_file path=\"{}\" language=\"{}\" depth=\"{}\" via=\"{}\"/>\n",
                escape_xml_attr(&file.file_path),
                language,
                file.depth,
                escape_xml_attr(&file.imported_symbol),
            ));
        }
        out.push_str("</impacted_files>\n");
    }

    out.push_str("</impact>\n");
    out
}

// ---------------------------------------------------------------------------
// Source access helpers
// ---------------------------------------------------------------------------

fn read_source_lines(
    db: &GraphDb,
    file_path: &str,
    start_line: u32,
    end_line: u32,
) -> Result<String, CoreError> {
    let root = db.root()?.ok_or(CoreError::RootNotConfigured)?;
    let absolute = safe_join(&root, file_path)?;
    let source =
        std::fs::read_to_string(&absolute).map_err(|error| CoreError::SourceUnavailable {
            path: file_path.to_string(),
            reason: error.to_string(),
        })?;
    Ok(slice_lines(&source, start_line, end_line))
}

/// Join a project-relative forward-slash path onto `root`, rejecting absolute
/// segments and parent traversal.
fn safe_join(root: &Path, relative: &str) -> Result<PathBuf, CoreError> {
    let outside = || CoreError::PathOutsideRoot {
        path: relative.to_string(),
        root: root.display().to_string(),
    };
    if relative.starts_with('/')
        || relative.starts_with('\\')
        || Path::new(relative).is_absolute()
        || has_windows_drive_prefix(relative)
    {
        return Err(outside());
    }
    let mut joined = root.to_path_buf();
    let mut pushed = false;
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(outside());
        }
        let mut components = Path::new(segment).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(part)), None) => {
                joined.push(part);
                pushed = true;
            }
            _ => return Err(outside()),
        }
    }
    if !pushed {
        return Err(CoreError::InvalidInput(format!(
            "`{relative}` does not name a file inside the project root"
        )));
    }
    Ok(joined)
}

/// Detect `C:`-style drive prefixes on every platform so path validation is
/// consistent even when the graph is queried from a non-Windows host.
fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn slice_lines(source: &str, start_line: u32, end_line: u32) -> String {
    let lines: Vec<&str> = source.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let start = usize::try_from(start_line.saturating_sub(1)).unwrap_or(usize::MAX);
    let end = usize::try_from(end_line)
        .unwrap_or(usize::MAX)
        .min(lines.len());
    if start >= end {
        return String::new();
    }
    lines[start..end].join("\n")
}

fn normalize_file_path(db: &GraphDb, file_path: &str) -> Result<String, CoreError> {
    let trimmed = file_path.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput(
            "file path must not be empty".to_string(),
        ));
    }
    let as_path = Path::new(trimmed);
    if as_path.is_absolute()
        && let Some(root) = db.root()?
    {
        let root = std::fs::canonicalize(&root)
            .map(|path| strip_verbatim(&path))
            .unwrap_or_else(|_| strip_verbatim(&root));
        let candidate = std::fs::canonicalize(as_path)
            .map(|path| strip_verbatim(&path))
            .unwrap_or_else(|_| strip_verbatim(as_path));
        if let Ok(relative) = candidate.strip_prefix(&root) {
            let parts: Vec<String> = relative
                .components()
                .filter_map(|component| match component {
                    Component::Normal(part) => Some(part.to_string_lossy().replace('\\', "/")),
                    _ => None,
                })
                .collect();
            if !parts.is_empty() {
                return Ok(parts.join("/"));
            }
        }
    }
    Ok(trimmed
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string())
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

// ---------------------------------------------------------------------------
// Markdown / XML rendering helpers
// ---------------------------------------------------------------------------

fn escape_xml_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            other => out.push(other),
        }
    }
    out
}

/// Wrap text in a CDATA section, splitting any embedded terminator safely.
fn cdata(text: &str) -> String {
    if text.contains("]]>") {
        format!("<![CDATA[{}]]>", text.replace("]]>", "]]]]><![CDATA[>"))
    } else {
        format!("<![CDATA[{text}]]>")
    }
}

/// Use a fence longer than any backtick run in the payload so embedded
/// Markdown code blocks (common in doc comments) cannot close it early.
fn code_fence(source: &str) -> String {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in source.chars() {
        if ch == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    "`".repeat(longest.max(2) + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_attribute_escaping_covers_quotes_and_newlines() {
        assert_eq!(
            escape_xml_attr("a<b>&\"'\n"),
            "a&lt;b&gt;&amp;&quot;&apos;&#10;"
        );
    }

    #[test]
    fn cdata_splits_embedded_terminator() {
        assert_eq!(cdata("plain"), "<![CDATA[plain]]>");
        assert_eq!(cdata("a]]>b"), "<![CDATA[a]]]]><![CDATA[>b]]>");
    }

    #[test]
    fn code_fence_grows_past_embedded_backticks() {
        assert_eq!(code_fence("fn main() {}"), "```");
        assert_eq!(code_fence("/// ```\nfn x() {}"), "````");
    }

    #[test]
    fn slice_lines_clamps_out_of_range_bounds() {
        let source = "one\ntwo\nthree\n";
        assert_eq!(slice_lines(source, 2, 3), "two\nthree");
        assert_eq!(slice_lines(source, 1, 99), "one\ntwo\nthree");
        assert_eq!(slice_lines(source, 10, 12), "");
        assert_eq!(slice_lines(source, 0, 1), "one");
    }

    #[test]
    fn safe_join_rejects_traversal_and_absolute_segments() {
        let root = Path::new("project");
        assert!(safe_join(root, "src/lib.rs").is_ok());
        assert!(matches!(
            safe_join(root, "../outside.rs"),
            Err(CoreError::PathOutsideRoot { .. })
        ));
        assert!(matches!(
            safe_join(root, "src/../../outside.rs"),
            Err(CoreError::PathOutsideRoot { .. })
        ));
        assert!(matches!(
            safe_join(root, "C:/Windows/system32"),
            Err(CoreError::PathOutsideRoot { .. })
        ));
        assert!(matches!(
            safe_join(root, "C:\\Windows\\system32"),
            Err(CoreError::PathOutsideRoot { .. })
        ));
        assert!(matches!(
            safe_join(root, "/etc/passwd"),
            Err(CoreError::PathOutsideRoot { .. })
        ));
        assert!(matches!(
            safe_join(root, ""),
            Err(CoreError::InvalidInput(_))
        ));
    }
}
