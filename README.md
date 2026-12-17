# Packreap

`packreap` is a small, low-memory command-line tool for two jobs:

- **`clean`** — find and safely remove cross-language build artifacts (`target/`, `node_modules/`, `dist/`, `build/`, `.venv/`, `__pycache__/`, and more).
- **`pack`** — build a compact, token-budgeted repository context bundle for AI coding agents, with secret redaction and optional code skeletonization.

It is written in Rust as a single native binary and is designed to stay usable on low-RAM Windows machines (for example, 4 GB RAM) as well as Linux and macOS.

## Why `Packreap`?

**Compared with uploading a raw `.zip` of a repository:**

- Raw archives usually include `target/`, `node_modules/`, lockfiles, minified bundles, binaries, and other files that waste upload size and model context.
- `packreap pack` walks the project with `.gitignore` awareness, skips lockfiles, minified assets, binaries, and verified build-artifact directories, then prioritizes manifests, READMEs, entry points, and source files.
- Output is formatted as XML (`<repo_context>`) or Markdown (`# Repository Context`) and respects a token budget. Files that are too large for the remaining budget can be skeletonized (signatures/imports kept, bodies collapsed) or dropped.
- Sensitive values (API keys, tokens, private keys, secret-looking `.env` assignments) are redacted by default before output.

**Compared with heavy indexing or context tools:**

- No Node.js, Python, JVM, database, embedding model, or tokenizer vocabulary tables are needed.
- `pack` reads source files with a strict per-file size cap (2 MiB), streams directory walks, and only keeps files that fit the token budget in memory.
- `clean` computes artifact sizes in parallel and delegates deletion to the OS Trash by default.
- The tokenizer is a small deterministic estimator with streaming character processing and minimal allocations.

## Building on a low-memory machine

The repository includes `.cargo/config.toml` with `[build] jobs = 2` so Cargo limits parallel compilation. You can also pass `-j 2` explicitly:

```sh
cargo build --release -j 2
```

On Windows the binary is written to `target\release\packreap.exe`.

The release profile uses size-focused settings (`opt-level = "z"`, LTO, one codegen unit, stripping). If the machine is very constrained, close other memory-heavy applications while linking, or run:

```sh
cargo build --release -j 1
```

Verification (low-memory friendly):

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets -j 2 -- --test-threads=2
```

## Usage

```text
packreap clean [PATH] [--min-age DAYS] [--dry-run] [--permanent] [--json]
packreap pack [PATH] [--budget TOKENS] [--skeleton] [--no-redact]
             [--format xml|markdown] [--out FILE] [--no-clipboard]
```

`PATH` defaults to the current directory.

### `clean` examples

```sh
# Preview what would be removed (safe)
packreap clean . --dry-run

# Move detected build artifacts to the OS Trash
packreap clean .

# Only consider artifacts whose newest file is older than 30 days
packreap clean . --min-age 30 --dry-run

# Permanently delete instead of using the OS Trash
packreap clean . --permanent

# Machine-readable summary
packreap clean . --json
```

Artifact directories with ambiguous names are only accepted when project context is present: `target/` requires a sibling `Cargo.toml`, while `build/` and `dist/` require a sibling `package.json`, `pyproject.toml`, or `CMakeLists.txt`. Nested artifacts inside a detected artifact directory are pruned rather than listed separately.

### `pack` examples

```sh
# Pack with the default 100k token budget (XML to clipboard, or stdout if unavailable)
packreap pack .

# Smaller budget for a tighter context window
packreap pack . --budget 60000

# Write XML to a file instead of the clipboard
packreap pack . --format xml --out packed-context.xml

# Skeletonize files and emit Markdown
packreap pack . --skeleton --format markdown --out context.md

# Always write to stdout (do not touch the clipboard)
packreap pack . --no-clipboard
```

By default `pack` copies the result to the system clipboard, falling back to stdout if the clipboard is unavailable. Use `--out FILE` to write to a file or `--no-clipboard` to force stdout. A summary is printed to stderr.

With `--skeleton`, only files whose skeleton is actually smaller than the redacted original are marked as skeletonized (`skeleton="true"`). Unchanged files keep their original content and are counted normally.

## Safety notes

- **Run `clean --dry-run` first.** It reports every artifact found, its size, and its status without deleting anything.
- **OS Trash vs. `--permanent`:** `clean` moves artifacts to the system trash by default so mistakes are recoverable. `--permanent` deletes directories directly with `remove_dir_all` and is **not recoverable**.
- **Secret redaction is heuristic.** Redaction is enabled by default, but `--no-redact` disables it completely. Regex-based detection cannot catch every possible secret format or custom credential, so review packed output before sharing it.
- **Inspect outputs before sending them to any external service.** Generated context files are ignored by the repository's `.gitignore` (`packed-context.xml`, `context*.xml`, `*.zip`) to reduce accidental commits, but they can still exist on disk.

## License

MIT — see [LICENSE](LICENSE).

## Disclaimer

This is an independent open-source project and is not affiliated with, endorsed by, or sponsored by OpenAI. All product names and trademarks belong to their respective owners.
