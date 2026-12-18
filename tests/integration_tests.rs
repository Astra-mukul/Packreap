use std::fs;
use std::path::Path;
use std::process::Command;

use packreap::cleaner::{self, CleanOptions};
use packreap::compressor::{self, formatter::OutputFormat, PackOptions};
use packreap::scanner::{artifacts, source};
use packreap::security::redact::Redactor;
use tempfile::tempdir;

#[test]
fn test_target_only_flagged_with_cargo_toml() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // No Cargo.toml → target should NOT be flagged.
    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("target/debug/file"), b"data").unwrap();
    let found = artifacts::scan_artifacts(root);
    assert!(
        found.is_empty(),
        "target/ without Cargo.toml must not be flagged; got {found:?}"
    );

    // Add Cargo.toml → now it should be flagged.
    fs::write(root.join("Cargo.toml"), b"[package]\nname = \"x\"").unwrap();
    let found = artifacts::scan_artifacts(root);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, "target");
    assert!(found[0].size_bytes >= 4);
}

#[test]
fn test_dist_and_build_require_context() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    fs::create_dir_all(root.join("build")).unwrap();
    fs::write(root.join("build/out.o"), b"xxxx").unwrap();
    assert!(artifacts::scan_artifacts(root).is_empty());

    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(root.join("dist/bundle.js"), b"xxxx").unwrap();
    assert!(artifacts::scan_artifacts(root).is_empty());

    // Add package.json → both become eligible.
    fs::write(root.join("package.json"), b"{}").unwrap();
    let found = artifacts::scan_artifacts(root);
    let kinds: Vec<&str> = found.iter().map(|a| a.kind).collect();
    assert!(kinds.contains(&"build"));
    assert!(kinds.contains(&"dist"));
}

#[test]
fn test_nested_artifact_pruning() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("package.json"), b"{}").unwrap();
    fs::create_dir_all(root.join("node_modules/foo/node_modules/bar")).unwrap();
    fs::write(
        root.join("node_modules/foo/node_modules/bar/index.js"),
        b"x",
    )
    .unwrap();
    fs::write(root.join("node_modules/foo/index.js"), b"x").unwrap();

    let found = artifacts::scan_artifacts(root);
    assert_eq!(found.len(), 1, "nested node_modules must be pruned");
    assert_eq!(found[0].kind, "node_modules");
}

#[test]
fn test_secret_redaction_openai_and_env() {
    let r = Redactor::new();
    let input = "OPENAI=sk-abcdefghijklmnopqrstuvwxyz012345\nAPI_KEY=supersecret123\nnormal line\n";
    let out = r.redact(input);
    assert!(out.count >= 1);
    assert!(!out.text.contains("sk-abcdefghijklmnopqrstuvwxyz"));
    assert!(!out.text.contains("supersecret123"));
    assert!(out.text.contains("[REDACTED:"));
    assert!(out.text.contains("normal line"));
}

#[test]
fn test_secret_redaction_github_and_aws() {
    let r = Redactor::new();
    let gh = "ghp_1234567890abcdefghijklmnopqrstuvwxyz012345";
    let aws = "AKIAIOSFODNN7EXAMPLE";
    let input = format!("token={gh}\nkey={aws}\n");
    let out = r.redact(&input);
    assert!(!out.text.contains(gh));
    assert!(!out.text.contains(aws));
    assert!(out.count >= 2);
}

#[test]
fn test_secret_redaction_private_key_block() {
    let r = Redactor::new();
    let input = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow...\n-----END RSA PRIVATE KEY-----\nafter\n";
    let out = r.redact(input);
    assert!(out.count >= 1);
    assert!(!out.text.contains("MIIEow"));
    assert!(out.text.contains("[REDACTED:PRIVATE_KEY]"));
    assert!(out.text.contains("before"));
    assert!(out.text.contains("after"));
}

#[test]
fn test_skeleton_rust_collapses_bodies() {
    let code = r#"use std::io;

pub fn greet(name: &str) -> String {
    let s = format!("Hello, {}!", name);
    let t = s.trim().to_string();
    t
}

pub struct User {
    pub id: u64,
    pub name: String,
}
"#;
    let skel = compressor::skeleton::skeletonize(code, Path::new("test.rs"));
    assert!(skel.contains("use std::io;"), "imports preserved");
    assert!(skel.contains("pub fn greet"), "signature preserved");
    assert!(skel.contains("/* ... */"), "body collapsed");
    assert!(!skel.contains("format!"), "body content removed");
    assert!(skel.contains("pub struct User"), "struct preserved");
    assert!(skel.contains("pub id: u64"), "fields preserved");
    assert!(skel.len() < code.len(), "skeleton must be smaller");
}

#[test]
fn test_skeleton_python_collapses_bodies() {
    let code = "import os\n\nclass Foo:\n    \"\"\"Doc.\"\"\"\n    def bar(self, x):\n        y = x + 1\n        z = y * 2\n        return z\n\n    def baz(self):\n        return 42\n";
    let skel = compressor::skeleton::skeletonize(code, Path::new("test.py"));
    assert!(skel.contains("import os"));
    assert!(skel.contains("class Foo:"));
    assert!(skel.contains("def bar"));
    assert!(skel.contains("..."));
    assert!(!skel.contains("y = x + 1"));
    assert!(skel.contains("def baz"));
    assert!(!skel.contains("return 42"));
}

#[test]
fn test_skeleton_fallback_unknown_language() {
    let code = "some random text\nwith lines\n";
    let skel = compressor::skeleton::skeletonize(code, Path::new("notes.txt"));
    assert_eq!(skel, code);
}

#[test]
fn test_tokenizer_reasonable_bounds() {
    use packreap::compressor::tokenizer::estimate_tokens;
    let s = "hello world";
    let t = estimate_tokens(s);
    assert!(
        (1..=5).contains(&t),
        "expected 1-5 tokens for '{s}', got {t}"
    );

    let big = "x".repeat(1000);
    let tb = estimate_tokens(&big);
    assert!(tb > 50 && tb < 1000, "1000 chars => {tb} tokens");

    assert_eq!(estimate_tokens(""), 0);
}

#[test]
fn test_budget_enforcement_and_priority() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // High-priority README + many lower-priority src files.
    fs::write(root.join("README.md"), "This is the README. ".repeat(20)).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    for i in 0..30 {
        fs::write(
            root.join(format!("src/file_{i:02}.rs")),
            format!(
                "pub fn f{i}() {{\n    // body\n    {}\n}}\n",
                "x".repeat(200)
            ),
        )
        .unwrap();
    }

    let budget = 200usize;
    let result = compressor::pack(root, budget, false, false);
    assert!(
        result.total_tokens <= budget,
        "must respect budget: {} > {}",
        result.total_tokens,
        budget
    );
    assert!(
        result.files.iter().any(|f| f.path == "README.md"),
        "README should be prioritized"
    );
    assert!(result.dropped_count > 0, "some files dropped to fit budget");
}

#[test]
fn test_skeleton_flag_applies_to_all() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn big_body() -> i32 {\n    let a = 1;\n    let b = 2;\n    let c = a + b;\n    let d = c * 2;\n    let e = d + c;\n    e\n}\n",
    )
    .unwrap();

    let result = compressor::pack(root, 10_000, true, false);
    assert_eq!(result.files.len(), 1);
    assert!(result.files[0].is_skeleton);
    assert!(result.files[0].content.contains("/* ... */"));
    assert_eq!(result.skeleton_count, 1);
}

#[test]
fn test_xml_format_structure() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();

    let result = compressor::pack(root, 10_000, false, false);
    let out = compressor::render(&result, OutputFormat::Xml);
    assert!(out.contains("<repo_context>"));
    assert!(out.contains("<tree>"));
    assert!(out.contains("<files>"));
    assert!(out.contains("<file path="));
    assert!(out.contains("tokens="));
    assert!(out.contains("skeleton="));
    assert!(out.contains("</repo_context>"));
}

#[test]
fn test_markdown_format_structure() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();

    let result = compressor::pack(root, 10_000, false, false);
    let out = compressor::render(&result, OutputFormat::Markdown);
    assert!(out.contains("# Repository Context"));
    assert!(out.contains("## Directory Tree"));
    assert!(out.contains("## Files"));
    assert!(out.contains("### `src/main.rs`"));
}

#[test]
fn test_dry_run_clean_does_not_delete() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Cargo.toml"), b"[package]").unwrap();
    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("target/debug/foo"), b"1234567890").unwrap();

    let opts = CleanOptions {
        min_age_days: None,
        dry_run: true,
        permanent: false,
        exclude_dirs: Vec::new(),
    };
    let result = cleaner::execute_clean(root, &opts);

    assert!(root.join("target").exists(), "dry-run must not delete");
    assert!(result.total_freed_bytes >= 10);
    assert_eq!(result.artifacts.len(), 1);
    assert_eq!(result.artifacts[0].status, "would_delete");
}

#[test]
fn test_permanent_clean_removes_artifact() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("package.json"), b"{}").unwrap();
    fs::create_dir_all(root.join("node_modules/dep")).unwrap();
    fs::write(root.join("node_modules/dep/index.js"), b"1234").unwrap();

    let opts = CleanOptions {
        min_age_days: None,
        dry_run: false,
        permanent: true,
        exclude_dirs: Vec::new(),
    };
    let result = cleaner::execute_clean(root, &opts);
    assert!(!root.join("node_modules").exists());
    assert_eq!(result.artifacts.len(), 1);
    assert_eq!(result.artifacts[0].status, "deleted");
    assert!(result.errors.is_empty());
}

#[test]
fn test_source_scanner_skips_lockfiles_and_binaries() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("package.json"), b"{}").unwrap();
    fs::write(root.join("package-lock.json"), b"{}").unwrap();
    fs::write(root.join("bundle.min.js"), b"minified").unwrap();
    fs::write(root.join("hello.rs"), b"fn main() {}").unwrap();
    fs::write(root.join("binary.bin"), [0u8, 1, 2, 3, 4]).unwrap();

    let files = source::scan_source(root);
    let names: Vec<String> = files
        .iter()
        .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    assert!(names.contains(&"hello.rs".to_string()));
    assert!(names.contains(&"package.json".to_string()));
    assert!(!names.contains(&"package-lock.json".to_string()));
    assert!(!names.contains(&"bundle.min.js".to_string()));
    assert!(!names.contains(&"binary.bin".to_string()));
}

#[test]
fn test_skeleton_flag_does_not_mark_unchanged_files() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let content = "plain text that cannot be skeletonized\n";
    fs::write(root.join("notes.txt"), content).unwrap();

    let result = compressor::pack(root, 10_000, true, false);
    assert_eq!(result.files.len(), 1);
    assert!(!result.files[0].is_skeleton);
    assert_eq!(result.files[0].content, content);
    assert_eq!(result.skeleton_count, 0);
}

#[test]
fn test_pack_auto_excludes_out_file() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let out = root.join("packed-context.xml");
    fs::write(&out, "old generated context that must not be packed\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_packreap"))
        .arg("pack")
        .arg(root)
        .arg("--out")
        .arg(&out)
        .arg("--no-clipboard")
        .output()
        .expect("run packreap binary");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let packed = fs::read_to_string(&out).unwrap();
    assert!(packed.contains("main.rs"), "source file should be packed");
    assert!(
        !packed.contains("packed-context.xml"),
        "--out file must be excluded from its own packed context"
    );
    assert!(!packed.contains("old generated context"));
}

#[test]
fn test_pack_include_and_exclude_globs() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("README.md"), "# Demo\n").unwrap();
    fs::write(root.join("src/keep.rs"), "pub fn keep() {}\n").unwrap();
    fs::write(root.join("src/nested/deep.rs"), "pub fn deep() {}\n").unwrap();
    fs::write(root.join("src/skip.rs"), "pub fn skip() {}\n").unwrap();
    fs::write(root.join("docs/notes.md"), "# Notes\n").unwrap();

    let opts = PackOptions {
        include: vec!["src/**/*.rs".to_string(), "README.md".to_string()],
        exclude: vec!["**/skip.rs".to_string()],
        ..PackOptions::default()
    };
    let result = compressor::pack_with_options(root, &opts).expect("pack with globs");
    let paths: Vec<&str> = result.files.iter().map(|f| f.path.as_str()).collect();

    assert!(paths.contains(&"src/keep.rs"));
    assert!(paths.contains(&"src/nested/deep.rs"));
    assert!(paths.contains(&"README.md"));
    assert!(!paths.contains(&"src/skip.rs"), "exclude glob must win");
    assert!(
        !paths.contains(&"docs/notes.md"),
        "non-included file skipped"
    );
    assert!(result.scan_stats.skipped_excluded >= 2);
}

#[test]
fn test_pack_max_file_size_filters_oversized_files() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("small.txt"), "small file\n").unwrap();
    fs::write(root.join("large.txt"), "x".repeat(2048)).unwrap();

    let opts = PackOptions {
        max_file_bytes: 512,
        ..PackOptions::default()
    };
    let result = compressor::pack_with_options(root, &opts).expect("pack with size cap");
    let paths: Vec<&str> = result.files.iter().map(|f| f.path.as_str()).collect();

    assert!(paths.contains(&"small.txt"));
    assert!(!paths.contains(&"large.txt"));
    assert_eq!(result.scan_stats.skipped_oversized, 1);
}

#[test]
fn test_clean_exclude_dir_protects_artifacts() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("package.json"), b"{}").unwrap();
    fs::create_dir_all(root.join("node_modules/dep")).unwrap();
    fs::write(root.join("node_modules/dep/index.js"), b"1234").unwrap();
    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(root.join("dist/bundle.js"), b"12345678").unwrap();
    fs::create_dir_all(root.join("__pycache__")).unwrap();
    fs::write(root.join("__pycache__/mod.pyc"), b"12").unwrap();

    let opts = CleanOptions {
        dry_run: true,
        exclude_dirs: vec!["**/dist".to_string(), "node_*".to_string()],
        ..CleanOptions::default()
    };
    let result = cleaner::execute_clean(root, &opts);

    assert_eq!(result.artifacts.len(), 1);
    assert_eq!(result.artifacts[0].kind, "__pycache__");
    assert!(result.errors.is_empty());
}

#[test]
fn test_clean_sorts_artifacts_largest_first() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("package.json"), b"{}").unwrap();
    fs::create_dir_all(root.join("node_modules/dep")).unwrap();
    fs::write(root.join("node_modules/dep/index.js"), b"1234").unwrap();
    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(root.join("dist/bundle.js"), vec![b'x'; 5000]).unwrap();
    fs::create_dir_all(root.join("__pycache__")).unwrap();
    fs::write(root.join("__pycache__/mod.pyc"), vec![b'y'; 1000]).unwrap();

    let opts = CleanOptions {
        dry_run: true,
        ..CleanOptions::default()
    };
    let result = cleaner::execute_clean(root, &opts);

    assert_eq!(result.artifacts.len(), 3);
    assert_eq!(result.artifacts[0].kind, "dist");
    assert!(
        result
            .artifacts
            .windows(2)
            .all(|pair| pair[0].size_bytes >= pair[1].size_bytes),
        "artifacts must be ordered largest first: {:?}",
        result
            .artifacts
            .iter()
            .map(|a| (&a.kind, a.size_bytes))
            .collect::<Vec<_>>()
    );
    assert!(result.artifacts.iter().all(|a| a.status == "would_delete"));
}

#[test]
fn test_redactor_once_lock_is_consistent() {
    let input = "OPENAI=sk-abcdefghijklmnopqrstuvwxyz012345\n\
                 key=AKIAIOSFODNN7EXAMPLE\n\
                 normal line\n";
    let baseline = Redactor::new().redact(input);
    assert!(baseline.count >= 2);
    let expected_text = baseline.text;
    let expected_count = baseline.count;
    let expected_types = baseline.types;

    let handles: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(move || {
                let out = Redactor::new().redact(input);
                (out.text, out.count, out.types)
            })
        })
        .collect();

    for handle in handles {
        let (text, count, types) = handle.join().expect("redactor thread");
        assert_eq!(text, expected_text);
        assert_eq!(count, expected_count);
        assert_eq!(types, expected_types);
        assert!(!text.contains("sk-abcdefghijklmnopqrstuvwxyz012345"));
        assert!(!text.contains("AKIAIOSFODNN7EXAMPLE"));
    }

    // Zero-match fast path preserves the input exactly and keeps the
    // allocation when the caller transfers ownership.
    let clean = Redactor::new().redact("nothing sensitive here\n");
    assert_eq!(clean.text, "nothing sensitive here\n");
    assert_eq!(clean.count, 0);
    assert!(clean.types.is_empty());

    let owned = String::from("still nothing sensitive\n");
    let original_ptr = owned.as_ptr();
    let clean_owned = Redactor::new().redact_owned(owned);
    assert_eq!(clean_owned.text, "still nothing sensitive\n");
    assert_eq!(clean_owned.text.as_ptr(), original_ptr);
    assert_eq!(clean_owned.count, 0);
}
