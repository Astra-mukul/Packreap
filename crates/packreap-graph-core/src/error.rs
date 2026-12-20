use thiserror::Error;

use crate::model::Symbol;

/// Errors returned by the Packreap Graph core engine.
#[derive(Debug, Error)]
pub enum CoreError {
    /// A filesystem operation failed.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// A SQLite operation failed.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// Tree-sitter failed to parse or query a source file.
    #[error("Tree-sitter error: {0}")]
    TreeSitter(String),

    /// The project root has not been configured on the database.
    #[error(
        "project root has not been configured; create an Indexer or call GraphDb::set_root first"
    )]
    RootNotConfigured,

    /// A requested path escapes the configured project root.
    #[error("path `{path}` is outside project root `{root}`")]
    PathOutsideRoot {
        /// The offending path.
        path: String,
        /// The configured project root.
        root: String,
    },

    /// A symbol lookup matched more than one symbol.
    #[error("symbol `{name}` is ambiguous; use a qualified name or file hint. {hint}")]
    AmbiguousSymbol {
        /// The queried symbol name.
        name: String,
        /// Human-readable summary of the candidate locations.
        hint: String,
        /// Every matching symbol, ordered by file and line.
        candidates: Vec<Symbol>,
    },

    /// A symbol lookup found no matches.
    #[error("symbol `{name}` was not found in the index")]
    SymbolNotFound {
        /// The queried symbol name.
        name: String,
    },

    /// A file has not been indexed.
    #[error("file `{0}` is not in the index")]
    FileNotIndexed(String),

    /// Source text could not be read from disk.
    #[error("source for `{path}` is unavailable: {reason}")]
    SourceUnavailable {
        /// Project-relative file path.
        path: String,
        /// Underlying I/O or decoding failure.
        reason: String,
    },

    /// The supplied input was invalid.
    #[error("invalid input: {0}")]
    InvalidInput(String),
}
