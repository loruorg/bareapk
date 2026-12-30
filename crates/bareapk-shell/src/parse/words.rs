//! Words: letters, quotes, and what a `$` stands for.

use super::{Change, Parsed, Parser, Part, Word, ends_word};

impl Parser<'_> {
    /// A word up to a blank or a sign.
    pub(super) fn word(&mut self) -> Parsed<Word> {
        let start = self.at;
        let word = self.parts(&|b| ends_word(b))?;
        if self.at == start { Err(self.unexpected()) } else { Ok(word) }
    }

    /// Parts up to a byte for which `ends` is true.
    pub(super) fn parts(&mut self, ends: &dyn Fn(u8) -> bool) -> Parsed<Word> {
        let mut out: Word = Vec::new();
        while let Some(byte) = self.peek() {
            if ends(byte) {
                break;
            }
            match byte {
                b'\'' => {
                    self.at += 1;
                    let rest = &self.text[self.at..];
                    let length =
                        rest.iter().position(|b| *b == b'\'').ok_or("syntax error: no closing quote")?;
                    let text = String::from_utf8_lossy(&rest[..length]).into_owned();
                    self.at += length + 1;
                    push(&mut out, text, true);
                }
                b'"' => {
                    self.at += 1;
                    let inner = self.quoted(Some(b'"'))?;
                    if inner.is_empty() {
                        push(&mut out, String::new(), true);
                    }
                    out.extend(inner);
                }
                b'\\' => {
                    self.at += 1;
                    if self.peek() == Some(b'\n') {
                        self.at += 1;
                    } else {
                        let text = self.letter().unwrap_or('\\').to_string();
                        push(&mut out, text, true);
                    }
                }
                b'$' if self.starts("$'") => {
                    self.at += 2;
                    let text = self.escaped()?;
                    push(&mut out, text, true);
                }
                b'$' | b'`' => out.push(self.dollar(false)?),
                _ => {
                    let letter = self.letter().unwrap_or_default().to_string();
                    push(&mut out, letter, false);
                }
            }
        }
        Ok(out)
    }

    /// The next letter of the text.
    pub(super) fn letter(&mut self) -> Option<char> {
        let rest = &self.text[self.at..];
        let first = *rest.first()?;
        let length = match first {
            0xf0.. => 4,
            0xe0.. => 3,
            0xc0.. => 2,
            _ => 1,
        }
        .min(rest.len());
        self.at += length;
        String::from_utf8_lossy(&rest[..length]).chars().next()
    }

    /// The inside of double quotes up to `end`, or the whole text.
    pub(super) fn quoted(&mut self, end: Option<u8>) -> Parsed<Word> {
        let mut out = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return if end.is_some() { Err("syntax error: no closing quote".into()) } else { Ok(out) };
            };
            if Some(byte) == end {
                self.at += 1;
                return Ok(out);
            }
            match byte {
                b'\\' => {
                    self.at += 1;
                    match self.peek() {
                        Some(b'\n') => self.at += 1,
                        Some(b @ (b'$' | b'`' | b'\\')) => {
                            self.at += 1;
                            push(&mut out, char::from(b).to_string(), true);
                        }
                        Some(b'"') if end.is_some() => {
                            self.at += 1;
                            push(&mut out, "\"".into(), true);
                        }
                        _ => push(&mut out, "\\".into(), true),
                    }
                }
                b'$' | b'`' => out.push(self.dollar(true)?),
                _ => {
                    let letter = self.letter().unwrap_or_default().to_string();
                    push(&mut out, letter, true);
                }
            }
        }
    }

    /// The inside of `$'...'`.
    pub(super) fn escaped(&mut self) -> Parsed<String> {
        let start = self.at;
        while self.peek() != Some(b'\'') {
            match self.peek() {
                None => return Err("syntax error: no closing quote".into()),
                Some(b'\\') => self.at += 2,
                Some(_) => self.at += 1,
            }
        }
        let text = String::from_utf8_lossy(&self.text[start..self.at]).into_owned();
        self.at += 1;
        Ok(crate::expand::unescape(&text).0)
    }

    pub(super) fn dollar(&mut self, quoted: bool) -> Parsed<Part> {
        self.deeper(|p| p.any_dollar(quoted))
    }

    /// Something that begins with `$` or a backquote.
    pub(super) fn any_dollar(&mut self, quoted: bool) -> Parsed<Part> {
        if self.take("`") {
            let mut inner = Vec::new();
            loop {
                match self.peek() {
                    None => return Err("syntax error: no closing backquote".into()),
                    Some(b'`') => break,
                    Some(b'\\') if matches!(self.text.get(self.at + 1), Some(b'`' | b'\\' | b'$')) => {
                        inner.push(self.text[self.at + 1]);
                        self.at += 2;
                    }
                    Some(byte) => {
                        inner.push(byte);
                        self.at += 1;
                    }
                }
            }
            self.at += 1;
            let mut parser = Parser {
                text: &inner,
                at: 0,
                depth: self.depth,
                waiting: vec![],
                texts: vec![],
                lacks_text: false,
            };
            let list = parser.list(&[])?;
            return Ok(Part::Command { list, quoted });
        }
        self.at += 1;
        if self.take("((") {
            return Ok(Part::Number { text: self.number_text()?, quoted });
        }
        if self.take("(") {
            let list = self.list(&[])?;
            self.lines()?;
            if !self.take(")") {
                return Err(self.unexpected());
            }
            return Ok(Part::Command { list, quoted });
        }
        if self.take("{") {
            return self.braces(quoted);
        }
        let name = self.name();
        if name.is_empty() {
            return Ok(Part::Text { text: "$".into(), quoted });
        }
        Ok(Part::Value { name, change: None, quoted })
    }

    /// A name of a value: letters, one digit, or one of the signs.
    pub(super) fn name(&mut self) -> String {
        let start = self.at;
        match self.peek() {
            Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                while self.peek().is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    self.at += 1;
                }
            }
            Some(b'0'..=b'9' | b'?' | b'$' | b'#' | b'@' | b'*' | b'!' | b'-') => self.at += 1,
            _ => {}
        }
        String::from_utf8_lossy(&self.text[start..self.at]).into_owned()
    }

    /// The rest of `${`.
    pub(super) fn braces(&mut self, quoted: bool) -> Parsed<Part> {
        if self.starts("#") && !self.starts("#}") {
            self.at += 1;
            let name = self.name();
            if !self.take("}") {
                return Err(self.unexpected());
            }
            return Ok(Part::Value { name, change: Some(Change::Length), quoted });
        }
        let mut name = self.name();
        while self.peek().is_some_and(|b| b.is_ascii_digit()) && name.bytes().all(|b| b.is_ascii_digit()) {
            name.push(char::from(self.text[self.at]));
            self.at += 1;
        }
        if name.is_empty() {
            return Err("bad substitution".into());
        }
        let to_end = |b: u8| b == b'}';
        let change = match self.peek() {
            Some(b'}') => None,
            Some(b'#' | b'%') => {
                let end = self.peek() == Some(b'%');
                self.at += 1;
                let longest = self.take(if end { "%" } else { "#" });
                Some(Change::Cut { end, longest, pattern: self.parts(&to_end)? })
            }
            Some(b'/') => {
                self.at += 1;
                let all = self.take("/");
                let pattern = self.parts(&|b| b == b'}' || b == b'/')?;
                let with = if self.take("/") { self.parts(&to_end)? } else { Vec::new() };
                Some(Change::Replace { all, pattern, with })
            }
            _ => {
                let empty = self.take(":");
                match self.peek() {
                    Some(sign @ (b'-' | b'=' | b'+' | b'?')) => {
                        self.at += 1;
                        Some(Change::Default { sign: sign.into(), empty, word: self.parts(&to_end)? })
                    }
                    _ if empty => {
                        let start = self.parts(&|b| b == b'}' || b == b':')?;
                        let length = if self.take(":") { Some(self.parts(&to_end)?) } else { None };
                        Some(Change::Range { start, length })
                    }
                    _ => return Err("bad substitution".into()),
                }
            }
        };
        if !self.take("}") {
            return Err("bad substitution".into());
        }
        Ok(Part::Value { name, change, quoted })
    }

    /// The text of `((...))` up to its end, with values in it.
    pub(super) fn number_text(&mut self) -> Parsed<Vec<Part>> {
        let mut out = Vec::new();
        let mut open = 0;
        loop {
            match self.peek() {
                None => return Err(self.unexpected()),
                Some(b')') if open == 0 => {
                    if !self.take("))") {
                        return Err(self.unexpected());
                    }
                    return Ok(out);
                }
                Some(byte @ (b'(' | b')')) => {
                    open += if byte == b'(' { 1 } else { -1 };
                    self.at += 1;
                    push(&mut out, char::from(byte).to_string(), true);
                }
                Some(b'$' | b'`') => out.push(self.dollar(true)?),
                Some(b'"') => self.at += 1,
                Some(_) => {
                    let letter = self.letter().unwrap_or_default().to_string();
                    push(&mut out, letter, true);
                }
            }
        }
    }
}

pub(super) fn plain(text: &str) -> Word {
    vec![Part::Text { text: text.to_owned(), quoted: true }]
}

/// Adds text to a word, to the last part if that is of the same kind.
fn push(word: &mut Word, more: String, is_quoted: bool) {
    match word.last_mut() {
        Some(Part::Text { text, quoted }) if *quoted == is_quoted => *text += &more,
        _ => word.push(Part::Text { text: more, quoted: is_quoted }),
    }
}
