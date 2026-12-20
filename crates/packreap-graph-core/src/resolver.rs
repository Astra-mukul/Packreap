//! Pure module-specifier resolution shared by the database resolver.
//!
//! Resolution is deliberately heuristic but deterministic: it only returns a
//! path when the project file set contains an unambiguous candidate. External
//! packages (npm, pip, std) simply remain unresolved.

use std::collections::HashSet;

use crate::model::Language;

/// Resolve an import's module specifier to a project-relative file path.
pub(crate) fn resolve_import_file(
    importer: &str,
    language: Language,
    specifier: &str,
    imported_name: &str,
    files: &HashSet<String>,
) -> Option<String> {
    match language {
        Language::TypeScript | Language::Tsx => resolve_ts_import(importer, specifier, files),
        Language::Python => resolve_python_import(importer, specifier, imported_name, files),
        Language::Rust => resolve_rust_import(importer, specifier, imported_name, files),
    }
}

// ---------------------------------------------------------------------------
// TypeScript / TSX
// ---------------------------------------------------------------------------

fn resolve_ts_import(importer: &str, specifier: &str, files: &HashSet<String>) -> Option<String> {
    let specifier = specifier.trim();
    if !(specifier.starts_with("./")
        || specifier.starts_with("../")
        || specifier == "."
        || specifier == "..")
    {
        return None;
    }
    let base = normalize_posix(&format!("{}/{}", parent_dir(importer), specifier));
    let mut candidates = Vec::new();

    for extension in [".js", ".jsx", ".mjs", ".cjs"] {
        if let Some(stem) = base.strip_suffix(extension) {
            candidates.push(format!("{stem}.ts"));
            candidates.push(format!("{stem}.tsx"));
        }
    }
    candidates.push(format!("{base}.ts"));
    candidates.push(format!("{base}.tsx"));
    candidates.push(format!("{base}.d.ts"));
    candidates.push(format!("{base}/index.ts"));
    candidates.push(format!("{base}/index.tsx"));
    candidates.push(base);

    candidates
        .into_iter()
        .find(|candidate| files.contains(candidate))
}

// ---------------------------------------------------------------------------
// Python
// ---------------------------------------------------------------------------

fn resolve_python_import(
    importer: &str,
    specifier: &str,
    imported_name: &str,
    files: &HashSet<String>,
) -> Option<String> {
    let specifier = specifier.trim();
    if specifier.is_empty() {
        return None;
    }
    let resolved = if specifier.starts_with('.') {
        let dots = specifier.chars().take_while(|ch| *ch == '.').count();
        let rest = &specifier[dots..];
        let mut parts: Vec<String> = parent_dir(importer)
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        // One dot means the current package directory; every additional dot
        // climbs one package level.
        for _ in 1..dots {
            parts.pop()?;
        }
        let rest_empty = rest.is_empty();
        for segment in rest.split('.').filter(|segment| !segment.is_empty()) {
            parts.push(segment.to_string());
        }
        if parts.is_empty() {
            return None;
        }
        resolve_python_parts(&parts, rest_empty, files)
    } else {
        let parts: Vec<String> = specifier
            .split('.')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        if parts.is_empty() {
            return None;
        }
        let relative = parts.join("/");
        let py = format!("{relative}.py");
        let init = format!("{relative}/__init__.py");
        find_unique_suffix(&py, files).or_else(|| find_unique_suffix(&init, files))
    }?;

    // `from pkg import submodule` may resolve the package's __init__.py while
    // the imported binding actually lives in a sibling submodule file.
    if (resolved.ends_with("/__init__.py") || resolved == "__init__.py")
        && is_plain_identifier(imported_name)
    {
        let dir = parent_dir(&resolved);
        let nested = if dir.is_empty() {
            format!("{imported_name}.py")
        } else {
            format!("{dir}/{imported_name}.py")
        };
        if files.contains(&nested) {
            return Some(nested);
        }
    }
    Some(resolved)
}

fn resolve_python_parts(
    parts: &[String],
    package_only: bool,
    files: &HashSet<String>,
) -> Option<String> {
    let joined = parts.join("/");
    let py = format!("{joined}.py");
    let init = format!("{joined}/__init__.py");
    if package_only {
        if files.contains(&init) {
            return Some(init);
        }
        if files.contains(&py) {
            return Some(py);
        }
        None
    } else {
        if files.contains(&py) {
            return Some(py);
        }
        if files.contains(&init) {
            return Some(init);
        }
        None
    }
}

fn find_unique_suffix(candidate: &str, files: &HashSet<String>) -> Option<String> {
    if files.contains(candidate) {
        return Some(candidate.to_string());
    }
    let needle = format!("/{candidate}");
    let mut matches: Vec<&String> = files
        .iter()
        .filter(|file| file.ends_with(&needle))
        .collect();
    if matches.len() == 1 {
        matches.pop().cloned()
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Rust
// ---------------------------------------------------------------------------

const RUST_EXTERNAL_ROOTS: &[&str] = &[
    "std",
    "core",
    "alloc",
    "proc_macro",
    "test",
    "crate",
    "self",
    "super",
];

fn resolve_rust_import(
    importer: &str,
    specifier: &str,
    imported_name: &str,
    files: &HashSet<String>,
) -> Option<String> {
    let module: Vec<&str> = specifier
        .split("::")
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    if module.is_empty() {
        return None;
    }

    // Prefer `module::imported` when it names a module itself (`use crate::engine;`
    // is stored as module `crate`, imported `engine`), then fall back to the
    // parent module where `imported` is an item (`use crate::engine::compute`).
    if is_plain_identifier(imported_name) {
        let mut full = module.clone();
        full.push(imported_name);
        if let Some(found) = resolve_rust_module(&full, importer, files) {
            return Some(found);
        }
    }
    resolve_rust_module(&module, importer, files)
}

fn resolve_rust_module(module: &[&str], importer: &str, files: &HashSet<String>) -> Option<String> {
    let first = *module.first()?;
    let current_module = rust_current_module(importer);
    let crate_root = rust_crate_root(&current_module);

    let base_segments: Vec<String> = match first {
        "crate" => {
            let mut base = crate_root.clone();
            base.extend(module[1..].iter().map(|segment| (*segment).to_string()));
            base
        }
        "self" => {
            let mut base = current_module.clone();
            base.extend(module[1..].iter().map(|segment| (*segment).to_string()));
            base
        }
        "super" => {
            let mut base = current_module.clone();
            let mut index = 0;
            while index < module.len() && module[index] == "super" {
                base.pop()?;
                index += 1;
            }
            base.extend(module[index..].iter().map(|segment| (*segment).to_string()));
            base
        }
        _ => {
            if RUST_EXTERNAL_ROOTS.contains(&first) {
                return None;
            }
            // First try a module in the current crate, then a workspace crate
            // or a nested module elsewhere in the repository.
            let mut local = crate_root.clone();
            local.extend(module.iter().map(|segment| (*segment).to_string()));
            if let Some(found) = lookup_rust_module_path(&local, files) {
                return Some(found);
            }
            return lookup_workspace_crate_module(module, files);
        }
    };

    lookup_rust_module_path(&base_segments, files)
}

fn lookup_rust_module_path(segments: &[String], files: &HashSet<String>) -> Option<String> {
    if segments.is_empty() {
        return None;
    }
    let joined = segments.join("/");
    let mut candidates = Vec::new();
    if segments.last().is_some_and(|segment| segment == "src") {
        candidates.push(format!("{joined}/lib.rs"));
        candidates.push(format!("{joined}/main.rs"));
    }
    candidates.push(format!("{joined}.rs"));
    candidates.push(format!("{joined}/mod.rs"));
    candidates
        .into_iter()
        .find(|candidate| files.contains(candidate))
}

/// Resolve `some_crate::module::path` against workspace crates laid out as
/// `<crate>/src/<module>.rs` (including `crates/<crate>/src/...`).
fn lookup_workspace_crate_module(module: &[&str], files: &HashSet<String>) -> Option<String> {
    let crate_name = *module.first()?;
    let rest = &module[1..];
    let mut crate_dirs: Vec<String> = vec![crate_name.to_string()];
    let hyphenated = crate_name.replace('_', "-");
    if hyphenated != crate_name {
        crate_dirs.push(hyphenated);
    }

    let mut rel_candidates: Vec<String> = Vec::new();
    if rest.is_empty() {
        rel_candidates.push("lib.rs".to_string());
        rel_candidates.push("main.rs".to_string());
    } else {
        let rest_joined = rest.join("/");
        rel_candidates.push(format!("{rest_joined}.rs"));
        rel_candidates.push(format!("{rest_joined}/mod.rs"));
    }

    let mut matches = Vec::new();
    for crate_dir in &crate_dirs {
        for rel in &rel_candidates {
            let direct = format!("crates/{crate_dir}/src/{rel}");
            if files.contains(&direct) {
                return Some(direct);
            }
            let short = format!("{crate_dir}/src/{rel}");
            for file in files {
                if file == &short || file.ends_with(&format!("/{short}")) {
                    matches.push(file.clone());
                }
            }
        }
    }
    matches.sort();
    matches.dedup();
    if matches.len() == 1 {
        matches.pop()
    } else {
        None
    }
}

fn rust_current_module(importer: &str) -> Vec<String> {
    let mut parts: Vec<String> = importer
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(last) = parts.last_mut()
        && let Some(stem) = last.strip_suffix(".rs")
    {
        if matches!(stem, "mod" | "lib" | "main") {
            parts.pop();
        } else {
            *last = stem.to_string();
        }
    }
    parts
}

fn rust_crate_root(current_module: &[String]) -> Vec<String> {
    if let Some(index) = current_module.iter().rposition(|segment| segment == "src") {
        current_module[..=index].to_vec()
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// Shared path helpers
// ---------------------------------------------------------------------------

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn normalize_posix(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn is_plain_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first.is_alphabetic()) {
        return false;
    }
    chars.all(|ch| ch == '_' || ch.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_set(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|path| (*path).to_string()).collect()
    }

    #[test]
    fn resolves_relative_typescript_imports() {
        let files = file_set(&[
            "web/src/App.tsx",
            "web/src/components/Button.tsx",
            "web/src/lib/index.ts",
            "web/src/util.ts",
        ]);
        assert_eq!(
            resolve_ts_import("web/src/App.tsx", "./components/Button", &files).as_deref(),
            Some("web/src/components/Button.tsx")
        );
        assert_eq!(
            resolve_ts_import("web/src/App.tsx", "./lib", &files).as_deref(),
            Some("web/src/lib/index.ts")
        );
        assert_eq!(
            resolve_ts_import("web/src/App.tsx", "../src/util.js", &files).as_deref(),
            Some("web/src/util.ts")
        );
        assert_eq!(resolve_ts_import("web/src/App.tsx", "react", &files), None);
    }

    #[test]
    fn resolves_python_absolute_relative_and_submodule_imports() {
        let files = file_set(&[
            "pkg/__init__.py",
            "pkg/mod.py",
            "pkg/sub/__init__.py",
            "pkg/sub/worker.py",
        ]);
        assert_eq!(
            resolve_python_import("pkg/sub/worker.py", ".", "helper", &files).as_deref(),
            Some("pkg/sub/__init__.py")
        );
        assert_eq!(
            resolve_python_import("pkg/sub/worker.py", "..mod", "x", &files).as_deref(),
            Some("pkg/mod.py")
        );
        assert_eq!(
            resolve_python_import("pkg/sub/worker.py", "pkg", "mod", &files).as_deref(),
            Some("pkg/mod.py")
        );
        assert_eq!(resolve_python_import("pkg/mod.py", "os", "", &files), None);
    }

    #[test]
    fn resolves_rust_crate_self_super_and_workspace_imports() {
        let files = file_set(&[
            "crates/app/src/lib.rs",
            "crates/app/src/engine.rs",
            "crates/app/src/engine/parts.rs",
            "crates/app/src/util/mod.rs",
            "crates/packreap-graph-core/src/model.rs",
        ]);
        assert_eq!(
            resolve_rust_import("crates/app/src/lib.rs", "crate::engine", "compute", &files)
                .as_deref(),
            Some("crates/app/src/engine.rs")
        );
        assert_eq!(
            resolve_rust_import("crates/app/src/engine.rs", "self::parts", "Gear", &files)
                .as_deref(),
            Some("crates/app/src/engine/parts.rs")
        );
        assert_eq!(
            resolve_rust_import("crates/app/src/engine.rs", "super::util", "helper", &files)
                .as_deref(),
            Some("crates/app/src/util/mod.rs")
        );
        assert_eq!(
            resolve_rust_import(
                "crates/app/src/lib.rs",
                "packreap_graph_core::model",
                "Symbol",
                &files
            )
            .as_deref(),
            Some("crates/packreap-graph-core/src/model.rs")
        );
        // `use crate::engine;` records module `crate`, imported `engine`.
        assert_eq!(
            resolve_rust_import("crates/app/src/lib.rs", "crate", "engine", &files).as_deref(),
            Some("crates/app/src/engine.rs")
        );
        assert_eq!(
            resolve_rust_import(
                "crates/app/src/lib.rs",
                "std::collections",
                "HashMap",
                &files
            ),
            None
        );
    }
}
