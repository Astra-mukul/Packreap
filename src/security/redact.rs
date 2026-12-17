use std::borrow::Cow;

use regex_lite::{Regex, RegexBuilder};

const REDACTED_PREFIX: &str = "[REDACTED:";

struct Rule {
    name: &'static str,
    re: Regex,
    env_style: bool,
}

pub struct Redactor {
    rules: Vec<Rule>,
}

#[derive(Debug)]
pub struct RedactResult {
    pub text: String,
    pub count: usize,
    pub types: Vec<&'static str>,
}

impl Redactor {
    pub fn new() -> Self {
        let rules = vec![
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
        ];

        Self { rules }
    }

    pub fn redact(&self, text: &str) -> RedactResult {
        let mut current: Cow<'_, str> = Cow::Borrowed(text);
        let mut total = 0usize;
        let mut types: Vec<&'static str> = Vec::new();

        for rule in &self.rules {
            let mut replaced = String::new();
            let mut last = 0usize;
            let mut local = 0usize;
            {
                let source: &str = current.as_ref();
                if rule.env_style {
                    for cap in rule.re.captures_iter(source) {
                        let full = match cap.get(0) {
                            Some(m) => m,
                            None => continue,
                        };
                        let prefix = match cap.get(1) {
                            Some(m) => m,
                            None => continue,
                        };
                        let val_start = full.start() + prefix.as_str().len();
                        let val_end = full.end();
                        if val_start > source.len() || val_end > source.len() {
                            continue;
                        }
                        if local == 0 {
                            replaced = String::with_capacity(source.len());
                        }
                        replaced.push_str(&source[last..val_start]);
                        replaced.push_str(REDACTED_PREFIX);
                        replaced.push_str(rule.name);
                        replaced.push(']');
                        last = val_end;
                        local += 1;
                    }
                } else {
                    for m in rule.re.find_iter(source) {
                        if local == 0 {
                            replaced = String::with_capacity(source.len());
                        }
                        replaced.push_str(&source[last..m.start()]);
                        replaced.push_str(REDACTED_PREFIX);
                        replaced.push_str(rule.name);
                        replaced.push(']');
                        last = m.end();
                        local += 1;
                    }
                }

                if local > 0 {
                    replaced.push_str(&source[last..]);
                }
            }

            if local > 0 {
                current = Cow::Owned(replaced);
                total += local;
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
