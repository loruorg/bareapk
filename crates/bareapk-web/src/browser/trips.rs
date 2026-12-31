//! A page in the browser: the documents that the embedder has ordered. The browser asks for each of them as it does for a
//! link in a page, and only links are a question for the embedder.

use std::sync::Arc;

use crate::page::Headers;
use crate::url::split_fragment;

/// What the embedder has ordered.
pub(super) enum Own {
    Url {
        headers: Headers,
    },
    /// Sends a form, for the first time or again for an entry of the history.
    Post {
        body: Arc<Vec<u8>>,
    },
    Data,
    /// An entry of the history, with its number.
    Entry(i64),
}

/// A document that came from memory.
#[derive(Clone)]
pub(super) struct Document {
    pub body: Arc<Vec<u8>>,
    pub mime: String,
    /// Its address in the history.
    pub shown: String,
}

/// Something that was sent with a request for a document.
#[derive(Clone)]
pub(super) struct Form {
    /// What the embedder has sent. The browser itself knows what a page has sent.
    pub body: Option<Arc<Vec<u8>>>,
}

pub(super) struct Trip {
    number: u64,
    url: String,
    pub own: Own,
    pub document: Option<Document>,
}

/// Orders that the browser has not begun yet, the oldest first. A new one replaces the page of an older one, but what the
/// browser tells about both comes in any mixture.
#[derive(Default)]
pub(super) struct Trips {
    waiting: Vec<Trip>,
    count: u64,
    /// The entry of the history that is loaded again or that somebody goes to.
    pub entry: Option<i64>,
}

impl Trips {
    /// Notes an order and gives its number.
    pub fn add(&mut self, url: &str, own: Own, document: Option<Document>) -> u64 {
        self.count += 1;
        self.waiting.push(Trip { number: self.count, url: url.to_owned(), own, document });
        self.count
    }

    /// The order for a request of the browser. Older ones do not come any more. The browser writes some addresses in its own
    /// way, and then it is the oldest one.
    pub fn take(&mut self, url: &str) -> Option<Trip> {
        let at = self.position(url).or((!self.waiting.is_empty()).then_some(0))?;
        self.waiting.drain(..=at).next_back()
    }

    /// The order for a document that is there, if it is one of those that need no request.
    pub fn arrived(&mut self, url: &str) -> Option<Trip> {
        if url != "about:blank" && !url.starts_with("data:") {
            return None;
        }
        let at = self.position(url).or(self.begins_with_entry().then_some(0))?;
        self.waiting.drain(..=at).next_back()
    }

    /// The page shows another entry of the history without a new document.
    pub fn moved(&mut self) {
        if self.begins_with_entry() {
            self.waiting.remove(0);
            self.entry = None;
        }
    }

    fn begins_with_entry(&self) -> bool {
        matches!(self.waiting.first(), Some(Trip { own: Own::Entry(_), .. }))
    }

    /// The browser has dealt with an order. Tells whether it is the last one.
    pub fn finish(&mut self, number: u64) -> bool {
        self.waiting.retain(|trip| trip.number > number);
        self.count == number
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    fn position(&self, url: &str) -> Option<usize> {
        let short = |url: &str| split_fragment(url).0.trim_end_matches('/').to_owned();
        let url = short(url);
        self.waiting.iter().position(|trip| short(&trip.url) == url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(name: &str) -> Own {
        Own::Url { headers: vec![(name.into(), String::new())] }
    }

    fn name(trip: Option<Trip>) -> String {
        match trip.map(|t| t.own) {
            Some(Own::Url { headers }) => headers[0].0.clone(),
            Some(_) => "other".into(),
            None => "none".into(),
        }
    }

    #[test]
    fn each_request_finds_its_order() {
        let mut trips = Trips::default();
        trips.add("https://a.test", headers("a"), None);
        let second = trips.add("https://b.test/x#part", headers("b"), None);
        // The first page is there, and that says nothing about the second.
        assert_eq!(name(trips.take("https://a.test/")), "a");
        assert_eq!(name(trips.arrived("https://a.test/")), "none");
        assert!(!trips.is_empty());
        assert_eq!(name(trips.take("https://b.test/x")), "b");
        assert_eq!(name(trips.take("https://b.test/x")), "none");
        assert!(trips.finish(second) && !trips.finish(1));
    }

    #[test]
    fn a_newer_order_ends_the_older_ones() {
        let mut trips = Trips::default();
        trips.add("https://a.test/", headers("a"), None);
        trips.add("https://b.test/", headers("b"), None);
        assert_eq!(name(trips.take("https://b.test/")), "b");
        assert!(trips.is_empty());
        trips.add("https://c.test/ü", headers("c"), None);
        assert_eq!(name(trips.take("https://c.test/%C3%BC")), "c");
        trips.add("https://d.test/", Own::Entry(4), None);
        assert_eq!(name(trips.arrived("https://d.test/")), "none");
        trips.moved();
        trips.add("about:blank", headers("empty"), None);
        assert_eq!(name(trips.arrived("about:blank")), "empty");
        assert!(trips.is_empty());
    }
}
