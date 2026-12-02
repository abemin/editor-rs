//! Compiling what the user typed into a search query.

use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SearchOptions {
    pub regex: bool,
    pub ignore_case: bool,
    pub whole_word: bool,
    pub wrap: bool,
    /// Literal search where `\n`, `\r`, `\t`, `\0`, `\xNN` and `\\` stand for characters.
    pub extended: bool,
    /// In regular expressions, `.` also matches line breaks.
    pub dot_matches_newline: bool,
}

/// Turns Extended-mode escapes into the characters they stand for.
/// Anything else, including an unknown escape, is kept as typed.
pub fn unescape_extended(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('x') => {
                let mut probe = chars.clone();
                probe.next();
                let hex: String = probe.by_ref().take(2).collect();
                match u8::from_str_radix(&hex, 16) {
                    Ok(byte) if hex.len() == 2 => {
                        out.push(char::from(byte));
                        chars = probe;
                        continue;
                    }
                    _ => {
                        out.push('\\');
                        continue;
                    }
                }
            }
            _ => {
                out.push('\\');
                continue;
            }
        }
        chars.next();
    }
    out
}

/// Shown next to the find field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatternError {
    pub message: String,
}

enum Engine {
    Fast(regex::Regex),
    Backtracking(fancy_regex::Regex),
}

pub struct Query {
    engine: Engine,
    is_regex: bool,
    is_extended: bool,
    names: HashMap<String, usize>,
}

/// Byte ranges of each capture group.
pub(crate) type Groups = Vec<Option<Range<usize>>>;

impl Query {
    pub fn compile(pattern: &str, options: &SearchOptions) -> Result<Query, PatternError> {
        if pattern.is_empty() {
            return Err(PatternError {
                message: "Enter something to find.".to_string(),
            });
        }
        let body = if options.regex {
            pattern.to_string()
        } else if options.extended {
            regex::escape(&unescape_extended(pattern))
        } else {
            regex::escape(pattern)
        };
        let body = if options.whole_word {
            format!(r"\b(?:{body})\b")
        } else {
            body
        };
        let fast = regex::RegexBuilder::new(&body)
            .case_insensitive(options.ignore_case)
            .dot_matches_new_line(options.regex && options.dot_matches_newline)
            .multi_line(true)
            .crlf(true)
            .build();
        let engine = match fast {
            Ok(fast) => Engine::Fast(fast),
            Err(first_error) => {
                let dot = if options.dot_matches_newline { "s" } else { "" };
                let flags = if options.ignore_case {
                    format!("(?im{dot}R)")
                } else {
                    format!("(?m{dot}R)")
                };
                let backtracking =
                    fancy_regex::Regex::new(&format!("{flags}{body}")).map_err(|_| {
                        PatternError {
                            message: first_line(&first_error.to_string()),
                        }
                    })?;
                Engine::Backtracking(backtracking)
            }
        };
        let names = match &engine {
            Engine::Fast(r) => collect_names(r.capture_names()),
            Engine::Backtracking(r) => collect_names(r.capture_names()),
        };
        Ok(Query {
            engine,
            is_regex: options.regex,
            is_extended: !options.regex && options.extended,
            names,
        })
    }

    pub(crate) fn is_regex(&self) -> bool {
        self.is_regex
    }

    pub(crate) fn is_extended(&self) -> bool {
        self.is_extended
    }

    pub(crate) fn group_index(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }

    pub(crate) fn find_at(&self, text: &str, start: usize) -> Option<Range<usize>> {
        match &self.engine {
            Engine::Fast(r) => r.find_at(text, start).map(|m| m.range()),
            Engine::Backtracking(r) => r
                .find_from_pos(text, start)
                .ok()
                .flatten()
                .map(|m| m.range()),
        }
    }

    pub(crate) fn groups_at(&self, text: &str, start: usize) -> Groups {
        match &self.engine {
            Engine::Fast(r) => r
                .captures_at(text, start)
                .map(|c| c.iter().map(|m| m.map(|m| m.range())).collect())
                .unwrap_or_default(),
            Engine::Backtracking(r) => r
                .captures_from_pos(text, start)
                .ok()
                .flatten()
                .map(|c| c.iter().map(|m| m.map(|m| m.range())).collect())
                .unwrap_or_default(),
        }
    }
}

fn collect_names<'a>(names: impl Iterator<Item = Option<&'a str>>) -> HashMap<String, usize> {
    names
        .enumerate()
        .filter_map(|(index, name)| Some((name?.to_string(), index)))
        .collect()
}

fn first_line(message: &str) -> String {
    message
        .lines()
        .last()
        .unwrap_or("Invalid pattern")
        .trim()
        .to_string()
}
