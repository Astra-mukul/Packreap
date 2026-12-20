//! Tree-sitter based extraction of symbols, calls, type relationships, and imports.
//!
//! Each supported language has two compiled queries cached in a [`LazyLock`]:
//! one for declarations and one for call targets. Imports and inheritance
//! clauses are read from the same syntax tree with small, field-aware walkers.
//! Queries are compiled once per process, not once per file.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use tree_sitter::{Language as TsLanguage, Node, Parser, Query, QueryCursor, StreamingIterator};

use crate::error::CoreError;
use crate::model::{EdgeType, Language, SymbolKind, estimate_tokens};

/// A symbol extracted from one file, before it receives a database id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedSymbol {
    pub(crate) local_id: usize,
    pub(crate) name: String,
    pub(crate) qualified_name: String,
    pub(crate) kind: SymbolKind,
    pub(crate) signature: String,
    pub(crate) doc_comment: Option<String>,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) token_count: u32,
}

/// A non-import edge extracted from one file. Its source is a local symbol id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedEdge {
    pub(crate) source_local_id: usize,
    pub(crate) target_symbol_name: String,
    pub(crate) edge_type: EdgeType,
    pub(crate) line: u32,
}

/// A single imported binding. One source statement can produce several of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedImport {
    pub(crate) module_specifier: String,
    pub(crate) imported_name: String,
    pub(crate) local_name: Option<String>,
    pub(crate) raw_text: String,
    pub(crate) line: u32,
}

/// Everything extracted from one source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedFile {
    pub(crate) language: Language,
    pub(crate) symbols: Vec<ParsedSymbol>,
    pub(crate) edges: Vec<ParsedEdge>,
    pub(crate) imports: Vec<ParsedImport>,
    pub(crate) line_count: u32,
    pub(crate) token_count: u32,
}

// ---------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------

const RUST_SYMBOLS: &str = r#"
(function_item name: (identifier) @name) @symbol.function
(function_signature_item name: (identifier) @name) @symbol.function
(struct_item name: (type_identifier) @name) @symbol.struct
(enum_item name: (type_identifier) @name) @symbol.struct
(union_item name: (type_identifier) @name) @symbol.struct
(trait_item name: (type_identifier) @name) @symbol.interface
(const_item name: (identifier) @name) @symbol.constant
(static_item name: (identifier) @name) @symbol.constant
"#;

const RUST_CALLS: &str = r#"
(call_expression function: (identifier) @target)
(call_expression function: (field_expression field: (field_identifier) @target))
(call_expression function: (scoped_identifier name: (identifier) @target))
(call_expression function: (generic_function function: (identifier) @target))
(call_expression function: (generic_function function: (field_expression field: (field_identifier) @target)))
(call_expression function: (generic_function function: (scoped_identifier name: (identifier) @target)))
"#;

const TS_SYMBOLS: &str = r#"
(function_declaration name: (identifier) @name) @symbol.function
(generator_function_declaration name: (identifier) @name) @symbol.function
(function_signature name: (identifier) @name) @symbol.function
(class_declaration name: (type_identifier) @name) @symbol.class
(abstract_class_declaration name: (type_identifier) @name) @symbol.class
(interface_declaration name: (type_identifier) @name) @symbol.interface
(method_definition name: (property_identifier) @name) @symbol.method
(method_signature name: (property_identifier) @name) @symbol.method
(abstract_method_signature name: (property_identifier) @name) @symbol.method
(lexical_declaration
  (variable_declarator
    name: (identifier) @name
    value: [(arrow_function) (function_expression)]) @symbol.function)
(lexical_declaration
  (variable_declarator name: (identifier) @name) @symbol.constant)
"#;

const TS_CALLS: &str = r#"
(call_expression function: (identifier) @target)
(call_expression function: (member_expression property: (property_identifier) @target))
(new_expression constructor: (identifier) @target)
"#;

const PYTHON_SYMBOLS: &str = r#"
(function_definition name: (identifier) @name) @symbol.function
(class_definition name: (identifier) @name) @symbol.class
(module
  (expression_statement
    (assignment left: (identifier) @name) @symbol.constant))
"#;

const PYTHON_CALLS: &str = r#"
(call function: (identifier) @target)
(call function: (attribute attribute: (identifier) @target))
"#;

struct QuerySet {
    symbols: Query,
    calls: Query,
}

static RUST_QUERIES: LazyLock<Result<QuerySet, String>> =
    LazyLock::new(|| build_query_set(tree_sitter_rust::LANGUAGE.into(), RUST_SYMBOLS, RUST_CALLS));

static TS_QUERIES: LazyLock<Result<QuerySet, String>> = LazyLock::new(|| {
    build_query_set(
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        TS_SYMBOLS,
        TS_CALLS,
    )
});

static TSX_QUERIES: LazyLock<Result<QuerySet, String>> = LazyLock::new(|| {
    build_query_set(
        tree_sitter_typescript::LANGUAGE_TSX.into(),
        TS_SYMBOLS,
        TS_CALLS,
    )
});

static PYTHON_QUERIES: LazyLock<Result<QuerySet, String>> = LazyLock::new(|| {
    build_query_set(
        tree_sitter_python::LANGUAGE.into(),
        PYTHON_SYMBOLS,
        PYTHON_CALLS,
    )
});

fn build_query_set(language: TsLanguage, symbols: &str, calls: &str) -> Result<QuerySet, String> {
    let symbols = Query::new(&language, symbols)
        .map_err(|err| format!("failed to compile symbol query: {err}"))?;
    let calls = Query::new(&language, calls)
        .map_err(|err| format!("failed to compile call query: {err}"))?;
    Ok(QuerySet { symbols, calls })
}

fn queries_for(language: Language) -> Result<&'static QuerySet, CoreError> {
    let cached = match language {
        Language::Rust => &RUST_QUERIES,
        Language::TypeScript => &TS_QUERIES,
        Language::Tsx => &TSX_QUERIES,
        Language::Python => &PYTHON_QUERIES,
    };
    cached
        .as_ref()
        .map_err(|err| CoreError::TreeSitter(err.clone()))
}

fn grammar_for(language: Language) -> TsLanguage {
    match language {
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
        Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        Language::Python => tree_sitter_python::LANGUAGE.into(),
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Parse one source buffer and extract its graph fragment.
pub(crate) fn parse_source(language: Language, source: &str) -> Result<ParsedFile, CoreError> {
    let queries = queries_for(language)?;
    let mut parser = Parser::new();
    parser
        .set_language(&grammar_for(language))
        .map_err(|err| CoreError::TreeSitter(format!("cannot load grammar: {err}")))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| CoreError::TreeSitter("parser returned no syntax tree".to_string()))?;
    let root = tree.root_node();

    let candidates = collect_candidates(language, root, source, &queries.symbols);
    let processed = process_candidates(language, &candidates, source);

    let mut edges = Vec::new();
    let mut edge_keys: HashSet<(usize, String, EdgeType, u32)> = HashSet::new();
    collect_call_edges(
        language,
        root,
        source,
        &queries.calls,
        &processed,
        &mut edges,
        &mut edge_keys,
    );
    collect_heritage_edges(
        language,
        root,
        source,
        &processed,
        &mut edges,
        &mut edge_keys,
    );

    let imports = collect_imports(language, root, source);

    let symbols = processed
        .into_iter()
        .map(|item| ParsedSymbol {
            local_id: item.local_id,
            name: item.name,
            qualified_name: item.qualified_name,
            kind: item.kind,
            signature: item.signature,
            doc_comment: item.doc_comment,
            start_line: item.start_line,
            end_line: item.end_line,
            token_count: item.token_count,
        })
        .collect();

    Ok(ParsedFile {
        language,
        symbols,
        edges,
        imports,
        line_count: u32::try_from(source.lines().count()).unwrap_or(u32::MAX),
        token_count: estimate_tokens(source),
    })
}

// ---------------------------------------------------------------------------
// Symbol extraction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CandidateFlavor {
    Normal,
    TsVariableFunction,
    TsVariableConstant,
}

struct Candidate<'tree> {
    /// Node used for ancestry and field access.
    node: Node<'tree>,
    name_node: Node<'tree>,
    /// Node whose byte range defines the stored source span (includes `export` /
    /// decorators when applicable).
    span_node: Node<'tree>,
    kind: SymbolKind,
    flavor: CandidateFlavor,
}

struct ProcessedSymbol {
    local_id: usize,
    /// Tree-sitter node id of the logical declaration node.
    node_id: usize,
    name: String,
    qualified_name: String,
    kind: SymbolKind,
    signature: String,
    doc_comment: Option<String>,
    start_line: u32,
    end_line: u32,
    token_count: u32,
    span_start: usize,
    span_end: usize,
}

fn collect_candidates<'tree>(
    language: Language,
    root: Node<'tree>,
    source: &str,
    query: &Query,
) -> Vec<Candidate<'tree>> {
    let capture_names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, source.as_bytes());
    let mut candidates = Vec::new();
    let mut seen: HashSet<(usize, SymbolKind)> = HashSet::new();

    while let Some(m) = matches.next() {
        let mut main_node = None;
        let mut name_node = None;
        let mut captured_kind = None;
        for capture in m.captures() {
            let capture_name = capture_names[capture.index as usize];
            if capture_name == "name" {
                name_node = Some(capture.node);
            } else if let Some(kind_name) = capture_name.strip_prefix("symbol.")
                && let Some(kind) = capture_kind(kind_name)
            {
                captured_kind = Some(kind);
                main_node = Some(capture.node);
            }
        }
        let (Some(node), Some(name_node), Some(kind)) = (main_node, name_node, captured_kind)
        else {
            continue;
        };
        if name_node.start_byte() < node.start_byte() || name_node.end_byte() > node.end_byte() {
            continue;
        }
        let name = slice_node(name_node, source).trim();
        if name.is_empty() {
            continue;
        }
        if !seen.insert((node.id(), kind)) {
            continue;
        }

        let Some((span_node, flavor)) = normalize_candidate(language, root, node, kind, source)
        else {
            continue;
        };
        candidates.push(Candidate {
            node,
            name_node,
            span_node,
            kind,
            flavor,
        });
    }

    candidates.sort_by(|left, right| {
        left.span_node
            .start_byte()
            .cmp(&right.span_node.start_byte())
            .then_with(|| right.span_node.end_byte().cmp(&left.span_node.end_byte()))
            .then_with(|| {
                left.name_node
                    .start_byte()
                    .cmp(&right.name_node.start_byte())
            })
            .then_with(|| {
                left.span_node
                    .end_position()
                    .row
                    .cmp(&right.span_node.end_position().row)
            })
    });
    candidates
}

fn capture_kind(name: &str) -> Option<SymbolKind> {
    match name {
        "function" => Some(SymbolKind::Function),
        "struct" => Some(SymbolKind::Struct),
        "class" => Some(SymbolKind::Class),
        "interface" => Some(SymbolKind::Interface),
        "method" => Some(SymbolKind::Method),
        "constant" => Some(SymbolKind::Constant),
        _ => None,
    }
}

/// Apply language-specific normalization and filters. Returns the span node and
/// the candidate flavor, or `None` when the query match should be ignored.
fn normalize_candidate<'tree>(
    language: Language,
    root: Node<'tree>,
    node: Node<'tree>,
    kind: SymbolKind,
    source: &str,
) -> Option<(Node<'tree>, CandidateFlavor)> {
    match language {
        Language::TypeScript | Language::Tsx => {
            if node.kind() == "variable_declarator" {
                // Only top-level `const` declarations become symbols. Local arrow
                // functions and block-scoped variables would add noise and break
                // the "top-level iff qualified_name == name" invariant.
                let lexical = node.parent()?;
                if lexical.kind() != "lexical_declaration"
                    || !slice_node(lexical, source)
                        .trim_start()
                        .starts_with("const")
                {
                    return None;
                }
                let parent = lexical.parent()?;
                if parent.kind() != "program"
                    && !(parent.kind() == "export_statement"
                        && parent.parent().is_some_and(|p| p.kind() == "program"))
                {
                    return None;
                }
                let value = node.child_by_field_name("value");
                match kind {
                    SymbolKind::Function => {
                        let value = value?;
                        if !matches!(value.kind(), "arrow_function" | "function_expression") {
                            return None;
                        }
                        let span_node = if parent.kind() == "export_statement" {
                            parent
                        } else {
                            lexical
                        };
                        Some((span_node, CandidateFlavor::TsVariableFunction))
                    }
                    SymbolKind::Constant => {
                        if value.is_some_and(|v| {
                            matches!(v.kind(), "arrow_function" | "function_expression")
                        }) {
                            return None;
                        }
                        let span_node = if parent.kind() == "export_statement" {
                            parent
                        } else {
                            lexical
                        };
                        Some((span_node, CandidateFlavor::TsVariableConstant))
                    }
                    _ => None,
                }
            } else {
                let _ = root;
                let span_node = node
                    .parent()
                    .filter(|parent| parent.kind() == "export_statement")
                    .unwrap_or(node);
                Some((span_node, CandidateFlavor::Normal))
            }
        }
        Language::Python => {
            let span_node = if node
                .parent()
                .is_some_and(|parent| parent.kind() == "decorated_definition")
            {
                node.parent().unwrap_or(node)
            } else {
                node
            };
            Some((span_node, CandidateFlavor::Normal))
        }
        Language::Rust => Some((node, CandidateFlavor::Normal)),
    }
}

fn process_candidates<'tree>(
    language: Language,
    candidates: &[Candidate<'tree>],
    source: &str,
) -> Vec<ProcessedSymbol> {
    let mut processed: Vec<ProcessedSymbol> = Vec::with_capacity(candidates.len());
    let mut by_node: HashMap<usize, usize> = HashMap::with_capacity(candidates.len());

    for candidate in candidates {
        let name = slice_node(candidate.name_node, source).trim().to_string();
        if name.is_empty() {
            continue;
        }

        let ancestor_idx = nearest_processed_ancestor(candidate.node, &by_node);
        let (kind, qualified_name) = match language {
            Language::Rust => {
                let (kind, prefix) = if let Some(ancestor_idx) = ancestor_idx {
                    let ancestor = &processed[ancestor_idx];
                    // Traits are AST ancestors of their items: a function directly
                    // inside a trait is a method, while a function nested inside
                    // another function remains a plain function.
                    let kind = if candidate.kind == SymbolKind::Function
                        && ancestor.kind == SymbolKind::Interface
                    {
                        SymbolKind::Method
                    } else {
                        candidate.kind
                    };
                    (kind, Some(ancestor.qualified_name.clone()))
                } else if let Some(container) = enclosing_rust_container(candidate.node, source) {
                    let kind = match candidate.kind {
                        SymbolKind::Function => SymbolKind::Method,
                        other => other,
                    };
                    (kind, Some(container))
                } else {
                    (candidate.kind, None)
                };
                let qualified = match prefix {
                    Some(prefix) if !prefix.is_empty() => format!("{prefix}::{name}"),
                    _ => name.clone(),
                };
                (kind, qualified)
            }
            Language::Python => {
                if let Some(ancestor_idx) = ancestor_idx {
                    let ancestor = &processed[ancestor_idx];
                    let kind = if candidate.kind == SymbolKind::Function
                        && ancestor.kind == SymbolKind::Class
                    {
                        SymbolKind::Method
                    } else {
                        candidate.kind
                    };
                    (kind, format!("{}.{}", ancestor.qualified_name, name))
                } else {
                    (candidate.kind, name.clone())
                }
            }
            Language::TypeScript | Language::Tsx => {
                if let Some(ancestor_idx) = ancestor_idx {
                    let ancestor = &processed[ancestor_idx];
                    (
                        candidate.kind,
                        format!("{}.{}", ancestor.qualified_name, name),
                    )
                } else {
                    (candidate.kind, name.clone())
                }
            }
        };

        let signature = extract_signature(language, candidate, source);
        let doc_comment = extract_doc_comment(language, candidate, source);
        let span_start = candidate.span_node.start_byte();
        let span_end = candidate.span_node.end_byte();
        let start_line =
            u32::try_from(candidate.span_node.start_position().row + 1).unwrap_or(u32::MAX);
        let end_line = u32::try_from(candidate.span_node.end_position().row + 1)
            .unwrap_or(u32::MAX)
            .max(start_line);
        let token_count = estimate_tokens(text_between(source, span_start, span_end));
        let local_id = processed.len();

        by_node.insert(candidate.node.id(), local_id);
        processed.push(ProcessedSymbol {
            local_id,
            node_id: candidate.node.id(),
            name,
            qualified_name,
            kind,
            signature,
            doc_comment,
            start_line,
            end_line,
            token_count,
            span_start,
            span_end,
        });
    }

    processed
}

fn nearest_processed_ancestor(node: Node<'_>, by_node: &HashMap<usize, usize>) -> Option<usize> {
    let mut current = node.parent();
    while let Some(parent) = current {
        if let Some(&idx) = by_node.get(&parent.id()) {
            return Some(idx);
        }
        current = parent.parent();
    }
    None
}

/// For a Rust item, find the nearest enclosing `impl` or `trait` block and return
/// the display name of its type (for methods and associated constants).
fn enclosing_rust_container(node: Node<'_>, source: &str) -> Option<String> {
    let mut current = node.parent();
    while let Some(parent) = current {
        match parent.kind() {
            "impl_item" => {
                let type_node = parent.child_by_field_name("type")?;
                return rust_type_base_name(slice_node(type_node, source));
            }
            "trait_item" => {
                let name_node = parent.child_by_field_name("name")?;
                return Some(slice_node(name_node, source).trim().to_string());
            }
            _ => {}
        }
        current = parent.parent();
    }
    None
}

// ---------------------------------------------------------------------------
// Signatures and documentation
// ---------------------------------------------------------------------------

fn extract_signature(language: Language, candidate: &Candidate<'_>, source: &str) -> String {
    let span = candidate.span_node;
    let node = candidate.node;
    let raw = match language {
        Language::Rust => match node.kind() {
            "function_item" | "struct_item" | "enum_item" | "union_item" | "trait_item" => {
                if let Some(body) = node.child_by_field_name("body") {
                    // A trailing comma from a multi-line `where` clause is not
                    // part of the declaration header.
                    text_between(source, span.start_byte(), body.start_byte())
                        .trim()
                        .trim_end_matches(',')
                        .trim_end()
                        .to_string()
                } else {
                    first_line_slice(source, span.start_byte(), span.end_byte())
                }
            }
            "function_signature_item" => slice_node(node, source)
                .trim()
                .trim_end_matches(';')
                .trim_end()
                .to_string(),
            "const_item" | "static_item" => {
                first_line_slice(source, span.start_byte(), span.end_byte())
            }
            _ => slice_node(node, source).trim().to_string(),
        },
        Language::Python => match node.kind() {
            "function_definition" | "class_definition" => {
                if let Some(body) = node.child_by_field_name("body") {
                    // Start at the definition, not the decorators.
                    text_between(source, node.start_byte(), body.start_byte())
                        .trim()
                        .to_string()
                } else {
                    first_line_slice(source, node.start_byte(), span.end_byte())
                }
            }
            _ => first_line_slice(source, span.start_byte(), span.end_byte()),
        },
        Language::TypeScript | Language::Tsx => match candidate.flavor {
            CandidateFlavor::TsVariableFunction => {
                if let Some(value) = node.child_by_field_name("value")
                    && let Some(body) = value.child_by_field_name("body")
                {
                    return text_between(source, span.start_byte(), body.start_byte())
                        .trim()
                        .to_string();
                }
                first_line_slice(source, span.start_byte(), span.end_byte())
            }
            CandidateFlavor::TsVariableConstant => {
                first_line_slice(source, span.start_byte(), span.end_byte())
            }
            CandidateFlavor::Normal => match node.kind() {
                "function_declaration"
                | "generator_function_declaration"
                | "method_definition"
                | "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration" => {
                    if let Some(body) = node.child_by_field_name("body") {
                        text_between(source, span.start_byte(), body.start_byte())
                            .trim()
                            .to_string()
                    } else {
                        slice_node(node, source).trim().to_string()
                    }
                }
                "method_signature" | "abstract_method_signature" | "function_signature" => {
                    slice_node(node, source)
                        .trim()
                        .trim_end_matches(';')
                        .trim_end()
                        .to_string()
                }
                _ => slice_node(node, source).trim().to_string(),
            },
        },
    };
    raw.trim().to_string()
}

fn extract_doc_comment(
    language: Language,
    candidate: &Candidate<'_>,
    source: &str,
) -> Option<String> {
    match language {
        Language::Python => python_docstring(candidate.node, source)
            .or_else(|| preceding_doc_comment(candidate.span_node, source, language)),
        Language::Rust | Language::TypeScript | Language::Tsx => {
            preceding_doc_comment(candidate.span_node, source, language)
        }
    }
}

fn preceding_doc_comment(anchor: Node<'_>, source: &str, language: Language) -> Option<String> {
    let mut expected_start = anchor.start_byte();
    let mut current = anchor.prev_named_sibling();
    let mut chunks: Vec<String> = Vec::new();

    while let Some(node) = current {
        // Comment nodes may or may not own their trailing newline, so
        // contiguity is measured on the raw gap: nothing but whitespace and at
        // most one line break between the comment/attribute and what follows.
        if !gap_is_contiguous(source, node.end_byte(), expected_start) {
            break;
        }
        let kind = node.kind();
        let text = slice_node(node, source);

        match language {
            Language::Rust if kind == "attribute_item" => {
                expected_start = node.start_byte();
                current = node.prev_named_sibling();
            }
            Language::Rust if kind == "line_comment" || kind == "block_comment" => {
                if !is_rust_doc_comment(text) || !starts_own_line(source, node) {
                    break;
                }
                chunks.push(clean_rust_doc_comment(text));
                expected_start = node.start_byte();
                current = node.prev_named_sibling();
            }
            Language::TypeScript | Language::Tsx if kind == "comment" => {
                let is_doc = text.starts_with("/**") || text.starts_with("//");
                if !is_doc || !starts_own_line(source, node) {
                    break;
                }
                chunks.push(clean_js_doc_comment(text));
                expected_start = node.start_byte();
                current = node.prev_named_sibling();
            }
            Language::Python if kind == "comment" => {
                if text.starts_with("#!") || !starts_own_line(source, node) {
                    break;
                }
                chunks.push(clean_hash_comment(text));
                expected_start = node.start_byte();
                current = node.prev_named_sibling();
            }
            _ => break,
        }
    }

    chunks.reverse();
    // Preserve blank lines between doc paragraphs, but trim blank lines at the
    // edges of the block.
    while chunks.first().is_some_and(|chunk| chunk.trim().is_empty()) {
        chunks.remove(0);
    }
    while chunks.last().is_some_and(|chunk| chunk.trim().is_empty()) {
        chunks.pop();
    }
    let joined = chunks.join("\n");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn gap_is_contiguous(source: &str, gap_start: usize, gap_end: usize) -> bool {
    if gap_start > gap_end || gap_end > source.len() {
        return false;
    }
    let Some(gap) = source.get(gap_start..gap_end) else {
        return false;
    };
    gap.chars().all(char::is_whitespace) && gap.matches('\n').count() <= 1
}

fn starts_own_line(source: &str, node: Node<'_>) -> bool {
    let start = node.start_byte();
    if start > source.len() {
        return false;
    }
    let line_start = source[..start].rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    source[line_start..start]
        .chars()
        .all(|ch| ch == ' ' || ch == '\t')
}

fn is_rust_doc_comment(text: &str) -> bool {
    (text.starts_with("///") && !text.starts_with("////"))
        || (text.starts_with("/**") && !text.starts_with("/***"))
}

fn clean_rust_doc_comment(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with("///") {
        let remainder = trimmed.trim_start_matches('/');
        let remainder = remainder.strip_prefix(' ').unwrap_or(remainder);
        remainder.trim_end().to_string()
    } else if trimmed.starts_with("/**") {
        clean_block_comment(trimmed, 3, 2)
    } else {
        trimmed.to_string()
    }
}

fn clean_js_doc_comment(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with("/**") {
        clean_block_comment(trimmed, 3, 2)
    } else if let Some(remainder) = trimmed.strip_prefix("//") {
        remainder
            .strip_prefix(' ')
            .unwrap_or(remainder)
            .trim_end()
            .to_string()
    } else {
        trimmed.to_string()
    }
}

fn clean_hash_comment(text: &str) -> String {
    let trimmed = text.trim();
    let remainder = trimmed.strip_prefix('#').unwrap_or(trimmed);
    remainder
        .strip_prefix(' ')
        .unwrap_or(remainder)
        .trim_end()
        .to_string()
}

/// Clean a `/** ... */` style block comment, stripping leading `*` decorations.
fn clean_block_comment(text: &str, open_len: usize, close_len: usize) -> String {
    let Some(mut inner) = text.get(open_len..) else {
        return text.to_string();
    };
    if inner.ends_with("*/") {
        inner = &inner[..inner.len() - close_len.min(inner.len())];
    }
    let mut lines: Vec<String> = inner
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            let without_star = match trimmed.strip_prefix('*') {
                Some(rest) => rest.strip_prefix(' ').unwrap_or(rest),
                None => trimmed,
            };
            without_star.trim_end().to_string()
        })
        .collect();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn python_docstring(node: Node<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let first = body.named_child(0)?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let expression = first.named_child(0)?;
    if expression.kind() != "string" {
        return None;
    }
    clean_python_string(slice_node(expression, source))
}

fn clean_python_string(literal: &str) -> Option<String> {
    let text = literal.trim();
    let mut prefix_len = 0;
    for byte in text.bytes().take(2) {
        if matches!(byte, b'r' | b'R' | b'u' | b'U' | b'b' | b'B' | b'f' | b'F') {
            prefix_len += 1;
        } else {
            break;
        }
    }
    let rest = &text[prefix_len..];
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let triple = rest.starts_with("\"\"\"") || rest.starts_with("'''");
    let quote_len = if triple { 3 } else { 1 };
    if rest.len() < quote_len * 2 {
        return None;
    }
    let inner = &rest[quote_len..rest.len() - quote_len];
    if triple {
        Some(clean_python_docstring(inner))
    } else {
        Some(inner.trim().to_string())
    }
}

fn clean_python_docstring(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = normalized.split('\n').collect();
    if lines.is_empty() {
        return String::new();
    }
    let starts_blank = lines.first().is_some_and(|line| line.trim().is_empty());
    if starts_blank {
        while lines.first().is_some_and(|line| line.trim().is_empty()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        let indent = minimum_indent(&lines);
        lines
            .iter()
            .map(|line| strip_indent(line, indent).trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        let first = lines[0].trim();
        if lines.len() == 1 {
            return first.to_string();
        }
        let rest = &lines[1..];
        let indent = minimum_indent(rest);
        let mut output = Vec::with_capacity(lines.len());
        output.push(first.to_string());
        output.extend(
            rest.iter()
                .map(|line| strip_indent(line, indent).trim_end().to_string()),
        );
        output.join("\n").trim_end().to_string()
    }
}

fn minimum_indent(lines: &[&str]) -> usize {
    lines
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.chars()
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .count()
        })
        .min()
        .unwrap_or(0)
}

fn strip_indent(line: &str, indent: usize) -> String {
    if line.trim().is_empty() {
        return String::new();
    }
    line.chars().skip(indent).collect()
}

// ---------------------------------------------------------------------------
// Call extraction
// ---------------------------------------------------------------------------

fn enclosing_symbol(processed: &[ProcessedSymbol], byte: usize) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for item in processed {
        if item.span_start <= byte && byte < item.span_end {
            let width = item.span_end - item.span_start;
            if best.is_none_or(|(_, best_width)| width < best_width) {
                best = Some((item.local_id, width));
            }
        }
    }
    best.map(|(idx, _)| idx)
}

fn collect_call_edges(
    language: Language,
    root: Node<'_>,
    source: &str,
    query: &Query,
    processed: &[ProcessedSymbol],
    out: &mut Vec<ParsedEdge>,
    keys: &mut HashSet<(usize, String, EdgeType, u32)>,
) {
    if processed.is_empty() {
        return;
    }
    let capture_names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, source.as_bytes());
    let mut by_node: HashMap<usize, usize> = HashMap::with_capacity(processed.len());
    for item in processed {
        by_node.insert(item.node_id, item.local_id);
    }

    while let Some(m) = matches.next() {
        for capture in m.captures() {
            if capture_names[capture.index as usize] != "target" {
                continue;
            }
            let target_node = capture.node;
            let Some(source_idx) = enclosing_symbol(processed, target_node.start_byte()) else {
                continue;
            };
            let target = match language {
                Language::Rust => rust_call_target(target_node, source, processed, source_idx),
                Language::TypeScript | Language::Tsx => {
                    ts_call_target(target_node, source, processed, &by_node)
                }
                Language::Python => python_call_target(target_node, source, processed, &by_node),
            };
            let target = target.trim();
            if target.is_empty() {
                continue;
            }
            let line = u32::try_from(target_node.start_position().row + 1).unwrap_or(u32::MAX);
            push_edge(
                out,
                keys,
                source_idx,
                target.to_string(),
                EdgeType::Calls,
                line,
            );
        }
    }
}

fn rust_call_target(
    target_node: Node<'_>,
    source: &str,
    processed: &[ProcessedSymbol],
    source_idx: usize,
) -> String {
    let base = slice_node(target_node, source).trim().to_string();
    let parent = target_node.parent();
    let Some(parent) = parent else {
        return base;
    };

    let callable = match parent.kind() {
        "generic_function" => parent
            .child_by_field_name("function")
            .filter(|function| {
                function.id() == target_node.id()
                    || matches!(function.kind(), "field_expression" | "scoped_identifier")
            })
            .unwrap_or(parent),
        "field_expression"
            if parent
                .child_by_field_name("field")
                .is_some_and(|field| field.id() == target_node.id()) =>
        {
            parent
        }
        "scoped_identifier"
            if parent
                .child_by_field_name("name")
                .is_some_and(|name| name.id() == target_node.id()) =>
        {
            parent
        }
        _ => return base,
    };

    match callable.kind() {
        "field_expression" => {
            let receiver = callable.child_by_field_name("value");
            let is_self = receiver
                .is_some_and(|node| matches!(slice_node(node, source).trim(), "self" | "Self"));
            if is_self
                && let Some((owner, _)) = processed[source_idx].qualified_name.rsplit_once("::")
            {
                return format!("{owner}::{base}");
            }
            base
        }
        "scoped_identifier" => {
            let Some(path) = callable.child_by_field_name("path") else {
                return base;
            };
            let path_text = slice_node(path, source).trim();
            let last = path_text.rsplit("::").next().unwrap_or(path_text).trim();
            if last == "Self" {
                if let Some((owner, _)) = processed[source_idx].qualified_name.rsplit_once("::") {
                    return format!("{owner}::{base}");
                }
            } else if last.chars().next().is_some_and(char::is_uppercase) {
                return format!("{last}::{base}");
            }
            base
        }
        _ => base,
    }
}

fn ts_call_target(
    target_node: Node<'_>,
    source: &str,
    processed: &[ProcessedSymbol],
    by_node: &HashMap<usize, usize>,
) -> String {
    let base = slice_node(target_node, source).trim().to_string();
    let parent = target_node.parent();
    let Some(parent) = parent else {
        return base;
    };
    if parent.kind() != "member_expression"
        || !parent
            .child_by_field_name("property")
            .is_some_and(|property| property.id() == target_node.id())
    {
        return base;
    }
    let Some(object) = parent.child_by_field_name("object") else {
        return base;
    };
    match object.kind() {
        "this" => enclosing_ts_class_name(target_node, processed, by_node)
            .map(|owner| format!("{owner}.{base}"))
            .unwrap_or(base),
        "identifier" => {
            let receiver = slice_node(object, source).trim();
            if receiver == "super" {
                base
            } else if receiver.chars().next().is_some_and(char::is_uppercase) {
                format!("{receiver}.{base}")
            } else {
                base
            }
        }
        _ => base,
    }
}

fn enclosing_ts_class_name(
    node: Node<'_>,
    processed: &[ProcessedSymbol],
    by_node: &HashMap<usize, usize>,
) -> Option<String> {
    let mut current = node.parent();
    while let Some(parent) = current {
        if matches!(
            parent.kind(),
            "class_declaration" | "abstract_class_declaration"
        ) && let Some(&idx) = by_node.get(&parent.id())
        {
            return Some(processed[idx].qualified_name.clone());
        }
        current = parent.parent();
    }
    None
}

fn python_call_target(
    target_node: Node<'_>,
    source: &str,
    processed: &[ProcessedSymbol],
    by_node: &HashMap<usize, usize>,
) -> String {
    let base = slice_node(target_node, source).trim().to_string();
    let parent = target_node.parent();
    let Some(parent) = parent else {
        return base;
    };
    if parent.kind() != "attribute"
        || !parent
            .child_by_field_name("attribute")
            .is_some_and(|attribute| attribute.id() == target_node.id())
    {
        return base;
    }
    let Some(object) = parent.child_by_field_name("object") else {
        return base;
    };
    if object.kind() != "identifier" {
        return base;
    }
    let receiver = slice_node(object, source).trim();
    if receiver == "self" || receiver == "cls" {
        let mut current = target_node.parent();
        while let Some(ancestor) = current {
            if ancestor.kind() == "class_definition"
                && let Some(&idx) = by_node.get(&ancestor.id())
            {
                return format!("{}.{base}", processed[idx].qualified_name);
            }
            current = ancestor.parent();
        }
        base
    } else if receiver.chars().next().is_some_and(char::is_uppercase) {
        format!("{receiver}.{base}")
    } else {
        base
    }
}

// ---------------------------------------------------------------------------
// Heritage extraction (IMPLEMENTS / EXTENDS)
// ---------------------------------------------------------------------------

fn collect_heritage_edges(
    language: Language,
    root: Node<'_>,
    source: &str,
    processed: &[ProcessedSymbol],
    out: &mut Vec<ParsedEdge>,
    keys: &mut HashSet<(usize, String, EdgeType, u32)>,
) {
    let mut by_node: HashMap<usize, usize> = HashMap::with_capacity(processed.len());
    for item in processed {
        by_node.insert(item.node_id, item.local_id);
    }

    match language {
        Language::Rust => {
            let mut impls = Vec::new();
            collect_nodes_of_kind(root, "impl_item", &mut impls);
            for node in impls {
                let (Some(trait_node), Some(type_node)) = (
                    node.child_by_field_name("trait"),
                    node.child_by_field_name("type"),
                ) else {
                    continue;
                };
                let Some(trait_name) = rust_type_base_name(slice_node(trait_node, source)) else {
                    continue;
                };
                let Some(type_name) = rust_type_base_name(slice_node(type_node, source)) else {
                    continue;
                };
                let Some(source_idx) = processed.iter().find_map(|item| {
                    (item.name == type_name
                        && item.qualified_name == type_name
                        && matches!(
                            item.kind,
                            SymbolKind::Struct | SymbolKind::Class | SymbolKind::Interface
                        ))
                    .then_some(item.local_id)
                }) else {
                    continue;
                };
                let line = u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX);
                push_edge(
                    out,
                    keys,
                    source_idx,
                    trait_name,
                    EdgeType::Implements,
                    line,
                );
            }

            let mut traits = Vec::new();
            collect_nodes_of_kind(root, "trait_item", &mut traits);
            for node in traits {
                let Some(&source_idx) = by_node.get(&node.id()) else {
                    continue;
                };
                let Some(bounds) = node.child_by_field_name("bounds") else {
                    continue;
                };
                let mut names = Vec::new();
                rust_bound_identifiers(bounds, source, &mut names);
                let line = u32::try_from(bounds.start_position().row + 1).unwrap_or(u32::MAX);
                for name in names {
                    if name != processed[source_idx].name {
                        push_edge(out, keys, source_idx, name, EdgeType::Extends, line);
                    }
                }
            }
        }
        Language::TypeScript | Language::Tsx => {
            let mut classes = Vec::new();
            collect_nodes_of_kind(root, "class_declaration", &mut classes);
            collect_nodes_of_kind(root, "abstract_class_declaration", &mut classes);
            for node in classes {
                let Some(&source_idx) = by_node.get(&node.id()) else {
                    continue;
                };
                let mut heritage_nodes = Vec::new();
                for child in node.named_children(&mut node.walk()) {
                    if child.kind() == "class_heritage" {
                        heritage_nodes.push(child);
                    }
                }
                for heritage in heritage_nodes {
                    for clause in heritage.named_children(&mut heritage.walk()) {
                        match clause.kind() {
                            "extends_clause" => {
                                for value in clause.named_children(&mut clause.walk()) {
                                    if value.kind() == "type_arguments" {
                                        continue;
                                    }
                                    if let Some(base) = clean_type_name(slice_node(value, source)) {
                                        let line = u32::try_from(value.start_position().row + 1)
                                            .unwrap_or(u32::MAX);
                                        push_edge(
                                            out,
                                            keys,
                                            source_idx,
                                            base,
                                            EdgeType::Extends,
                                            line,
                                        );
                                    }
                                    break;
                                }
                            }
                            "implements_clause" => {
                                for value in clause.named_children(&mut clause.walk()) {
                                    if let Some(base) = clean_type_name(slice_node(value, source)) {
                                        let line = u32::try_from(value.start_position().row + 1)
                                            .unwrap_or(u32::MAX);
                                        push_edge(
                                            out,
                                            keys,
                                            source_idx,
                                            base,
                                            EdgeType::Implements,
                                            line,
                                        );
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }

            let mut interfaces = Vec::new();
            collect_nodes_of_kind(root, "interface_declaration", &mut interfaces);
            for node in interfaces {
                let Some(&source_idx) = by_node.get(&node.id()) else {
                    continue;
                };
                let mut clauses = Vec::new();
                collect_nodes_of_kind(node, "extends_type_clause", &mut clauses);
                for clause in clauses {
                    for value in clause.named_children(&mut clause.walk()) {
                        if let Some(base) = clean_type_name(slice_node(value, source)) {
                            let line =
                                u32::try_from(value.start_position().row + 1).unwrap_or(u32::MAX);
                            push_edge(out, keys, source_idx, base, EdgeType::Extends, line);
                        }
                    }
                }
            }
        }
        Language::Python => {
            let mut classes = Vec::new();
            collect_nodes_of_kind(root, "class_definition", &mut classes);
            for node in classes {
                let Some(&source_idx) = by_node.get(&node.id()) else {
                    continue;
                };
                let Some(bases) = node.child_by_field_name("superclasses") else {
                    continue;
                };
                for base_node in bases.named_children(&mut bases.walk()) {
                    if base_node.kind() == "keyword_argument" {
                        continue;
                    }
                    if let Some(base) = clean_type_name(slice_node(base_node, source)) {
                        let line =
                            u32::try_from(base_node.start_position().row + 1).unwrap_or(u32::MAX);
                        push_edge(out, keys, source_idx, base, EdgeType::Extends, line);
                    }
                }
            }
        }
    }
}

fn rust_bound_identifiers(node: Node<'_>, source: &str, out: &mut Vec<String>) {
    match node.kind() {
        "type_identifier" => {
            let text = slice_node(node, source).trim();
            if !text.is_empty() {
                out.push(text.to_string());
            }
        }
        "scoped_type_identifier" => {
            if let Some(name) = node.child_by_field_name("name") {
                let text = slice_node(name, source).trim();
                if !text.is_empty() {
                    out.push(text.to_string());
                }
            }
        }
        "generic_type" => {
            if let Some(inner) = node
                .child_by_field_name("type")
                .or_else(|| node.named_child(0))
            {
                rust_bound_identifiers(inner, source, out);
            }
        }
        "trait_bounds" => {
            for child in node.named_children(&mut node.walk()) {
                rust_bound_identifiers(child, source, out);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Import extraction
// ---------------------------------------------------------------------------

fn collect_imports(language: Language, root: Node<'_>, source: &str) -> Vec<ParsedImport> {
    let mut imports = Vec::new();
    match language {
        Language::Rust => {
            let mut nodes = Vec::new();
            collect_nodes_of_kind(root, "use_declaration", &mut nodes);
            for node in nodes {
                let Some(argument) = node.child_by_field_name("argument") else {
                    continue;
                };
                let raw = normalize_whitespace(slice_node(node, source));
                let line = u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX);
                parse_rust_use_node(argument, &[], &raw, line, source, &mut imports);
            }
        }
        Language::TypeScript | Language::Tsx => {
            let mut nodes = Vec::new();
            collect_nodes_of_kind(root, "import_statement", &mut nodes);
            collect_nodes_of_kind(root, "export_statement", &mut nodes);
            for node in nodes {
                let line = u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX);
                let raw = normalize_whitespace(slice_node(node, source));
                if node.kind() == "import_statement" {
                    let Some(source_node) = node.child_by_field_name("source") else {
                        continue;
                    };
                    let specifier = strip_js_string(slice_node(source_node, source));
                    if specifier.is_empty() {
                        continue;
                    }
                    parse_ts_import_statement(node, &specifier, &raw, line, source, &mut imports);
                } else {
                    let Some(source_node) = node.child_by_field_name("source") else {
                        continue;
                    };
                    let specifier = strip_js_string(slice_node(source_node, source));
                    if specifier.is_empty() {
                        continue;
                    }
                    parse_ts_export_from(node, &specifier, &raw, line, source, &mut imports);
                }
            }
        }
        Language::Python => {
            let mut nodes = Vec::new();
            collect_nodes_of_kind(root, "import_statement", &mut nodes);
            collect_nodes_of_kind(root, "import_from_statement", &mut nodes);
            for node in nodes {
                let line = u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX);
                let raw = normalize_whitespace(slice_node(node, source));
                if node.kind() == "import_statement" {
                    for child in node.named_children(&mut node.walk()) {
                        match child.kind() {
                            "dotted_name" => {
                                let module = slice_node(child, source).trim().to_string();
                                if !module.is_empty() {
                                    imports.push(ParsedImport {
                                        module_specifier: module.clone(),
                                        imported_name: "*".to_string(),
                                        local_name: Some(module),
                                        raw_text: raw.clone(),
                                        line,
                                    });
                                }
                            }
                            "aliased_import" => {
                                let Some(name) = child.child_by_field_name("name") else {
                                    continue;
                                };
                                let module = slice_node(name, source).trim().to_string();
                                let alias = child
                                    .child_by_field_name("alias")
                                    .map(|alias| slice_node(alias, source).trim().to_string());
                                if !module.is_empty() {
                                    imports.push(ParsedImport {
                                        module_specifier: module.clone(),
                                        imported_name: "*".to_string(),
                                        local_name: alias.or(Some(module)),
                                        raw_text: raw.clone(),
                                        line,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                } else {
                    let Some(module_node) = node.child_by_field_name("module_name") else {
                        continue;
                    };
                    let module = normalize_whitespace(slice_node(module_node, source));
                    if module.is_empty() {
                        continue;
                    }
                    for child in node.named_children(&mut node.walk()) {
                        if child.id() == module_node.id() || child.kind() == "relative_import" {
                            continue;
                        }
                        match child.kind() {
                            "dotted_name" => {
                                let imported = slice_node(child, source).trim().to_string();
                                if !imported.is_empty() {
                                    imports.push(ParsedImport {
                                        module_specifier: module.clone(),
                                        imported_name: imported,
                                        local_name: None,
                                        raw_text: raw.clone(),
                                        line,
                                    });
                                }
                            }
                            "aliased_import" => {
                                let Some(name) = child.child_by_field_name("name") else {
                                    continue;
                                };
                                let imported = slice_node(name, source).trim().to_string();
                                let alias = child
                                    .child_by_field_name("alias")
                                    .map(|alias| slice_node(alias, source).trim().to_string());
                                if !imported.is_empty() {
                                    imports.push(ParsedImport {
                                        module_specifier: module.clone(),
                                        imported_name: imported,
                                        local_name: alias,
                                        raw_text: raw.clone(),
                                        line,
                                    });
                                }
                            }
                            "wildcard_import" => {
                                imports.push(ParsedImport {
                                    module_specifier: module.clone(),
                                    imported_name: "*".to_string(),
                                    local_name: None,
                                    raw_text: raw.clone(),
                                    line,
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    dedupe_imports(imports)
}

fn dedupe_imports(imports: Vec<ParsedImport>) -> Vec<ParsedImport> {
    let mut seen: HashSet<(String, String, Option<String>, String, u32)> = HashSet::new();
    imports
        .into_iter()
        .filter(|import| {
            seen.insert((
                import.module_specifier.clone(),
                import.imported_name.clone(),
                import.local_name.clone(),
                import.raw_text.clone(),
                import.line,
            ))
        })
        .collect()
}

fn parse_rust_use_node(
    node: Node<'_>,
    prefix: &[String],
    raw: &str,
    line: u32,
    source: &str,
    out: &mut Vec<ParsedImport>,
) {
    match node.kind() {
        "identifier" | "crate" | "super" | "self" | "metavariable" => {
            let segment = slice_node(node, source).trim();
            if segment.is_empty() {
                return;
            }
            if segment == "self" && !prefix.is_empty() {
                emit_import(
                    out,
                    prefix.to_vec(),
                    "*".to_string(),
                    prefix.last().cloned(),
                    raw,
                    line,
                );
            } else {
                emit_import(out, prefix.to_vec(), segment.to_string(), None, raw, line);
            }
        }
        "scoped_identifier" => {
            let segments = rust_path_segments(slice_node(node, source));
            emit_rust_path(out, prefix, &segments, None, raw, line);
        }
        "use_as_clause" => {
            let alias = node
                .child_by_field_name("alias")
                .map(|alias| slice_node(alias, source).trim().to_string());
            let Some(path) = node.child_by_field_name("path") else {
                return;
            };
            let segments = rust_path_segments(slice_node(path, source));
            if segments.len() == 1 && segments[0] == "self" && !prefix.is_empty() {
                emit_import(out, prefix.to_vec(), "*".to_string(), alias, raw, line);
            } else {
                emit_rust_path(out, prefix, &segments, alias, raw, line);
            }
        }
        "scoped_use_list" => {
            let Some(path) = node.child_by_field_name("path") else {
                return;
            };
            let Some(list) = node.child_by_field_name("list") else {
                return;
            };
            let mut next_prefix = prefix.to_vec();
            next_prefix.extend(rust_path_segments(slice_node(path, source)));
            for child in list.named_children(&mut list.walk()) {
                parse_rust_use_node(child, &next_prefix, raw, line, source, out);
            }
        }
        "use_list" => {
            for child in node.named_children(&mut node.walk()) {
                parse_rust_use_node(child, prefix, raw, line, source, out);
            }
        }
        "use_wildcard" => {
            let text = slice_node(node, source).trim();
            let before = text.trim_end_matches('*').trim_end_matches("::").trim();
            let mut next_prefix = prefix.to_vec();
            next_prefix.extend(rust_path_segments(before));
            emit_import(out, next_prefix, "*".to_string(), None, raw, line);
        }
        _ => {}
    }
}

fn rust_path_segments(text: &str) -> Vec<String> {
    text.split("::")
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && *segment != "*")
        .map(str::to_string)
        .collect()
}

fn emit_rust_path(
    out: &mut Vec<ParsedImport>,
    prefix: &[String],
    segments: &[String],
    alias: Option<String>,
    raw: &str,
    line: u32,
) {
    if segments.is_empty() {
        return;
    }
    let mut full = prefix.to_vec();
    full.extend(segments.iter().cloned());
    if full.last().is_some_and(|segment| segment == "self") {
        full.pop();
        emit_import(
            out,
            full.clone(),
            "*".to_string(),
            alias.or_else(|| full.last().cloned()),
            raw,
            line,
        );
    } else {
        let imported = full.pop().unwrap_or_default();
        emit_import(out, full, imported, alias, raw, line);
    }
}

fn emit_import(
    out: &mut Vec<ParsedImport>,
    module_segments: Vec<String>,
    imported_name: String,
    local_name: Option<String>,
    raw: &str,
    line: u32,
) {
    if imported_name.is_empty() {
        return;
    }
    out.push(ParsedImport {
        module_specifier: module_segments.join("::"),
        imported_name,
        local_name,
        raw_text: raw.to_string(),
        line,
    });
}

fn parse_ts_import_statement(
    node: Node<'_>,
    specifier: &str,
    raw: &str,
    line: u32,
    source: &str,
    out: &mut Vec<ParsedImport>,
) {
    let mut clause = None;
    for child in node.named_children(&mut node.walk()) {
        if child.kind() == "import_clause" {
            clause = Some(child);
            break;
        }
    }
    let Some(clause) = clause else {
        out.push(ParsedImport {
            module_specifier: specifier.to_string(),
            imported_name: String::new(),
            local_name: None,
            raw_text: raw.to_string(),
            line,
        });
        return;
    };

    for child in clause.named_children(&mut clause.walk()) {
        match child.kind() {
            "identifier" => {
                let local = slice_node(child, source).trim().to_string();
                out.push(ParsedImport {
                    module_specifier: specifier.to_string(),
                    imported_name: "default".to_string(),
                    local_name: Some(local),
                    raw_text: raw.to_string(),
                    line,
                });
            }
            "namespace_import" => {
                let local = child
                    .named_child(0)
                    .map(|ident| slice_node(ident, source).trim().to_string());
                out.push(ParsedImport {
                    module_specifier: specifier.to_string(),
                    imported_name: "*".to_string(),
                    local_name: local,
                    raw_text: raw.to_string(),
                    line,
                });
            }
            "named_imports" => {
                for spec in child.named_children(&mut child.walk()) {
                    if spec.kind() != "import_specifier" {
                        continue;
                    }
                    let Some(name_node) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    let name = strip_js_string(slice_node(name_node, source));
                    let alias = spec
                        .child_by_field_name("alias")
                        .map(|alias| slice_node(alias, source).trim().to_string());
                    if !name.is_empty() {
                        out.push(ParsedImport {
                            module_specifier: specifier.to_string(),
                            imported_name: name,
                            local_name: alias,
                            raw_text: raw.to_string(),
                            line,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

fn parse_ts_export_from(
    node: Node<'_>,
    specifier: &str,
    raw: &str,
    line: u32,
    source: &str,
    out: &mut Vec<ParsedImport>,
) {
    let mut found_clause = false;
    for child in node.named_children(&mut node.walk()) {
        match child.kind() {
            "export_clause" => {
                found_clause = true;
                for spec in child.named_children(&mut child.walk()) {
                    if spec.kind() != "export_specifier" {
                        continue;
                    }
                    let Some(name_node) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    let name = strip_js_string(slice_node(name_node, source));
                    let alias = spec
                        .child_by_field_name("alias")
                        .map(|alias| strip_js_string(slice_node(alias, source)));
                    if !name.is_empty() {
                        out.push(ParsedImport {
                            module_specifier: specifier.to_string(),
                            imported_name: name,
                            local_name: alias,
                            raw_text: raw.to_string(),
                            line,
                        });
                    }
                }
            }
            "namespace_export" => {
                found_clause = true;
                let alias = child
                    .named_child(0)
                    .map(|ident| strip_js_string(slice_node(ident, source)));
                out.push(ParsedImport {
                    module_specifier: specifier.to_string(),
                    imported_name: "*".to_string(),
                    local_name: alias,
                    raw_text: raw.to_string(),
                    line,
                });
            }
            _ => {}
        }
    }
    if !found_clause {
        out.push(ParsedImport {
            module_specifier: specifier.to_string(),
            imported_name: "*".to_string(),
            local_name: None,
            raw_text: raw.to_string(),
            line,
        });
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn slice_node<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    text_between(source, node.start_byte(), node.end_byte())
}

fn text_between(source: &str, start: usize, end: usize) -> &str {
    if start <= end && end <= source.len() {
        source.get(start..end).unwrap_or("")
    } else {
        ""
    }
}

fn first_line_slice(source: &str, start: usize, end: usize) -> String {
    let text = text_between(source, start, end);
    text.lines().next().unwrap_or("").trim().to_string()
}

fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_js_string(text: &str) -> String {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'\'' && last == b'\'')
            || (first == b'"' && last == b'"')
            || (first == b'`' && last == b'`')
        {
            return trimmed[1..trimmed.len() - 1].to_string();
        }
    }
    trimmed.to_string()
}

fn clean_type_name(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let head = trimmed.split(['<', '[']).next().unwrap_or(trimmed).trim();
    let last = head.rsplit('.').next().unwrap_or(head).trim();
    if is_identifier(last) {
        Some(last.to_string())
    } else {
        None
    }
}

fn rust_type_base_name(text: &str) -> Option<String> {
    let mut trimmed = text.trim();
    trimmed = trimmed.trim_start_matches('&').trim_start();
    if let Some(rest) = trimmed.strip_prefix("mut ") {
        trimmed = rest.trim_start();
    }
    if let Some(rest) = trimmed.strip_prefix("dyn ") {
        trimmed = rest.trim_start();
    }
    let head = trimmed.split('<').next().unwrap_or(trimmed).trim();
    let last = head.rsplit("::").next().unwrap_or(head).trim();
    if is_identifier(last) {
        Some(last.to_string())
    } else {
        None
    }
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first == '$' || first.is_alphabetic()) {
        return false;
    }
    chars.all(|ch| ch == '_' || ch == '$' || ch.is_alphanumeric())
}

fn collect_nodes_of_kind<'tree>(root: Node<'tree>, kind: &str, out: &mut Vec<Node<'tree>>) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == kind {
            out.push(node);
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
}

fn push_edge(
    out: &mut Vec<ParsedEdge>,
    keys: &mut HashSet<(usize, String, EdgeType, u32)>,
    source_local_id: usize,
    target_symbol_name: String,
    edge_type: EdgeType,
    line: u32,
) {
    if keys.insert((source_local_id, target_symbol_name.clone(), edge_type, line)) {
        out.push(ParsedEdge {
            source_local_id,
            target_symbol_name,
            edge_type,
            line,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(language: Language, source: &str) -> ParsedFile {
        parse_source(language, source).expect("parse should succeed")
    }

    fn symbol<'a>(parsed: &'a ParsedFile, name: &str) -> &'a ParsedSymbol {
        parsed
            .symbols
            .iter()
            .find(|symbol| symbol.qualified_name == name || symbol.name == name)
            .unwrap_or_else(|| panic!("missing symbol {name}; have {:?}", parsed.symbols))
    }

    #[test]
    fn queries_compile_for_every_language() {
        for language in [
            Language::Rust,
            Language::TypeScript,
            Language::Tsx,
            Language::Python,
        ] {
            queries_for(language).expect("queries must compile");
        }
    }

    #[test]
    fn rust_extracts_docs_methods_heritage_and_calls() {
        let source = r#"/// Computes a total.
///
/// Second line.
#[inline]
pub fn compute<T: Clone>(items: &[T]) -> usize
where
    T: Sized,
{
    helper(items.len())
}

fn helper(n: usize) -> usize {
    n + 1
}

pub struct Engine {
    value: usize,
}

pub trait Runner: Send + Sync {
    fn run(&self) -> usize;
    fn name(&self) -> &'static str { "engine" }
}

impl Runner for Engine {
    fn run(&self) -> usize {
        self.assist();
        compute::<usize>(&[])
    }

    fn name(&self) -> &'static str {
        "engine"
    }
}

impl Engine {
    fn assist(&self) -> usize {
        helper(self.value)
    }
}

pub const LIMIT: usize = 10;
"#;
        let parsed = parse(Language::Rust, source);
        let compute = symbol(&parsed, "compute");
        assert_eq!(compute.kind, SymbolKind::Function);
        assert_eq!(
            compute.signature,
            "pub fn compute<T: Clone>(items: &[T]) -> usize\nwhere\n    T: Sized"
        );
        assert_eq!(
            compute.doc_comment.as_deref(),
            Some("Computes a total.\n\nSecond line.")
        );
        assert_eq!((compute.start_line, compute.end_line), (5, 10));
        assert_eq!(parsed.symbols.iter().filter(|s| s.name == "run").count(), 2);
        let run = parsed
            .symbols
            .iter()
            .find(|s| s.qualified_name == "Engine::run")
            .unwrap();
        assert_eq!(run.kind, SymbolKind::Method);
        assert_eq!(run.signature, "fn run(&self) -> usize");
        let engine = symbol(&parsed, "Engine");
        assert_eq!(engine.kind, SymbolKind::Struct);
        assert_eq!(engine.signature, "pub struct Engine");
        let runner = symbol(&parsed, "Runner");
        assert_eq!(runner.kind, SymbolKind::Interface);
        assert_eq!(symbol(&parsed, "LIMIT").kind, SymbolKind::Constant);

        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Implements
                && edge.target_symbol_name == "Runner"
                && parsed.symbols[edge.source_local_id].name == "Engine"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Extends && edge.target_symbol_name == "Send"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Calls && edge.target_symbol_name == "Engine::assist"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Calls && edge.target_symbol_name == "compute"
        }));
    }

    #[test]
    fn rust_extracts_use_imports() {
        let source = r#"
use crate::engine::{compute, Engine as Eng};
use std::collections::HashMap;
use crate::utils::*;
use super::parent::Thing;
"#;
        let parsed = parse(Language::Rust, source);
        let pairs: Vec<(&str, &str)> = parsed
            .imports
            .iter()
            .map(|import| {
                (
                    import.module_specifier.as_str(),
                    import.imported_name.as_str(),
                )
            })
            .collect();
        assert!(pairs.contains(&("crate::engine", "compute")));
        assert!(pairs.contains(&("crate::engine", "Engine")));
        assert!(pairs.contains(&("std::collections", "HashMap")));
        assert!(pairs.contains(&("crate::utils", "*")));
        assert!(pairs.contains(&("super::parent", "Thing")));
        let engine_import = parsed
            .imports
            .iter()
            .find(|import| import.imported_name == "Engine")
            .unwrap();
        assert_eq!(engine_import.local_name.as_deref(), Some("Eng"));
    }

    #[test]
    fn typescript_extracts_classes_interfaces_arrows_and_calls() {
        let source = r#"/** Repository contract. */
export interface Repository<T> {
  find(id: string): Promise<T>;
}

/** Base entity. */
export class Entity {
  id = "";
}

export class UserRepo extends Entity implements Repository<User> {
  /** Loads one user. */
  async find(id: string): Promise<User> {
    this.audit(id);
    return loadUser(id);
  }

  private audit(id: string): void {
    console.log(id);
  }
}

/**
 * Loads a user by id.
 */
export const loadUser = async (id: string): Promise<User> => {
  return fetchUser(id);
};

export const DEFAULT_LIMIT = 25;
const localOnly = () => 1;
"#;
        let parsed = parse(Language::TypeScript, source);
        let repo = symbol(&parsed, "Repository");
        assert_eq!(repo.kind, SymbolKind::Interface);
        assert_eq!(repo.signature, "export interface Repository<T>");
        assert_eq!(repo.doc_comment.as_deref(), Some("Repository contract."));
        let entity = symbol(&parsed, "Entity");
        assert_eq!(entity.kind, SymbolKind::Class);
        assert_eq!(entity.signature, "export class Entity");
        let find = symbol(&parsed, "UserRepo.find");
        assert_eq!(find.kind, SymbolKind::Method);
        assert_eq!(find.signature, "async find(id: string): Promise<User>");
        assert_eq!(find.doc_comment.as_deref(), Some("Loads one user."));
        let load = symbol(&parsed, "loadUser");
        assert_eq!(load.kind, SymbolKind::Function);
        assert_eq!(
            load.signature,
            "export const loadUser = async (id: string): Promise<User> =>"
        );
        assert_eq!(load.doc_comment.as_deref(), Some("Loads a user by id."));
        let local = symbol(&parsed, "localOnly");
        assert_eq!(local.kind, SymbolKind::Function);
        assert_eq!(local.signature, "const localOnly = () =>");
        let limit = parsed
            .symbols
            .iter()
            .find(|s| s.name == "DEFAULT_LIMIT")
            .unwrap();
        assert_eq!(limit.kind, SymbolKind::Constant);
        assert_eq!(limit.signature, "export const DEFAULT_LIMIT = 25;");

        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Extends
                && edge.target_symbol_name == "Entity"
                && parsed.symbols[edge.source_local_id].qualified_name == "UserRepo"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Implements
                && edge.target_symbol_name == "Repository"
                && parsed.symbols[edge.source_local_id].qualified_name == "UserRepo"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Calls && edge.target_symbol_name == "UserRepo.audit"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Calls && edge.target_symbol_name == "loadUser"
        }));
    }

    #[test]
    fn typescript_extracts_imports_and_reexports() {
        let source = r#"
import React, { useState as useS, useEffect } from 'react';
import * as fs from "node:fs";
import DefaultThing from './thing';
import './styles.css';
export { foo as bar, baz } from './helpers';
export * from './all';
"#;
        let parsed = parse(Language::TypeScript, source);
        let has = |specifier: &str, imported: &str| {
            parsed
                .imports
                .iter()
                .any(|i| i.module_specifier == specifier && i.imported_name == imported)
        };
        assert!(has("react", "default"));
        assert!(has("react", "useState"));
        assert!(has("react", "useEffect"));
        assert!(has("node:fs", "*"));
        assert!(has("./thing", "default"));
        assert!(has("./styles.css", ""));
        assert!(has("./helpers", "foo"));
        assert!(has("./helpers", "baz"));
        assert!(has("./all", "*"));
        let aliased = parsed
            .imports
            .iter()
            .find(|i| i.imported_name == "useState")
            .unwrap();
        assert_eq!(aliased.local_name.as_deref(), Some("useS"));
    }

    #[test]
    fn python_extracts_classes_docstrings_constants_and_calls() {
        let source = r#""""Module docstring that is not a symbol."""

MAX_RETRIES = 3

class Base:
    pass

class Worker(Base):
    """A background worker."""

    def __init__(self, name):
        self.name = name

    def run(self, items):
        """Run all items.

        Returns a count.
        """
        helper(items)
        self.cleanup()
        return len(items)

    def cleanup(self):
        pass

def helper(items):
    return [transform(item) for item in items]

class Client(Base, metaclass=Meta):
    pass
"#;
        let parsed = parse(Language::Python, source);
        let max = symbol(&parsed, "MAX_RETRIES");
        assert_eq!(max.kind, SymbolKind::Constant);
        assert_eq!(max.signature, "MAX_RETRIES = 3");
        let worker = symbol(&parsed, "Worker");
        assert_eq!(worker.kind, SymbolKind::Class);
        assert_eq!(worker.signature, "class Worker(Base):");
        assert_eq!(worker.doc_comment.as_deref(), Some("A background worker."));
        let run = symbol(&parsed, "Worker.run");
        assert_eq!(run.kind, SymbolKind::Method);
        assert_eq!(run.signature, "def run(self, items):");
        assert_eq!(
            run.doc_comment.as_deref(),
            Some("Run all items.\n\nReturns a count.")
        );
        assert_eq!(symbol(&parsed, "helper").kind, SymbolKind::Function);
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Extends
                && edge.target_symbol_name == "Base"
                && parsed.symbols[edge.source_local_id].name == "Worker"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Calls && edge.target_symbol_name == "Worker.cleanup"
        }));
        assert!(parsed.edges.iter().any(|edge| {
            edge.edge_type == EdgeType::Calls && edge.target_symbol_name == "helper"
        }));
        assert_eq!(
            parsed
                .edges
                .iter()
                .filter(|edge| {
                    edge.edge_type == EdgeType::Extends && edge.target_symbol_name == "Base"
                })
                .count(),
            2
        );
    }

    #[test]
    fn python_extracts_imports_and_nested_symbols() {
        let source = r#"
import os
import package.module as mod
from .utils import helper, other as alias
from ..services.db import connect
from typing import *

def outer(x):
    def inner(y):
        return y + 1
    return inner(x)

class Outer:
    class Inner:
        def method(self):
            pass
"#;
        let parsed = parse(Language::Python, source);
        let has = |module: &str, imported: &str| {
            parsed
                .imports
                .iter()
                .any(|i| i.module_specifier == module && i.imported_name == imported)
        };
        assert!(has("os", "*"));
        assert!(has("package.module", "*"));
        assert!(has(".utils", "helper"));
        assert!(has(".utils", "other"));
        assert!(has("..services.db", "connect"));
        assert!(has("typing", "*"));
        let other = parsed
            .imports
            .iter()
            .find(|i| i.imported_name == "other")
            .unwrap();
        assert_eq!(other.local_name.as_deref(), Some("alias"));
        assert!(
            parsed
                .symbols
                .iter()
                .any(|s| s.qualified_name == "outer.inner")
        );
        assert!(
            parsed
                .symbols
                .iter()
                .any(|s| s.qualified_name == "Outer.Inner.method")
        );
    }
}
