use std::iter::Peekable;
use std::str::Chars;

/// Lightweight, deterministic BPE-calibrated token estimator.
/// Roughly matches `o200k_base` order of magnitude without any vocab tables.
pub fn estimate_tokens(text: &str) -> usize {
    let mut chars = text.chars().peekable();
    let mut tokens = 0usize;
    let mut space_acc = 0usize;

    while let Some(c) = chars.next() {
        if c == '\n' || c == '\r' {
            tokens += 1;
            space_acc = 0;
            continue;
        }

        if c == ' ' || c == '\t' {
            space_acc += 1;
            continue;
        }

        if space_acc > 0 {
            tokens += space_acc / 4;
            space_acc = 0;
        }

        if is_punct(c) {
            tokens += 1;
            if let Some(&next) = chars.peek() {
                if is_punct_pair(c, next) {
                    chars.next();
                }
            }
            continue;
        }

        if is_cjk(c) {
            tokens += 1;
            continue;
        }

        if c.is_alphanumeric() || c == '_' {
            tokens += estimate_word_tokens(c, &mut chars);
            continue;
        }

        tokens += 1;
    }

    if space_acc > 0 {
        tokens += space_acc / 4;
    }

    tokens
}

fn estimate_word_tokens(first: char, chars: &mut Peekable<Chars<'_>>) -> usize {
    let mut count = 0usize;
    let mut sub_len = 0usize;
    let mut prev: Option<char> = None;
    let mut c = first;

    loop {
        if c == '_' {
            if sub_len > 0 {
                count += subword_cost(sub_len);
                sub_len = 0;
            }
            prev = Some(c);
        } else {
            let is_boundary =
                matches!(prev, Some(p) if p.is_lowercase() && c.is_uppercase() && sub_len > 0);
            if is_boundary {
                count += subword_cost(sub_len);
                sub_len = 1;
            } else {
                sub_len += 1;
            }
            prev = Some(c);
        }

        match chars.peek() {
            Some(&next) if next.is_alphanumeric() || next == '_' => {
                chars.next();
                c = next;
            }
            _ => break,
        }
    }

    if sub_len > 0 {
        count += subword_cost(sub_len);
    }
    count
}

fn subword_cost(len: usize) -> usize {
    if len <= 5 {
        1
    } else if len <= 10 {
        2
    } else if len <= 15 {
        3
    } else {
        len.div_ceil(4)
    }
}

fn is_punct(c: char) -> bool {
    matches!(
        c,
        '!' | '"'
            | '#'
            | '$'
            | '%'
            | '&'
            | '\''
            | '('
            | ')'
            | '*'
            | '+'
            | ','
            | '-'
            | '.'
            | '/'
            | ':'
            | ';'
            | '<'
            | '='
            | '>'
            | '?'
            | '@'
            | '['
            | '\\'
            | ']'
            | '^'
            | '`'
            | '{'
            | '|'
            | '}'
            | '~'
    )
}

fn is_punct_pair(a: char, b: char) -> bool {
    matches!(
        (a, b),
        ('-', '>')
            | ('=', '>')
            | (':', ':')
            | ('=', '=')
            | ('!', '=')
            | ('<', '=')
            | ('>', '=')
            | ('&', '&')
            | ('|', '|')
            | ('+', '=')
            | ('-', '=')
            | ('*', '=')
            | ('/', '=')
            | ('+', '+')
            | ('-', '-')
            | ('.', '.')
            | ('/', '/')
            | ('/', '*')
            | ('*', '/')
            | ('#', '[')
            | ('!', '[')
            | ('<', '<')
            | ('>', '>')
            | ('?', '?')
            | ('?', '.')
            | ('*', '*')
    )
}

fn is_cjk(c: char) -> bool {
    let cp = c as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x3040..=0x309F).contains(&cp)
        || (0x30A0..=0x30FF).contains(&cp)
        || (0xAC00..=0xD7AF).contains(&cp)
}
