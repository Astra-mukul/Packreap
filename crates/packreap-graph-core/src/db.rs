//! SQLite storage and graph resolution.
//!
//! A [`GraphDb`] wraps one SQLite connection in a `parking_lot::Mutex`. SQLite
//! runs in WAL mode with foreign keys enabled, a 5 second busy timeout, and
//! FTS5 maintained by triggers over `symbols`. Writes are short transactions so
//! daemon readers stay responsive.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use parking_lot::Mutex;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::CoreError;
use crate::model::{
    Edge, EdgeType, FileRecord, GraphStats, ImportRecord, Language, Symbol, SymbolKind,
};
use crate::parser::ParsedFile;
use crate::resolver::resolve_import_file;

const SCHEMA_VERSION: i32 = 1;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS files (
    path        TEXT PRIMARY KEY,
    hash        TEXT NOT NULL,
    language    TEXT NOT NULL,
    size_bytes  INTEGER NOT NULL,
    line_count  INTEGER NOT NULL,
    token_count INTEGER NOT NULL,
    indexed_at  INTEGER NOT NULL,
    index_ms    REAL NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS symbols (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path      TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    kind           TEXT NOT NULL,
    signature      TEXT NOT NULL,
    doc_comment    TEXT,
    start_line     INTEGER NOT NULL,
    end_line       INTEGER NOT NULL,
    token_count    INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_symbols_file_path ON symbols(file_path);
CREATE INDEX IF NOT EXISTS idx_symbols_name ON symbols(name);
CREATE INDEX IF NOT EXISTS idx_symbols_qualified_name ON symbols(qualified_name);
CREATE INDEX IF NOT EXISTS idx_symbols_kind ON symbols(kind);
CREATE INDEX IF NOT EXISTS idx_symbols_file_line ON symbols(file_path, start_line);

CREATE TABLE IF NOT EXISTS imports (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    file_path        TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    module_specifier TEXT NOT NULL,
    imported_name    TEXT NOT NULL,
    local_name       TEXT,
    resolved_file    TEXT,
    raw_text         TEXT NOT NULL,
    line             INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_imports_file_path ON imports(file_path);
CREATE INDEX IF NOT EXISTS idx_imports_resolved_file ON imports(resolved_file);

CREATE TABLE IF NOT EXISTS edges (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    source_symbol_id   INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
    source_file        TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    target_symbol_name TEXT NOT NULL,
    target_symbol_id   INTEGER REFERENCES symbols(id) ON DELETE SET NULL,
    edge_type          TEXT NOT NULL CHECK (edge_type IN ('CALLS', 'IMPORTS', 'IMPLEMENTS', 'EXTENDS')),
    line               INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_edges_source_symbol_id ON edges(source_symbol_id);
CREATE INDEX IF NOT EXISTS idx_edges_target_symbol_id ON edges(target_symbol_id);
CREATE INDEX IF NOT EXISTS idx_edges_target_name ON edges(target_symbol_name);
CREATE INDEX IF NOT EXISTS idx_edges_source_file ON edges(source_file);
CREATE INDEX IF NOT EXISTS idx_edges_type_source ON edges(edge_type, source_symbol_id);
CREATE INDEX IF NOT EXISTS idx_edges_type_target ON edges(edge_type, target_symbol_id);

CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(
    name,
    qualified_name,
    signature,
    doc_comment,
    content='symbols',
    content_rowid='id',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS symbols_ai AFTER INSERT ON symbols BEGIN
    INSERT INTO symbols_fts(rowid, name, qualified_name, signature, doc_comment)
    VALUES (new.id, new.name, new.qualified_name, new.signature, new.doc_comment);
END;

CREATE TRIGGER IF NOT EXISTS symbols_ad AFTER DELETE ON symbols BEGIN
    INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified_name, signature, doc_comment)
    VALUES ('delete', old.id, old.name, old.qualified_name, old.signature, old.doc_comment);
END;

CREATE TRIGGER IF NOT EXISTS symbols_au AFTER UPDATE ON symbols BEGIN
    INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified_name, signature, doc_comment)
    VALUES ('delete', old.id, old.name, old.qualified_name, old.signature, old.doc_comment);
    INSERT INTO symbols_fts(rowid, name, qualified_name, signature, doc_comment)
    VALUES (new.id, new.name, new.qualified_name, new.signature, new.doc_comment);
END;
"#;

const SQL_SYMBOLS_BY_QUALIFIED: &str = "SELECT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count FROM symbols s WHERE s.qualified_name = ?1 ORDER BY s.file_path, s.start_line, s.id";
const SQL_SYMBOLS_BY_NAME: &str = "SELECT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count FROM symbols s WHERE s.name = ?1 ORDER BY s.file_path, s.start_line, s.id";
const SQL_SYMBOLS_IN_FILE: &str = "SELECT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count FROM symbols s WHERE s.file_path = ?1 ORDER BY s.start_line, s.id";
const SQL_IMPORTS_IN_FILE: &str = "SELECT i.id, i.file_path, i.module_specifier, i.imported_name, i.local_name, i.resolved_file, i.raw_text, i.line FROM imports i WHERE i.file_path = ?1 ORDER BY i.line, i.id";

/// Thread-safe handle to the Packreap Graph SQLite database.
pub struct GraphDb {
    conn: Mutex<Connection>,
}

impl GraphDb {
    /// Open (or create) a database file, creating parent directories if needed.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    /// Open an ephemeral in-memory database (used by tests and ephemeral tools).
    pub fn open_in_memory() -> Result<Self, CoreError> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(mut conn: Connection) -> Result<Self, CoreError> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -64000;",
        )?;
        let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(CoreError::InvalidInput(format!(
                "database schema version {version} is newer than supported version {SCHEMA_VERSION}"
            )));
        }
        if version < SCHEMA_VERSION {
            let tx = conn.transaction()?;
            tx.execute_batch(SCHEMA_SQL)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    // -----------------------------------------------------------------------
    // Metadata
    // -----------------------------------------------------------------------

    /// Persist the project root used to resolve relative paths and read source.
    pub fn set_root(&self, root: &Path) -> Result<(), CoreError> {
        let conn = self.conn.lock();
        meta_set(&conn, "root_path", &root.to_string_lossy())
    }

    /// Return the configured project root, if any.
    pub fn root(&self) -> Result<Option<PathBuf>, CoreError> {
        let conn = self.conn.lock();
        Ok(meta_get(&conn, "root_path")?.map(PathBuf::from))
    }

    /// Return the duration of the last indexing operation in milliseconds.
    pub fn last_index_ms(&self) -> Result<Option<f64>, CoreError> {
        let conn = self.conn.lock();
        Ok(meta_get(&conn, "last_index_ms")?.and_then(|value| value.parse::<f64>().ok()))
    }

    pub(crate) fn set_last_index_ms(&self, duration_ms: f64) -> Result<(), CoreError> {
        let conn = self.conn.lock();
        meta_set(&conn, "last_index_ms", &format!("{duration_ms:.3}"))?;
        let now = unix_timestamp();
        meta_set(&conn, "last_index_at", &now.to_string())
    }

    // -----------------------------------------------------------------------
    // Write path (called by the Indexer)
    // -----------------------------------------------------------------------

    /// Replace one file's graph fragment inside a single transaction.
    ///
    /// Cross-file edges are *not* re-resolved here; callers batch writes and call
    /// `resolve_graph` once. The indexer's single-file path resolves immediately.
    pub(crate) fn replace_file_graph(
        &self,
        file: &FileRecord,
        parsed: &ParsedFile,
    ) -> Result<(), CoreError> {
        let mut guard = self.conn.lock();
        let tx = guard.transaction()?;

        tx.execute(
            "DELETE FROM edges WHERE source_file = ?1",
            params![file.path],
        )?;
        tx.execute(
            "DELETE FROM imports WHERE file_path = ?1",
            params![file.path],
        )?;
        tx.execute(
            "DELETE FROM symbols WHERE file_path = ?1",
            params![file.path],
        )?;
        tx.execute(
            "INSERT INTO files (path, hash, language, size_bytes, line_count, token_count, indexed_at, index_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(path) DO UPDATE SET
                hash = excluded.hash,
                language = excluded.language,
                size_bytes = excluded.size_bytes,
                line_count = excluded.line_count,
                token_count = excluded.token_count,
                indexed_at = excluded.indexed_at,
                index_ms = excluded.index_ms",
            params![
                file.path,
                file.hash,
                file.language.as_str(),
                file.size_bytes as i64,
                file.line_count as i64,
                file.token_count as i64,
                file.indexed_at,
                file.index_ms,
            ],
        )?;

        let mut symbol_ids: Vec<i64> = Vec::with_capacity(parsed.symbols.len());
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO symbols
                    (file_path, name, qualified_name, kind, signature, doc_comment, start_line, end_line, token_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for symbol in &parsed.symbols {
                stmt.execute(params![
                    file.path,
                    symbol.name,
                    symbol.qualified_name,
                    symbol.kind.as_str(),
                    symbol.signature,
                    symbol.doc_comment,
                    symbol.start_line,
                    symbol.end_line,
                    symbol.token_count,
                ])?;
                symbol_ids.push(tx.last_insert_rowid());
            }
        }

        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO edges
                    (source_symbol_id, source_file, target_symbol_name, target_symbol_id, edge_type, line)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5)",
            )?;
            for edge in &parsed.edges {
                let Some(&source_id) = symbol_ids.get(edge.source_local_id) else {
                    continue;
                };
                stmt.execute(params![
                    source_id,
                    file.path,
                    edge.target_symbol_name,
                    edge.edge_type.as_str(),
                    edge.line,
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO imports
                    (file_path, module_specifier, imported_name, local_name, resolved_file, raw_text, line)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6)",
            )?;
            for import in &parsed.imports {
                stmt.execute(params![
                    file.path,
                    import.module_specifier,
                    import.imported_name,
                    import.local_name,
                    import.raw_text,
                    import.line,
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Delete a file and its owned rows. Returns `true` if the file existed.
    pub(crate) fn remove_file_data(&self, path: &str) -> Result<bool, CoreError> {
        let conn = self.conn.lock();
        let removed = conn.execute("DELETE FROM files WHERE path = ?1", params![path])?;
        Ok(removed > 0)
    }

    /// Re-resolve imports and edge targets across the whole graph.
    ///
    /// This is intentionally global: adding a new file can make an import in an
    /// unchanged file resolvable, so resolution is never limited to the file that
    /// just changed.
    pub(crate) fn resolve_graph(&self) -> Result<(), CoreError> {
        let mut guard = self.conn.lock();
        let tx = guard.transaction()?;

        // 1. Load indexed files.
        let mut files: HashMap<String, Language> = HashMap::new();
        {
            let mut stmt = tx.prepare("SELECT path, language FROM files")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (path, language) = row?;
                if let Ok(language) = language.parse::<Language>() {
                    files.insert(path, language);
                }
            }
        }
        let file_set: HashSet<String> = files.keys().cloned().collect();

        // 2. Resolve import module specifiers to files.
        let mut import_rows: Vec<ImportRow> = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, file_path, module_specifier, imported_name, local_name, resolved_file, line
                 FROM imports ORDER BY id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(ImportRow {
                    id: row.get(0)?,
                    file_path: row.get(1)?,
                    module_specifier: row.get(2)?,
                    imported_name: row.get(3)?,
                    local_name: row.get(4)?,
                    resolved_file: row.get(5)?,
                    line: row.get(6)?,
                })
            })?;
            for row in rows {
                import_rows.push(row?);
            }
        }

        {
            let mut update =
                tx.prepare_cached("UPDATE imports SET resolved_file = ?1 WHERE id = ?2")?;
            for import in &mut import_rows {
                let resolved = files.get(&import.file_path).and_then(|language| {
                    resolve_import_file(
                        &import.file_path,
                        *language,
                        &import.module_specifier,
                        &import.imported_name,
                        &file_set,
                    )
                });
                if resolved != import.resolved_file {
                    update.execute(params![resolved, import.id])?;
                    import.resolved_file = resolved;
                }
            }
        }

        // 3. Build an in-memory symbol index and import bindings for target
        //    resolution.
        let index = SymbolIndex::load(&tx)?;
        let mut imports_by_file: HashMap<String, Vec<ImportBinding>> = HashMap::new();
        for import in &import_rows {
            imports_by_file
                .entry(import.file_path.clone())
                .or_default()
                .push(ImportBinding {
                    imported_name: import.imported_name.clone(),
                    local_name: import.local_name.clone(),
                    resolved_file: import.resolved_file.clone(),
                });
        }

        // 4. Re-resolve CALLS / IMPLEMENTS / EXTENDS edges.
        let mut edge_rows: Vec<(i64, String, String, Option<i64>)> = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, source_file, target_symbol_name, target_symbol_id
                 FROM edges WHERE edge_type <> 'IMPORTS' ORDER BY id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            for row in rows {
                edge_rows.push(row?);
            }
        }
        {
            let mut update =
                tx.prepare_cached("UPDATE edges SET target_symbol_id = ?1 WHERE id = ?2")?;
            for (edge_id, source_file, target_name, current) in edge_rows {
                let resolved = index.resolve(&target_name, &source_file, &imports_by_file);
                if resolved != current {
                    update.execute(params![resolved, edge_id])?;
                }
            }
        }

        // 5. Rebuild file-level IMPORTS edges from the imports table.
        tx.execute("DELETE FROM edges WHERE edge_type = 'IMPORTS'", [])?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO edges
                    (source_symbol_id, source_file, target_symbol_name, target_symbol_id, edge_type, line)
                 VALUES (NULL, ?1, ?2, ?3, 'IMPORTS', ?4)",
            )?;
            let mut seen: HashSet<(String, String, Option<i64>, u32)> = HashSet::new();
            for import in &import_rows {
                let targets = resolve_import_targets(
                    import.resolved_file.as_deref(),
                    import,
                    &index,
                    &imports_by_file,
                );
                let display_name = if import.imported_name.is_empty() {
                    import.module_specifier.clone()
                } else {
                    import.imported_name.clone()
                };
                if targets.is_empty() {
                    if seen.insert((
                        import.file_path.clone(),
                        display_name.clone(),
                        None,
                        import.line,
                    )) {
                        insert.execute(params![
                            import.file_path,
                            display_name,
                            Option::<i64>::None,
                            import.line,
                        ])?;
                    }
                } else {
                    for target_id in targets {
                        if seen.insert((
                            import.file_path.clone(),
                            display_name.clone(),
                            Some(target_id),
                            import.line,
                        )) {
                            insert.execute(params![
                                import.file_path,
                                display_name,
                                target_id,
                                import.line,
                            ])?;
                        }
                    }
                }
            }
        }

        tx.commit()?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Read APIs
    // -----------------------------------------------------------------------

    /// Search symbols by name, qualified name, signature, or doc comment.
    ///
    /// Uses an FTS5 prefix query first, then falls back to a substring `LIKE`
    /// search for matches such as `"graph"` inside `"packreap"`. The returned
    /// symbols never contain source bodies.
    pub fn search_symbols(
        &self,
        query: &str,
        kind: Option<SymbolKind>,
        limit: usize,
    ) -> Result<Vec<Symbol>, CoreError> {
        let limit = limit.clamp(1, 100);
        let trimmed = query.trim();
        let kind_text = kind.map(SymbolKind::as_str);
        let conn = self.conn.lock();
        let mut results: Vec<Symbol> = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();

        if trimmed.is_empty() {
            let mut stmt = conn.prepare_cached(
                "SELECT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count
                 FROM symbols s
                 WHERE (?1 IS NULL OR s.kind = ?1)
                 ORDER BY s.name COLLATE NOCASE, s.file_path, s.start_line
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![kind_text, limit as i64], symbol_from_row)?;
            for row in rows {
                results.push(row?);
            }
            return Ok(results);
        }

        if let Some(fts_query) = build_fts_query(trimmed) {
            let mut stmt = conn.prepare_cached(
                "SELECT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count
                 FROM symbols_fts
                 JOIN symbols s ON s.id = symbols_fts.rowid
                 WHERE symbols_fts MATCH ?1
                   AND (?2 IS NULL OR s.kind = ?2)
                 ORDER BY (s.name = ?3 COLLATE NOCASE) DESC,
                          bm25(symbols_fts, 10.0, 6.0, 1.5, 2.0),
                          s.file_path,
                          s.start_line
                 LIMIT ?4",
            )?;
            let rows = stmt.query_map(
                params![fts_query, kind_text, trimmed, limit as i64],
                symbol_from_row,
            )?;
            for row in rows {
                let symbol = row?;
                if seen.insert(symbol.id) {
                    results.push(symbol);
                }
            }
        }

        if results.len() < limit {
            let contains = format!("%{}%", escape_like(trimmed));
            let prefix = format!("{}%", escape_like(trimmed));
            let fetch_limit = (limit + results.len()) as i64;
            let mut stmt = conn.prepare_cached(
                "SELECT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count
                 FROM symbols s
                 WHERE (s.name LIKE ?1 ESCAPE '!' OR s.qualified_name LIKE ?1 ESCAPE '!')
                   AND (?2 IS NULL OR s.kind = ?2)
                 ORDER BY (s.name = ?3 COLLATE NOCASE) DESC,
                          (s.name LIKE ?4 ESCAPE '!') DESC,
                          length(s.name),
                          s.file_path,
                          s.start_line
                 LIMIT ?5",
            )?;
            let rows = stmt.query_map(
                params![contains, kind_text, trimmed, prefix, fetch_limit],
                symbol_from_row,
            )?;
            for row in rows {
                let symbol = row?;
                if results.len() >= limit {
                    break;
                }
                if seen.insert(symbol.id) {
                    results.push(symbol);
                }
            }
        }

        Ok(results)
    }

    /// Resolve a user-supplied symbol name to exactly one symbol.
    ///
    /// Matching prefers an exact `qualified_name`, then an exact `name`, with an
    /// optional project-relative `file_hint` used to disambiguate duplicates.
    pub fn resolve_symbol(&self, name: &str, file_hint: Option<&str>) -> Result<Symbol, CoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(CoreError::InvalidInput(
                "symbol name must not be empty".to_string(),
            ));
        }
        let hint = file_hint.map(normalize_user_path);
        let conn = self.conn.lock();

        let qualified = {
            let mut stmt = conn.prepare_cached(SQL_SYMBOLS_BY_QUALIFIED)?;
            let rows = stmt.query_map(params![name], symbol_from_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if let Some(found) = pick_by_file(name, qualified, hint.as_deref())? {
            return Ok(found);
        }

        let named = {
            let mut stmt = conn.prepare_cached(SQL_SYMBOLS_BY_NAME)?;
            let rows = stmt.query_map(params![name], symbol_from_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if let Some(found) = pick_by_file(name, named, hint.as_deref())? {
            return Ok(found);
        }

        Err(CoreError::SymbolNotFound {
            name: name.to_string(),
        })
    }

    /// Return every indexed symbol, ordered by file and line (for graph snapshots).
    pub fn all_symbols(&self) -> Result<Vec<Symbol>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count
             FROM symbols s ORDER BY s.file_path, s.start_line, s.id",
        )?;
        let rows = stmt.query_map([], symbol_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Return every edge in the graph.
    pub fn all_edges(&self) -> Result<Vec<Edge>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT e.id, e.source_symbol_id, e.source_file, e.target_symbol_name, e.target_symbol_id, e.edge_type, e.line
             FROM edges e ORDER BY e.id",
        )?;
        let rows = stmt.query_map([], edge_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Return every indexed file record, ordered by path.
    pub fn all_files(&self) -> Result<Vec<FileRecord>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT path, hash, language, size_bytes, line_count, token_count, indexed_at, index_ms
             FROM files ORDER BY path",
        )?;
        let rows = stmt.query_map([], file_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Return all symbols declared in one project-relative file.
    pub fn symbols_in_file(&self, file_path: &str) -> Result<Vec<Symbol>, CoreError> {
        let file_path = normalize_user_path(file_path);
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(SQL_SYMBOLS_IN_FILE)?;
        let rows = stmt.query_map(params![file_path], symbol_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Return all imports in one project-relative file, with file resolution applied.
    pub fn imports_in_file(&self, file_path: &str) -> Result<Vec<ImportRecord>, CoreError> {
        let file_path = normalize_user_path(file_path);
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(SQL_IMPORTS_IN_FILE)?;
        let rows = stmt.query_map(params![file_path], import_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Return a file record if the file is indexed.
    pub fn file_record(&self, file_path: &str) -> Result<Option<FileRecord>, CoreError> {
        let file_path = normalize_user_path(file_path);
        let conn = self.conn.lock();
        let record = conn
            .query_row(
                "SELECT path, hash, language, size_bytes, line_count, token_count, indexed_at, index_ms
                 FROM files WHERE path = ?1",
                params![file_path],
                file_from_row,
            )
            .optional()?;
        Ok(record)
    }

    /// Return the stored BLAKE3 hash for a project-relative file, if indexed.
    pub fn file_hash(&self, file_path: &str) -> Result<Option<String>, CoreError> {
        let file_path = normalize_user_path(file_path);
        let conn = self.conn.lock();
        let hash = conn
            .query_row(
                "SELECT hash FROM files WHERE path = ?1",
                params![file_path],
                |row| row.get(0),
            )
            .optional()?;
        Ok(hash)
    }

    /// Return all indexed project-relative file paths.
    pub fn indexed_paths(&self) -> Result<Vec<String>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT path FROM files ORDER BY path")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Return aggregate database statistics.
    pub fn stats(&self) -> Result<GraphStats, CoreError> {
        let conn = self.conn.lock();
        let files: i64 = conn.query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))?;
        let symbols: i64 = conn.query_row("SELECT COUNT(*) FROM symbols", [], |row| row.get(0))?;
        let edges: i64 = conn.query_row("SELECT COUNT(*) FROM edges", [], |row| row.get(0))?;
        let resolved_edges: i64 = conn.query_row(
            "SELECT COUNT(*) FROM edges WHERE target_symbol_id IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        let imports: i64 = conn.query_row("SELECT COUNT(*) FROM imports", [], |row| row.get(0))?;
        let total_file_tokens: i64 = conn.query_row(
            "SELECT COALESCE(SUM(token_count), 0) FROM files",
            [],
            |row| row.get(0),
        )?;
        let total_symbol_tokens: i64 = conn.query_row(
            "SELECT COALESCE(SUM(token_count), 0) FROM symbols",
            [],
            |row| row.get(0),
        )?;
        let last_index_ms = meta_get(&conn, "last_index_ms")?.and_then(|value| value.parse().ok());
        Ok(GraphStats {
            files: usize_from_i64(files),
            symbols: usize_from_i64(symbols),
            edges: usize_from_i64(edges),
            resolved_edges: usize_from_i64(resolved_edges),
            imports: usize_from_i64(imports),
            total_file_tokens: u64::try_from(total_file_tokens).unwrap_or(0),
            total_symbol_tokens: u64::try_from(total_symbol_tokens).unwrap_or(0),
            last_index_ms,
        })
    }

    // -----------------------------------------------------------------------
    // Graph traversal primitives used by the context assembler
    // -----------------------------------------------------------------------

    /// Direct callers of a symbol (reverse `CALLS` edges), deduplicated.
    pub fn callers_of(&self, symbol_id: i64) -> Result<Vec<Symbol>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count
             FROM edges e
             JOIN symbols s ON s.id = e.source_symbol_id
             WHERE e.target_symbol_id = ?1 AND e.edge_type = 'CALLS'
             ORDER BY s.file_path, s.start_line, s.id",
        )?;
        let rows = stmt.query_map(params![symbol_id], symbol_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Direct callees of a symbol (forward `CALLS` edges), deduplicated.
    pub fn callees_of(&self, symbol_id: i64) -> Result<Vec<Symbol>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count
             FROM edges e
             JOIN symbols s ON s.id = e.target_symbol_id
             WHERE e.source_symbol_id = ?1 AND e.edge_type = 'CALLS'
             ORDER BY s.file_path, s.start_line, s.id",
        )?;
        let rows = stmt.query_map(params![symbol_id], symbol_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Incoming reverse dependencies through `CALLS`, `IMPLEMENTS`, or `EXTENDS`.
    pub fn incoming_dependents(
        &self,
        symbol_id: i64,
    ) -> Result<Vec<(Symbol, EdgeType)>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT s.id, s.file_path, s.name, s.qualified_name, s.kind, s.signature, s.doc_comment, s.start_line, s.end_line, s.token_count, e.edge_type
             FROM edges e
             JOIN symbols s ON s.id = e.source_symbol_id
             WHERE e.target_symbol_id = ?1
               AND e.edge_type IN ('CALLS', 'IMPLEMENTS', 'EXTENDS')
             ORDER BY s.file_path, s.start_line, s.id, e.edge_type",
        )?;
        let rows = stmt.query_map(params![symbol_id], |row| {
            let edge_type_text: String = row.get(10)?;
            let edge_type = edge_type_text
                .parse::<EdgeType>()
                .map_err(|err| conversion_error(10, err))?;
            Ok((symbol_from_row(row)?, edge_type))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Files that import the given symbol (reverse `IMPORTS` edges), deduplicated.
    pub fn incoming_importer_files(&self, symbol_id: i64) -> Result<Vec<String>, CoreError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT source_file
             FROM edges
             WHERE target_symbol_id = ?1 AND edge_type = 'IMPORTS'
             ORDER BY source_file",
        )?;
        let rows = stmt.query_map(params![symbol_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

// ---------------------------------------------------------------------------
// Resolution helpers
// ---------------------------------------------------------------------------

struct ImportRow {
    id: i64,
    file_path: String,
    module_specifier: String,
    imported_name: String,
    local_name: Option<String>,
    resolved_file: Option<String>,
    line: u32,
}

/// A resolved import binding used to direct call-target resolution.
#[derive(Debug, Clone)]
struct ImportBinding {
    imported_name: String,
    local_name: Option<String>,
    resolved_file: Option<String>,
}

#[derive(Debug, Clone)]
struct SymbolMeta {
    id: i64,
    file_path: String,
    name: String,
    qualified_name: String,
    /// True for method declarations that live inside an interface/trait
    /// declaration, as opposed to concrete class/impl methods.
    abstract_member: bool,
}

#[derive(Default)]
struct SymbolIndex {
    symbols: Vec<SymbolMeta>,
    by_name: HashMap<String, Vec<usize>>,
    by_qualified: HashMap<String, Vec<usize>>,
    by_file: HashMap<String, Vec<usize>>,
    file_language: HashMap<String, Language>,
}

impl SymbolIndex {
    fn load(tx: &rusqlite::Transaction<'_>) -> Result<Self, CoreError> {
        let mut index = Self::default();
        {
            let mut stmt = tx.prepare("SELECT path, language FROM files")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (path, language) = row?;
                if let Ok(language) = language.parse::<Language>() {
                    index.file_language.insert(path, language);
                }
            }
        }
        let mut stmt =
            tx.prepare("SELECT id, file_path, name, qualified_name, kind FROM symbols")?;
        let rows = stmt.query_map([], |row| {
            let kind_text: String = row.get(4)?;
            let kind = kind_text
                .parse::<SymbolKind>()
                .map_err(|err| conversion_error(4, err))?;
            Ok((
                SymbolMeta {
                    id: row.get(0)?,
                    file_path: row.get(1)?,
                    name: row.get(2)?,
                    qualified_name: row.get(3)?,
                    abstract_member: false,
                },
                kind,
            ))
        })?;
        let mut kinds: Vec<SymbolKind> = Vec::new();
        for row in rows {
            let (meta, kind) = row?;
            let idx = index.symbols.len();
            index
                .by_name
                .entry(meta.name.clone())
                .or_default()
                .push(idx);
            index
                .by_qualified
                .entry(meta.qualified_name.clone())
                .or_default()
                .push(idx);
            index
                .by_file
                .entry(meta.file_path.clone())
                .or_default()
                .push(idx);
            index.symbols.push(meta);
            kinds.push(kind);
        }
        // Second pass: mark methods declared inside an interface/trait so a
        // call target such as `execute` prefers the concrete impl method over
        // the trait's signature-only member.
        for idx in 0..index.symbols.len() {
            let meta = &index.symbols[idx];
            if meta.qualified_name == meta.name {
                continue;
            }
            let Some(owner) = meta
                .qualified_name
                .rsplit_once("::")
                .map(|(owner, _)| owner)
                .or_else(|| meta.qualified_name.rsplit_once('.').map(|(owner, _)| owner))
            else {
                continue;
            };
            let in_interface = index.by_qualified.get(owner).is_some_and(|owners| {
                owners.iter().any(|owner_idx| {
                    kinds[*owner_idx] == SymbolKind::Interface
                        && index.symbols[*owner_idx].file_path == meta.file_path
                })
            });
            index.symbols[idx].abstract_member = in_interface;
        }
        Ok(index)
    }

    /// Resolve a target as written by the parser. Resolution order:
    ///
    /// 1. a binding introduced by an import in the source file,
    /// 2. an exact qualified name (for example `Engine::assist`),
    /// 3. an unqualified name, preferring the same file, then top-level
    ///    declarations, then any unique candidate in the same language family.
    ///
    /// Unresolvable ambiguities intentionally return `None` instead of guessing.
    fn resolve(
        &self,
        target: &str,
        source_file: &str,
        imports_by_file: &HashMap<String, Vec<ImportBinding>>,
    ) -> Option<i64> {
        let target = target.trim();
        if target.is_empty() {
            return None;
        }
        // Unqualified tail: `Type::method` -> `method`, `Class.method` -> `method`.
        let base = target
            .rsplit("::")
            .next()
            .unwrap_or(target)
            .rsplit('.')
            .next()
            .unwrap_or(target)
            .trim();
        if base.is_empty() {
            return None;
        }

        // 1. Prefer the module explicitly imported by the source file.
        if let Some(bindings) = imports_by_file.get(source_file)
            && let Some(id) = self.resolve_via_imports(base, bindings)
        {
            return Some(id);
        }

        // 2. Exact qualified name match, if any. A unique same-file match wins
        //    a cross-file collision; another language family does not compete.
        if let Some(candidates) = self.by_qualified.get(target) {
            return self.pick_qualified(candidates, source_file);
        }

        // 3. Unqualified resolution among compatible languages only, so a Rust
        //    `helper` never binds to a Python `helper` and vice versa.
        let all = self.by_name.get(base)?;
        let candidates: Vec<usize> = all
            .iter()
            .copied()
            .filter(|idx| self.languages_compatible(source_file, &self.symbols[*idx].file_path))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let top_level = |idx: &usize| {
            let meta = &self.symbols[*idx];
            meta.qualified_name == meta.name
        };

        // 3a. Same-file top-level symbol.
        let same_file_top: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|idx| self.symbols[*idx].file_path == source_file && top_level(idx))
            .collect();
        if same_file_top.len() == 1 {
            return Some(self.symbols[same_file_top[0]].id);
        }

        // 3b. Unique top-level symbol in the same language family.
        let all_top: Vec<usize> = candidates.iter().copied().filter(top_level).collect();
        if all_top.len() == 1 {
            return Some(self.symbols[all_top[0]].id);
        }

        // 3c. Same-file match of any kind (methods, nested functions).
        let same_file: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|idx| self.symbols[*idx].file_path == source_file)
            .collect();
        if same_file.len() == 1 {
            return Some(self.symbols[same_file[0]].id);
        }

        // 3d. Prefer the concrete method over an interface/trait declaration
        //     when a call name matches both (`engine.execute()`).
        let concrete: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|idx| !self.symbols[*idx].abstract_member)
            .collect();
        if concrete.len() == 1 {
            return Some(self.symbols[concrete[0]].id);
        }

        // 3e. Unique candidate of any kind.
        if candidates.len() == 1 {
            return Some(self.symbols[candidates[0]].id);
        }

        None
    }

    fn pick_qualified(&self, candidates: &[usize], source_file: &str) -> Option<i64> {
        match candidates {
            [] => None,
            [only] => Some(self.symbols[*only].id),
            many => {
                let same_file: Vec<usize> = many
                    .iter()
                    .copied()
                    .filter(|idx| self.symbols[*idx].file_path == source_file)
                    .collect();
                if same_file.len() == 1 {
                    return Some(self.symbols[same_file[0]].id);
                }
                let compatible: Vec<usize> = many
                    .iter()
                    .copied()
                    .filter(|idx| {
                        self.languages_compatible(source_file, &self.symbols[*idx].file_path)
                    })
                    .collect();
                if compatible.len() == 1 {
                    return Some(self.symbols[compatible[0]].id);
                }
                None
            }
        }
    }

    fn languages_compatible(&self, source_file: &str, candidate_file: &str) -> bool {
        let Some(source) = self.file_language.get(source_file) else {
            return true;
        };
        let Some(candidate) = self.file_language.get(candidate_file) else {
            return true;
        };
        source == candidate
            || matches!(
                (source, candidate),
                (Language::TypeScript, Language::Tsx) | (Language::Tsx, Language::TypeScript)
            )
    }

    fn resolve_via_imports(&self, base: &str, bindings: &[ImportBinding]) -> Option<i64> {
        let mut matches: Vec<i64> = Vec::new();
        for binding in bindings {
            let Some(file) = binding.resolved_file.as_deref() else {
                continue;
            };
            let explicit_name = match binding.imported_name.as_str() {
                "*" | "default" => None,
                other => Some(other),
            };
            let local_binding = binding.local_name.as_deref().or(explicit_name);
            let applies = match local_binding {
                Some(local) => local == base,
                // Wildcard / namespace imports can contribute any name.
                None => true,
            };
            if !applies {
                continue;
            }
            let wanted = match (local_binding, explicit_name) {
                (Some(local), Some(explicit)) if local == base => explicit,
                _ => base,
            };
            let mut found = self.lookup_symbol_in_file(file, wanted);
            if found.is_none() && binding.imported_name == "default" {
                // `import Thing from "./mod"`: a lone top-level export can be
                // the default even when its declaration has another name.
                let top_level: Vec<&SymbolMeta> = self
                    .symbols_in_file(file)
                    .into_iter()
                    .filter(|meta| meta.qualified_name == meta.name)
                    .collect();
                if top_level.len() == 1 {
                    found = Some(top_level[0].id);
                }
            }
            if let Some(id) = found
                && !matches.contains(&id)
            {
                matches.push(id);
            }
        }
        if matches.len() == 1 {
            Some(matches[0])
        } else {
            None
        }
    }

    fn lookup_symbol_in_file(&self, file: &str, name: &str) -> Option<i64> {
        let indices = self.by_file.get(file)?;
        let mut top: Vec<usize> = Vec::new();
        let mut any: Vec<usize> = Vec::new();
        for idx in indices {
            let meta = &self.symbols[*idx];
            if meta.name == name {
                any.push(*idx);
                if meta.qualified_name == meta.name {
                    top.push(*idx);
                }
            }
        }
        if top.len() == 1 {
            return Some(self.symbols[top[0]].id);
        }
        if top.is_empty() && any.len() == 1 {
            return Some(self.symbols[any[0]].id);
        }
        None
    }

    fn symbols_in_file(&self, file: &str) -> Vec<&SymbolMeta> {
        self.by_file
            .get(file)
            .map(|indices| indices.iter().map(|idx| &self.symbols[*idx]).collect())
            .unwrap_or_default()
    }
}

fn resolve_import_targets(
    resolved_file: Option<&str>,
    import: &ImportRow,
    index: &SymbolIndex,
    imports_by_file: &HashMap<String, Vec<ImportBinding>>,
) -> Vec<i64> {
    let imported = import.imported_name.as_str();
    if let Some(file) = resolved_file {
        let symbols = index.symbols_in_file(file);
        if symbols.is_empty() {
            // fall through to global lookup
        } else {
            let top_level: Vec<&SymbolMeta> = symbols
                .iter()
                .copied()
                .filter(|meta| meta.qualified_name == meta.name)
                .collect();
            match imported {
                "*" | "" => {
                    return top_level.iter().map(|meta| meta.id).collect();
                }
                "default" => {
                    if let Some(local) = import.local_name.as_deref() {
                        let named: Vec<&SymbolMeta> = symbols
                            .iter()
                            .copied()
                            .filter(|meta| meta.name == local)
                            .collect();
                        if !named.is_empty() {
                            let named_top: Vec<&SymbolMeta> = named
                                .iter()
                                .copied()
                                .filter(|meta| meta.qualified_name == meta.name)
                                .collect();
                            if !named_top.is_empty() {
                                return named_top.iter().map(|meta| meta.id).collect();
                            }
                            return named.iter().map(|meta| meta.id).collect();
                        }
                    }
                    return top_level.iter().map(|meta| meta.id).collect();
                }
                _ => {
                    let named: Vec<&SymbolMeta> = symbols
                        .iter()
                        .copied()
                        .filter(|meta| meta.name == imported)
                        .collect();
                    if !named.is_empty() {
                        let named_top: Vec<&SymbolMeta> = named
                            .iter()
                            .copied()
                            .filter(|meta| meta.qualified_name == meta.name)
                            .collect();
                        if !named_top.is_empty() {
                            return named_top.iter().map(|meta| meta.id).collect();
                        }
                        if named.len() == 1 {
                            return vec![named[0].id];
                        }
                    }
                    // The imported item may be the module itself (for example
                    // `use crate::engine;`), in which case the file is the target.
                    if module_matches_file_name(file, imported) || is_index_module_file(file) {
                        return top_level.iter().map(|meta| meta.id).collect();
                    }
                }
            }
        }
    }

    if imported.is_empty() || imported == "*" || imported == "default" {
        Vec::new()
    } else if let Some(id) = index.resolve(imported, &import.file_path, imports_by_file) {
        vec![id]
    } else {
        Vec::new()
    }
}

fn module_matches_file_name(file: &str, imported: &str) -> bool {
    let file_name = file.rsplit('/').next().unwrap_or(file);
    let stem = file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file_name);
    if matches!(stem, "mod" | "__init__") {
        let parent = file.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
        parent.rsplit('/').next().unwrap_or(parent) == imported
    } else {
        stem == imported
    }
}

fn is_index_module_file(file: &str) -> bool {
    let file_name = file.rsplit('/').next().unwrap_or(file);
    let stem = file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file_name);
    matches!(stem, "lib" | "main" | "index")
}

// ---------------------------------------------------------------------------
// Row mapping helpers
// ---------------------------------------------------------------------------

fn conversion_error(column: usize, error: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            error.to_string(),
        )),
    )
}

fn symbol_from_row(row: &Row<'_>) -> rusqlite::Result<Symbol> {
    let kind_text: String = row.get(4)?;
    let kind = kind_text
        .parse::<SymbolKind>()
        .map_err(|err| conversion_error(4, err))?;
    Ok(Symbol {
        id: row.get(0)?,
        file_path: row.get(1)?,
        name: row.get(2)?,
        qualified_name: row.get(3)?,
        kind,
        signature: row.get(5)?,
        doc_comment: row.get(6)?,
        start_line: row.get(7)?,
        end_line: row.get(8)?,
        token_count: row.get(9)?,
    })
}

fn edge_from_row(row: &Row<'_>) -> rusqlite::Result<Edge> {
    let edge_type_text: String = row.get(5)?;
    let edge_type = edge_type_text
        .parse::<EdgeType>()
        .map_err(|err| conversion_error(5, err))?;
    Ok(Edge {
        id: row.get(0)?,
        source_symbol_id: row.get(1)?,
        source_file: row.get(2)?,
        target_symbol_name: row.get(3)?,
        target_symbol_id: row.get(4)?,
        edge_type,
        line: row.get(6)?,
    })
}

fn import_from_row(row: &Row<'_>) -> rusqlite::Result<ImportRecord> {
    Ok(ImportRecord {
        id: row.get(0)?,
        file_path: row.get(1)?,
        module_specifier: row.get(2)?,
        imported_name: row.get(3)?,
        resolved_file: row.get(5)?,
        raw_text: row.get(6)?,
        local_name: row.get(4)?,
        line: row.get(7)?,
    })
}

fn file_from_row(row: &Row<'_>) -> rusqlite::Result<FileRecord> {
    let language_text: String = row.get(2)?;
    let language = language_text
        .parse::<Language>()
        .map_err(|err| conversion_error(2, err))?;
    let size_bytes: i64 = row.get(3)?;
    Ok(FileRecord {
        path: row.get(0)?,
        hash: row.get(1)?,
        language,
        size_bytes: u64::try_from(size_bytes).unwrap_or(0),
        line_count: row.get(4)?,
        token_count: row.get(5)?,
        indexed_at: row.get(6)?,
        index_ms: row.get(7)?,
    })
}

fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>, CoreError> {
    Ok(conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?)
}

fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn pick_by_file(
    query: &str,
    mut candidates: Vec<Symbol>,
    file_hint: Option<&str>,
) -> Result<Option<Symbol>, CoreError> {
    if candidates.is_empty() {
        return Ok(None);
    }
    if candidates.len() == 1 {
        return Ok(candidates.pop());
    }
    if let Some(hint) = file_hint {
        let filtered: Vec<Symbol> = candidates
            .iter()
            .filter(|symbol| symbol.file_path == hint)
            .cloned()
            .collect();
        if filtered.len() == 1 {
            return Ok(filtered.into_iter().next());
        }
        if !filtered.is_empty() {
            return Err(ambiguous_symbol_error(query, filtered));
        }
    }
    Err(ambiguous_symbol_error(query, candidates))
}

fn ambiguous_symbol_error(query: &str, candidates: Vec<Symbol>) -> CoreError {
    let shown = candidates
        .iter()
        .take(8)
        .map(|symbol| {
            format!(
                "{}:{} ({})",
                symbol.file_path, symbol.start_line, symbol.qualified_name
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let hint = if candidates.len() > 8 {
        format!("{} matches; first 8: {shown}", candidates.len())
    } else {
        format!("matches: {shown}")
    };
    CoreError::AmbiguousSymbol {
        name: query.to_string(),
        hint,
        candidates,
    }
}

fn unix_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn usize_from_i64(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}

fn normalize_user_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn build_fts_query(query: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            if terms.len() < 12 {
                terms.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }
    if !current.is_empty() && terms.len() < 12 {
        terms.push(current);
    }
    terms.retain(|term| term.chars().count() <= 64);
    if terms.is_empty() {
        return None;
    }
    let expression = terms
        .into_iter()
        .map(|term| format!("\"{term}\"*"))
        .collect::<Vec<_>>()
        .join(" AND ");
    Some(expression)
}

fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '!' | '%' | '_' => {
                escaped.push('!');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_query_is_sanitized() {
        assert_eq!(
            build_fts_query("assemble_context(foo)").as_deref(),
            Some("\"assemble\"* AND \"context\"* AND \"foo\"*")
        );
        assert_eq!(build_fts_query("!!!"), None);
        assert_eq!(build_fts_query("graph").as_deref(), Some("\"graph\"*"));
    }

    #[test]
    fn like_escaping_neutralizes_wildcards() {
        assert_eq!(escape_like("a_b%c!"), "a!_b!%c!!");
    }

    #[test]
    fn module_file_name_matches_stem_and_mod() {
        assert!(module_matches_file_name("src/engine.rs", "engine"));
        assert!(module_matches_file_name("src/engine/mod.rs", "engine"));
        assert!(module_matches_file_name("pkg/__init__.py", "pkg"));
        assert!(!module_matches_file_name("src/engine.rs", "other"));
    }
}
