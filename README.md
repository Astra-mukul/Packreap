# Packreap

`packreap` is a small, low-memory toolkit for two repository-prep jobs, delivered as a lean CLI and an optional native desktop companion:

- **`packreap` (CLI)** — `clean` finds and safely removes cross-language build artifacts (`target/`, `node_modules/`, `dist/`, `build/`, `.venv/`, `__pycache__/`, and more); `pack` builds a compact, token-budgeted repository context bundle for AI coding agents with secret redaction and optional code skeletonization.
- **`packreap-gui` (desktop, optional)** — a white-theme native app built on egui/eframe that exposes the Pack workflow (folder picker or drag-drop, budget, format, skeleton/redaction toggles, globs, background run, Files/Stats/Preview, copy and save). It links the same Rust library as the CLI.

Everything is written in Rust, runs locally, and is designed to stay usable on low-RAM Windows machines (for example, 4 GB RAM) as well as Linux and macOS.

## Download

Prebuilt Windows x86_64 binaries are attached to the [latest GitHub release](https://github.com/Astra-mukul/Packreap/releases/latest):

| Download | Description |
| --- | --- |
| [packreap.exe](https://github.com/Astra-mukul/Packreap/releases/latest/download/packreap.exe) | Standalone CLI |
| [packreap-gui.exe](https://github.com/Astra-mukul/Packreap/releases/latest/download/packreap-gui.exe) | Native desktop app |
| [packreap-v0.2.0-windows-x86_64.zip](https://github.com/Astra-mukul/Packreap/releases/download/v0.2.0/packreap-v0.2.0-windows-x86_64.zip) | CLI + GUI + README + LICENSE |
| [SHA256SUMS.txt](https://github.com/Astra-mukul/Packreap/releases/download/v0.2.0/SHA256SUMS.txt) | SHA-256 checksums |

Linux and macOS CLI archives are also available on the release page.

## Why `Packreap`?

**Compared with uploading a raw `.zip` of a repository:**

- Raw archives usually include `target/`, `node_modules/`, lockfiles, minified bundles, binaries, and other files that waste upload size and model context.
- `packreap pack` walks the project with `.gitignore` awareness, skips lockfiles, minified assets, binaries, and verified build-artifact directories, then prioritizes manifests, READMEs, entry points, and source files.
- Output is formatted as XML (`<repo_context>`) or Markdown (`# Repository Context`) and respects a token budget. Files that are too large for the remaining budget can be skeletonized (signatures/imports kept, bodies collapsed) or dropped.
- Sensitive values (API keys, tokens, private keys, secret-looking `.env` assignments) are redacted by default before output. Redaction patterns are compiled once per process and matching text stays borrowed until a rule actually fires.
- `--include`/`--exclude` globs and `--max-file-size` give you precise control over what gets packed. A `--out` file is automatically excluded from its own packed context.

**Compared with heavy indexing or context tools:**

- No Node.js, Python, JVM, database, embedding model, or tokenizer vocabulary tables are needed.
- `pack` filters by metadata, size, and a small binary/header check before reading file contents. It streams directory walks, uses a configurable per-file cap (default **1 MiB**), and only keeps files that fit the token budget in memory.
- `clean` computes artifact sizes in parallel, sorts the largest wins first, records per-artifact errors, and continues past locked or in-use files. Deletion is delegated to the OS Trash by default.
- The tokenizer is a small deterministic estimator with streaming character processing and minimal allocations.

## Building on a low-memory machine

The repository includes `.cargo/config.toml` with `[build] jobs = 2` so Cargo limits parallel compilation. You can also pass `-j 2` explicitly:

```sh
# Lean CLI binary: target\release\packreap.exe
cargo build --release -j 2

# Optional desktop app: target\release\packreap-gui.exe
# (default builds do not compile GUI dependencies)
cargo build --release --features gui --bin packreap-gui -j 2
```

On Windows the binaries are written to `target\release\packreap.exe` and `target\release\packreap-gui.exe`. The GUI uses egui/eframe and `rfd`; it does not need WebView, Node.js, or Electron at build or run time.

The release profile uses size-focused settings (`opt-level = "z"`, LTO, one codegen unit, stripping, `strip = true`). If the machine is very constrained, close other memory-heavy applications while linking, or run:

```sh
cargo build --release -j 1
```

Verification (low-memory friendly):

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets -j 2 -- --test-threads=2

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
```

`PATH` defaults to the current directory.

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

Artifact directories with ambiguous names are only accepted when project context is present: `target/` requires a sibling `Cargo.toml`, while `build/` and `dist/` require a sibling `package.json`, `pyproject.toml`, or `CMakeLists.txt`. Nested artifacts inside a detected artifact directory are pruned rather than listed separately. `--exclude-dir` accepts a directory name or glob and can be repeated; matching directories are skipped entirely on a best-effort basis, so recursive globs with `**/` work too (for example `--exclude-dir '**/fixtures/build'`).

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

## Desktop app (`packreap-gui`)

![Packreap GUI](docs/packreap-gui.png)

The optional desktop companion is a lightweight native app (egui/eframe, pure Rust, no WebView, Node.js, or Electron). It links the same `packreap` library as the CLI and runs entirely offline.

```sh
cargo run --features gui --bin packreap-gui -j 2
# or run the release binary:
target\release\packreap-gui.exe
```

The **Pack** tab lets you:

- pick a source folder or drag and drop one onto the window;
- enter a token budget (with 50k/100k/200k/500k presets), choose XML or Markdown, toggle skeletonization and secret redaction, cap max file size, and add include/exclude globs;
- run packing on a background worker so the window stays responsive, then inspect summary cards (files packed, tokens used with budget bar, secrets redacted, skeletonized/dropped);
- switch the detail card between **Files**, **Stats**, and **Preview**, with **Copy output** and **Save as…**.

**Clean** and **Check** are visible placeholders in this release and point back to the CLI (`packreap clean . --dry-run`, `packreap pack . --stats`). The CLI remains unchanged and default CLI builds do not compile GUI dependencies.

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
- **Secret redaction is heuristic.** Redaction is enabled by default, but `--no-redact` disables it completely. Regex-based detection cannot catch every possible secret format or custom credential, so review packed output before sharing it.
- **Inspect outputs before sending them to any external service.** Generated context files are ignored by the repository's `.gitignore` (`packed-context.xml`, `context*.xml`, `*.zip`) to reduce accidental commits, but they can still exist on disk.

## License

MIT — see [LICENSE](LICENSE).

## Disclaimer

This is an independent open-source project and is not affiliated with, endorsed by, or sponsored by OpenAI. All product names and trademarks belong to their respective owners.
