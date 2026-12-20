//! End-to-end tests for incremental indexing, graph resolution, search,
//! context assembly, skeletons, and impact analysis.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use packreap_graph_core::{
    CoreError, EdgeType, FileIndexStatus, GraphDb, Indexer, IndexerConfig, Language,
    MAX_CONTEXT_DEPTH, Symbol, SymbolKind, assemble_context, estimate_tokens, format_impact,
    get_file_skeleton, get_impact_radius, token_savings_percent,
};
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Sample multi-language repository
// ---------------------------------------------------------------------------

const RUST_ENGINE: &str = r#"use crate::util::helper;

/// Doubles a value.
pub fn double(x: usize) -> usize {
    x * 2
}

/// Computes a total.
///
/// Uses `double` for every item.
pub fn compute(items: &[usize]) -> usize {
    let mut total = 0;
    for item in items {
        total += double(*item);
    }
    total + helper(items.len())
}

pub struct Engine {
    pub limit: usize,
}

pub trait Runner {
    fn execute(&self, items: &[usize]) -> usize;
}

impl Engine {
    pub fn new(limit: usize) -> Self {
        Self { limit }
    }

    pub fn assist(&self, x: usize) -> usize {
        helper(x)
    }
}

impl Runner for Engine {
    fn execute(&self, items: &[usize]) -> usize {
        let total = compute(items);
        total + self.assist(self.limit)
    }
}
"#;

const RUST_UTIL: &str = r#"/// Adds one.
pub fn helper(n: usize) -> usize {
    n + 1
}

pub fn cli_entry(n: usize) -> usize {
    helper(n)
}
"#;

const RUST_MAIN: &str = r#"mod engine;
mod util;

use engine::{compute, Engine, Runner};

fn main() {
    let engine = Engine::new(10);
    let items = [1, 2, 3];
    let total = compute(&items);
    let run = engine.execute(&items);
    let combined = util::helper(total);
    println!("{total} {run} {combined}");
}
"#;

const TS_TYPES: &str = r#"/** Shape of a user record. */
export interface User {
  id: string;
  name: string;
}

export class Entity {
  id = "";
}

export class UserRepo extends Entity implements User {
  id = "";
  name = "";

  async find(id: string): Promise<User> {
    this.audit(id);
    return loadUser(id);
  }

  private audit(value: string): void {
    console.log(value);
  }
}

/**
 * Loads a user by id.
 */
export const loadUser = async (id: string): Promise<User> => {
  return fetchUser(id);
};

export const DEFAULT_LIMIT = 25;
"#;

const TS_INDEX: &str = r#"import { UserRepo, loadUser, type User } from "./types";
import { formatUser } from "./format";

export async function renderUser(id: string): Promise<string> {
  const repo = new UserRepo();
  const user: User = await loadUser(id);
  return formatUser(user);
}
"#;

const TS_FORMAT: &str = r#"import type { User } from "./types";

/** Formats a user for display. */
export function formatUser(user: User): string {
  return `${user.id}: ${user.name}`;
}
"#;

const TSX_APP: &str = r#"import { renderUser } from "./index";

/** Root component. */
export function App() {
  return <main>{renderUser("1")}</main>;
}
"#;

const PY_INIT: &str = r#""""Py app."""

DEFAULT_RETRIES = 3
"#;

const PY_SERVICES: &str = r#""""Service layer."""

from .helpers import helper

DEFAULT_RETRIES = 3


class BaseService:
    """Base class for services."""

    def start(self):
        return self.prepare()

    def prepare(self):
        return helper("start")


class UserService(BaseService):
    """Loads users."""

    def __init__(self, store):
        self.store = store

    def load(self, user_id):
        """Loads one user.

        Returns a record.
        """
        cleaned = sanitize(user_id)
        return self.store.fetch(cleaned)


def sanitize(value):
    return value.strip()


def bootstrap():
    service = UserService(None)
    return service.load("42")
"#;

const PY_HELPERS: &str = r#"def helper(value):
    """Helper used by services."""
    return value.upper()


def fallback():
    return helper("x")
"#;

const PY_OTHER: &str = r#"def helper(value):
    return value.lower()


def unused():
    return helper("Y")
"#;

const PY_MAIN: &str = r#"from .services import bootstrap
from .helpers import helper


def main():
    return bootstrap(), helper("done")
"#;

const SAMPLE_FILE_COUNT: usize = 12;

struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("create temp dir"),
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn write(&self, relative: &str, contents: &str) -> PathBuf {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&path, contents).expect("write fixture file");
        path
    }

    fn write_bytes(&self, relative: &str, contents: &[u8]) -> PathBuf {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&path, contents).expect("write fixture bytes");
        path
    }

    fn remove(&self, relative: &str) {
        fs::remove_file(self.path(relative)).expect("remove fixture file");
    }

    fn indexer(&self) -> (Arc<GraphDb>, Indexer) {
        let db = Arc::new(GraphDb::open_in_memory().expect("open in-memory db"));
        let indexer = Indexer::new(self.dir.path(), db.clone()).expect("create indexer");
        (db, indexer)
    }

    fn indexer_with(&self, config: IndexerConfig) -> (Arc<GraphDb>, Indexer) {
        let db = Arc::new(GraphDb::open_in_memory().expect("open in-memory db"));
        let indexer =
            Indexer::with_config(self.dir.path(), db.clone(), config).expect("create indexer");
        (db, indexer)
    }

    fn build_sample(&self) {
        self.write("src/engine.rs", RUST_ENGINE);
        self.write("src/util.rs", RUST_UTIL);
        self.write("src/main.rs", RUST_MAIN);
        self.write("web/src/types.ts", TS_TYPES);
        self.write("web/src/index.ts", TS_INDEX);
        self.write("web/src/format.ts", TS_FORMAT);
        self.write("web/src/App.tsx", TSX_APP);
        self.write("pyapp/__init__.py", PY_INIT);
        self.write("pyapp/services.py", PY_SERVICES);
        self.write("pyapp/helpers.py", PY_HELPERS);
        self.write("pyapp/other.py", PY_OTHER);
        self.write("pyapp/main.py", PY_MAIN);
    }
}

// ---------------------------------------------------------------------------
// Query helpers
// ---------------------------------------------------------------------------

fn find_symbol(db: &GraphDb, file: &str, qualified: &str) -> Symbol {
    db.symbols_in_file(file)
        .expect("query symbols")
        .into_iter()
        .find(|symbol| symbol.qualified_name == qualified)
        .unwrap_or_else(|| {
            panic!(
                "missing symbol `{qualified}` in `{file}`; have: {:?}",
                db.symbols_in_file(file)
                    .unwrap()
                    .iter()
                    .map(|symbol| symbol.qualified_name.clone())
                    .collect::<Vec<_>>()
            )
        })
}

fn has_edge(
    db: &GraphDb,
    source_file: &str,
    source_symbol_id: Option<i64>,
    edge_type: EdgeType,
    target_symbol_id: i64,
) -> bool {
    db.all_edges().expect("all edges").iter().any(|edge| {
        edge.source_file == source_file
            && edge.source_symbol_id == source_symbol_id
            && edge.edge_type == edge_type
            && edge.target_symbol_id == Some(target_symbol_id)
    })
}

fn call_edge_name(db: &GraphDb, source_id: i64, edge_type: EdgeType) -> Vec<(String, Option<i64>)> {
    db.all_edges()
        .expect("all edges")
        .into_iter()
        .filter(|edge| edge.source_symbol_id == Some(source_id) && edge.edge_type == edge_type)
        .map(|edge| (edge.target_symbol_name, edge.target_symbol_id))
        .collect()
}

fn assert_entry_depth(content: &str, qualified: &str, depth: usize) {
    let needle = format!("qualified=\"{qualified}\"");
    let start = content
        .find(&needle)
        .unwrap_or_else(|| panic!("missing entry `{qualified}` in content:\n{content}"));
    let tail = &content[start..(start + 220).min(content.len())];
    let tag_end = tail.find('>').expect("entry tag end");
    let tag = &tail[..tag_end];
    assert!(
        tag.contains(&format!("depth=\"{depth}\"")),
        "expected depth {depth} for `{qualified}`, tag was: {tag}"
    );
}

// ---------------------------------------------------------------------------
// Indexing and resolution
// ---------------------------------------------------------------------------

#[test]
fn index_all_builds_a_resolved_cross_language_graph() {
    let fixture = Fixture::new();
    fixture.build_sample();
    let (db, indexer) = fixture.indexer();

    let stats = indexer.index_all().expect("index_all");
    assert_eq!(stats.files_scanned, SAMPLE_FILE_COUNT);
    assert_eq!(stats.files_indexed, SAMPLE_FILE_COUNT);
    assert_eq!(stats.files_unchanged, 0);
    assert_eq!(stats.files_removed, 0);
    assert_eq!(stats.files_ignored, 0);
    assert!(
        stats.errors.is_empty(),
        "unexpected errors: {:?}",
        stats.errors
    );
    assert!(
        stats.symbols_indexed > 30,
        "symbols: {}",
        stats.symbols_indexed
    );
    assert!(stats.edges_indexed > 20, "edges: {}", stats.edges_indexed);
    assert!(
        stats.imports_indexed >= 10,
        "imports: {}",
        stats.imports_indexed
    );
    assert!(stats.duration_ms >= 0.0);

    // Files and languages.
    let files = db.all_files().expect("all files");
    assert_eq!(files.len(), SAMPLE_FILE_COUNT);
    let language_of = |path: &str| {
        files
            .iter()
            .find(|record| record.path == path)
            .unwrap_or_else(|| panic!("missing file record {path}"))
            .language
    };
    assert_eq!(language_of("src/engine.rs"), Language::Rust);
    assert_eq!(language_of("web/src/index.ts"), Language::TypeScript);
    assert_eq!(language_of("web/src/App.tsx"), Language::Tsx);
    assert_eq!(language_of("pyapp/main.py"), Language::Python);
    for record in &files {
        assert_eq!(record.hash.len(), 64, "BLAKE3 hex hash for {}", record.path);
        assert!(record.size_bytes > 0);
        assert!(record.line_count > 0);
        assert!(record.token_count > 0);
        assert!(record.indexed_at > 0);
    }

    // Aggregate statistics.
    let graph = db.stats().expect("stats");
    assert_eq!(graph.files, SAMPLE_FILE_COUNT);
    assert_eq!(graph.symbols, stats.symbols_indexed);
    assert!(
        graph.edges > graph.resolved_edges,
        "there must be unresolved external calls"
    );
    assert!(
        graph.resolved_edges > 25,
        "resolved edges: {}",
        graph.resolved_edges
    );
    assert!(graph.imports >= 10);
    assert!(graph.total_file_tokens > graph.total_symbol_tokens);
    assert!(graph.last_index_ms.is_some());

    // ---- Rust: exact and heuristic call resolution ----
    let compute = find_symbol(&db, "src/engine.rs", "compute");
    let double = find_symbol(&db, "src/engine.rs", "double");
    let rust_helper = find_symbol(&db, "src/util.rs", "helper");
    let engine_method = find_symbol(&db, "src/engine.rs", "Engine::execute");
    let assist = find_symbol(&db, "src/engine.rs", "Engine::assist");
    let engine_new = find_symbol(&db, "src/engine.rs", "Engine::new");
    let main_fn = find_symbol(&db, "src/main.rs", "main");
    let runner = find_symbol(&db, "src/engine.rs", "Runner");

    assert_eq!(compute.kind, SymbolKind::Function);
    assert_eq!(assist.kind, SymbolKind::Method);
    assert_eq!(runner.kind, SymbolKind::Interface);
    assert_eq!(engine_method.kind, SymbolKind::Method);
    assert_eq!(runner.signature, "pub trait Runner");
    assert_eq!(
        find_symbol(&db, "src/engine.rs", "Runner::execute").signature,
        "fn execute(&self, items: &[usize]) -> usize"
    );

    assert!(has_edge(
        &db,
        "src/engine.rs",
        Some(compute.id),
        EdgeType::Calls,
        double.id
    ));
    assert!(has_edge(
        &db,
        "src/engine.rs",
        Some(compute.id),
        EdgeType::Calls,
        rust_helper.id
    ));
    assert!(has_edge(
        &db,
        "src/engine.rs",
        Some(assist.id),
        EdgeType::Calls,
        rust_helper.id
    ));
    assert!(has_edge(
        &db,
        "src/engine.rs",
        Some(engine_method.id),
        EdgeType::Calls,
        compute.id
    ));
    assert!(has_edge(
        &db,
        "src/engine.rs",
        Some(engine_method.id),
        EdgeType::Calls,
        assist.id
    ));
    assert!(has_edge(
        &db,
        "src/main.rs",
        Some(main_fn.id),
        EdgeType::Calls,
        engine_new.id
    ));
    assert!(has_edge(
        &db,
        "src/main.rs",
        Some(main_fn.id),
        EdgeType::Calls,
        compute.id
    ));
    assert!(has_edge(
        &db,
        "src/main.rs",
        Some(main_fn.id),
        EdgeType::Calls,
        engine_method.id
    ));
    assert!(
        has_edge(
            &db,
            "src/main.rs",
            Some(main_fn.id),
            EdgeType::Calls,
            rust_helper.id
        ),
        "qualified module path call `util::helper` should resolve; edges: {:?}",
        call_edge_name(&db, main_fn.id, EdgeType::Calls)
    );

    // Trait impl recorded as IMPLEMENTS even though the method lives in an impl block.
    let engine_struct = find_symbol(&db, "src/engine.rs", "Engine");
    assert!(has_edge(
        &db,
        "src/engine.rs",
        Some(engine_struct.id),
        EdgeType::Implements,
        runner.id
    ));

    // Rust imports are resolved to files and bound to imported symbols.
    assert!(has_edge(
        &db,
        "src/engine.rs",
        None,
        EdgeType::Imports,
        rust_helper.id
    ));
    assert!(has_edge(
        &db,
        "src/main.rs",
        None,
        EdgeType::Imports,
        compute.id
    ));
    assert!(has_edge(
        &db,
        "src/main.rs",
        None,
        EdgeType::Imports,
        engine_struct.id
    ));
    assert!(has_edge(
        &db,
        "src/main.rs",
        None,
        EdgeType::Imports,
        runner.id
    ));
    let engine_imports = db.imports_in_file("src/engine.rs").expect("imports");
    assert_eq!(engine_imports.len(), 1);
    assert_eq!(
        engine_imports[0].resolved_file.as_deref(),
        Some("src/util.rs")
    );
    assert_eq!(engine_imports[0].imported_name, "helper");

    // ---- TypeScript / TSX ----
    let user = find_symbol(&db, "web/src/types.ts", "User");
    let entity = find_symbol(&db, "web/src/types.ts", "Entity");
    let user_repo = find_symbol(&db, "web/src/types.ts", "UserRepo");
    let find = find_symbol(&db, "web/src/types.ts", "UserRepo.find");
    let audit = find_symbol(&db, "web/src/types.ts", "UserRepo.audit");
    let load_user = find_symbol(&db, "web/src/types.ts", "loadUser");
    let render_user = find_symbol(&db, "web/src/index.ts", "renderUser");
    let format_user = find_symbol(&db, "web/src/format.ts", "formatUser");
    let app = find_symbol(&db, "web/src/App.tsx", "App");

    assert_eq!(user.kind, SymbolKind::Interface);
    assert_eq!(user.signature, "export interface User");
    assert_eq!(user.doc_comment.as_deref(), Some("Shape of a user record."));
    assert_eq!(user_repo.kind, SymbolKind::Class);
    assert_eq!(
        user_repo.signature,
        "export class UserRepo extends Entity implements User"
    );
    assert_eq!(load_user.kind, SymbolKind::Function);
    assert_eq!(
        load_user.signature,
        "export const loadUser = async (id: string): Promise<User> =>"
    );
    assert_eq!(
        load_user.doc_comment.as_deref(),
        Some("Loads a user by id.")
    );
    assert_eq!(app.kind, SymbolKind::Function);
    assert_eq!(app.signature, "export function App()");
    let default_limit = db
        .symbols_in_file("web/src/types.ts")
        .unwrap()
        .into_iter()
        .find(|symbol| symbol.name == "DEFAULT_LIMIT")
        .expect("DEFAULT_LIMIT symbol");
    assert_eq!(default_limit.kind, SymbolKind::Constant);

    assert!(has_edge(
        &db,
        "web/src/types.ts",
        Some(user_repo.id),
        EdgeType::Extends,
        entity.id
    ));
    assert!(has_edge(
        &db,
        "web/src/types.ts",
        Some(user_repo.id),
        EdgeType::Implements,
        user.id
    ));
    assert!(has_edge(
        &db,
        "web/src/types.ts",
        Some(find.id),
        EdgeType::Calls,
        audit.id
    ));
    assert!(has_edge(
        &db,
        "web/src/types.ts",
        Some(find.id),
        EdgeType::Calls,
        load_user.id
    ));
    assert!(has_edge(
        &db,
        "web/src/index.ts",
        Some(render_user.id),
        EdgeType::Calls,
        user_repo.id
    ));
    assert!(has_edge(
        &db,
        "web/src/index.ts",
        Some(render_user.id),
        EdgeType::Calls,
        load_user.id
    ));
    assert!(has_edge(
        &db,
        "web/src/index.ts",
        Some(render_user.id),
        EdgeType::Calls,
        format_user.id
    ));
    assert!(has_edge(
        &db,
        "web/src/App.tsx",
        Some(app.id),
        EdgeType::Calls,
        render_user.id
    ));

    let index_imports = db.imports_in_file("web/src/index.ts").expect("imports");
    assert_eq!(index_imports.len(), 4, "3 named bindings + 1 named binding");
    assert!(
        index_imports
            .iter()
            .all(|import| import.resolved_file.as_deref()
                == Some(if import.module_specifier == "./types" {
                    "web/src/types.ts"
                } else {
                    "web/src/format.ts"
                }))
    );
    assert!(has_edge(
        &db,
        "web/src/index.ts",
        None,
        EdgeType::Imports,
        user_repo.id
    ));
    assert!(has_edge(
        &db,
        "web/src/index.ts",
        None,
        EdgeType::Imports,
        load_user.id
    ));
    assert!(has_edge(
        &db,
        "web/src/index.ts",
        None,
        EdgeType::Imports,
        user.id
    ));
    assert!(has_edge(
        &db,
        "web/src/index.ts",
        None,
        EdgeType::Imports,
        format_user.id
    ));
    let app_imports = db.imports_in_file("web/src/App.tsx").expect("imports");
    assert_eq!(
        app_imports[0].resolved_file.as_deref(),
        Some("web/src/index.ts")
    );
    assert!(has_edge(
        &db,
        "web/src/App.tsx",
        None,
        EdgeType::Imports,
        render_user.id
    ));

    // External calls stay in the graph but remain unresolved.
    assert!(db.all_edges().unwrap().iter().any(|edge| {
        edge.edge_type == EdgeType::Calls
            && edge.target_symbol_name == "fetchUser"
            && edge.target_symbol_id.is_none()
    }));

    // ---- Python ----
    let base_service = find_symbol(&db, "pyapp/services.py", "BaseService");
    let start = find_symbol(&db, "pyapp/services.py", "BaseService.start");
    let prepare = find_symbol(&db, "pyapp/services.py", "BaseService.prepare");
    let user_service = find_symbol(&db, "pyapp/services.py", "UserService");
    let load = find_symbol(&db, "pyapp/services.py", "UserService.load");
    let sanitize = find_symbol(&db, "pyapp/services.py", "sanitize");
    let bootstrap = find_symbol(&db, "pyapp/services.py", "bootstrap");
    let py_helper = find_symbol(&db, "pyapp/helpers.py", "helper");
    let py_fallback = find_symbol(&db, "pyapp/helpers.py", "fallback");
    let other_helper = find_symbol(&db, "pyapp/other.py", "helper");
    let py_unused = find_symbol(&db, "pyapp/other.py", "unused");
    let py_main = find_symbol(&db, "pyapp/main.py", "main");

    assert_eq!(user_service.kind, SymbolKind::Class);
    assert_eq!(user_service.signature, "class UserService(BaseService):");
    assert_eq!(user_service.doc_comment.as_deref(), Some("Loads users."));
    assert_eq!(load.kind, SymbolKind::Method);
    assert_eq!(load.signature, "def load(self, user_id):");
    assert_eq!(
        load.doc_comment.as_deref(),
        Some("Loads one user.\n\nReturns a record.")
    );
    let init_constant = find_symbol(&db, "pyapp/__init__.py", "DEFAULT_RETRIES");
    assert_eq!(init_constant.kind, SymbolKind::Constant);

    assert!(has_edge(
        &db,
        "pyapp/services.py",
        Some(start.id),
        EdgeType::Calls,
        prepare.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/services.py",
        Some(prepare.id),
        EdgeType::Calls,
        py_helper.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/services.py",
        Some(load.id),
        EdgeType::Calls,
        sanitize.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/services.py",
        Some(bootstrap.id),
        EdgeType::Calls,
        user_service.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/services.py",
        Some(bootstrap.id),
        EdgeType::Calls,
        load.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/services.py",
        Some(user_service.id),
        EdgeType::Extends,
        base_service.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/helpers.py",
        Some(py_fallback.id),
        EdgeType::Calls,
        py_helper.id
    ));
    // Same-named Python functions in sibling modules must resolve via import binding
    // and same-file preference, never by guessing across modules.
    assert!(has_edge(
        &db,
        "pyapp/other.py",
        Some(py_unused.id),
        EdgeType::Calls,
        other_helper.id
    ));
    assert!(!has_edge(
        &db,
        "pyapp/other.py",
        Some(py_unused.id),
        EdgeType::Calls,
        py_helper.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/main.py",
        Some(py_main.id),
        EdgeType::Calls,
        bootstrap.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/main.py",
        Some(py_main.id),
        EdgeType::Calls,
        py_helper.id
    ));
    assert!(!has_edge(
        &db,
        "pyapp/main.py",
        Some(py_main.id),
        EdgeType::Calls,
        other_helper.id
    ));

    let main_imports = db.imports_in_file("pyapp/main.py").expect("imports");
    assert_eq!(main_imports.len(), 2);
    assert_eq!(
        main_imports[0].resolved_file.as_deref(),
        Some("pyapp/services.py")
    );
    assert_eq!(
        main_imports[1].resolved_file.as_deref(),
        Some("pyapp/helpers.py")
    );
    assert!(has_edge(
        &db,
        "pyapp/main.py",
        None,
        EdgeType::Imports,
        bootstrap.id
    ));
    assert!(has_edge(
        &db,
        "pyapp/main.py",
        None,
        EdgeType::Imports,
        py_helper.id
    ));
}

#[test]
fn incremental_indexing_skips_unchanged_files_and_reindexes_changes() {
    let fixture = Fixture::new();
    fixture.build_sample();
    let (db, indexer) = fixture.indexer();

    let first = indexer.index_all().expect("first index");
    assert_eq!(first.files_indexed, SAMPLE_FILE_COUNT);
    let symbols_after_first = db.stats().unwrap().symbols;
    let edges_after_first = db.stats().unwrap().edges;

    // Second pass: every file is hashed and skipped.
    let second = indexer.index_all().expect("second index");
    assert_eq!(second.files_scanned, SAMPLE_FILE_COUNT);
    assert_eq!(second.files_indexed, 0);
    assert_eq!(second.files_unchanged, SAMPLE_FILE_COUNT);
    assert_eq!(second.symbols_indexed, 0);
    assert_eq!(second.edges_indexed, 0);
    assert_eq!(second.imports_indexed, 0);
    assert!(second.errors.is_empty());
    assert_eq!(db.stats().unwrap().symbols, symbols_after_first);
    assert_eq!(db.stats().unwrap().edges, edges_after_first);

    // Append a new symbol to util.rs: only that file is reparsed.
    let updated_util = format!("{RUST_UTIL}\npub fn extra() -> usize {{\n    7\n}}\n");
    fixture.write("src/util.rs", &updated_util);
    let third = indexer.index_all().expect("third index");
    assert_eq!(third.files_scanned, SAMPLE_FILE_COUNT);
    assert_eq!(third.files_indexed, 1);
    assert_eq!(third.files_unchanged, SAMPLE_FILE_COUNT - 1);
    assert_eq!(third.files_removed, 0);
    assert_eq!(third.symbols_indexed, 3, "util.rs now holds three symbols");
    assert!(third.errors.is_empty(), "{:?}", third.errors);
    assert_eq!(db.stats().unwrap().symbols, symbols_after_first + 1);
    let extra = find_symbol(&db, "src/util.rs", "extra");
    assert_eq!(
        db.file_record("src/util.rs").unwrap().unwrap().hash.len(),
        64
    );

    // index_file honours the hash check too.
    let unchanged = indexer
        .index_file("src/util.rs")
        .expect("index_file unchanged");
    assert_eq!(unchanged.status, FileIndexStatus::Unchanged);
    assert_eq!(unchanged.language, Some(Language::Rust));
    assert_eq!(unchanged.symbols, 0);

    // Body-only edit: re-indexed, same symbol count, new hash.
    let old_hash = db.file_hash("src/util.rs").unwrap().unwrap();
    let edited_util = updated_util.replace("n + 1", "n + 2");
    fixture.write("src/util.rs", &edited_util);
    let indexed = indexer
        .index_file("src/util.rs")
        .expect("index_file edited");
    assert_eq!(indexed.status, FileIndexStatus::Indexed);
    assert_eq!(indexed.symbols, 3);
    assert_eq!(indexed.imports, 0);
    assert!(indexed.duration_ms >= 0.0);
    let new_record = db.file_record("src/util.rs").unwrap().unwrap();
    assert_ne!(new_record.hash, old_hash);
    let expected_hash = blake3::hash(edited_util.as_bytes()).to_hex().to_string();
    assert_eq!(new_record.hash, expected_hash);
    let helper = find_symbol(&db, "src/util.rs", "helper");
    assert_eq!(helper.id, find_symbol(&db, "src/util.rs", "helper").id);
    // `extra` still exists and cli_entry -> helper stays resolved.
    let _ = extra;
    let cli_entry = find_symbol(&db, "src/util.rs", "cli_entry");
    assert!(has_edge(
        &db,
        "src/util.rs",
        Some(cli_entry.id),
        EdgeType::Calls,
        helper.id
    ));
    // Callers of helper in other files stay resolved after re-resolution.
    let compute = find_symbol(&db, "src/engine.rs", "compute");
    assert!(has_edge(
        &db,
        "src/engine.rs",
        Some(compute.id),
        EdgeType::Calls,
        helper.id
    ));
}

#[test]
fn late_added_files_resolve_previously_unresolved_edges() {
    let fixture = Fixture::new();
    fixture.write(
        "src/caller.rs",
        "use crate::extra::extra;\n\npub fn call_extra() -> usize {\n    extra()\n}\n",
    );
    let (db, indexer) = fixture.indexer();

    let first = indexer.index_all().expect("index initial");
    assert_eq!(first.files_indexed, 1);
    let call_extra = find_symbol(&db, "src/caller.rs", "call_extra");

    // Before `src/extra.rs` exists both the call and the import are unresolved.
    let calls = call_edge_name(&db, call_extra.id, EdgeType::Calls);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "extra");
    assert_eq!(calls[0].1, None);
    assert_eq!(
        db.imports_in_file("src/caller.rs").unwrap()[0].resolved_file,
        None
    );
    assert!(
        db.all_edges()
            .unwrap()
            .iter()
            .any(|edge| edge.edge_type == EdgeType::Imports && edge.target_symbol_id.is_none())
    );

    // Adding the target file resolves the unchanged importer without touching it.
    fixture.write("src/extra.rs", "pub fn extra() -> usize {\n    7\n}\n");
    let added = indexer.index_file("src/extra.rs").expect("index new file");
    assert_eq!(added.status, FileIndexStatus::Indexed);
    let extra = find_symbol(&db, "src/extra.rs", "extra");
    let calls = call_edge_name(&db, call_extra.id, EdgeType::Calls);
    assert_eq!(calls[0].1, Some(extra.id), "call edge should now resolve");
    assert_eq!(
        db.imports_in_file("src/caller.rs").unwrap()[0]
            .resolved_file
            .as_deref(),
        Some("src/extra.rs")
    );
    assert!(has_edge(
        &db,
        "src/caller.rs",
        None,
        EdgeType::Imports,
        extra.id
    ));

    // Removing the file clears the dangling ids again.
    fixture.remove("src/extra.rs");
    let removed = indexer
        .index_file("src/extra.rs")
        .expect("index removed file");
    assert_eq!(removed.status, FileIndexStatus::Removed);
    assert_eq!(db.stats().unwrap().files, 1);
    let calls = call_edge_name(&db, call_extra.id, EdgeType::Calls);
    assert_eq!(calls[0].1, None);
    assert_eq!(
        db.imports_in_file("src/caller.rs").unwrap()[0].resolved_file,
        None
    );
    assert!(!has_edge(
        &db,
        "src/caller.rs",
        None,
        EdgeType::Imports,
        extra.id
    ));

    // Removing an unknown path is reported as ignored.
    let ignored = indexer
        .index_file("src/extra.rs")
        .expect("index missing file");
    assert_eq!(ignored.status, FileIndexStatus::Ignored);
    assert!(ignored.reason.is_some());
}

#[test]
fn walk_skips_ignored_directories_bad_encodings_and_large_files() {
    let fixture = Fixture::new();
    fixture.write("src/lib.rs", "pub fn ok() -> usize { 1 }\n");
    fixture.write("src/ok.py", "def ok():\n    return 1\n");
    fixture.write("src/bad.rs", "this will be replaced by invalid bytes");
    fixture.write_bytes("src/bad.rs", &[0xff, 0xfe, 0x00, 0x80, 0x81]);
    fixture.write(
        "src/giant.rs",
        &format!("// {}\npub fn big() {{}}\n", "x".repeat(512)),
    );
    fixture.write("notes.txt", "not source code");
    fixture.write(
        "node_modules/pkg/index.ts",
        "export const dependency = 1;\n",
    );
    fixture.write("target/debug/generated.rs", "pub fn generated() {}\n");
    fixture.write("dist/bundle.ts", "export const bundled = 1;\n");
    fixture.write("build/out.ts", "export const built = 1;\n");
    fixture.write(".hidden/secret.ts", "export const secret = 1;\n");
    fixture.write(".packreap/cache.ts", "export const cache = 1;\n");
    fixture.write("__pycache__/cached.py", "def cached():\n    pass\n");

    let config = IndexerConfig {
        max_file_size_bytes: 256,
        ..IndexerConfig::default()
    };
    let (db, indexer) = fixture.indexer_with(config);

    let stats = indexer.index_all().expect("index_all");
    assert_eq!(
        stats.files_scanned, 4,
        "only supported files outside skipped dirs"
    );
    assert_eq!(stats.files_indexed, 2);
    assert_eq!(stats.files_ignored, 1, "giant.rs exceeds the size guard");
    assert_eq!(stats.errors.len(), 1, "errors: {:?}", stats.errors);
    assert!(
        stats.errors[0].contains("not valid UTF-8"),
        "{:?}",
        stats.errors
    );
    assert_eq!(db.indexed_paths().unwrap(), vec!["src/lib.rs", "src/ok.py"]);

    // Oversized, unsupported, and unknown files reported through index_file.
    let oversized = indexer.index_file("src/giant.rs").expect("index giant");
    assert_eq!(oversized.status, FileIndexStatus::Ignored);
    assert_eq!(oversized.language, Some(Language::Rust));
    assert!(oversized.reason.as_deref().unwrap_or("").contains("limit"));
    let unsupported = indexer.index_file("notes.txt").expect("index notes");
    assert_eq!(unsupported.status, FileIndexStatus::Ignored);
    assert_eq!(unsupported.language, None);
    let missing = indexer
        .index_file("src/never_existed.rs")
        .expect("index missing");
    assert_eq!(missing.status, FileIndexStatus::Ignored);
    let invalid = indexer.index_file("src/bad.rs");
    assert!(matches!(invalid, Err(CoreError::InvalidInput(_))));

    // A deleted file is removed by the next full walk.
    fixture.remove("src/ok.py");
    let second = indexer.index_all().expect("second index_all");
    assert_eq!(second.files_removed, 1);
    assert_eq!(second.files_unchanged, 1);
    assert_eq!(second.files_indexed, 0);
    assert_eq!(db.indexed_paths().unwrap(), vec!["src/lib.rs"]);
}

#[test]
fn paths_outside_the_root_are_rejected() {
    let fixture = Fixture::new();
    fixture.write("src/lib.rs", "pub fn inside() {}\n");
    let outside = fixture
        .dir
        .path()
        .parent()
        .unwrap()
        .join("packreap_outside_probe.rs");
    fs::write(&outside, "pub fn outside() {}\n").expect("write outside file");
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    let result = indexer.index_file(&outside);
    assert!(
        matches!(result, Err(CoreError::PathOutsideRoot { .. })),
        "unexpected result: {result:?}"
    );
    let result = indexer.index_file("../packreap_outside_probe.rs");
    assert!(
        matches!(result, Err(CoreError::PathOutsideRoot { .. })),
        "unexpected result: {result:?}"
    );
    let _ = fs::remove_file(&outside);
    assert_eq!(db.indexed_paths().unwrap(), vec!["src/lib.rs"]);
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

#[test]
fn search_symbols_supports_prefix_kind_filters_and_like_fallback() {
    let fixture = Fixture::new();
    fixture.build_sample();
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    // FTS prefix on the name.
    let results = db.search_symbols("assist", None, 10).unwrap();
    assert!(results.iter().any(|s| s.qualified_name == "Engine::assist"));

    // FTS prefix across doc comments ("Loads" + "user").
    let results = db.search_symbols("Loads user", None, 10).unwrap();
    assert!(
        results
            .iter()
            .any(|s| s.qualified_name == "UserService.load"),
        "doc comment match missing: {results:?}"
    );
    assert!(results.iter().any(|s| s.name == "loadUser"));

    // Kind filter applies to both FTS and fallback results.
    let methods = db
        .search_symbols("user", Some(SymbolKind::Method), 20)
        .unwrap();
    assert!(!methods.is_empty());
    assert!(methods.iter().all(|s| s.kind == SymbolKind::Method));
    assert!(
        methods
            .iter()
            .any(|s| s.qualified_name == "UserService.load")
    );

    // Mid-word substring only matches through the LIKE fallback.
    let results = db.search_symbols("serRep", None, 10).unwrap();
    assert!(
        results.iter().any(|s| s.qualified_name == "UserRepo"),
        "LIKE fallback should find UserRepo: {results:?}"
    );

    // Empty query lists symbols deterministically and respects the limit.
    let interfaces = db
        .search_symbols("", Some(SymbolKind::Interface), 10)
        .unwrap();
    assert_eq!(interfaces.len(), 2);
    assert!(interfaces.iter().all(|s| s.kind == SymbolKind::Interface));
    assert_eq!(db.search_symbols("", None, 0).unwrap().len(), 1);

    // Punctuation-only input does not break FTS and does not error.
    let _ = db.search_symbols("::()", None, 5).unwrap();
}

#[test]
fn ambiguous_symbols_require_a_file_hint() {
    let fixture = Fixture::new();
    fixture.write(
        "dup/a.rs",
        "/// Adds one.\npub fn duplicate(x: usize) -> usize {\n    x + 1\n}\n",
    );
    fixture.write(
        "dup/b.rs",
        "/// Adds two.\npub fn duplicate(x: usize) -> usize {\n    x + 2\n}\n",
    );
    fixture.write("dup/c.py", "def duplicate(x):\n    return x + 3\n");
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    let error = db
        .resolve_symbol("duplicate", None)
        .expect_err("must be ambiguous");
    match &error {
        CoreError::AmbiguousSymbol {
            name,
            candidates,
            hint,
        } => {
            assert_eq!(name, "duplicate");
            assert_eq!(candidates.len(), 3);
            assert!(
                hint.contains("dup/a.rs") && hint.contains("dup/b.rs") && hint.contains("dup/c.py")
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(error.to_string().contains("ambiguous"));

    let chosen = db
        .resolve_symbol("duplicate", Some("dup/b.rs"))
        .expect("hint resolves");
    assert_eq!(chosen.file_path, "dup/b.rs");
    assert_eq!(chosen.doc_comment.as_deref(), Some("Adds two."));

    let context =
        assemble_context(&db, "duplicate", None, 1).expect_err("context must be ambiguous");
    assert!(matches!(context, CoreError::AmbiguousSymbol { .. }));

    let context = assemble_context(&db, "duplicate", Some("dup/a.rs"), 1).expect("hinted context");
    assert_eq!(context.symbol.file_path, "dup/a.rs");
    assert!(context.content.contains("x + 1"));
    assert!(!context.content.contains("x + 2"));
    assert!(context.content.contains("<doc><![CDATA[Adds one.]]></doc>"));

    // Windows-style and ./-prefixed hints are normalized.
    let chosen = db
        .resolve_symbol("duplicate", Some(".\\dup\\a.rs"))
        .expect("normalized hint");
    assert_eq!(chosen.file_path, "dup/a.rs");

    let missing = db
        .resolve_symbol("not_a_symbol", None)
        .expect_err("missing");
    assert!(matches!(missing, CoreError::SymbolNotFound { .. }));
    assert!(matches!(
        db.resolve_symbol("   ", None),
        Err(CoreError::InvalidInput(_))
    ));
}

// ---------------------------------------------------------------------------
// Context assembly
// ---------------------------------------------------------------------------

#[test]
fn context_assembly_returns_exact_source_and_signature_only_neighbors() {
    let fixture = Fixture::new();
    fixture.build_sample();
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    let compute = find_symbol(&db, "src/engine.rs", "compute");
    let engine_execute = find_symbol(&db, "src/engine.rs", "Engine::execute");
    let main_fn = find_symbol(&db, "src/main.rs", "main");
    let double = find_symbol(&db, "src/engine.rs", "double");
    let helper = find_symbol(&db, "src/util.rs", "helper");

    let context = assemble_context(&db, "compute", None, 1).expect("assemble compute");
    assert_eq!(context.symbol.id, compute.id);
    assert_eq!(context.depth, 1);

    // The target source is the exact line slice from disk.
    let engine_source = fs::read_to_string(fixture.path("src/engine.rs")).unwrap();
    let expected_slice = engine_source
        .lines()
        .skip((compute.start_line - 1) as usize)
        .take((compute.end_line - compute.start_line + 1) as usize)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(expected_slice.contains("total + helper(items.len())"));
    assert!(context.content.contains(&expected_slice));
    assert!(
        context
            .content
            .contains("<source language=\"rust\" file=\"src/engine.rs\"")
    );
    assert!(
        context
            .content
            .contains("```rust\npub fn compute(items: &[usize]) -> usize {")
    );
    assert!(
        context
            .content
            .contains("<doc><![CDATA[Computes a total.\n\nUses `double` for every item.]]></doc>")
    );

    // Direct callers and callees, with signatures only (no callee bodies).
    assert_eq!(context.callers.len(), 2);
    assert!(context.callers.iter().any(|s| s.id == engine_execute.id));
    assert!(context.callers.iter().any(|s| s.id == main_fn.id));
    assert_eq!(context.callees.len(), 2);
    assert!(context.callees.iter().any(|s| s.id == double.id));
    assert!(context.callees.iter().any(|s| s.id == helper.id));
    assert!(context.content.contains("<callers count=\"2\">"));
    assert!(context.content.contains("<callees count=\"2\">"));
    assert!(
        context
            .content
            .contains("<![CDATA[fn execute(&self, items: &[usize]) -> usize]]>")
    );
    assert!(context.content.contains("<![CDATA[fn main()]]>"));
    assert!(
        context
            .content
            .contains("<![CDATA[pub fn double(x: usize) -> usize]]>")
    );
    assert!(
        context
            .content
            .contains("<![CDATA[pub fn helper(n: usize) -> usize]]>")
    );
    assert!(
        !context.content.contains("n + 1"),
        "callee body leaked into context"
    );
    assert!(
        !context.content.contains("x * 2"),
        "callee body leaked into context"
    );
    assert_entry_depth(&context.content, "Engine::execute", 1);
    assert_entry_depth(&context.content, "helper", 1);

    // Included symbols and token accounting are internally consistent.
    assert_eq!(context.included_symbols.len(), 5);
    assert_eq!(context.included_symbols[0].id, compute.id);
    assert_eq!(context.token_count, estimate_tokens(&context.content));
    let mut baseline = 0u32;
    for file in ["src/engine.rs", "src/main.rs", "src/util.rs"] {
        baseline += db.file_record(file).unwrap().unwrap().token_count;
    }
    assert_eq!(context.baseline_tokens, baseline);
    assert_eq!(
        context.savings_percent,
        token_savings_percent(baseline, context.token_count)
    );

    // Depth zero returns only the target.
    let shallow = assemble_context(&db, "compute", None, 0).expect("depth zero");
    assert_eq!(shallow.depth, 0);
    assert!(shallow.callers.is_empty());
    assert!(shallow.callees.is_empty());
    assert_eq!(shallow.included_symbols.len(), 1);
    assert!(shallow.content.contains("<callers count=\"0\"/>"));
    assert!(shallow.content.contains("<callees count=\"0\"/>"));

    // Depth is clamped and multi-hop callers appear exactly once at their minimal depth.
    let deep = assemble_context(&db, "helper", Some("src/util.rs"), 99).expect("deep context");
    assert_eq!(deep.depth, MAX_CONTEXT_DEPTH);
    assert!(deep.callees.is_empty());
    assert_eq!(
        deep.callers
            .iter()
            .filter(|symbol| symbol.qualified_name == "Engine::execute")
            .count(),
        1
    );
    assert_eq!(
        deep.callers.len(),
        5,
        "callers: {:?}",
        deep.callers
            .iter()
            .map(|s| &s.qualified_name)
            .collect::<Vec<_>>()
    );
    assert_entry_depth(&deep.content, "Engine::execute", 2);
    assert_entry_depth(&deep.content, "compute", 1);
    assert!(deep.content.contains("<callers count=\"5\">"));
}

#[test]
fn context_of_ts_arrow_function_includes_docs_and_callers() {
    let fixture = Fixture::new();
    fixture.build_sample();
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    let context = assemble_context(&db, "loadUser", None, 1).expect("assemble loadUser");
    assert_eq!(context.symbol.file_path, "web/src/types.ts");
    assert_eq!(context.symbol.kind, SymbolKind::Function);
    assert!(context.content.contains("```typescript"));
    assert!(
        context
            .content
            .contains("export const loadUser = async (id: string): Promise<User> => {")
    );
    assert!(
        context
            .content
            .contains("<doc><![CDATA[Loads a user by id.]]></doc>")
    );

    let caller_names: Vec<&str> = context
        .callers
        .iter()
        .map(|symbol| symbol.qualified_name.as_str())
        .collect();
    assert!(caller_names.contains(&"UserRepo.find"), "{caller_names:?}");
    assert!(caller_names.contains(&"renderUser"), "{caller_names:?}");
    assert!(
        context
            .content
            .contains("<![CDATA[async find(id: string): Promise<User>]]>")
    );
    assert!(
        context
            .content
            .contains("<![CDATA[export async function renderUser(id: string): Promise<string>]]>")
    );
    assert!(context.callees.iter().any(|s| s.name == "fetchUser") || context.callees.is_empty());
    // `fetchUser` is external, so it is not in the callee list.
    assert!(context.callees.is_empty());

    // Python docstrings use fence tag `python`.
    let py = assemble_context(&db, "UserService.load", None, 1).expect("assemble load");
    assert!(py.content.contains("```python"));
    assert!(
        py.content
            .contains("<doc><![CDATA[Loads one user.\n\nReturns a record.]]></doc>")
    );
    assert!(py.callers.iter().any(|s| s.qualified_name == "bootstrap"));
    assert!(py.callees.iter().any(|s| s.qualified_name == "sanitize"));
}

#[test]
fn context_handles_cycles_without_duplicates() {
    let fixture = Fixture::new();
    fixture.write(
        "cycle.py",
        "def a():\n    return b()\n\n\ndef b():\n    return a()\n",
    );
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    let a = find_symbol(&db, "cycle.py", "a");
    let b = find_symbol(&db, "cycle.py", "b");
    assert!(has_edge(&db, "cycle.py", Some(a.id), EdgeType::Calls, b.id));
    assert!(has_edge(&db, "cycle.py", Some(b.id), EdgeType::Calls, a.id));

    let context = assemble_context(&db, "a", None, 99).expect("assemble a");
    assert_eq!(context.depth, MAX_CONTEXT_DEPTH);
    assert_eq!(context.callers.len(), 1);
    assert_eq!(context.callers[0].id, b.id);
    assert_eq!(context.callees.len(), 1);
    assert_eq!(context.callees[0].id, b.id);
    // Target + one deduplicated neighbor, even though `b` appears on both sides.
    assert_eq!(context.included_symbols.len(), 2);
    assert!(
        context
            .included_symbols
            .iter()
            .all(|symbol| symbol.id != a.id || symbol.qualified_name == "a")
    );
    assert!(context.content.contains("<callers count=\"1\">"));
    assert!(context.content.contains("<callees count=\"1\">"));
}

// ---------------------------------------------------------------------------
// File skeleton
// ---------------------------------------------------------------------------

#[test]
fn file_skeleton_deduplicates_imports_and_hides_bodies() {
    let fixture = Fixture::new();
    fixture.build_sample();
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    // `web/src/index.ts` has two import statements; the first binds three
    // names and therefore produces three rows in the imports table.
    let raw_imports = db.imports_in_file("web/src/index.ts").expect("imports");
    assert_eq!(raw_imports.len(), 4);
    let skeleton = get_file_skeleton(&db, "web/src/index.ts").expect("skeleton");
    assert_eq!(
        skeleton.imports.len(),
        2,
        "imports should be deduplicated per statement"
    );
    assert_eq!(skeleton.imports[0].line, 1);
    assert_eq!(skeleton.imports[1].line, 2);
    assert_eq!(skeleton.symbols.len(), 1);
    assert_eq!(skeleton.symbols[0].qualified_name, "renderUser");
    assert_eq!(skeleton.file.path, "web/src/index.ts");

    assert!(
        skeleton
            .content
            .starts_with("# web/src/index.ts — typescript")
    );
    assert!(skeleton.content.contains("imports:\n"));
    assert!(
        skeleton
            .content
            .contains("L1: import { UserRepo, loadUser, type User } from \"./types\";")
    );
    assert!(
        skeleton
            .content
            .contains("L2: import { formatUser } from \"./format\";")
    );
    assert!(skeleton.content.contains("symbols:\n"));
    assert!(skeleton.content.contains(
        "[function] renderUser: export async function renderUser(id: string): Promise<string>"
    ));
    assert!(
        !skeleton.content.contains("new UserRepo()"),
        "body leaked into skeleton"
    );
    assert!(
        !skeleton.content.contains("formatUser(user)"),
        "body leaked into skeleton"
    );
    assert!(
        !skeleton.content.contains("return"),
        "body leaked into skeleton"
    );
    assert_eq!(skeleton.token_count, estimate_tokens(&skeleton.content));
    assert_eq!(skeleton.baseline_tokens, skeleton.file.token_count);
    assert_eq!(
        skeleton.savings_percent,
        token_savings_percent(skeleton.baseline_tokens, skeleton.token_count)
    );

    // A Rust file lists methods and doc comments never leak bodies either;
    // dropping the method bodies makes it markedly cheaper than the full file.
    let rust = get_file_skeleton(&db, "src/engine.rs").expect("rust skeleton");
    assert_eq!(rust.imports.len(), 1);
    assert_eq!(rust.imports[0].raw_text.trim(), "use crate::util::helper;");
    assert!(
        rust.content
            .contains("[function] compute: pub fn compute(items: &[usize]) -> usize")
    );
    assert!(
        rust.content
            .contains("[method] Engine::assist: pub fn assist(&self, x: usize) -> usize")
    );
    assert!(
        rust.content
            .contains("[interface] Runner: pub trait Runner")
    );
    assert!(
        !rust.content.contains("for item in items"),
        "Rust body leaked into skeleton"
    );
    assert!(
        !rust.content.contains("x * 2"),
        "Rust body leaked into skeleton"
    );
    assert!(
        rust.savings_percent > 0.0,
        "skeleton of a body-heavy file should save tokens (baseline {}, skeleton {})",
        rust.baseline_tokens,
        rust.token_count
    );

    // Absolute paths under the project root resolve to the same file.
    let absolute = fixture.path("web/src/index.ts");
    let via_absolute =
        get_file_skeleton(&db, absolute.to_str().unwrap()).expect("absolute skeleton");
    assert_eq!(via_absolute.file.path, "web/src/index.ts");
    assert_eq!(via_absolute.content, skeleton.content);

    // Windows-style separators and ./-prefixed relative paths are normalized.
    let slashed = get_file_skeleton(&db, ".\\web\\src\\index.ts").expect("backslash skeleton");
    assert_eq!(slashed.file.path, "web/src/index.ts");

    // Unknown files and empty paths report precise errors.
    let missing = get_file_skeleton(&db, "web/src/missing.ts").expect_err("missing file");
    assert!(matches!(missing, CoreError::FileNotIndexed(ref path) if path == "web/src/missing.ts"));
    let empty = get_file_skeleton(&db, "   ").expect_err("empty path");
    assert!(matches!(empty, CoreError::InvalidInput(_)));
}

// ---------------------------------------------------------------------------
// Impact radius
// ---------------------------------------------------------------------------

fn impacted_symbol<'a>(
    result: &'a packreap_graph_core::ImpactResult,
    qualified: &str,
) -> &'a packreap_graph_core::ImpactedSymbol {
    result
        .symbols
        .iter()
        .find(|entry| entry.symbol.qualified_name == qualified)
        .unwrap_or_else(|| {
            panic!(
                "missing impacted symbol `{qualified}`; have: {:?}",
                result
                    .symbols
                    .iter()
                    .map(|entry| (
                        &entry.symbol.qualified_name,
                        entry.depth,
                        &entry.relationships
                    ))
                    .collect::<Vec<_>>()
            )
        })
}

fn impacted_file<'a>(
    result: &'a packreap_graph_core::ImpactResult,
    path: &str,
) -> &'a packreap_graph_core::ImpactedFile {
    result
        .files
        .iter()
        .find(|entry| entry.file_path == path)
        .unwrap_or_else(|| {
            panic!(
                "missing impacted file `{path}`; have: {:?}",
                result
                    .files
                    .iter()
                    .map(|entry| (&entry.file_path, entry.depth, &entry.imported_symbol))
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn impact_radius_tracks_calls_implementations_and_importers() {
    let fixture = Fixture::new();
    fixture.build_sample();
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    // ---- TypeScript: two-hop call chain plus importer files ----
    let one_hop = get_impact_radius(&db, "formatUser", None, 1).expect("impact 1");
    assert_eq!(one_hop.symbol.file_path, "web/src/format.ts");
    assert_eq!(one_hop.depth, 1);
    assert_eq!(one_hop.symbols.len(), 1);
    let render_user = impacted_symbol(&one_hop, "renderUser");
    assert_eq!(render_user.symbol.file_path, "web/src/index.ts");
    assert_eq!(render_user.depth, 1);
    assert_eq!(render_user.relationships, vec![EdgeType::Calls]);
    assert_eq!(one_hop.files.len(), 1);
    let index_file = impacted_file(&one_hop, "web/src/index.ts");
    assert_eq!(index_file.depth, 1);
    assert_eq!(index_file.language, Some(Language::TypeScript));
    assert_eq!(index_file.imported_symbol, "formatUser");

    let two_hops = get_impact_radius(&db, "formatUser", None, 2).expect("impact 2");
    assert_eq!(two_hops.depth, 2);
    assert_eq!(impacted_symbol(&two_hops, "renderUser").depth, 1);
    let app = impacted_symbol(&two_hops, "App");
    assert_eq!(app.symbol.file_path, "web/src/App.tsx");
    assert_eq!(app.depth, 2);
    assert_eq!(app.relationships, vec![EdgeType::Calls]);
    // App imports renderUser (which is one hop from formatUser), so App.tsx is
    // reached through IMPORTS at depth 2; index.ts imports formatUser itself.
    assert_eq!(impacted_file(&two_hops, "web/src/index.ts").depth, 1);
    let app_file = impacted_file(&two_hops, "web/src/App.tsx");
    assert_eq!(app_file.depth, 2);
    assert_eq!(app_file.language, Some(Language::Tsx));
    assert_eq!(app_file.imported_symbol, "renderUser");
    assert_eq!(two_hops.files.len(), 2);

    // Depth is clamped into 1..=MAX_CONTEXT_DEPTH.
    let clamped_low = get_impact_radius(&db, "formatUser", None, 0).expect("impact 0");
    assert_eq!(clamped_low.depth, 1);
    assert_eq!(clamped_low.symbols.len(), 1);
    let clamped_high = get_impact_radius(&db, "formatUser", None, 99).expect("impact 99");
    assert_eq!(clamped_high.depth, MAX_CONTEXT_DEPTH);

    // ---- TypeScript: IMPLEMENTS / EXTENDS ----
    let interface_impact =
        get_impact_radius(&db, "User", Some("web/src/types.ts"), 1).expect("impact User");
    let repo = impacted_symbol(&interface_impact, "UserRepo");
    assert_eq!(repo.depth, 1);
    assert_eq!(repo.relationships, vec![EdgeType::Implements]);
    let mut importer_paths: Vec<&str> = interface_impact
        .files
        .iter()
        .map(|file| file.file_path.as_str())
        .collect();
    importer_paths.sort_unstable();
    assert_eq!(
        importer_paths,
        vec!["web/src/format.ts", "web/src/index.ts"]
    );
    assert!(
        interface_impact
            .files
            .iter()
            .all(|file| file.depth == 1 && file.imported_symbol == "User")
    );

    // `renderUser` constructs `new UserRepo()`, and index.ts imports UserRepo.
    let repo_impact = get_impact_radius(&db, "UserRepo", None, 1).expect("impact UserRepo");
    let render_via_repo = impacted_symbol(&repo_impact, "renderUser");
    assert_eq!(render_via_repo.depth, 1);
    assert_eq!(render_via_repo.relationships, vec![EdgeType::Calls]);
    assert!(
        repo_impact
            .symbols
            .iter()
            .all(|entry| entry.symbol.name != "UserRepo")
    );
    let repo_file = impacted_file(&repo_impact, "web/src/index.ts");
    assert_eq!(repo_file.depth, 1);
    assert_eq!(repo_file.imported_symbol, "UserRepo");
    assert!(
        repo_impact
            .files
            .iter()
            .all(|file| file.file_path != "web/src/types.ts")
    );

    // ---- Python: EXTENDS ----
    let base_impact = get_impact_radius(&db, "BaseService", None, 1).expect("impact BaseService");
    let user_service = impacted_symbol(&base_impact, "UserService");
    assert_eq!(user_service.depth, 1);
    assert_eq!(user_service.relationships, vec![EdgeType::Extends]);
    assert_eq!(user_service.symbol.file_path, "pyapp/services.py");

    // ---- Rust: transitive callers and transitive importers ----
    // `helper` is ambiguous across languages; the file hint picks the Rust one.
    let ambiguous = get_impact_radius(&db, "helper", None, 1).expect_err("ambiguous helper");
    assert!(matches!(ambiguous, CoreError::AmbiguousSymbol { .. }));

    let helper_one =
        get_impact_radius(&db, "helper", Some("src/util.rs"), 1).expect("impact helper 1");
    for caller in ["compute", "Engine::assist", "cli_entry", "main"] {
        let entry = impacted_symbol(&helper_one, caller);
        assert_eq!(entry.depth, 1, "{caller}");
        assert_eq!(entry.relationships, vec![EdgeType::Calls], "{caller}");
    }
    assert!(
        helper_one
            .symbols
            .iter()
            .all(|entry| entry.symbol.qualified_name != "Engine::execute"),
        "Engine::execute is two calls away from helper"
    );
    let engine_file = impacted_file(&helper_one, "src/engine.rs");
    assert_eq!(engine_file.depth, 1);
    assert_eq!(engine_file.language, Some(Language::Rust));
    assert_eq!(engine_file.imported_symbol, "helper");
    assert!(
        helper_one
            .files
            .iter()
            .all(|file| file.file_path != "src/util.rs"),
        "the defining file is not an impacted importer of itself"
    );

    let helper_two =
        get_impact_radius(&db, "helper", Some("src/util.rs"), 2).expect("impact helper 2");
    assert_eq!(helper_two.depth, 2);
    let execute = impacted_symbol(&helper_two, "Engine::execute");
    assert_eq!(execute.depth, 2);
    assert_eq!(execute.relationships, vec![EdgeType::Calls]);
    // src/main.rs imports `compute`, which is an impacted symbol at depth 1.
    let main_file = impacted_file(&helper_two, "src/main.rs");
    assert_eq!(main_file.depth, 2);
    assert_eq!(main_file.language, Some(Language::Rust));
    assert_eq!(main_file.imported_symbol, "compute");
    assert_eq!(impacted_file(&helper_two, "src/engine.rs").depth, 1);
    // Every symbol appears at most once and never includes the target itself.
    for entry in &helper_two.symbols {
        assert_ne!(entry.symbol.name, "helper");
        assert!(entry.depth >= 1 && entry.depth <= 2);
    }

    let helper_three =
        get_impact_radius(&db, "helper", Some("src/util.rs"), 99).expect("impact helper 99");
    assert_eq!(helper_three.depth, MAX_CONTEXT_DEPTH);
    assert_eq!(helper_three.symbols.len(), helper_two.symbols.len());

    // ---- Formatted output carries the graph relationships ----
    let text = format_impact(&two_hops);
    assert!(
        text.starts_with("<impact symbol=\"formatUser\" qualified=\"formatUser\" kind=\"function\" file=\"web/src/format.ts\""),
        "{text}"
    );
    assert!(text.contains("depth=\"2\" impacted_symbols=\"2\" impacted_files=\"2\">"));
    assert!(text.contains(
        "<impacted_symbol qualified=\"renderUser\" name=\"renderUser\" kind=\"function\" file=\"web/src/index.ts\" line=\"4\" depth=\"1\" via=\"CALLS\">"
    ), "{text}");
    assert!(text.contains(
        "<impacted_symbol qualified=\"App\" name=\"App\" kind=\"function\" file=\"web/src/App.tsx\" line=\"4\" depth=\"2\" via=\"CALLS\">"
    ), "{text}");
    assert!(text.contains(
        "<impacted_file path=\"web/src/index.ts\" language=\"typescript\" depth=\"1\" via=\"formatUser\"/>"
    ), "{text}");
    assert!(text.contains(
        "<impacted_file path=\"web/src/App.tsx\" language=\"tsx\" depth=\"2\" via=\"renderUser\"/>"
    ), "{text}");
    assert!(text.trim_end().ends_with("</impact>"));

    let implements_text = format_impact(&interface_impact);
    assert!(implements_text.contains("via=\"IMPLEMENTS\""));
    assert!(format_impact(&base_impact).contains("via=\"EXTENDS\""));

    // Leaf symbols with no callers or importers render explicit zero counts.
    let leaf = get_impact_radius(&db, "unused", None, 1).expect("impact unused");
    let leaf_text = format_impact(&leaf);
    assert!(leaf_text.contains("<impacted_symbols count=\"0\"/>"));
    assert!(leaf_text.contains("<impacted_files count=\"0\"/>"));
}

#[test]
fn impact_radius_terminates_on_cycles_and_omits_the_target() {
    let fixture = Fixture::new();
    fixture.write(
        "cycle.py",
        "def a():\n    return b()\n\n\ndef b():\n    return a()\n",
    );
    let (db, indexer) = fixture.indexer();
    indexer.index_all().expect("index");

    let impact = get_impact_radius(&db, "a", None, 50).expect("impact a");
    assert_eq!(impact.depth, MAX_CONTEXT_DEPTH);
    assert_eq!(impact.symbols.len(), 1, "cycle must not duplicate entries");
    assert_eq!(impact.symbols[0].symbol.qualified_name, "b");
    assert_eq!(impact.symbols[0].depth, 1);
    assert!(impact.files.is_empty());
}
