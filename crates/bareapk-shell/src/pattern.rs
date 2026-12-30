//! Patterns of the shell: `*`, `?` and `[a-z]`.

/// A letter of a pattern.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Sign {
    Letter(char),
    /// `?`
    Any,
    /// `*`
    Many,
    /// `[...]`: ranges, and if it is the letters that are not in them.
    Set(Vec<(char, char)>, bool),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Pattern(pub Vec<Sign>);

impl Pattern {
    /// Adds text whose signs mean something.
    pub fn add(&mut self, text: &str) {
        let letters: Vec<char> = text.chars().collect();
        let mut at = 0;
        while let Some(letter) = letters.get(at) {
            at += 1;
            self.0.push(match letter {
                '?' => Sign::Any,
                '*' if self.0.last() == Some(&Sign::Many) => continue,
                '*' => Sign::Many,
                '\\' if at < letters.len() => {
                    at += 1;
                    Sign::Letter(letters[at - 1])
                }
                '[' => match set(&letters[at..]) {
                    Some((sign, length)) => {
                        at += length;
                        sign
                    }
                    None => Sign::Letter('['),
                },
                other => Sign::Letter(*other),
            });
        }
    }

    /// Adds text that stands for itself.
    pub fn add_plain(&mut self, text: &str) {
        self.0.extend(text.chars().map(Sign::Letter));
    }

    pub fn new(text: &str) -> Pattern {
        let mut out = Pattern::default();
        out.add(text);
        out
    }

    pub fn is_plain(&self) -> bool {
        self.0.iter().all(|s| matches!(s, Sign::Letter(_)))
    }

    pub fn matches(&self, text: &str) -> bool {
        let letters: Vec<char> = text.chars().collect();
        self.fits(&letters)
    }

    /// Goes through the text once and comes back only to the last `*`, so it is fast for every pattern.
    pub fn fits(&self, text: &[char]) -> bool {
        let (mut at, mut sign) = (0, 0);
        let mut back: Option<(usize, usize)> = None;
        while at < text.len() {
            let fits = match self.0.get(sign) {
                Some(Sign::Many) => {
                    back = Some((sign, at));
                    sign += 1;
                    continue;
                }
                Some(Sign::Any) => true,
                Some(Sign::Letter(letter)) => *letter == text[at],
                Some(Sign::Set(ranges, not)) => {
                    ranges.iter().any(|(from, to)| (*from..=*to).contains(&text[at])) != *not
                }
                None => false,
            };
            if fits {
                (at, sign) = (at + 1, sign + 1);
            } else if let Some((many, from)) = back {
                back = Some((many, from + 1));
                (at, sign) = (from + 1, many + 1);
            } else {
                return false;
            }
        }
        self.0[sign..].iter().all(|s| *s == Sign::Many)
    }
}

/// Reads a set after its `[`. Gives it with its length.
fn set(letters: &[char]) -> Option<(Sign, usize)> {
    let not = matches!(letters.first(), Some('!' | '^'));
    let mut at = usize::from(not);
    let mut ranges = Vec::new();
    let start = at;
    loop {
        let letter = *letters.get(at)?;
        if letter == ']' && at > start {
            return Some((Sign::Set(ranges, not), at + 1));
        }
        if letter == '['
            && letters.get(at + 1) == Some(&':')
            && let Some(end) = letters[at + 2..].windows(2).position(|w| w == [':', ']'])
        {
            let name: String = letters[at + 2..at + 2 + end].iter().collect();
            ranges.extend(class(&name)?);
            at += end + 4;
            continue;
        }
        match (letters.get(at + 1), letters.get(at + 2)) {
            (Some('-'), Some(to)) if *to != ']' => {
                ranges.push((letter, *to));
                at += 3;
            }
            _ => {
                ranges.push((letter, letter));
                at += 1;
            }
        }
    }
}

/// The letters of `[:name:]`.
pub(crate) fn class(name: &str) -> Option<Vec<(char, char)>> {
    Some(match name {
        "alpha" => vec![('a', 'z'), ('A', 'Z')],
        "digit" => vec![('0', '9')],
        "alnum" => vec![('a', 'z'), ('A', 'Z'), ('0', '9')],
        "upper" => vec![('A', 'Z')],
        "lower" => vec![('a', 'z')],
        "space" => vec![(' ', ' '), ('\t', '\r')],
        "blank" => vec![(' ', ' '), ('\t', '\t')],
        "punct" => vec![('!', '/'), (':', '@'), ('[', '`'), ('{', '~')],
        "xdigit" => vec![('0', '9'), ('a', 'f'), ('A', 'F')],
        "print" => vec![(' ', '~')],
        "graph" => vec![('!', '~')],
        "cntrl" => vec![('\0', '\x1f'), ('\x7f', '\x7f')],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares() {
        let fits = |pattern: &str, text: &str| Pattern::new(pattern).matches(text);
        assert!(fits("*.txt", "a.b.txt") && fits("a?c", "abc") && fits("[a-c]*", "beta") && fits("*", ""));
        assert!(fits("[!a]b", "cb") && fits("[]a]", "]") && fits("[[:digit:]x]", "7") && fits("a[", "a["));
        assert!(!fits("a?c", "ac") && !fits("[!a]b", "ab") && !fits("*.txt", "a.txt.") && !fits("\\*", "a"));
        assert!(!Pattern::new(&"*a".repeat(200)).matches(&"b".repeat(5000)));
        assert!(Pattern::new("a[").is_plain() && !Pattern::new("a*").is_plain());
    }
}
