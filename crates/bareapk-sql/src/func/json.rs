//! JSON values, their text and paths into them.

use crate::error::{Error, Result};
use crate::number;
use crate::value::Value;

/// No value is nested deeper.
const MAX_DEPTH: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Json {
    Null,
    True,
    False,
    /// Numbers keep their text.
    Int(String),
    Real(String),
    /// The text between the quotes, with its escapes.
    Text(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

struct Parser<'t> {
    text: &'t str,
    at: usize,
    depth: usize,
}

pub(crate) fn malformed() -> Error {
    Error::sql("malformed JSON")
}

/// Puts a text in quotes.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The text that an escaped one stands for.
pub(crate) fn unescape(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let hex = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>, count: usize| {
        let mut value = 0;
        for _ in 0..count {
            value = value * 16 + chars.next_if(char::is_ascii_hexdigit)?.to_digit(16)?;
        }
        Some(value)
    };
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('v') => out.push('\u{b}'),
            Some('0') => out.push('\0'),
            Some('x') => out.push(hex(&mut chars, 2).and_then(char::from_u32).unwrap_or('\u{fffd}')),
            Some('u') => {
                let first = hex(&mut chars, 4).unwrap_or(0xfffd);
                if !(0xd800..0xdc00).contains(&first) {
                    out.push(char::from_u32(first).unwrap_or('\u{fffd}'));
                    continue;
                }
                // The second half of a character follows as another escape.
                let mut ahead = chars.clone();
                let second = (ahead.next() == Some('\\') && ahead.next() == Some('u'))
                    .then(|| hex(&mut ahead, 4))
                    .flatten();
                match second.filter(|s| (0xdc00..0xe000).contains(s)) {
                    Some(second) => {
                        chars = ahead;
                        let code = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                    }
                    None => out.push('\u{fffd}'),
                }
            }
            // A line that goes on.
            Some('\n' | '\u{2028}' | '\u{2029}') => {}
            Some('\r') => {
                chars.next_if_eq(&'\n');
            }
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

impl<'t> Parser<'t> {
    fn rest(&self) -> &'t str {
        &self.text[self.at..]
    }

    fn blanks(&mut self) {
        loop {
            let rest = self.rest();
            let trimmed = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            self.at += rest.len() - trimmed.len();
            if let Some(comment) = trimmed.strip_prefix("/*") {
                let Some(end) = comment.find("*/") else { return };
                self.at += end + 4;
            } else if trimmed.starts_with("//") {
                self.at += trimmed.find(['\n', '\r']).unwrap_or(trimmed.len());
            } else {
                return;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        let found = self.peek() == Some(c);
        self.at += usize::from(found);
        found
    }

    /// Reads a value. None is an error at the current place.
    fn value(&mut self) -> Option<Json> {
        self.blanks();
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let value = match self.peek()? {
            b'{' => {
                self.at += 1;
                let mut all = Vec::new();
                loop {
                    self.blanks();
                    if self.eat(b'}') {
                        break;
                    }
                    let key = match self.peek()? {
                        b'"' | b'\'' => self.string()?,
                        _ => self.word()?,
                    };
                    self.blanks();
                    if !self.eat(b':') {
                        return None;
                    }
                    all.push((key, self.value()?));
                    self.blanks();
                    if !self.eat(b',') && self.peek() != Some(b'}') {
                        return None;
                    }
                }
                Json::Object(all)
            }
            b'[' => {
                self.at += 1;
                let mut all = Vec::new();
                loop {
                    self.blanks();
                    if self.eat(b']') {
                        break;
                    }
                    all.push(self.value()?);
                    self.blanks();
                    if !self.eat(b',') && self.peek() != Some(b']') {
                        return None;
                    }
                }
                Json::Array(all)
            }
            b'"' | b'\'' => Json::Text(self.string()?),
            b'-' | b'+' | b'.' | b'0'..=b'9' => self.number()?,
            _ => self.constant()?,
        };
        self.depth -= 1;
        Some(value)
    }

    fn constant(&mut self) -> Option<Json> {
        for (word, value) in [
            ("null", Json::Null),
            ("true", Json::True),
            ("false", Json::False),
            ("NaN", Json::Null),
            ("Infinity", Json::Real("9e999".to_owned())),
        ] {
            if let Some(rest) = self.rest().strip_prefix(word)
                && !rest.starts_with(|c: char| c.is_alphanumeric())
            {
                self.at += word.len();
                return Some(value);
            }
        }
        None
    }

    /// A key without quotes.
    fn word(&mut self) -> Option<String> {
        let rest = self.rest();
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).unwrap_or(rest.len());
        if end == 0 || rest.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        self.at += end;
        Some(rest[..end].to_owned())
    }

    fn string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        self.at += 1;
        let start = self.at;
        let bytes = self.text.as_bytes();
        let mut is_plain = true;
        loop {
            match *bytes.get(self.at)? {
                b'\\' => {
                    let next = *bytes.get(self.at + 1)?;
                    is_plain &= b"\"\\/bfnrtu".contains(&next);
                    if next == b'u' && !bytes.get(self.at + 2..self.at + 6)?.iter().all(u8::is_ascii_hexdigit)
                    {
                        return None;
                    }
                    self.at += 2;
                }
                c if c == quote => break,
                c => {
                    is_plain &= c >= 0x20 && c != b'"';
                    self.at += 1;
                }
            }
        }
        let raw = self.text.get(start..self.at)?;
        self.at += 1;
        if is_plain {
            return Some(raw.to_owned());
        }
        // What JSON itself does not allow gets its usual form.
        let own = escape(&unescape(raw));
        Some(own[1..own.len() - 1].to_owned())
    }

    fn number(&mut self) -> Option<Json> {
        let rest = self.rest();
        let sign = usize::from(rest.starts_with(['-', '+']));
        let minus = if rest.starts_with('-') { "-" } else { "" };
        let body = &rest[sign..];
        if body.starts_with("Infinity") {
            self.at += sign + 8;
            return Some(Json::Real(format!("{minus}9e999")));
        }
        if let Some(hex) = body.strip_prefix("0x").or(body.strip_prefix("0X")) {
            let len = hex.bytes().take_while(u8::is_ascii_hexdigit).count();
            let value = u64::from_str_radix(&hex[..len], 16).ok()?;
            self.at += sign + 2 + len;
            return Some(Json::Int(format!("{minus}{value}")));
        }
        let end = body.find(|c: char| !(c.is_ascii_digit() || ".eE+-".contains(c))).unwrap_or(body.len());
        let own = &body[..end];
        let digits = own.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 1 && own.starts_with('0') || number::parse(own.as_bytes()).is_none() {
            return None;
        }
        self.at += sign + end;
        if digits == own.len() {
            return Some(Json::Int(format!("{minus}{own}")));
        }
        // A point needs digits on both sides.
        let mut text = if own.starts_with('.') { format!("0{own}") } else { own.to_owned() };
        if let Some(point) = text.find('.')
            && !text[point + 1..].starts_with(|c: char| c.is_ascii_digit())
        {
            text.insert(point + 1, '0');
        }
        Some(Json::Real(format!("{minus}{text}")))
    }
}

impl Json {
    /// Reads a text. An error has the place of the first wrong character.
    pub fn parse(text: &str) -> std::result::Result<Json, usize> {
        let mut parser = Parser { text, at: 0, depth: 0 };
        let Some(value) = parser.value() else { return Err(parser.at.min(text.len())) };
        parser.blanks();
        if parser.at < text.len() { Err(parser.at) } else { Ok(value) }
    }

    /// Reads a text that is an argument of a function.
    pub fn of_argument(value: &Value) -> Result<Json> {
        if matches!(value, Value::Blob(_)) {
            return Err(Error::sql("JSON cannot hold BLOB values"));
        }
        Json::parse(&value.to_text().text()).map_err(|_| malformed())
    }

    /// The JSON for a SQL value. A text is a string, unless a JSON function has made it.
    pub fn of_value(value: &Value, is_json: bool) -> Result<Json> {
        Ok(match value {
            Value::Null => Json::Null,
            Value::Int(i) => Json::Int(i.to_string()),
            Value::Real(r) if r.is_infinite() => {
                Json::Real(if *r > 0.0 { "9e999" } else { "-9e999" }.to_owned())
            }
            Value::Real(r) => Json::Real(number::real_text(*r)),
            Value::Text(t) if is_json => Json::parse(&t.text()).map_err(|_| malformed())?,
            Value::Text(t) => {
                let own = escape(&t.text());
                Json::Text(own[1..own.len() - 1].to_owned())
            }
            Value::Blob(_) => return Err(Error::sql("JSON cannot hold BLOB values")),
        })
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::True => out.push_str("true"),
            Json::False => out.push_str("false"),
            Json::Int(text) | Json::Real(text) => out.push_str(text),
            Json::Text(raw) => {
                out.push('"');
                out.push_str(raw);
                out.push('"');
            }
            Json::Array(all) => {
                out.push('[');
                for (i, value) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    value.write(out);
                }
                out.push(']');
            }
            Json::Object(all) => {
                out.push('{');
                for (i, (key, value)) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('"');
                    out.push_str(key);
                    out.push_str("\":");
                    value.write(out);
                }
                out.push('}');
            }
        }
    }

    /// The text with each value in its own line.
    pub fn pretty(&self, indent: &str, depth: usize, out: &mut String) {
        let line = |out: &mut String, depth: usize| {
            out.push('\n');
            (0..depth).for_each(|_| out.push_str(indent));
        };
        match self {
            Json::Array(all) if !all.is_empty() => {
                out.push('[');
                for (i, value) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, depth + 1);
                    value.pretty(indent, depth + 1, out);
                }
                line(out, depth);
                out.push(']');
            }
            Json::Object(all) if !all.is_empty() => {
                out.push('{');
                for (i, (key, value)) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, depth + 1);
                    out.push_str(&format!("\"{key}\": "));
                    value.pretty(indent, depth + 1, out);
                }
                line(out, depth);
                out.push('}');
            }
            other => other.write(out),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Json::Null => "null",
            Json::True => "true",
            Json::False => "false",
            Json::Int(_) => "integer",
            Json::Real(_) => "real",
            Json::Text(_) => "text",
            Json::Array(_) => "array",
            Json::Object(_) => "object",
        }
    }

    /// The SQL value. Arrays and objects are texts.
    pub fn to_value(&self) -> Value {
        match self {
            Json::Null => Value::Null,
            Json::True => Value::Int(1),
            Json::False => Value::Int(0),
            Json::Int(text) | Json::Real(text) => number::parse(text.as_bytes()).unwrap_or_default(),
            Json::Text(raw) => unescape(raw).into(),
            other => other.to_text().into(),
        }
    }

    pub fn is_simple(&self) -> bool {
        !matches!(self, Json::Array(_) | Json::Object(_))
    }

    /// The value at a path.
    pub fn get(&self, path: &[Step]) -> Option<&Json> {
        let mut own = self;
        for step in path {
            own = match (step, own) {
                (Step::Key(key), Json::Object(all)) => {
                    all.iter().find(|(k, _)| same_key(k, key)).map(|(_, v)| v)?
                }
                (Step::Index(_) | Step::FromEnd(_), Json::Array(all)) => all.get(step.place(all.len())?)?,
                _ => return None,
            };
        }
        Some(own)
    }

    /// Removes the value at a path.
    pub fn remove(&mut self, path: &[Step]) {
        let Some((step, rest)) = path.split_first() else { return };
        match (step, self) {
            (Step::Key(key), Json::Object(all)) => {
                let Some(i) = all.iter().position(|(k, _)| same_key(k, key)) else { return };
                if rest.is_empty() {
                    all.remove(i);
                } else {
                    all[i].1.remove(rest);
                }
            }
            (Step::Index(_) | Step::FromEnd(_), Json::Array(all)) => {
                let Some(i) = step.place(all.len()).filter(|i| *i < all.len()) else { return };
                if rest.is_empty() {
                    all.remove(i);
                } else {
                    all[i].remove(rest);
                }
            }
            _ => {}
        }
    }

    /// Sets the value at a path. `insert` adds what is not there, `replace` changes what is.
    pub fn set(&mut self, path: &[Step], value: Json, insert: bool, replace: bool) {
        let Some((step, rest)) = path.split_first() else {
            if replace {
                *self = value;
            }
            return;
        };
        let new = |value: Json| {
            // What lies between must be made also.
            let mut own = match rest.first() {
                None => return Some(value),
                Some(Step::Key(_)) => Json::Object(Vec::new()),
                Some(_) => Json::Array(Vec::new()),
            };
            own.set(rest, value, true, true);
            let is_empty = matches!(&own, Json::Object(o) if o.is_empty())
                || matches!(&own, Json::Array(a) if a.is_empty());
            (!is_empty).then_some(own)
        };
        match (step, self) {
            (Step::Key(key), Json::Object(all)) => match all.iter_mut().find(|(k, _)| same_key(k, key)) {
                Some((_, own)) => own.set(rest, value, insert, replace),
                None if insert => {
                    if let Some(own) = new(value) {
                        let key = escape(key);
                        all.push((key[1..key.len() - 1].to_owned(), own));
                    }
                }
                None => {}
            },
            (Step::Index(_) | Step::FromEnd(_), Json::Array(all)) => {
                let Some(i) = step.place(all.len()) else { return };
                if i < all.len() {
                    all[i].set(rest, value, insert, replace);
                } else if i == all.len() && insert {
                    all.extend(new(value));
                }
            }
            _ => {}
        }
    }

    /// `json_patch`
    pub fn patch(self, patch: Json) -> Json {
        let Json::Object(changes) = patch else { return patch };
        let mut own = if let Json::Object(all) = self { all } else { Vec::new() };
        for (key, change) in changes {
            let place = own.iter().position(|(k, _)| *k == key);
            match (place, change) {
                (Some(i), Json::Null) => {
                    own.remove(i);
                }
                (None, Json::Null) => {}
                (Some(i), change) => {
                    let old = std::mem::replace(&mut own[i].1, Json::Null);
                    own[i].1 = old.patch(change);
                }
                (None, change) => own.push((key, Json::Null.patch(change))),
            }
        }
        Json::Object(own)
    }
}

fn same_key(raw: &str, key: &str) -> bool {
    if raw.contains('\\') { unescape(raw) == key } else { raw == key }
}

/// A part of a path.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    Key(String),
    Index(usize),
    /// `[#-n]`
    FromEnd(usize),
}

impl Step {
    fn place(&self, len: usize) -> Option<usize> {
        match self {
            Step::Index(i) => Some(*i),
            Step::FromEnd(i) => len.checked_sub(*i),
            Step::Key(_) => None,
        }
    }
}

/// Reads a path such as `$.a[0]."b c"`.
pub(crate) fn path(text: &str) -> Result<Vec<Step>> {
    let error = |rest: &str| Error::sql(format!("JSON path error near '{}'", rest.replace('\'', "''")));
    let Some(mut rest) = text.strip_prefix('$') else { return Err(error(text)) };
    let mut out = Vec::new();
    while !rest.is_empty() {
        let here = rest;
        if let Some(key) = rest.strip_prefix('.') {
            if let Some(quoted) = key.strip_prefix('"') {
                let end = quoted.find('"').ok_or_else(|| error(here))?;
                out.push(Step::Key(unescape(&quoted[..end])));
                rest = &quoted[end + 1..];
            } else {
                let end = key.find(['.', '[']).unwrap_or(key.len());
                if end == 0 {
                    return Err(error(here));
                }
                out.push(Step::Key(key[..end].to_owned()));
                rest = &key[end..];
            }
        } else if let Some(index) = rest.strip_prefix('[') {
            let end = index.find(']').ok_or_else(|| error(here))?;
            let own = &index[..end];
            let is_number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
            out.push(match own.strip_prefix('#') {
                Some("") => Step::FromEnd(0),
                Some(back) => match back.strip_prefix('-').filter(|b| is_number(b)) {
                    Some(back) => Step::FromEnd(back.parse().unwrap_or(usize::MAX)),
                    None => return Err(error(here)),
                },
                None if is_number(own) => Step::Index(own.parse().unwrap_or(usize::MAX)),
                None => return Err(error(here)),
            });
            rest = &index[end + 1..];
        } else {
            return Err(error(here));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_come_back() {
        for text in [r#"{"a":[1,2.50,-3e2,"x\ny\u00e4"],"b":{},"c":[null,true,false]}"#, "[]", "\"\""] {
            assert_eq!(Json::parse(text).unwrap().to_text(), text);
        }
        assert_eq!(
            Json::parse(" { a : 'it\"s', b : +.5 , } ").unwrap().to_text(),
            r#"{"a":"it\"s","b":0.5}"#
        );
        for text in ["", "{", "[1 2]", "01", "nul", "{\"a\"}", "\"\\u12\"", "[1]x"] {
            assert!(Json::parse(text).is_err(), "{text}");
        }
        assert_eq!(unescape("\\ud83d\\ude00\\/"), "\u{1f600}/");
    }

    #[test]
    fn paths_find_values() {
        let mut json = Json::parse(r#"{"a":[1,{"b c":2}]}"#).unwrap();
        assert_eq!(json.get(&path("$.a[#-1].\"b c\"").unwrap()), Some(&Json::Int("2".into())));
        json.set(&path("$.a[#]").unwrap(), Json::True, true, true);
        json.set(&path("$.x.y").unwrap(), Json::False, true, true);
        json.remove(&path("$.a[0]").unwrap());
        assert_eq!(json.to_text(), r#"{"a":[{"b c":2},true],"x":{"y":false}}"#);
        assert!(path("a").is_err() && path("$.").is_err() && path("$[x]").is_err());
    }
}
