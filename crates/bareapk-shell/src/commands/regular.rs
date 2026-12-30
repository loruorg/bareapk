//! Regular expressions as `grep` and `sed` write them, for the engine of the `regex` crate.

use regex::bytes::{Regex, RegexBuilder};

fn build(pattern: &str, any_case: bool) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .case_insensitive(any_case)
        .size_limit(4 << 20)
        .build()
        .map_err(|_| format!("bad regex '{pattern}'"))
}

/// The syntax of `grep -E`.
pub(crate) fn extended(pattern: &str, any_case: bool) -> Result<Regex, String> {
    build(&translate(pattern, true), any_case)
}

/// The syntax of `grep` and `sed`, where `\(`, `\{` and `\|` have a meaning and `(`, `{` and `|` have none.
pub(crate) fn basic(pattern: &str, any_case: bool) -> Result<Regex, String> {
    build(&translate(pattern, false), any_case)
}

pub(crate) fn fixed(pattern: &str, any_case: bool) -> Result<Regex, String> {
    build(&regex::escape(pattern), any_case)
}

fn translate(pattern: &str, extended: bool) -> String {
    let letters: Vec<char> = pattern.chars().collect();
    let (mut out, mut at) = (String::from("(?-u)"), 0);
    if !pattern.is_ascii() {
        out.clear();
    }
    let is_start = |out: &str| {
        out.is_empty() || out.ends_with(['(', '|', '^']) && !out.ends_with("\\(") || out == "(?-u)"
    };
    while let Some(&letter) = letters.get(at) {
        at += 1;
        match letter {
            '\\' => {
                let Some(&next) = letters.get(at) else {
                    out += "\\\\";
                    break;
                };
                at += 1;
                match next {
                    '(' | ')' | '{' | '}' | '|' | '+' | '?' if !extended => out.push(next),
                    '<' | '>' => out += "\\b",
                    'n' => out += "\\n",
                    't' => out += "\\t",
                    'w' | 'W' | 's' | 'S' | 'b' | 'B' | 'd' | 'D' => out.extend(['\\', next]),
                    // The engine has no references to earlier groups. The digit stands for itself then.
                    _ if next.is_ascii_alphanumeric() => out.push(next),
                    _ if next.is_ascii() => out.extend(['\\', next]),
                    _ => out.push(next),
                }
            }
            '[' => {
                let start = at;
                let mut inner = String::from("[");
                if letters.get(at) == Some(&'^') {
                    inner.push('^');
                    at += 1;
                }
                let first = at;
                loop {
                    match letters.get(at) {
                        None => {
                            // Without an end it is a plain letter.
                            inner = "\\[".into();
                            at = start;
                            break;
                        }
                        Some(']') if at > first => {
                            inner.push(']');
                            at += 1;
                            break;
                        }
                        Some('[') if letters.get(at + 1) == Some(&':') => {
                            while let Some(&c) = letters.get(at) {
                                inner.push(c);
                                at += 1;
                                if c == ']' {
                                    break;
                                }
                            }
                        }
                        Some(c @ ('[' | ']' | '\\' | '&' | '~')) => {
                            inner.extend(['\\', *c]);
                            at += 1;
                        }
                        Some(c) => {
                            inner.push(*c);
                            at += 1;
                        }
                    }
                }
                out += &inner;
            }
            '*' if is_start(&out) => out += "\\*",
            '+' | '?' | '(' | ')' | '{' | '}' | '|' if !extended => out.extend(['\\', letter]),
            '{' if extended && !letters.get(at).is_some_and(char::is_ascii_digit) => out += "\\{",
            '+' | '?' if is_start(&out) => out.extend(['\\', letter]),
            '^' if !extended && !is_start(&out) => out += "\\^",
            '$' if !extended && at < letters.len() && !matches!(&letters[at..], ['\\', ')' | '|', ..]) => {
                out += "\\$"
            }
            _ => out.push(letter),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_both_syntaxes() {
        let fits = |pattern: &str, text: &str| basic(pattern, false).unwrap().is_match(text.as_bytes());
        assert!(
            fits("a\\+b", "aab") && fits("a+b", "a+b") && fits("*a", "*a") && fits("\\(ab\\)*c", "ababc")
        );
        assert!(fits("^[^ab]$", "c") && fits("x\\{2\\}", "xx") && fits("a|b", "a|b") && fits("a\\|b", "b"));
        assert!(
            fits("[[:space:]]", " ")
                && fits("\\<ab\\>", "x ab y")
                && fits("cost$5", "cost$5")
                && fits("[", "[")
        );
        assert!(!fits("a\\.b", "axb") && !fits("^[^ab]$", "a"));
        let fits = |pattern: &str, text: &str| extended(pattern, true).unwrap().is_match(text.as_bytes());
        assert!(fits("(a|b)+c{2}", "ABcc") && fits("a{", "a{") && fits("\\(", "(") && fits("[]x]", "]"));
        assert!(extended("(", false).is_err() && fixed("(", false).unwrap().is_match(b"("));
    }
}
