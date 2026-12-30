//! What words become: values, output of commands, numbers, file names.

use crate::io::Stop;
use crate::parse::{Change, Part, Word};
use crate::pattern::{Pattern, Sign};
use crate::run::Env;

/// A letter of a word that is being made, and if it was quoted.
type Letters = Vec<(char, bool)>;

/// Why a word cannot be made. The text goes to the errors of the command.
pub(crate) enum Fault {
    Text(String),
    Stop(Stop),
}

impl From<Stop> for Fault {
    fn from(stop: Stop) -> Self {
        Fault::Stop(stop)
    }
}

type Made<T> = Result<T, Fault>;

/// The fields of a word that is being made. A field that is None has nothing in it, not even quotes.
struct Fields {
    done: Vec<Letters>,
    open: Option<Letters>,
}

impl Fields {
    fn add(&mut self, text: &str, quoted: bool) {
        let open = self.open.get_or_insert_default();
        open.extend(text.chars().map(|c| (c, quoted)));
    }

    /// Adds a value that nobody quoted: blanks in it end a field.
    fn add_split(&mut self, text: &str, ends: &str) {
        for letter in text.chars() {
            if !ends.contains(letter) {
                self.open.get_or_insert_default().push((letter, false));
            } else if letter.is_whitespace() {
                self.done.extend(self.open.take());
            } else {
                self.done.push(self.open.take().unwrap_or_default());
            }
        }
    }
}

impl Env {
    /// The fields that words become, with file names in place of patterns.
    pub(crate) fn fields(&mut self, words: &[Word]) -> Made<Vec<String>> {
        let mut out = Vec::new();
        for word in words {
            let mut fields = Fields { done: Vec::new(), open: None };
            for (i, part) in word.iter().enumerate() {
                self.add_part(&mut fields, part, i == 0)?;
            }
            fields.done.extend(fields.open.take());
            for field in fields.done {
                self.add_files(&field, &mut out);
            }
        }
        Ok(out)
    }

    /// The text of a word where it is one value, as after `=` or in `case`.
    pub(crate) fn text(&mut self, word: &[Part]) -> Made<String> {
        Ok(self.letters(word)?.into_iter().map(|(c, _)| c).collect())
    }

    /// A word as a pattern. What was quoted stands for itself.
    pub(crate) fn pattern(&mut self, word: &[Part]) -> Made<Pattern> {
        Ok(to_pattern(&self.letters(word)?))
    }

    fn letters(&mut self, word: &[Part]) -> Made<Letters> {
        let mut out = Vec::new();
        for (i, part) in word.iter().enumerate() {
            let (text, quoted) = match part {
                Part::Text { text, quoted } if !quoted && i == 0 => (self.home(text), false),
                Part::Text { text, quoted } => (text.clone(), *quoted),
                Part::Value { name, change, quoted } => {
                    (self.value(name, change.as_ref())?.unwrap_or_default(), *quoted)
                }
                Part::Command { list, quoted } => (self.output_of(list)?, *quoted),
                Part::Number { text, quoted } => (self.number(text)?.to_string(), *quoted),
            };
            out.extend(text.chars().map(|c| (c, quoted)));
        }
        Ok(out)
    }

    /// `~` at the start of a word.
    fn home(&self, text: &str) -> String {
        match text.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                self.get("HOME").unwrap_or_else(|| "/".into()) + rest
            }
            _ => text.to_owned(),
        }
    }

    fn add_part(&mut self, fields: &mut Fields, part: &Part, is_first: bool) -> Made<()> {
        let ends = self.get("IFS").unwrap_or_else(|| " \t\n".into());
        match part {
            Part::Text { text, quoted } if is_first && !quoted => {
                let text = self.home(text);
                fields.add(&text, false);
            }
            Part::Text { text, quoted } => fields.add(text, *quoted),
            Part::Value { name, change: None, quoted: true } if name == "@" => {
                // Each argument is a field of its own.
                let arguments = self.arguments.clone();
                for (i, argument) in arguments.iter().enumerate() {
                    if i > 0 {
                        fields.done.extend(fields.open.take());
                    }
                    fields.add(argument, true);
                }
            }
            // The word of `${name:-word}` keeps its own quotes.
            Part::Value { name, change: Some(Change::Default { sign, empty, word }), quoted: false }
                if matches!(sign, '-' | '+') =>
            {
                let value = self.look(name).filter(|v| !(*empty && v.is_empty()));
                if value.is_some() == (*sign == '-') {
                    if *sign == '-' {
                        fields.add_split(&value.unwrap_or_default(), &ends);
                    } else {
                        // `+` without a value gives nothing.
                    }
                } else {
                    for (i, part) in word.iter().enumerate() {
                        self.add_part(fields, part, i == 0)?;
                    }
                }
            }
            Part::Value { name, change, quoted } => {
                let value = self.value(name, change.as_ref())?.unwrap_or_default();
                if *quoted { fields.add(&value, true) } else { fields.add_split(&value, &ends) }
            }
            Part::Command { list, quoted } => {
                let text = self.output_of(list)?;
                if *quoted { fields.add(&text, true) } else { fields.add_split(&text, &ends) }
            }
            Part::Number { text, .. } => {
                let number = self.number(text)?.to_string();
                fields.add(&number, true);
            }
        }
        Ok(())
    }

    /// The value of a name, changed as the program wants. None if there is no value.
    fn value(&mut self, name: &str, change: Option<&Change>) -> Made<Option<String>> {
        let value = self.look(name);
        if value.is_none() && self.options.strict && !matches!(change, Some(Change::Default { .. })) {
            return Err(Fault::Text(format!("{name}: parameter not set")));
        }
        let Some(change) = change else { return Ok(value) };
        let text = value.clone().unwrap_or_default();
        Ok(Some(match change {
            Change::Length if matches!(name, "@" | "*") => self.arguments.len().to_string(),
            Change::Length => text.chars().count().to_string(),
            Change::Default { sign, empty, word } => {
                let has = value.is_some() && !(*empty && text.is_empty());
                match (sign, has) {
                    ('+', true) => self.text(word)?,
                    ('+', false) => String::new(),
                    (_, true) => text,
                    ('=', false) => {
                        let new = self.text(word)?;
                        self.set(name, &new);
                        new
                    }
                    ('?', false) => {
                        let why = self.text(word)?;
                        let why = if why.is_empty() { "parameter null or not set".into() } else { why };
                        return Err(Fault::Text(format!("{name}: {why}")));
                    }
                    (_, false) => self.text(word)?,
                }
            }
            Change::Cut { end, longest, pattern } => {
                let pattern = self.pattern(pattern)?;
                cut(&text, &pattern, *end, *longest)
            }
            Change::Replace { all, pattern, with } => {
                let (pattern, with) = (self.pattern(pattern)?, self.text(with)?);
                replace(&text, &pattern, &with, *all)
            }
            Change::Range { start, length } => {
                let letters: Vec<char> = text.chars().collect();
                let count = letters.len() as i64;
                let start = self.number(start)?;
                let start = if start < 0 { (count + start).max(0) } else { start.min(count) };
                let end = match length {
                    None => count,
                    Some(length) => match self.number(length)? {
                        n if n < 0 => (count + n).max(start),
                        n => (start + n).min(count),
                    },
                };
                letters[start as usize..end as usize].iter().collect()
            }
        }))
    }

    /// The output of commands without the ends of lines at its end.
    fn output_of(&mut self, list: &[crate::parse::Item]) -> Made<String> {
        let out = self.capture(list)?;
        let text = String::from_utf8_lossy(&out);
        Ok(text.trim_end_matches('\n').to_owned())
    }

    pub(crate) fn number(&mut self, text: &[Part]) -> Made<i64> {
        let text = self.text(text)?;
        crate::number::evaluate(self, &text).map_err(Fault::Text)
    }

    /// Adds the files that a field names, or the field itself if it is no pattern or names none.
    fn add_files(&self, field: &Letters, out: &mut Vec<String>) {
        let text: String = field.iter().map(|(c, _)| *c).collect();
        let has_sign = field.iter().any(|(c, quoted)| !quoted && matches!(c, '*' | '?' | '['));
        if !has_sign || self.options.no_files {
            out.push(text);
            return;
        }
        let mut found = vec![if text.starts_with('/') { "/".to_owned() } else { String::new() }];
        let parts: Vec<&[(char, bool)]> = field.split(|(c, _)| *c == '/').filter(|p| !p.is_empty()).collect();
        for (i, part) in parts.iter().enumerate() {
            let pattern = to_pattern(part);
            let is_last = i + 1 == parts.len();
            let mut next = Vec::new();
            for folder in &found {
                if pattern.is_plain() {
                    let path = format!("{folder}{}", part.iter().map(|(c, _)| *c).collect::<String>());
                    if self.stat(&path).is_ok() {
                        next.push(path);
                    }
                    continue;
                }
                let hidden = matches!(pattern.0.first(), Some(Sign::Letter('.')));
                let mut names = self.names_in(if folder.is_empty() { "." } else { folder });
                names.retain(|n| (hidden || !n.starts_with('.')) && pattern.matches(n));
                names.sort();
                next.extend(names.into_iter().map(|n| format!("{folder}{n}")));
            }
            if !is_last || text.ends_with('/') {
                next.retain(|p| self.stat(p).is_ok_and(|s| s.is_dir()));
                next.iter_mut().for_each(|p| p.push('/'));
            }
            found = next;
        }
        if found.is_empty() { out.push(text) } else { out.extend(found) }
    }
}

fn to_pattern(letters: &[(char, bool)]) -> Pattern {
    let mut out = Pattern::default();
    // Signs in one run of unquoted letters belong together, such as `[a-z]`.
    for run in letters.chunk_by(|a, b| a.1 == b.1) {
        let text: String = run.iter().map(|(c, _)| *c).collect();
        if run[0].1 { out.add_plain(&text) } else { out.add(&text) }
    }
    out
}

fn cut(text: &str, pattern: &Pattern, end: bool, longest: bool) -> String {
    let letters: Vec<char> = text.chars().collect();
    let count = letters.len();
    let mut lengths: Vec<usize> = (0..=count).collect();
    if longest {
        lengths.reverse();
    }
    for length in lengths {
        let (piece, rest) = if end {
            (&letters[count - length..], &letters[..count - length])
        } else {
            (&letters[..length], &letters[length..])
        };
        if pattern.fits(piece) {
            return rest.iter().collect();
        }
    }
    text.to_owned()
}

fn replace(text: &str, pattern: &Pattern, with: &str, all: bool) -> String {
    let letters: Vec<char> = text.chars().collect();
    let (mut out, mut at) = (String::new(), 0);
    while at < letters.len() {
        let found = (at + 1..=letters.len()).rev().find(|end| pattern.fits(&letters[at..*end]));
        match found {
            Some(end) => {
                out += with;
                at = end;
                if !all {
                    break;
                }
            }
            None => {
                out.push(letters[at]);
                at += 1;
            }
        }
    }
    out.extend(&letters[at..]);
    out
}

/// Reads at most `most` digits and adds them to a number.
fn digits(letters: &mut std::iter::Peekable<std::str::Chars<'_>>, base: u32, most: usize, start: u32) -> u32 {
    let mut value = start;
    for _ in 0..most {
        let Some(digit) = letters.peek().and_then(|c| c.to_digit(base)) else { break };
        value = value * base + digit;
        letters.next();
    }
    value
}

/// Changes `\n`, `\t`, `\x41`, `\101` and the like into their letters. The flag is true if `\c` ends the text.
pub(crate) fn unescape(text: &str) -> (String, bool) {
    let mut bytes = Vec::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    let mut buffer = [0; 4];
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            bytes.extend_from_slice(letter.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        match letters.next() {
            Some('n') => bytes.push(b'\n'),
            Some('t') => bytes.push(b'\t'),
            Some('r') => bytes.push(b'\r'),
            Some('a') => bytes.push(7),
            Some('b') => bytes.push(8),
            Some('f') => bytes.push(12),
            Some('v') => bytes.push(11),
            Some('e' | 'E') => bytes.push(27),
            Some('c') => return (String::from_utf8_lossy(&bytes).into_owned(), true),
            Some('x') => bytes.push(digits(&mut letters, 16, 2, 0) as u8),
            Some('u') => {
                let letter =
                    char::from_u32(digits(&mut letters, 16, 4, 0)).unwrap_or(char::REPLACEMENT_CHARACTER);
                bytes.extend_from_slice(letter.encode_utf8(&mut buffer).as_bytes());
            }
            Some('0') => bytes.push(digits(&mut letters, 8, 3, 0) as u8),
            Some(digit @ '1'..='7') => {
                bytes.push(digits(&mut letters, 8, 2, digit as u32 - '0' as u32) as u8)
            }
            Some('\\') => bytes.push(b'\\'),
            Some(other @ ('\'' | '"')) => bytes.push(other as u8),
            Some(other) => {
                bytes.push(b'\\');
                bytes.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
            }
            None => bytes.push(b'\\'),
        }
    }
    (String::from_utf8_lossy(&bytes).into_owned(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_and_replaces() {
        let pattern = Pattern::new("*.");
        assert_eq!(cut("a.b.c", &pattern, false, false), "b.c");
        assert_eq!(cut("a.b.c", &pattern, false, true), "c");
        assert_eq!(cut("a.b.c", &Pattern::new(".*"), true, false), "a.b");
        assert_eq!(replace("a-b-c", &Pattern::new("-"), "+", true), "a+b+c");
        assert_eq!(replace("a-b-c", &Pattern::new("-"), "", false), "ab-c");
    }

    #[test]
    fn reads_escapes() {
        assert_eq!(unescape("a\\n\\x41\\101\\0101\\q\\"), ("a\nAAA\\q\\".into(), false));
        assert_eq!(unescape("a\\cb"), ("a".into(), true));
        assert_eq!(unescape("\\u00e4").0, "\u{e4}");
    }
}
