//! A parser for XML 1.0 that takes its input in pieces and gives events. The texts of the errors are those of Expat,
//! which programs see in `SAXParseException`.

use std::collections::HashMap;
use std::ops::Range;

pub(super) type Error = &'static str;

const SYNTAX: Error = "syntax error";
const INVALID: Error = "not well-formed (invalid token)";
const UNCLOSED: Error = "unclosed token";
const NO_ELEMENT: Error = "no element found";
const LOOP: Error = "limit on input amplification factor (from DTD and entities) breached";
const RECURSIVE: Error = "recursive entity reference";
/// The length of `<externalEntity>`.
const WRAPPER: i32 = 16;
/// How much text the entities of one document may add.
const MOST_ADDED: usize = 16 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Name {
    pub uri: String,
    pub local: String,
    /// As it is in the text, with its prefix.
    pub whole: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Attribute {
    pub name: Name,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Event {
    StartNamespace {
        prefix: Option<String>,
        uri: String,
    },
    EndNamespace(Option<String>),
    Start(Name, Vec<Attribute>),
    End(Name),
    Text(String),
    Comment(String),
    StartCdata,
    EndCdata,
    Instruction {
        target: String,
        data: String,
    },
    StartDtd {
        name: String,
        public: Option<String>,
        system: Option<String>,
    },
    EndDtd,
    /// A reference to an entity in another file.
    External {
        name: String,
        public: Option<String>,
        system: String,
    },
    Unparsed {
        name: String,
        public: Option<String>,
        system: String,
        notation: String,
    },
    Notation {
        name: String,
        public: Option<String>,
        system: Option<String>,
    },
}

#[derive(Clone, Debug)]
enum Entity {
    Text(String),
    External { public: Option<String>, system: String },
    Unparsed,
}

/// What a document type declares.
#[derive(Clone, Debug, Default)]
pub(super) struct Declared {
    entities: HashMap<String, Entity>,
    /// Attributes with a value that an element has when it does not say another one.
    defaults: HashMap<String, Vec<(String, String)>>,
    /// If declarations may be missing because they are in another file.
    is_partial: bool,
}

struct Open {
    name: Name,
    /// How many namespaces were in force outside of the element.
    namespaces: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Unknown,
    Utf8,
    Latin1,
    Ascii,
    Utf16 { big: bool },
}

pub(super) struct Parser {
    /// Bytes that are not text yet.
    raw: Vec<u8>,
    encoding: Encoding,
    text: String,
    at: usize,
    line: i32,
    column: i32,
    with_namespaces: bool,
    /// Prefix and address, the innermost last.
    namespaces: Vec<(Option<String>, String)>,
    open: Vec<Open>,
    ready: std::collections::VecDeque<Event>,
    declared: Declared,
    in_cdata: bool,
    has_root: bool,
    added: usize,
    /// The entities whose text is being read, with how much text is behind each.
    active: Vec<(String, usize)>,
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '_' | ':') || c as u32 >= 0xc0 && !matches!(c, '\u{d7}' | '\u{f7}')
}

fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || matches!(c, '-' | '.' | '\u{b7}')
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn is_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

/// The public and the system part of a place outside of the document.
type Place = (Option<String>, Option<String>);

/// Reads parts of one piece of markup.
struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn space(&mut self) -> bool {
        let before = self.rest.len();
        self.rest = self.rest.trim_start_matches(is_space);
        self.rest.len() < before
    }

    fn name(&mut self) -> Result<&'a str, Error> {
        if !self.rest.starts_with(is_name_start) {
            return Err(INVALID);
        }
        let end = self.rest.find(|c| !is_name(c)).unwrap_or(self.rest.len());
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(name)
    }

    fn eat(&mut self, text: &str) -> bool {
        self.rest.strip_prefix(text).map(|r| self.rest = r).is_some()
    }

    fn quoted(&mut self) -> Result<&'a str, Error> {
        let quote = self.rest.chars().next().filter(|c| matches!(c, '"' | '\'')).ok_or(INVALID)?;
        let inside = &self.rest[1..];
        let end = inside.find(quote).ok_or(UNCLOSED)?;
        self.rest = &inside[end + 1..];
        Ok(&inside[..end])
    }

    /// `SYSTEM "x"` or `PUBLIC "y" "x"`. A notation can have only the public part.
    fn external(&mut self) -> Result<Option<Place>, Error> {
        if self.eat("SYSTEM") {
            self.space();
            return Ok(Some((None, Some(self.quoted()?.to_owned()))));
        }
        if self.eat("PUBLIC") {
            self.space();
            let public = self.quoted()?.split_whitespace().collect::<Vec<_>>().join(" ");
            self.space();
            let system =
                if self.rest.starts_with(['"', '\'']) { Some(self.quoted()?.to_owned()) } else { None };
            return Ok(Some((Some(public), system)));
        }
        Ok(None)
    }
}

/// The character of `&#38;` or `&#x26;`, without its frame.
fn numbered(text: &str) -> Result<char, Error> {
    let value = match text.strip_prefix('x') {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => text.parse(),
    };
    value.ok().and_then(char::from_u32).filter(|c| is_char(*c)).ok_or("reference to invalid character number")
}

fn predefined(name: &str) -> Option<&'static str> {
    Some(match name {
        "lt" => "<",
        "gt" => ">",
        "amp" => "&",
        "quot" => "\"",
        "apos" => "'",
        _ => return None,
    })
}

impl Parser {
    pub fn new(encoding: Option<&str>, with_namespaces: bool) -> Result<Parser, Error> {
        let encoding = encoding.map_or(Ok(Encoding::Unknown), encoding_of)?;
        Ok(Parser {
            raw: Vec::new(),
            encoding,
            text: String::new(),
            at: 0,
            line: 1,
            column: 0,
            with_namespaces,
            namespaces: vec![(Some("xml".into()), "http://www.w3.org/XML/1998/namespace".into())],
            open: Vec::new(),
            ready: Default::default(),
            declared: Declared::default(),
            in_cdata: false,
            has_root: false,
            added: 0,
            active: Vec::new(),
        })
    }

    /// A parser for an entity of this document in another file.
    pub fn child(&self) -> Parser {
        Parser {
            raw: Vec::new(),
            encoding: Encoding::Unknown,
            text: String::new(),
            at: 0,
            line: 1,
            column: 0,
            with_namespaces: self.with_namespaces,
            namespaces: self.namespaces.clone(),
            open: Vec::new(),
            ready: Default::default(),
            declared: self.declared.clone(),
            in_cdata: false,
            has_root: false,
            added: self.added,
            active: Vec::new(),
        }
    }

    /// Where the event starts that is the current one.
    pub fn position(&self) -> (i32, i32) {
        (self.line, self.column)
    }

    pub fn feed_text(&mut self, text: &str) {
        self.shrink();
        self.text.push_str(text);
        self.active.iter_mut().for_each(|a| a.1 += text.len());
    }

    pub fn feed_bytes(&mut self, bytes: &[u8], last: bool) -> Result<(), Error> {
        self.shrink();
        self.raw.extend_from_slice(bytes);
        if self.encoding == Encoding::Unknown {
            // The first bytes tell the encoding.
            if self.raw.len() < 4 && !last {
                return Ok(());
            }
            let (encoding, mark) = match self.raw[..] {
                [0xef, 0xbb, 0xbf, ..] => (Encoding::Utf8, 3),
                [0xfe, 0xff, ..] => (Encoding::Utf16 { big: true }, 2),
                [0xff, 0xfe, ..] => (Encoding::Utf16 { big: false }, 2),
                [0, b'<', ..] => (Encoding::Utf16 { big: true }, 0),
                [b'<', 0, ..] => (Encoding::Utf16 { big: false }, 0),
                _ => {
                    let end = self.raw.windows(2).position(|w| w == b"?>");
                    if end.is_none() && self.raw.starts_with(b"<?xm") && !last {
                        return Ok(());
                    }
                    (declared_encoding(&self.raw[..end.unwrap_or(0)])?, 0)
                }
            };
            self.encoding = encoding;
            self.raw.drain(..mark);
        }
        let before = self.text.len();
        self.decode(last)?;
        let more = self.text.len() - before;
        self.active.iter_mut().for_each(|a| a.1 += more);
        Ok(())
    }

    fn decode(&mut self, last: bool) -> Result<(), Error> {
        let used = match self.encoding {
            Encoding::Unknown => 0,
            Encoding::Utf8 => {
                let (good, used) = match std::str::from_utf8(&self.raw) {
                    Ok(s) => (s, self.raw.len()),
                    // A character can be cut at the end of a piece.
                    Err(e) if e.error_len().is_none() && !last => (
                        std::str::from_utf8(&self.raw[..e.valid_up_to()]).unwrap_or_default(),
                        e.valid_up_to(),
                    ),
                    Err(_) => return Err(INVALID),
                };
                self.text.push_str(good);
                used
            }
            Encoding::Latin1 | Encoding::Ascii => {
                if self.encoding == Encoding::Ascii && !self.raw.is_ascii() {
                    return Err(INVALID);
                }
                self.text.extend(self.raw.iter().map(|b| char::from(*b)));
                self.raw.len()
            }
            Encoding::Utf16 { big } => {
                let units: Vec<u16> = self
                    .raw
                    .as_chunks()
                    .0
                    .iter()
                    .map(|p| if big { u16::from_be_bytes(*p) } else { u16::from_le_bytes(*p) })
                    .collect();
                let cut = usize::from(!last && units.last().is_some_and(|u| (0xd800..0xdc00).contains(u)));
                let units = &units[..units.len() - cut];
                self.text.push_str(&String::from_utf16(units).map_err(|_| INVALID)?);
                units.len() * 2
            }
        };
        self.raw.drain(..used);
        Ok(())
    }

    /// Forgets the text that was read.
    fn shrink(&mut self) {
        if self.at > 0 {
            self.text.drain(..self.at);
            self.at = 0;
        }
    }

    fn advance(&mut self, n: usize) {
        for c in self.text[self.at..self.at + n].chars() {
            if c == '\n' {
                self.line += 1;
                self.column = 0;
            } else {
                self.column += c.len_utf16() as i32;
            }
        }
        self.at += n;
    }

    /// The next event. None means that more input is necessary, or at the end that the document is complete.
    pub fn next(&mut self, last: bool) -> Result<Option<Event>, Error> {
        loop {
            if let Some(e) = self.ready.pop_front() {
                return Ok(Some(e));
            }
            let rest = &self.text[self.at..];
            if rest.is_empty() {
                return if !last || self.open.is_empty() && self.has_root && !self.in_cdata {
                    Ok(None)
                } else if self.in_cdata {
                    Err("unclosed CDATA section")
                } else {
                    Err(NO_ELEMENT)
                };
            }
            let used = if self.in_cdata {
                self.cdata(last)?
            } else if rest.starts_with('<') {
                self.markup(last)?
            } else {
                self.characters(last)?
            };
            match used {
                Some(n) => self.advance(n),
                None if last => return Err(UNCLOSED),
                None => return Ok(None),
            }
        }
    }

    fn cdata(&mut self, last: bool) -> Result<Option<usize>, Error> {
        let rest = &self.text[self.at..];
        if let Some(end) = rest.find("]]>") {
            if end > 0 {
                self.ready.push_back(Event::Text(lines(&rest[..end])?));
            }
            self.ready.push_back(Event::EndCdata);
            self.in_cdata = false;
            return Ok(Some(end + 3));
        }
        // The end can be cut.
        let keep = if last { 0 } else { rest.len() - rest.trim_end_matches([']', '\r']).len() };
        let n = rest.len() - keep;
        if n == 0 {
            return Ok(None);
        }
        self.ready.push_back(Event::Text(lines(&rest[..n])?));
        Ok(Some(n))
    }

    /// Text between markup, up to the next reference.
    fn characters(&mut self, last: bool) -> Result<Option<usize>, Error> {
        let rest = &self.text[self.at..];
        if self.open.is_empty() {
            let n = rest.find(|c| !is_space(c)).unwrap_or(rest.len());
            return match n {
                0 if self.has_root => Err("junk after document element"),
                0 if rest.starts_with('\u{feff}') && self.at == 0 => Ok(Some(3)),
                0 => Err(SYNTAX),
                n => Ok(Some(n)),
            };
        }
        if let Some(reference) = rest.strip_prefix('&') {
            let Some(end) = reference.find(';') else {
                // A reference that never ends is an error as soon as something is in it that no name has.
                let is_name = reference.chars().all(|c| is_name(c) || c == '#');
                return if is_name { Ok(None) } else { Err(INVALID) };
            };
            let name = reference[..end].to_owned();
            self.reference(&name, end + 2)?;
            return Ok(Some(end + 2));
        }
        let end = rest.find(['<', '&']);
        let n =
            end.unwrap_or_else(|| if last { rest.len() } else { rest.trim_end_matches([']', '\r']).len() });
        if n == 0 {
            return if rest.len() > 2 { Ok(Some(0)) } else { Ok(None) };
        }
        if rest[..n].contains("]]>") {
            return Err(INVALID);
        }
        self.ready.push_back(Event::Text(lines(&rest[..n])?));
        Ok(Some(n))
    }

    /// Puts the meaning of a reference in its place. `len` is how long the reference is.
    fn reference(&mut self, name: &str, len: usize) -> Result<(), Error> {
        if let Some(number) = name.strip_prefix('#') {
            self.ready.push_back(Event::Text(numbered(number)?.to_string()));
            return Ok(());
        }
        if name.is_empty() || !name.chars().all(is_name) {
            return Err(INVALID);
        }
        if let Some(text) = predefined(name) {
            self.ready.push_back(Event::Text(text.to_owned()));
            return Ok(());
        }
        match self.declared.entities.get(name).cloned() {
            Some(Entity::Text(text)) => {
                self.added += text.len() + 1;
                if self.added > MOST_ADDED {
                    return Err(LOOP);
                }
                let left = self.text.len() - self.at;
                self.active.retain(|a| a.1 < left);
                if self.active.iter().any(|a| a.0 == name) {
                    return Err(RECURSIVE);
                }
                self.active.push((name.to_owned(), left - len));
                // The text can have markup, so it is read like the rest of the document.
                self.text.insert_str(self.at + len, &text);
            }
            Some(Entity::External { public, system }) => {
                self.ready.push_back(Event::External { name: name.to_owned(), public, system });
            }
            Some(Entity::Unparsed) => return Err("reference to binary entity"),
            None if self.declared.is_partial => {}
            None => return Err("undefined entity"),
        }
        Ok(())
    }

    fn markup(&mut self, last: bool) -> Result<Option<usize>, Error> {
        let rest = &self.text[self.at..];
        let until = |from: usize, end: &str| rest.get(from..).and_then(|r| r.find(end)).map(|n| from + n);
        if rest.len() < 2 {
            return Ok(None);
        }
        if rest.starts_with("<!--") {
            let Some(end) = until(4, "--") else { return Ok(None) };
            if rest.len() < end + 3 {
                return Ok(None);
            }
            if !rest[end..].starts_with("-->") {
                return Err(INVALID);
            }
            self.ready.push_back(Event::Comment(lines(&rest[4..end])?));
            return Ok(Some(end + 3));
        }
        if rest.starts_with("<?") {
            let Some(end) = until(2, "?>") else { return Ok(None) };
            let mut c = Cursor { rest: &rest[2..end] };
            let target = c.name()?.to_owned();
            if !c.space() && !c.rest.is_empty() {
                return Err(INVALID);
            }
            if target.eq_ignore_ascii_case("xml") {
                // The entity in another file has its declaration behind the element that the Java code puts around it.
                if self.line != 1 || self.column != 0 && self.column != WRAPPER {
                    return Err("XML or text declaration not at start of entity");
                }
            } else {
                self.ready.push_back(Event::Instruction { target, data: lines(c.rest)? });
            }
            return Ok(Some(end + 2));
        }
        if rest.starts_with("<![CDATA[") {
            if self.open.is_empty() {
                return Err(if self.has_root { "junk after document element" } else { SYNTAX });
            }
            self.ready.push_back(Event::StartCdata);
            self.in_cdata = true;
            return Ok(Some(9));
        }
        if let Some(inside) = rest.strip_prefix("<!DOCTYPE") {
            let Some(end) = end_of_type(inside) else { return Ok(None) };
            if self.has_root {
                return Err(SYNTAX);
            }
            let inside = inside[..end].to_owned();
            self.document_type(&inside)?;
            return Ok(Some(end + 10));
        }
        if rest.starts_with("<!") {
            let is_cut = !last && ["<!--", "<![CDATA[", "<!DOCTYPE"].iter().any(|s| s.starts_with(rest));
            return if is_cut { Ok(None) } else { Err(INVALID) };
        }
        let Some(end) = end_of_tag(rest)? else { return Ok(None) };
        let inside = rest[1..end].to_owned();
        match inside.strip_prefix('/') {
            Some(name) => self.end_tag(name)?,
            None => self.start_tag(&inside)?,
        }
        Ok(Some(end + 1))
    }

    fn end_tag(&mut self, inside: &str) -> Result<(), Error> {
        let mut c = Cursor { rest: inside };
        let name = c.name()?;
        c.space();
        if !c.rest.is_empty() {
            return Err(INVALID);
        }
        if self.open.last().is_none_or(|o| o.name.whole != name) {
            return Err("mismatched tag");
        }
        self.close();
        Ok(())
    }

    fn close(&mut self) {
        let Some(o) = self.open.pop() else { return };
        self.ready.push_back(Event::End(o.name));
        for (prefix, _) in self.namespaces.drain(o.namespaces..).rev() {
            self.ready.push_back(Event::EndNamespace(prefix));
        }
    }

    fn start_tag(&mut self, inside: &str) -> Result<(), Error> {
        if self.open.is_empty() && self.has_root {
            return Err("junk after document element");
        }
        let (inside, is_empty) = inside.strip_suffix('/').map_or((inside, false), |i| (i, true));
        let mut c = Cursor { rest: inside };
        let name = c.name()?.to_owned();
        let mut attributes: Vec<(String, String)> = Vec::new();
        loop {
            let spaced = c.space();
            if c.rest.is_empty() {
                break;
            }
            if !spaced {
                return Err(INVALID);
            }
            let key = c.name()?;
            c.space();
            if !c.eat("=") {
                return Err(INVALID);
            }
            c.space();
            let value = self.value(c.quoted()?, 0)?;
            if attributes.iter().any(|(k, _)| k == key) {
                return Err("duplicate attribute");
            }
            attributes.push((key.to_owned(), value));
        }
        for (key, value) in self.declared.defaults.get(&name).into_iter().flatten() {
            if !attributes.iter().any(|(k, _)| k == key) {
                attributes.push((key.clone(), value.clone()));
            }
        }
        let outside = self.namespaces.len();
        if self.with_namespaces {
            let mut other = Vec::new();
            for (key, value) in attributes {
                let prefix = match key.strip_prefix("xmlns") {
                    Some("") => None,
                    Some(p) if p.starts_with(':') => Some(p[1..].to_owned()),
                    _ => {
                        other.push((key, value));
                        continue;
                    }
                };
                if prefix.is_some() && value.is_empty() {
                    return Err("must not undeclare prefix");
                }
                self.ready.push_back(Event::StartNamespace { prefix: prefix.clone(), uri: value.clone() });
                self.namespaces.push((prefix, value));
            }
            attributes = other;
        }
        let name = self.resolve(name, true)?;
        let attributes = attributes
            .into_iter()
            .map(|(k, value)| Ok(Attribute { name: self.resolve(k, false)?, value }))
            .collect::<Result<Vec<_>, Error>>()?;
        self.has_root = true;
        self.open.push(Open { name: name.clone(), namespaces: outside });
        self.ready.push_back(Event::Start(name, attributes));
        if is_empty {
            self.close();
        }
        Ok(())
    }

    /// Finds the namespace of a name. Without a prefix, only elements have one.
    fn resolve(&self, whole: String, is_element: bool) -> Result<Name, Error> {
        if !self.with_namespaces {
            return Ok(Name { whole, ..Name::default() });
        }
        let (prefix, local) = whole.split_once(':').map_or((None, &whole[..]), |(p, l)| (Some(p), l));
        let local = local.to_owned();
        let found = self.namespaces.iter().rev().find(|n| n.0.as_deref() == prefix).map(|n| n.1.clone());
        let uri = match (prefix, found) {
            (None, uri) if is_element => uri.unwrap_or_default(),
            (None, _) => String::new(),
            (Some(_), Some(uri)) => uri,
            (Some(_), None) => return Err("unbound prefix"),
        };
        Ok(Name { uri, local, whole })
    }

    /// The value of an attribute: references are replaced, and each kind of space is a blank.
    fn value(&self, text: &str, depth: usize) -> Result<String, Error> {
        if depth > 20 {
            return Err(RECURSIVE);
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(n) = rest.find(['&', '<', '\t', '\n', '\r']) {
            out.push_str(&rest[..n]);
            rest = &rest[n..];
            if let Some(r) = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix(is_space)) {
                out.push(' ');
                rest = r;
                continue;
            }
            let end = rest.strip_prefix('&').and_then(|r| r.find(';')).ok_or(INVALID)?;
            let name = &rest[1..=end];
            if let Some(number) = name.strip_prefix('#') {
                out.push(numbered(number)?);
            } else if let Some(text) = predefined(name) {
                out.push_str(text);
            } else {
                match self.declared.entities.get(name) {
                    Some(Entity::Text(t)) => out.push_str(&self.value(t, depth + 1)?),
                    Some(Entity::External { .. }) => return Err("reference to external entity in attribute"),
                    Some(Entity::Unparsed) => return Err("reference to binary entity"),
                    None => return Err("undefined entity"),
                }
            }
            if out.len() > MOST_ADDED {
                return Err(LOOP);
            }
            rest = &rest[end + 2..];
        }
        out.push_str(rest);
        if out.chars().all(is_char) || depth > 0 { Ok(out) } else { Err(INVALID) }
    }

    fn document_type(&mut self, inside: &str) -> Result<(), Error> {
        let mut c = Cursor { rest: inside };
        if !c.space() {
            return Err(INVALID);
        }
        let name = c.name()?.to_owned();
        c.space();
        let (public, system) = c.external()?.unwrap_or_default();
        c.space();
        self.declared.is_partial = system.is_some();
        self.ready.push_back(Event::StartDtd { name, public, system });
        if c.eat("[") {
            let end = c.rest.rfind(']').ok_or(INVALID)?;
            let inside = c.rest[..end].to_owned();
            self.declarations(&inside)?;
        } else if !c.rest.is_empty() {
            return Err(INVALID);
        }
        self.ready.push_back(Event::EndDtd);
        Ok(())
    }

    fn declarations(&mut self, text: &str) -> Result<(), Error> {
        let mut c = Cursor { rest: text };
        loop {
            c.space();
            let rest = c.rest;
            if rest.is_empty() {
                return Ok(());
            }
            if rest.starts_with('%') {
                // Its declarations are in another file or in a value, and Android does not read them.
                let end = rest.find(';').ok_or(INVALID)?;
                self.declared.is_partial = true;
                c.rest = &rest[end + 1..];
            } else if let Some(comment) = rest.strip_prefix("<!--") {
                let end = comment.find("-->").ok_or(UNCLOSED)?;
                self.ready.push_back(Event::Comment(lines(&comment[..end])?));
                c.rest = &comment[end + 3..];
            } else if rest.starts_with("<?") {
                let end = rest.find("?>").ok_or(UNCLOSED)?;
                let mut p = Cursor { rest: &rest[2..end] };
                let target = p.name()?.to_owned();
                p.space();
                self.ready.push_back(Event::Instruction { target, data: lines(p.rest)? });
                c.rest = &rest[end + 2..];
            } else if rest.starts_with("<!") {
                let end = end_of_declaration(rest).ok_or(UNCLOSED)?;
                self.declaration(&rest[2..end])?;
                c.rest = &rest[end + 1..];
            } else {
                return Err(SYNTAX);
            }
        }
    }

    fn declaration(&mut self, text: &str) -> Result<(), Error> {
        let mut c = Cursor { rest: text };
        let kind = c.name()?;
        c.space();
        match kind {
            "ENTITY" => {
                if c.eat("%") {
                    return Ok(());
                }
                let name = c.name()?.to_owned();
                c.space();
                let entity = match c.external()? {
                    None => Entity::Text(numbers(c.quoted()?)?),
                    Some((public, system)) => {
                        let system = system.ok_or(SYNTAX)?;
                        c.space();
                        if c.eat("NDATA") {
                            c.space();
                            let notation = c.name()?.to_owned();
                            self.ready.push_back(Event::Unparsed {
                                name: name.clone(),
                                public,
                                system,
                                notation,
                            });
                            Entity::Unparsed
                        } else {
                            Entity::External { public, system }
                        }
                    }
                };
                // The first declaration counts.
                self.declared.entities.entry(name).or_insert(entity);
            }
            "NOTATION" => {
                let name = c.name()?.to_owned();
                c.space();
                let (public, system) = c.external()?.ok_or(SYNTAX)?;
                self.ready.push_back(Event::Notation { name, public, system });
            }
            "ATTLIST" => {
                let element = c.name()?.to_owned();
                while c.space() && !c.rest.is_empty() {
                    let name = c.name()?.to_owned();
                    c.space();
                    if !c.rest.starts_with('(') {
                        c.name()?;
                        c.space();
                    }
                    if c.rest.starts_with('(') {
                        let end = c.rest.find(')').ok_or(SYNTAX)?;
                        c.rest = &c.rest[end + 1..];
                        c.space();
                    }
                    if c.eat("#REQUIRED") || c.eat("#IMPLIED") {
                        continue;
                    }
                    if c.eat("#FIXED") {
                        c.space();
                    }
                    let value = self.value(c.quoted()?, 0)?;
                    self.declared.defaults.entry(element.clone()).or_default().push((name, value));
                }
            }
            "ELEMENT" => {}
            _ => return Err(SYNTAX),
        }
        Ok(())
    }
}

fn encoding_of(name: &str) -> Result<Encoding, Error> {
    Ok(match &*name.to_ascii_uppercase() {
        "UTF-8" => Encoding::Utf8,
        "ISO-8859-1" => Encoding::Latin1,
        "US-ASCII" => Encoding::Ascii,
        // Without a mark in the text, Java means the order of the computer that ran it, which was always this one.
        "UTF-16" | "UTF-16LE" => Encoding::Utf16 { big: false },
        "UTF-16BE" => Encoding::Utf16 { big: true },
        _ => return Err("unknown encoding"),
    })
}

/// The encoding in `<?xml ... encoding="..."`, or UTF-8.
fn declared_encoding(start: &[u8]) -> Result<Encoding, Error> {
    let text: String = start.iter().map(|b| char::from(*b)).collect();
    let Some(n) = text.find("encoding").filter(|_| text.starts_with("<?xml")) else {
        return Ok(Encoding::Utf8);
    };
    let mut c = Cursor { rest: &text[n + 8..] };
    c.space();
    if !c.eat("=") {
        return Err(INVALID);
    }
    c.space();
    match encoding_of(c.quoted()?)? {
        Encoding::Utf16 { .. } => Err("encoding specified in XML declaration is incorrect"),
        e => Ok(e),
    }
}

/// Text with the ends of lines that XML wants, if all characters are allowed.
fn lines(text: &str) -> Result<String, Error> {
    if !text.chars().all(is_char) {
        return Err(INVALID);
    }
    Ok(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.to_owned() })
}

/// Replaces the numbered references in the value of an entity. Those with names wait until it is used.
fn numbers(text: &str) -> Result<String, Error> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(n) = rest.find("&#") {
        out.push_str(&rest[..n]);
        let end = rest[n..].find(';').ok_or(INVALID)? + n;
        let c = numbered(&rest[n + 2..end])?;
        // These two would be markup if they came back as themselves.
        match c {
            '&' => out.push_str("&#38;"),
            '<' => out.push_str("&#60;"),
            c => out.push(c),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The place of the `>` that ends a tag. None if it is not there yet.
fn end_of_tag(text: &str) -> Result<Option<usize>, Error> {
    let mut quote = None;
    for (i, b) in text.bytes().enumerate().skip(1) {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return Ok(Some(i)),
            (_, b'<') => return Err(INVALID),
            (Some(q), b) if q == b => quote = None,
            _ => {}
        }
    }
    Ok(None)
}

/// The place of the `>` that ends a document type, which can have declarations in brackets.
fn end_of_type(text: &str) -> Option<usize> {
    let mut at = 0;
    let mut inside = false;
    while at < text.len() {
        let rest = &text[at..];
        at += match rest.as_bytes()[0] {
            b'>' if !inside => return Some(at),
            b'[' => {
                inside = true;
                1
            }
            b']' => {
                inside = false;
                1
            }
            q @ (b'"' | b'\'') => rest[1..].find(char::from(q))? + 2,
            b'<' if rest.starts_with("<!--") => rest[4..].find("-->")? + 7,
            b'<' if rest.starts_with("<?") => rest.find("?>")? + 2,
            _ => rest.chars().next()?.len_utf8(),
        };
    }
    None
}

fn end_of_declaration(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, b) in text.bytes().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return Some(i),
            (Some(q), b) if q == b => quote = None,
            _ => {}
        }
    }
    None
}

/// Finds an attribute by a part of its name.
pub(super) fn index_of(list: &[Attribute], range: Range<usize>, f: impl Fn(&Name) -> bool) -> i32 {
    range.into_iter().find(|i| list.get(*i).is_some_and(|a| f(&a.name))).map_or(-1, |i| i as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str, step: usize) -> Result<Vec<Event>, Error> {
        let mut p = Parser::new(None, true)?;
        let mut out: Vec<Event> = Vec::new();
        let mut take = |p: &mut Parser, last| -> Result<(), Error> {
            while let Some(e) = p.next(last)? {
                // Text comes in parts of any size.
                match (out.last_mut(), &e) {
                    (Some(Event::Text(a)), Event::Text(b)) => a.push_str(b),
                    _ => out.push(e),
                }
            }
            Ok(())
        };
        for part in text.as_bytes().chunks(step) {
            p.feed_bytes(part, false)?;
            take(&mut p, false)?;
        }
        p.feed_bytes(&[], true)?;
        take(&mut p, true)?;
        Ok(out)
    }

    const TEXT: &str = "<?xml version='1.0'?>\n<!DOCTYPE a [<!ENTITY e 'x<b/>&#65;'><!ATTLIST a d CDATA \"1\">]>\
        <a xmlns='u' xmlns:p=\"v\" p:k='1 &lt;\n2'><!-- c --> t&amp;\u{e4}&e;<![CDATA[<&]]]>\r\n<?pi  data?></a>\n";

    #[test]
    fn pieces_give_the_same_events() {
        let whole = all(TEXT, 10_000).unwrap();
        for step in [1, 2, 3, 7, 50] {
            assert_eq!(all(TEXT, step).unwrap(), whole, "{step}");
        }
        let text: String =
            whole.iter().filter_map(|e| if let Event::Text(t) = e { Some(&t[..]) } else { None }).collect();
        assert_eq!(text, " t&\u{e4}xA<&]\n");
        let Some(Event::Start(name, attributes)) = whole.iter().find(|e| matches!(e, Event::Start(..)))
        else {
            panic!()
        };
        assert_eq!((&name.uri[..], &name.local[..]), ("u", "a"));
        assert_eq!((&attributes[0].name.uri[..], &attributes[0].value[..]), ("v", "1 < 2"));
        assert_eq!((&attributes[1].name.whole[..], &attributes[1].value[..]), ("d", "1"));
        assert_eq!(whole.last(), Some(&Event::EndNamespace(None)));
    }

    #[test]
    fn errors_have_the_known_texts() {
        for (text, error) in [
            ("<a><b></a>", "mismatched tag"),
            ("<a>", NO_ELEMENT),
            ("", NO_ELEMENT),
            ("<a/><b/>", "junk after document element"),
            ("<a>&x;</a>", "undefined entity"),
            ("<a b='1' b='2'/>", "duplicate attribute"),
            ("<p:a/>", "unbound prefix"),
            ("<a b=1/>", INVALID),
            ("<a", UNCLOSED),
            ("<!DOCTYPE a [<!ENTITY e '&e;&e;'>]><a>&e;</a>", RECURSIVE),
            ("<!DOCTYPE a [<!ENTITY e '&e;'>]><a b='&e;'/>", RECURSIVE),
            ("<a>&#0;</a>", "reference to invalid character number"),
        ] {
            assert_eq!(all(text, 1000), Err(error), "{text}");
        }
        for n in 0..TEXT.len() {
            if TEXT.is_char_boundary(n) {
                let _ = all(&TEXT[..n], 1000);
            }
        }
    }
}
