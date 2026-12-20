//! Shared domain types for the Packreap Graph workspace.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Source languages understood by Packreap Graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Rust (`.rs`).
    Rust,
    /// TypeScript (`.ts`).
    TypeScript,
    /// TypeScript with JSX (`.tsx`).
    Tsx,
    /// Python (`.py`).
    Python,
}

impl Language {
    /// Detect a supported language from a file path's extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|ext| ext.to_str())
            .and_then(Self::from_extension)
    }

    /// Detect a supported language from an extension (with or without a leading dot).
    pub fn from_extension(extension: &str) -> Option<Self> {
        let ext = extension.trim_start_matches('.').to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "py" | "pyi" => Some(Self::Python),
            _ => None,
        }
    }

    /// Stable lowercase identifier used in storage and IPC.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::Python => "python",
        }
    }

    /// Markdown code-fence language tag.
    pub const fn fence_tag(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::Python => "python",
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Language {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Ok(Self::Rust),
            "typescript" | "ts" => Ok(Self::TypeScript),
            "tsx" => Ok(Self::Tsx),
            "python" | "py" => Ok(Self::Python),
            other => Err(format!("unsupported language `{other}`")),
        }
    }
}

/// The classification of an indexed symbol.
///
/// Packreap Graph deliberately keeps this set small so agents can reason about every
/// symbol cheaply. Language constructs without a dedicated variant are mapped
/// to their closest equivalent (for example, a Rust trait is an `Interface`,
/// and a Rust struct/enum/union is a `Struct`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolKind {
    /// A free or nested function.
    Function,
    /// A struct, enum, union, or equivalent record type.
    Struct,
    /// A class.
    Class,
    /// An interface or Rust trait.
    Interface,
    /// A method or associated function belonging to a type.
    Method,
    /// A constant or static item.
    Constant,
}

impl SymbolKind {
    /// Stable lowercase identifier stored in SQLite and exposed over MCP.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Struct => "struct",
            Self::Class => "class",
            Self::Interface => "interface",
            Self::Method => "method",
            Self::Constant => "constant",
        }
    }
}

impl fmt::Display for SymbolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SymbolKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "function" | "fn" => Ok(Self::Function),
            "struct" => Ok(Self::Struct),
            "class" => Ok(Self::Class),
            "interface" | "trait" => Ok(Self::Interface),
            "method" => Ok(Self::Method),
            "constant" | "const" => Ok(Self::Constant),
            other => Err(format!(
                "unknown symbol kind `{other}`; expected one of: function, struct, class, interface, method, constant"
            )),
        }
    }
}

/// A row in the `symbols` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    /// SQLite row id.
    pub id: i64,
    /// Project-relative path using forward slashes.
    pub file_path: String,
    /// Unqualified symbol name (for example `assemble_context`).
    pub name: String,
    /// Scope-aware name (for example `GraphDb::search_symbols` or `Runner.run`).
    pub qualified_name: String,
    /// Symbol classification.
    pub kind: SymbolKind,
    /// Exact declaration header without the implementation body.
    pub signature: String,
    /// Extracted documentation comment or docstring, if present.
    pub doc_comment: Option<String>,
    /// 1-based inclusive start line.
    pub start_line: u32,
    /// 1-based inclusive end line.
    pub end_line: u32,
    /// Heuristic token count (`chars / 4`).
    pub token_count: u32,
}

/// The type of a directed relationship between code entities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum EdgeType {
    /// Caller symbol -> callee symbol.
    Calls,
    /// Importing file -> imported symbol (or external reference).
    Imports,
    /// Implementing type -> interface/trait.
    Implements,
    /// Subclass/subinterface -> superclass/superinterface.
    Extends,
}

impl EdgeType {
    /// Stable uppercase identifier stored in SQLite.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Calls => "CALLS",
            Self::Imports => "IMPORTS",
            Self::Implements => "IMPLEMENTS",
            Self::Extends => "EXTENDS",
        }
    }
}

impl fmt::Display for EdgeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EdgeType {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_uppercase().as_str() {
            "CALLS" => Ok(Self::Calls),
            "IMPORTS" => Ok(Self::Imports),
            "IMPLEMENTS" => Ok(Self::Implements),
            "EXTENDS" => Ok(Self::Extends),
            other => Err(format!("unknown edge type `{other}`")),
        }
    }
}

/// A row in the `edges` table.
///
/// `source_symbol_id` is `None` for file-level `IMPORTS` edges. `target_symbol_id`
/// is `None` when the referenced symbol is external to the indexed codebase or
/// cannot be resolved unambiguously.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    /// SQLite row id.
    pub id: i64,
    /// Originating symbol, or `None` for file-level import edges.
    pub source_symbol_id: Option<i64>,
    /// File containing the source of the relationship.
    pub source_file: String,
    /// Target name as written (or normalized) at extraction time.
    pub target_symbol_name: String,
    /// Resolved target symbol id, when unambiguous.
    pub target_symbol_id: Option<i64>,
    /// Relationship type.
    pub edge_type: EdgeType,
    /// 1-based line of the reference.
    pub line: u32,
}

/// A row in the `imports` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRecord {
    /// SQLite row id.
    pub id: i64,
    /// File containing the import.
    pub file_path: String,
    /// Module specifier after language-specific normalization.
    pub module_specifier: String,
    /// Imported name, `*` for wildcard/module imports, or `default`.
    pub imported_name: String,
    /// Local alias or binding name, if any.
    pub local_name: Option<String>,
    /// Resolved project-relative target file, when found.
    pub resolved_file: Option<String>,
    /// Original import statement text.
    pub raw_text: String,
    /// 1-based line number.
    pub line: u32,
}

/// A row in the `files` table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRecord {
    /// Project-relative path using forward slashes.
    pub path: String,
    /// BLAKE3 hex digest of the file bytes.
    pub hash: String,
    /// Detected source language.
    pub language: Language,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Number of source lines.
    pub line_count: u32,
    /// Heuristic token count of the entire file.
    pub token_count: u32,
    /// Unix timestamp (seconds) of the last successful index.
    pub indexed_at: i64,
    /// Time spent parsing and storing this file, in milliseconds.
    pub index_ms: f64,
}

/// Aggregate index statistics, also used by the daemon's telemetry header.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphStats {
    /// Number of indexed files.
    pub files: usize,
    /// Number of indexed symbols.
    pub symbols: usize,
    /// Total number of edges (resolved and unresolved).
    pub edges: usize,
    /// Edges with a resolved target symbol.
    pub resolved_edges: usize,
    /// Number of import bindings.
    pub imports: usize,
    /// Sum of heuristic token counts for all indexed files.
    pub total_file_tokens: u64,
    /// Sum of heuristic token counts for all symbol spans.
    pub total_symbol_tokens: u64,
    /// Duration of the most recent indexing operation, in milliseconds.
    pub last_index_ms: Option<f64>,
}

/// Fast, allocation-free token estimate: Unicode scalar values divided by four.
///
/// This intentionally mirrors the rule used for `Symbol::token_count` and file
/// token counts. It is not a model-specific tokenizer; it is a stable proxy that
/// makes savings comparisons cheap enough for the hot path.
pub fn estimate_tokens(text: &str) -> u32 {
    u32::try_from(text.chars().count() / 4).unwrap_or(u32::MAX)
}

/// Percentage reduction from a baseline payload to a returned payload.
///
/// Negative values mean the returned payload is larger than the baseline.
pub fn token_savings_percent(baseline_tokens: u32, returned_tokens: u32) -> f64 {
    if baseline_tokens == 0 {
        return 0.0;
    }
    let reduction = (1.0 - (f64::from(returned_tokens) / f64::from(baseline_tokens))) * 100.0;
    (reduction * 100.0).round() / 100.0
}
