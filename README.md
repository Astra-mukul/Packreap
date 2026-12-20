# Packreap

`packreap` is a small, low-memory, pure-Rust repository toolkit for preparing codebases for AI coding agents. It ships as a lean CLI and an optional native desktop GUI that links the same library:

- **`pack`** walks a repository with `.gitignore` awareness, skips binaries, lockfiles, minified assets, and verified build artifacts, redacts secrets and PII, optionally skeletonizes source files, and writes a token-budgeted XML or Markdown context bundle.
- **`check`** audits a repository before sharing: it reports secret-like values by rule and line (never the value itself), reclaimable build artifacts, oversized files, and scan filter counts. Use `--json`, `--fail-on-secrets`, or `--strict` in CI.
- **`clean`** finds cross-language build artifacts (`target/`, `node_modules/`, `dist/`, `build/`, `.venv/`, `__pycache__/`, and more), computes their sizes in parallel, and removes them safely. The OS Trash is the default; `--dry-run` previews and `--permanent` deletes directly.
- **`graph` and `mcp`** maintain a local Tree-sitter code graph (Rust, TypeScript/TSX, Python) in SQLite with a background file-watching daemon, IPC hot cache, and a Model Context Protocol stdio server. AI agents can query exact symbol context, file skeletons, symbol search, and impact radius instead of reading whole files.
- **`packreap-gui`** is an optional white-theme egui/eframe desktop app with working **Pack**, **Clean**, **Check**, and **Graph** tabs. There is no WebView, Node.js, or Electron.

Everything runs locally and is designed to stay usable on low-RAM Windows machines (for example, 4 GB RAM) as well as Linux and macOS.

## Download

Prebuilt Windows x86_64 binaries are attached to the [latest GitHub release](https://github.com/Astra-mukul/Packreap/releases/latest):

| Download | Description |
| --- | --- |
| [packreap.exe](https://github.com/Astra-mukul/Packreap/releases/latest/download/packreap.exe) | Standalone CLI |
| [packreap-gui.exe](https://github.com/Astra-mukul/Packreap/releases/latest/download/packreap-gui.exe) | Native desktop app |
| [packreap-v0.3.0-windows-x86_64.zip](https://github.com/Astra-mukul/Packreap/releases/download/v0.3.0/packreap-v0.3.0-windows-x86_64.zip) | CLI + GUI + README + LICENSE |
| [SHA256SUMS.txt](https://github.com/Astra-mukul/Packreap/releases/download/v0.3.0/SHA256SUMS.txt) | SHA-256 checksums |

Linux and macOS CLI builds are also attached to the [v0.3.0 release](https://github.com/Astra-mukul/Packreap/releases/tag/v0.3.0) as `packreap-v0.3.0-linux-x86_64.tar.gz`, `packreap-v0.3.0-macos.tar.gz`, and raw `packreap-linux-x86_64` / `packreap-macos` binaries.

## Why Packreap?

**Compared with uploading a raw `.zip` of a repository:**

- Raw archives usually include `target/`, `node_modules/`, lockfiles, minified bundles, binaries, and other files that waste upload size and model context.
- `packreap pack` filters by metadata, size, and a small binary/header check before reading file contents. It streams directory walks, uses a configurable per-file cap (default **1 MiB**), and only keeps files that fit the token budget in memory.
- Output is formatted as XML (`<repo_context>`) or Markdown (`# Repository Context`) and respects a token budget. Files that are too large for the remaining budget can be skeletonized (signatures/imports kept, bodies collapsed) or dropped.
- Sensitive values (API keys, tokens, private keys, secret-looking `.env` assignments) are redacted by default before output. Redaction patterns are compiled once per process and matching text stays borrowed until a rule actually fires.
- `packreap check` gives the same audit without writing a bundle, so CI and pre-commit checks can fail on secrets or remaining artifacts.
- `--include`/`--exclude` globs and `--max-file-size` give you precise control over what gets packed or audited. A `--out` file is automatically excluded from its own packed context.

**Compared with heavy indexing or context tools:**

- No Node.js, Python, JVM, embedding model, or tokenizer vocabulary tables are needed. The code graph uses bundled SQLite and Tree-sitter grammars inside small Rust workspace crates.
- `clean` computes artifact sizes in parallel, sorts the largest wins first, records per-artifact errors, and continues past locked or in-use files. Deletion is delegated to the OS Trash by default.
- The tokenizer is a small deterministic estimator with streaming character processing and minimal allocations.
- The code-graph daemon only starts when you ask for it; one-shot CLI and GUI queries can fall back to an in-process index, and default CLI builds do not compile GUI dependencies.

## Building on a low-memory machine

The repository includes `.cargo/config.toml` with `[build] jobs = 2` so Cargo limits parallel compilation. You can also pass `-j 2` explicitly:

```sh
# Lean CLI binary: target\release\packreap.exe
cargo build --release -j 2 --bin packreap

# Optional desktop app: target\release\packreap-gui.exe
# (default builds do not compile GUI dependencies)
cargo build --release --features gui --bin packreap-gui -j 2
```

On Windows the binaries are written to `target\release\packreap.exe` and `target\release\packreap-gui.exe`. The workspace also contains `crates/packreap-graph-core`, `crates/packreap-graph-daemon`, and `crates/packreap-graph-mcp`.

The release profile uses size-focused settings (`opt-level = "z"`, LTO, one codegen unit, `panic = "abort"`, stripping). If the machine is very constrained, close other memory-heavy applications while linking, or run:

```sh
cargo build --release -j 1
```

Verification (low-memory friendly):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -j 2 -- -D warnings
cargo test --workspace --all-targets -j 2 -- --test-threads=2

# Include the optional GUI target and its tests
cargo clippy --all-targets --features gui -j 2 -- -D warnings
cargo test --all-targets --features gui -j 2 -- --test-threads=2
```

## Usage

```text
packreap clean [PATH] [--min-age DAYS] [--dry-run] [--permanent]
               [--exclude-dir NAME_OR_GLOB]... [--json]
packreap pack [PATH] [--budget TOKENS] [--skeleton] [--no-redact]
              [--format xml|markdown] [--out FILE] [--no-clipboard]
              [--include GLOB]... [--exclude GLOB]...
              [--max-file-size SIZE] [--stats]
packreap check [PATH] [--include GLOB]... [--exclude GLOB]...
               [--max-file-size SIZE] [--json]
               [--fail-on-secrets] [--strict]
packreap graph [--root DIR] [--socket NAME] <COMMAND>
packreap mcp [--root DIR] [--socket NAME] [--no-fallback]
```

`PATH` defaults to the current directory. Run `packreap --help` or `packreap graph --help` for the full list.

### `clean` examples

```sh
# Preview what would be removed (safe)
packreap clean . --dry-run

# Move detected build artifacts to the OS Trash, largest first
packreap clean .

# Only consider artifacts whose newest file is older than 30 days
packreap clean . --min-age 30 --dry-run

# Protect one directory name and one glob from cleanup (repeatable)
packreap clean . --exclude-dir dist --exclude-dir 'build*' --dry-run

# Permanently delete instead of using the OS Trash
packreap clean . --permanent

# Machine-readable summary (strict JSON on stdout, no ANSI styling)
packreap clean . --json
```

Artifact directories with ambiguous names are only accepted when project context is present: `target/` requires a sibling `Cargo.toml`, while `build/` and `dist/` require a sibling `package.json`, `pyproject.toml`, or `CMakeLists.txt`. Nested artifacts inside a detected artifact directory are pruned rather than listed separately. `.packreap/` graph databases are ignored. `--exclude-dir` accepts a directory name or glob and can be repeated; matching directories are skipped entirely on a best-effort basis, so recursive globs with `**/` work too (for example `--exclude-dir '**/fixtures/build'`).

### `pack` examples

```sh
# Pack with the default 100k token budget (XML to clipboard, or stdout if unavailable)
packreap pack .

# Smaller budget for a tighter context window
packreap pack . --budget 60000

# Write XML to a file instead of the clipboard
packreap pack . --format xml --out packed-context.xml

# Only pack Rust sources and README, skipping tests and large generated files
packreap pack . --include 'src/**/*.rs' --include 'README.md' \
  --exclude '**/*generated*' --max-file-size 512KB --stats

# Skeletonize files and emit Markdown
packreap pack . --skeleton --format markdown --out context.md

# Always write to stdout (do not touch the clipboard)
packreap pack . --no-clipboard
```

`--include` and `--exclude` are repeatable path globs matched against both the relative path and the file name. If any `--include` is given, only matching files are packed; `--exclude` always wins. `--max-file-size` accepts bytes or binary suffixes such as `256KB`, `1MB`, or `2MiB` (default `1MB`), and `--stats` prints per-filter skip counts.

By default `pack` copies the result to the system clipboard, falling back to stdout if the clipboard is unavailable. Use `--out FILE` to write to a file or `--no-clipboard` to force stdout. The `--out` path is resolved before scanning and excluded automatically, so re-running the command never packs the previous output file. A summary is printed to stderr.

With `--skeleton`, only files whose skeleton is actually smaller than the redacted original are marked as skeletonized (`skeleton="true"`). Unchanged files keep their original content and are counted normally.

### `check` examples

```sh
# Human-readable audit: secret locations, artifacts, and skipped-file counts
packreap check .

# Machine-readable JSON report
packreap check . --json

# Fail a CI job if any secret-like value is detected
packreap check . --fail-on-secrets

# Fail unless the repository is completely ready (no secrets, artifacts, or oversized files)
packreap check . --strict

# Audit only certain paths, or skip fixtures containing dummy test keys
packreap check . --include 'src/**' --exclude 'tests/**' --json
```

`check` uses the same file filters and `--max-file-size` cap as `pack`. The overall status is `ready`, `review` (artifacts or oversized files remain), or `blocked` (at least one secret-like value). Findings include file paths, rule names, and line numbers; matched values are never copied into the report. Regex rules are heuristic, so dummy keys in test fixtures can be flagged (use `--include` / `--exclude` to scope the audit). `clean` prints a friendly hint if `.packreap/` exists.

### Code graph and MCP

Packreap Graph indexes Rust, TypeScript/TSX, and Python with Tree-sitter, stores files, symbols, call/hierarchy edges, and imports in SQLite at `<root>/.packreap/graph.db`, and answers surgical queries. Commands prefer a running daemon over local IPC and fall back to a one-shot in-process index when no daemon is reachable.

```sh
# Run the foreground daemon (file watcher + hot cache + IPC server)
packreap graph serve

# In another terminal: inspect status, search, assemble context, and impact radius
packreap graph status
packreap graph index
packreap graph search greet
packreap graph search greet --kind function --limit 10 --json
packreap graph context greet --depth 1
packreap graph skeleton src/lib.rs
packreap graph impact greet --depth 2
packreap graph files
packreap graph shutdown
```

Useful options and environment variables:

| Option / variable | Default | Purpose |
| --- | --- | --- |
| `--root DIR` / `PACKREAP_GRAPH_ROOT` | current directory | Project root to index and query |
| `--socket NAME` / `PACKREAP_GRAPH_SOCKET` | `packreap-<root-hash>` | Override the local IPC endpoint |
| `--db PATH` / `PACKREAP_GRAPH_DB` | `<root>/.packreap/graph.db` | SQLite database path |
| `--debounce-ms MS` / `PACKREAP_GRAPH_DEBOUNCE_MS` | `250` | Watcher debounce window |
| `--no-watch` | off | Serve IPC queries without the filesystem watcher |
| `--json` | off | Print raw JSON for `status`, `index`, `search`, `context`, `skeleton`, `impact`, and `files` |

Run the MCP stdio server so AI coding agents can use the graph directly:

```sh
packreap mcp --root .
```

Add it to an MCP client configuration:

```json
{
  "mcpServers": {
    "packreap": {
      "command": "packreap",
      "args": ["mcp", "--root", "/absolute/path/to/repo"]
    }
  }
}
```

The server exposes six tools (`assemble_context`, `get_file_skeleton`, `search_symbols`, `get_impact_radius`, `index_status`, `reindex`) and two read-only resources (`packreap://status`, `packreap://files`). By default it bridges to a running daemon or falls back to an in-process index; pass `--no-fallback` to require the daemon. MCP logs go to stderr, leaving stdout as clean JSON-RPC 2.0.

## GitHub Action

The repository root contains a composite action (`action.yml`) that downloads the release binary for Windows, Linux, or macOS and runs a Packreap command:

```yaml
- name: Packreap pre-flight audit
  uses: Astra-mukul/Packreap@v0.3.0
  with:
    command: check          # check, pack, clean, or graph
    path: .                 # repository path
    args: --fail-on-secrets # extra CLI arguments
    version: v0.3.0         # release tag to download
```

For example, to produce a packed context artifact in CI:

```yaml
- uses: Astra-mukul/Packreap@v0.3.0
  with:
    command: pack
    args: --format markdown --out context.md --stats
```

`mcp` is an interactive stdio server and is rejected by the action; run it from your editor or agent configuration instead. For `graph`, `args` holds the subcommand and flags, for example `args: status` or `args: search greet --json`; if `args` is omitted the action runs `graph status`.

## Desktop app (`packreap-gui`)

![Packreap GUI](docs/packreap-gui.png)

The optional desktop companion is a lightweight native app (egui/eframe, pure Rust, no WebView, Node.js, or Electron). It links the same `packreap` library as the CLI and runs entirely offline.

```sh
cargo run --features gui --bin packreap-gui -j 2
# or run the release binary:
target\release\packreap-gui.exe
```

The app has four working tabs:

- **Pack**: pick a source folder or drag and drop one onto the window; enter a token budget (50k/100k/200k/500k presets), choose XML or Markdown, toggle skeletonization and secret redaction, cap max file size, and add include/exclude globs; run on a background worker, then inspect summary cards and **Files**, **Stats**, and **Preview** views with **Copy output** and **Save as...**.
- **Clean**: choose a folder, preview with dry-run (default), optionally set a minimum age in days, protect exclude dirs with names or globs, and run cleanup on a background worker. Results show reclaimable/reclaimed space, per-artifact sizes, status, and any errors. Real cleanup moves items to the OS Trash unless permanent deletion is enabled.
- **Check**: run the read-only pre-flight audit with the same include/exclude globs and max file size controls. Results show a Ready / Review / Blocked banner, summary cards, and **Secrets** (file, line, rule only), **Artifacts**, and **Filters** detail views without ever displaying matched secret values.
- **Graph**: choose a project folder and query **Status**, **Search**, **Context**, **Skeleton**, **Impact**, and **Files** through the running daemon or an in-process fallback index; **Index repository** and **Stop daemon** actions are available, and **Copy MCP config** places a ready-to-paste `mcpServers` JSON block on the clipboard.

The left sidebar also shows the version and confirms the app is offline and local. Default CLI builds do not compile GUI dependencies.

### Output preview

Packed XML (truncated) looks like:

```xml
<repo_context>
<tree>
.
├── Cargo.toml
├── README.md
└── src/
    └── main.rs
</tree>
<files>
<file path="README.md" tokens="412" skeleton="false">
# Packreap
...
</file>
<file path="src/main.rs" tokens="128" skeleton="true">
fn main() {
    ...
}
</file>
</files>
</repo_context>
```

The stderr summary is aligned and only uses ANSI color when attached to a terminal:

```text
packreap pack
  root               D:\projects\demo
  files packed       2
  input files        3
  skeletonized       1
  dropped            1
  tokens             540 / 1,000
  secrets redacted   0
  delivered to       file (packed-context.xml)
  elapsed            0.01s (300 files/s)

filter stats
  skipped binary     0
  skipped lockfile   1
  skipped minified   0
  skipped oversized  0
  skipped excluded   0
  skipped output     1
  skipped unreadable 0
```

ANSI styling is TTY-only: it is disabled when output is piped, in `--json` mode, and whenever `NO_COLOR` is set.

## Safety notes

- **Run `clean --dry-run` first.** It reports every artifact found, its size, and its status without deleting anything.
- **OS Trash vs. `--permanent`:** `clean` moves artifacts to the system trash by default so mistakes are recoverable. `--permanent` deletes directories directly with `remove_dir_all` and is **not recoverable**.
- **Secret redaction and `check` detection are heuristic.** Redaction is enabled by default for `pack`, but `--no-redact` disables it completely. Regex-based detection cannot catch every possible secret format or custom credential, so review `check` findings and packed output before sharing.
- **Graph data is local.** The code graph stores source-derived metadata and symbol spans in `<root>/.packreap/graph.db`; that directory is ignored by scanners, the indexer, and `.gitignore`. No repository content leaves the machine.
- **Inspect outputs before sending them to any external service.** Generated context files are ignored by the repository's `.gitignore` (`packed-context.xml`, `context*.xml`, `*.zip`) to reduce accidental commits, but they can still exist on disk.

## License

MIT - see [LICENSE](LICENSE).

## Disclaimer

This is an independent open-source project and is not affiliated with, endorsed by, or sponsored by OpenAI. All product names and trademarks belong to their respective owners.
