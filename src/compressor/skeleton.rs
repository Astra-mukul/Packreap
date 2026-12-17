use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lang {
    Rust,
    TypeScript,
    Go,
    Python,
    Unknown,
}

fn detect_lang(ext: &str) -> Lang {
    match ext {
        "rs" => Lang::Rust,
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Lang::TypeScript,
        "go" => Lang::Go,
        "py" | "pyi" => Lang::Python,
        _ => Lang::Unknown,
    }
}

/// Return a skeletonized copy when skeletonization reduces the text size.
/// Returns `None` for unknown languages or when the result is not smaller,
/// avoiding an unnecessary full-size clone.
pub fn skeletonize_if_smaller(text: &str, path: &Path) -> Option<String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let lang = detect_lang(&ext);

    let out = match lang {
        Lang::Rust | Lang::TypeScript | Lang::Go => skeleton_braced(text, lang),
        Lang::Python => skeleton_python(text),
        Lang::Unknown => return None,
    };

    if out.len() < text.len() {
        Some(out)
    } else {
        None
    }
}

/// Pure-Rust signature/structure extractor. Falls back to raw text when the
/// language is unknown or when skeletonization doesn't reduce size.
pub fn skeletonize(text: &str, path: &Path) -> String {
    skeletonize_if_smaller(text, path).unwrap_or_else(|| text.to_owned())
}

fn brace_delta(s: &str) -> i32 {
    let mut d = 0i32;
    for c in s.chars() {
        match c {
            '{' => d += 1,
            '}' => d -= 1,
            _ => {}
        }
    }
    d
}

fn is_rust_fn_start(trimmed: &str) -> bool {
    let mut tokens = trimmed.split_whitespace().take(8);
    let mut prev = "";
    while let Some(tok) = tokens.next() {
        if tok == "fn" && prev != "for" {
            if let Some(next) = tokens.next() {
                if next
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
                {
                    return true;
                }
                prev = next;
                continue;
            }
        }
        prev = tok;
    }
    false
}

fn is_ts_fn_start(trimmed: &str) -> bool {
    if trimmed.starts_with("function ") || trimmed.contains(" function ") {
        return true;
    }
    if (trimmed.starts_with("const ")
        || trimmed.starts_with("let ")
        || trimmed.starts_with("var ")
        || trimmed.starts_with("export const ")
        || trimmed.starts_with("export let ")
        || trimmed.starts_with("export var "))
        && trimmed.contains("=>")
    {
        return true;
    }
    if trimmed.ends_with('{') && trimmed.contains('(') {
        let first_word = trimmed
            .split(|c: char| c.is_whitespace() || c == '(')
            .next()
            .unwrap_or("");
        if matches!(
            first_word,
            "if" | "for"
                | "while"
                | "switch"
                | "catch"
                | "else"
                | "try"
                | "do"
                | "return"
                | "const"
                | "let"
                | "var"
                | "new"
                | "typeof"
                | "await"
                | "yield"
        ) {
            return false;
        }
        if let Some(fp) = trimmed.find('(') {
            let before = &trimmed[..fp];
            if before.contains('.') || before.contains('=') {
                return false;
            }
        }
        return true;
    }
    false
}

fn is_fn_start(trimmed: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => is_rust_fn_start(trimmed),
        Lang::TypeScript => is_ts_fn_start(trimmed),
        Lang::Go => trimmed.starts_with("func "),
        _ => false,
    }
}

fn is_comment_or_attr(trimmed: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => {
            trimmed.starts_with("//")
                || trimmed.starts_with("/*")
                || trimmed.starts_with('*')
                || trimmed.starts_with("#[")
                || trimmed.starts_with("#![")
        }
        Lang::TypeScript => {
            trimmed.starts_with("//")
                || trimmed.starts_with("/*")
                || trimmed.starts_with('*')
                || trimmed.starts_with('@')
        }
        Lang::Go => {
            trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*')
        }
        _ => false,
    }
}

fn is_import(trimmed: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => {
            trimmed.starts_with("use ")
                || trimmed.starts_with("pub use ")
                || trimmed.starts_with("mod ")
                || trimmed.starts_with("pub mod ")
                || trimmed.starts_with("extern crate ")
        }
        Lang::TypeScript => trimmed.starts_with("import "),
        Lang::Go => trimmed.starts_with("import ") || trimmed.starts_with("package "),
        _ => false,
    }
}

fn skeleton_braced(text: &str, lang: Lang) -> String {
    let mut out = String::with_capacity(text.len() / 2 + 64);
    let mut lines = text.lines();

    while let Some(line) = lines.next() {
        let trimmed = line.trim();

        if trimmed.is_empty() {
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if is_comment_or_attr(trimmed, lang) || is_import(trimmed, lang) {
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if is_fn_start(trimmed, lang) {
            let mut sig_buf = String::new();
            sig_buf.push_str(line);
            sig_buf.push('\n');

            let mut found_open = line.contains('{');
            let mut is_decl = line.trim_end().ends_with(';');

            while !found_open && !is_decl {
                let Some(next_line) = lines.next() else {
                    break;
                };
                sig_buf.push_str(next_line);
                sig_buf.push('\n');
                if next_line.contains('{') {
                    found_open = true;
                }
                if next_line.trim_end().ends_with(';') {
                    is_decl = true;
                }
            }

            if is_decl {
                out.push_str(&sig_buf);
                continue;
            }

            if found_open {
                let mut depth = brace_delta(&sig_buf);
                while depth > 0 {
                    let Some(next_line) = lines.next() else {
                        break;
                    };
                    depth += brace_delta(next_line);
                }

                if let Some(brace_idx) = sig_buf.rfind('{') {
                    let header = &sig_buf[..=brace_idx];
                    out.push_str(header.trim_end());
                    out.push_str(" /* ... */ }\n");
                } else {
                    out.push_str(&sig_buf);
                }
                continue;
            }

            // Fallback: signature looks fn-like but has no body found.
            out.push_str(&sig_buf);
            continue;
        }

        out.push_str(line);
        out.push('\n');
    }

    out
}

fn is_python_import(trimmed: &str) -> bool {
    trimmed.starts_with("import ") || trimmed.starts_with("from ")
}

fn detect_multiline_string_start(trimmed: &str) -> Option<&'static str> {
    let dq = trimmed.matches("\"\"\"").count();
    let sq = trimmed.matches("'''").count();
    if dq % 2 == 1 {
        Some("\"\"\"")
    } else if sq % 2 == 1 {
        Some("'''")
    } else {
        None
    }
}

fn skeleton_python(text: &str) -> String {
    let mut out = String::with_capacity(text.len() / 2 + 64);
    let mut lines = text.lines().peekable();

    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();

        if trimmed.is_empty() {
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if trimmed.starts_with('#') || trimmed.starts_with('@') || is_python_import(trimmed) {
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if let Some(delim) = detect_multiline_string_start(trimmed) {
            out.push_str(line);
            out.push('\n');
            for next_line in lines.by_ref() {
                if next_line.contains(delim) {
                    out.push_str(next_line);
                    out.push('\n');
                    break;
                }
            }
            continue;
        }

        if trimmed.starts_with("def ") || trimmed.starts_with("async def ") {
            out.push_str(line);
            out.push('\n');
            while let Some(&next_line) = lines.peek() {
                let next_trimmed = next_line.trim_start();
                if next_trimmed.is_empty() {
                    lines.next();
                    continue;
                }
                let next_indent = next_line.len() - next_trimmed.len();
                if next_indent <= indent {
                    break;
                }
                lines.next();
            }
            for _ in 0..indent + 4 {
                out.push(' ');
            }
            out.push_str("...\n");
            continue;
        }

        out.push_str(line);
        out.push('\n');
    }

    out
}
