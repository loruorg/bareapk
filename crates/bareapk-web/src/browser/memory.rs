//! Documents from memory that have no address. A browser shows them without an origin, and a page without an origin has no event
//! for the links that lead out of it: the browser would start programs of the computer for them. So each of these documents has
//! an address that only the browser knows, and the embedder hears the usual one.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use super::page::{Core, Place, can_navigate};
use super::requests::{fail, from_memory, fulfill, is_shown};
use super::trips::{Document, Own};
use crate::page::{Headers, LoadError, Request};
use crate::url::{read_data, split_fragment};

const START: &str = "http://page-";
const HOST: &str = ".memory.invalid";
/// The browser makes the title of a picture from this.
const NAME: &str = "data";
/// The usual address of a document that nobody knows any more.
pub(super) const BLANK: &str = "about:blank";

/// Whether an address is one of these, or inside of one. Nothing else has such a name.
pub(super) fn is_nameless(url: &str) -> bool {
    let host = url.strip_prefix(START).and_then(|rest| rest.split('/').next());
    host.is_some_and(|host| host.ends_with(HOST))
}

/// A message for a tool, which is JSON, with the usual addresses in the place of these. `known` gives the one of a document.
pub(super) fn with_usual<'a>(text: &'a str, known: impl Fn(&str) -> String) -> Cow<'a, str> {
    /// What a browser calls the origin of a page that has none.
    const NO_ORIGIN: &str = "://";
    let (mut out, mut rest) = (String::new(), text);
    while let Some(start) = rest.find(START) {
        let digits = start + START.len();
        let host = digits + rest[digits..].bytes().take_while(u8::is_ascii_digit).count();
        let end = host + HOST.len();
        if !rest[host..].starts_with(HOST) {
            out += &rest[..host];
            rest = &rest[host..];
            continue;
        }
        out += &rest[..start];
        let document = rest[end..].strip_prefix('/').and_then(|path| path.strip_prefix(NAME));
        if let Some(after) = document {
            let url = serde_json::Value::from(known(&rest[start..end + 1 + NAME.len()])).to_string();
            out += &url[1..url.len() - 1];
            rest = after;
        } else {
            out += NO_ORIGIN;
            rest = &rest[end..];
        }
    }
    if out.is_empty() {
        return rest.into();
    }
    out += rest;
    out.into()
}

/// The documents of one page, the oldest first.
#[derive(Default)]
pub(super) struct Memory(VecDeque<(String, Document)>);

impl Memory {
    /// Keeps a document and gives its address.
    pub fn add(&mut self, document: Document) -> String {
        /// The history of a browser has no more entries.
        const MOST: usize = 50;
        // No two pages share an origin.
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let url = format!("{START}{}{HOST}/{NAME}", COUNT.fetch_add(1, Ordering::Relaxed));
        if self.0.len() >= MOST {
            self.0.pop_front();
        }
        self.0.push_back((url.clone(), document));
        url
    }

    pub fn get(&self, url: &str) -> Option<&Document> {
        let (url, _) = split_fragment(url);
        self.0.iter().find(|(own, _)| own == url).map(|(_, document)| document)
    }

    /// An address as the embedder knows it.
    pub fn known<'a>(&self, url: &'a str) -> Cow<'a, str> {
        if !is_nameless(url) {
            return url.into();
        }
        let known = self.get(url).map_or(BLANK, |document| &document.known);
        match split_fragment(url) {
            (_, Some(fragment)) => format!("{known}#{fragment}").into(),
            _ => known.to_owned().into(),
        }
    }
}

impl Core {
    pub(super) fn load_data(&self, place: &Place, document: Document, base: Option<String>) {
        if let Some(base) = base.filter(|b| can_navigate(b)) {
            return self.navigate(place, &base, Own::Data, Some(document));
        }
        if is_shown(&document.mime) {
            return self.show_nameless(place, document, None);
        }
        // The browser makes a download of it.
        let body = BASE64_STANDARD.encode(&*document.body);
        let url = format!("data:{};base64,{body}", document.mime);
        self.navigate(place, &url, Own::Url { headers: Vec::new() }, None);
    }

    /// Goes to an address that has the document in it.
    pub(super) fn load_from_address(&self, place: &Place, url: &str, headers: Headers) {
        let url = as_written(url);
        let (known, fragment) = split_fragment(&url);
        let read = read_data(known).map(|(head, body)| {
            let mut parts = head.split(';').map(str::trim);
            let mime = parts.next().unwrap_or_default().to_ascii_lowercase();
            let encoding = parts.find_map(|part| {
                let (name, value) = part.split_once('=')?;
                name.eq_ignore_ascii_case("charset").then(|| value.trim_matches('"').to_owned())
            });
            Document { body: Arc::new(body), mime, encoding, known: known.into(), shown: known.into() }
        });
        match read.filter(|document| is_shown(&document.mime)) {
            Some(document) => self.show_nameless(place, document, fragment),
            None => self.navigate(place, &url, Own::Url { headers }, None),
        }
    }

    fn show_nameless(&self, place: &Place, document: Document, fragment: Option<&str>) {
        let mut url = self.state.lock().memory.add(document.clone());
        if let Some(fragment) = fragment {
            url = format!("{url}#{fragment}");
        }
        self.navigate(place, &url, Own::Data, Some(document));
    }

    /// An address of the browser as the embedder knows it.
    pub(super) fn known(&self, url: &str) -> String {
        self.state.lock().memory.known(url).into_owned()
    }

    /// The browser asks for a document without an address. A page can only load it again: everything else in it that is
    /// relative leads nowhere, and nobody hears of it.
    pub(super) fn nameless_asked(&self, place: &Place, id: &str, request: &Request) {
        if !request.is_document {
            return fail(place, id, LoadError::Blocked);
        }
        let document = {
            let mut state = self.state.lock();
            let document = state.memory.get(&request.url).filter(|_| request.is_main_frame).cloned();
            if document.is_some() {
                state.trips.take_exactly(&request.url);
                state.leave_error();
                state.form = None;
                state.arriving.clone_from(&document);
            }
            document
        };
        let Some(document) = document else { return fail(place, id, LoadError::Aborted) };
        let mut response = from_memory(&document);
        // No server hears of the address.
        response.headers.push(("Referrer-Policy".into(), "no-referrer".into()));
        fulfill(place, id, &response);
    }
}

/// An address in the spelling of a browser.
fn as_written(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for byte in url.trim().bytes() {
        match byte {
            b'\t' | b'\n' | b'\r' => {}
            b' '..=b'~' => out.push(byte.into()),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(known: &str) -> Document {
        Document { known: known.into(), ..Document::default() }
    }

    #[test]
    fn a_tool_hears_the_usual_address() {
        let known = |url: &str| {
            if url == "http://page-7.memory.invalid/data" { "data:,\"a\"" } else { "?" }.to_owned()
        };
        let usual = |text| with_usual(text, known).into_owned();
        assert_eq!(
            usual(r#"{"url":"http://page-7.memory.invalid/data#b","origin":"http://page-7.memory.invalid"}"#),
            r##"{"url":"data:,\"a\"#b","origin":"://"}"##
        );
        for other in ["", "{}", "http://page-7.test/ http://page-", "http://page-7.memory.inval"] {
            assert_eq!(usual(other), other);
        }
    }

    #[test]
    fn addresses_are_written_as_in_a_browser() {
        assert_eq!(as_written(" data:text/html,<p>a\n b\u{fc}</p> "), "data:text/html,<p>a b%C3%BC</p>");
    }

    #[test]
    fn only_the_browser_knows_the_address() {
        let mut memory = Memory::default();
        let (first, second) = (memory.add(document("about:blank")), memory.add(document("data:text/html,x")));
        assert!(is_nameless(&first) && is_nameless(&format!("{second}part.png")) && first != second);
        for other in ["http://page-1.test/", "https://a.test/?http://page-1.memory.invalid/", "about:blank"] {
            assert!(!is_nameless(other) && memory.known(other) == other);
        }
        assert_eq!(memory.known(&first), "about:blank");
        assert_eq!(memory.known(&format!("{second}#end")), "data:text/html,x#end");
        assert!(
            memory.get(&format!("{second}#end")).is_some() && memory.get(&format!("{second}x")).is_none()
        );
        // The address of a document that is gone stays hidden.
        for _ in 0..50 {
            memory.add(document("about:blank"));
        }
        assert!(memory.get(&second).is_none());
        assert_eq!(memory.known(&second), "about:blank");
    }
}
