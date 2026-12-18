use std::borrow::Cow;
use std::sync::OnceLock;

use regex_lite::{Regex, RegexBuilder};

const REDACTED_PREFIX: &str = "[REDACTED:";

struct Rule {
    name: &'static str,
    re: Regex,
    env_style: bool,
}

static RULES: OnceLock<Vec<Rule>> = OnceLock::new();

/// Compile the redaction patterns exactly once for the lifetime of the process.
fn compiled_rules() -> &'static [Rule] {
    RULES
        .get_or_init(|| {
            vec![
                Rule {
                    name: "OPENAI_OR_STRIPE_KEY",
                    re: Regex::new(r"sk-[A-Za-z0-9_-]{20,}").expect("sk regex"),
                    env_style: false,
                },
                Rule {
                    name: "GITHUB_TOKEN",
                    re: Regex::new(r"gh[pousr]_[A-Za-z0-9]{36,}").expect("gh regex"),
                    env_style: false,
                },
                Rule {
                    name: "GITHUB_PAT",
                    re: Regex::new(r"github_pat_[A-Za-z0-9_]{60,}").expect("gh pat regex"),
                    env_style: false,
                },
                Rule {
                    name: "AWS_ACCESS_KEY",
                    re: Regex::new(r"AKIA[0-9A-Z]{16}").expect("aws regex"),
                    env_style: false,
                },
                Rule {
                    name: "AWS_TEMP_KEY",
                    re: Regex::new(r"ASIA[0-9A-Z]{16}").expect("aws temp regex"),
                    env_style: false,
                },
                Rule {
                    name: "JWT",
                    re: Regex::new(r"eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}")
                        .expect("jwt regex"),
                    env_style: false,
                },
                Rule {
                    name: "PRIVATE_KEY",
                    re: RegexBuilder::new(
                        r"-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
                    )
                    .dot_matches_new_line(true)
                    .build()
                    .expect("private key regex"),
                    env_style: false,
                },
                Rule {
                    name: "ENV_SECRET",
                    re: RegexBuilder::new(
                        r"^(\s*(?:export\s+)?[A-Z0-9_]*(?:SECRET|PASSWORD|TOKEN|API_KEY|APIKEY|ACCESS_KEY|PRIVATE_KEY)[A-Z0-9_]*\s*=\s*).+$",
                    )
                    .multi_line(true)
                    .build()
                    .expect("env secret regex"),
                    env_style: true,
                },
            ]
        })
        .as_slice()
}

/// Replace every match of a plain (non-env) rule. Returns `None` without
/// allocating when the rule does not match.
fn replace_matches(rule: &Rule, source: &str) -> Option<(String, usize)> {
    let mut matches = rule.re.find_iter(source);
    let first = matches.next()?;

    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..first.start()]);
    out.push_str(REDACTED_PREFIX);
    out.push_str(rule.name);
    out.push(']');

    let mut last = first.end();
    let mut count = 1usize;
    for m in matches {
        out.push_str(&source[last..m.start()]);
        out.push_str(REDACTED_PREFIX);
        out.push_str(rule.name);
        out.push(']');
        last = m.end();
        count += 1;
    }
    out.push_str(&source[last..]);
    Some((out, count))
}

/// Replace only the value portion of `KEY=value` style assignments while
/// preserving the captured prefix. Returns `None` when nothing matches.
fn replace_env_assignments(rule: &Rule, source: &str) -> Option<(String, usize)> {
    let mut out: Option<String> = None;
    let mut last = 0usize;
    let mut count = 0usize;

    for caps in rule.re.captures_iter(source) {
        let (Some(full), Some(prefix)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let value_start = prefix.end();
        if value_start > full.end() || full.end() > source.len() {
            continue;
        }

        let buffer = out.get_or_insert_with(|| String::with_capacity(source.len()));
        buffer.push_str(&source[last..value_start]);
        buffer.push_str(REDACTED_PREFIX);
        buffer.push_str(rule.name);
        buffer.push(']');
        last = full.end();
        count += 1;
    }

    let mut buffer = out?;
    buffer.push_str(&source[last..]);
    Some((buffer, count))
}

pub struct Redactor {
    rules: &'static [Rule],
}

#[derive(Debug)]
pub struct RedactResult {
    pub text: String,
    pub count: usize,
    pub types: Vec<&'static str>,
}

impl Redactor {
    pub fn new() -> Self {
        Self {
            rules: compiled_rules(),
        }
    }

    pub fn redact(&self, text: &str) -> RedactResult {
        self.redact_cow(Cow::Borrowed(text))
    }

    /// Redact an owned buffer. When no rule matches, the original allocation
    /// is returned untouched (zero-copy fast path).
    pub fn redact_owned(&self, text: String) -> RedactResult {
        self.redact_cow(Cow::Owned(text))
    }

    fn redact_cow<'a>(&self, text: Cow<'a, str>) -> RedactResult {
        // Keep the original text borrowed (or owned) until a rule actually
        // matches, so clean files never allocate a replacement buffer.
        let mut current = text;
        let mut total = 0usize;
        let mut types: Vec<&'static str> = Vec::new();

        for rule in self.rules {
            let source: &str = current.as_ref();
            let replaced = if rule.env_style {
                replace_env_assignments(rule, source)
            } else {
                replace_matches(rule, source)
            };

            if let Some((replaced, count)) = replaced {
                current = Cow::Owned(replaced);
                total += count;
                if !types.contains(&rule.name) {
                    types.push(rule.name);
                }
            }
        }

        RedactResult {
            text: current.into_owned(),
            count: total,
            types,
        }
    }
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new()
    }
}
