//! A page in the browser: the documents that the embedder has ordered. The browser asks for each of them as it does for a
//! link in a page, and only links are a question for the embedder.

use std::collections::VecDeque;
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
#[derive(Clone, Default)]
pub(super) struct Document {
    pub body: Arc<Vec<u8>>,
    pub mime: String,
    pub encoding: Option<String>,
    /// Its address for the embedder, if the browser has another one for it. See `memory.rs`.
    pub known: String,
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
    /// What the browser calls the orders that it has given up, the oldest first.
    over: VecDeque<String>,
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
        self.take_exactly(url)
    }

    /// The order for a document whose address the browser does not write in another way. An entry of the history has the
    /// address that the embedder knows.
    pub fn take_exactly(&mut self, url: &str) -> Option<Trip> {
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

    /// The browser has dealt with an order. `given_up` is its own name for an order without a document. Tells whether it is the
    /// last one.
    pub fn finish(&mut self, number: u64, given_up: Option<&str>) -> bool {
        /// A request that is late comes in the next moment.
        const MOST: usize = 16;
        self.waiting.retain(|trip| trip.number > number);
        if let Some(name) = given_up {
            self.over.push_back(name.to_owned());
            if self.over.len() > MOST {
                self.over.pop_front();
            }
        }
        self.count == number
    }

    /// Whether a request is from an order that the browser has given up. It can come after the news of that, and then it is no
    /// question for the embedder and says nothing about the orders that wait.
    pub fn is_over(&self, name: &str) -> bool {
        self.over.iter().any(|over| over == name)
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
        assert!(trips.finish(second, None) && !trips.finish(1, None));
    }

    #[test]
    fn a_late_request_takes_no_other_order() {
        let mut trips = Trips::default();
        let first = trips.add("https://a.test/", headers("a"), None);
        trips.add("https://b.test/", headers("b"), None);
        // The browser tells that the second one takes the place of the first, and then the request of the first one comes.
        assert!(!trips.finish(first, Some("trip of a")));
        assert!(trips.is_over("trip of a") && !trips.is_over("trip of b"));
        assert_eq!(name(trips.take("https://b.test/")), "b");
        for i in 0..40 {
            trips.finish(first, Some(&i.to_string()));
        }
        assert!(trips.is_over("39") && !trips.is_over("trip of a") && trips.over.len() == 16);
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
