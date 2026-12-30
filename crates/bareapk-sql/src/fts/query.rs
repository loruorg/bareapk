//! What stands after `MATCH`.

use std::collections::BTreeMap;

use super::Fts;
use super::doclist::{Documents, Places};
use super::segment::LEVELS;
use super::tables::Tables;
use crate::error::{Error, Result};
use crate::exec::Core;

/// `NEAR` without a number.
const DEFAULT_DISTANCE: u32 = 10;

/// A word of a phrase.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Term {
    pub text: Vec<u8>,
    pub is_prefix: bool,
    /// `^`: only at the start of a column.
    pub is_first: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Phrase {
    pub terms: Vec<Term>,
    /// Only this column.
    pub column: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Query {
    /// The place in the list of phrases.
    Phrase(usize),
    And(Box<Query>, Box<Query>),
    Or(Box<Query>, Box<Query>),
    Not(Box<Query>, Box<Query>),
    /// Two sides with at most so many words between them.
    Near(Box<Query>, Box<Query>, u32),
}

pub(super) struct Parsed {
    pub phrases: Vec<Phrase>,
    /// None finds nothing.
    pub query: Option<Query>,
}

enum Piece {
    Phrase(Phrase),
    /// `-word`
    Without(Phrase),
    Or,
    Near(u32),
}

impl Fts {
    /// The words of a part of a query, with the signs around them.
    fn terms(&self, text: &str) -> Vec<Term> {
        let bytes = text.as_bytes();
        self.options
            .tokenizer
            .tokens(text)
            .into_iter()
            .map(|t| Term {
                is_prefix: bytes.get(t.end) == Some(&b'*'),
                is_first: t.start > 0 && bytes[t.start - 1] == b'^',
                text: t.text,
            })
            .collect()
    }

    fn pieces(&self, text: &str, column: Option<usize>) -> Result<Vec<Piece>> {
        let malformed = || Error::sql(format!("malformed MATCH expression: [{text}]"));
        let mut out = Vec::new();
        let mut rest = text;
        loop {
            rest = rest.trim_start();
            let Some(first) = rest.chars().next() else { return Ok(out) };
            let is_end = |s: &str| {
                s.starts_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '(' || c == ')')
                    || s.is_empty()
            };
            if let Some(more) = rest.strip_prefix("OR").filter(|m| is_end(m)) {
                out.push(Piece::Or);
                rest = more;
                continue;
            }
            if let Some(more) = rest.strip_prefix("NEAR") {
                let digits =
                    more.strip_prefix('/').map_or(0, |d| d.bytes().take_while(u8::is_ascii_digit).count());
                let after = if digits > 0 { &more[1 + digits..] } else { more };
                if is_end(after) {
                    let distance = if digits > 0 {
                        more[1..=digits].parse().unwrap_or(DEFAULT_DISTANCE)
                    } else {
                        DEFAULT_DISTANCE
                    };
                    out.push(Piece::Near(distance));
                    rest = after;
                    continue;
                }
            }
            let without =
                first == '-' && rest[1..].starts_with(|c: char| c == '"' || !c.is_ascii_whitespace());
            if without {
                rest = &rest[1..];
            }
            if let Some(more) = rest.strip_prefix('"') {
                let end = more.find('"').ok_or_else(malformed)?;
                let phrase = Phrase { terms: self.terms(&more[..end]), column };
                rest = &more[end + 1..];
                out.push(if without { Piece::Without(phrase) } else { Piece::Phrase(phrase) });
                continue;
            }
            let end = rest.find(|c: char| c.is_ascii_whitespace() || c == '"').unwrap_or(rest.len()).max(1);
            let end = (end..=rest.len()).find(|e| rest.is_char_boundary(*e)).unwrap_or(rest.len());
            let (word, more) = rest.split_at(end);
            rest = more;
            // `title:word`, if there is such a column.
            let named = word.split_once(':').and_then(|(name, word)| {
                let column = self.options.columns.iter().position(|c| c.eq_ignore_ascii_case(name))?;
                Some((column, word))
            });
            let (own, word) = named.map_or((column, word), |(c, w)| (Some(c), w));
            if named.is_some() && word.is_empty() && rest.starts_with('"') {
                let more = &rest[1..];
                let end = more.find('"').ok_or_else(malformed)?;
                out.push(Piece::Phrase(Phrase { terms: self.terms(&more[..end]), column: own }));
                rest = &more[end + 1..];
                continue;
            }
            // Signs inside of a word cut it in several words, which must all be there.
            for (i, term) in self.terms(word).into_iter().enumerate() {
                let phrase = Phrase { terms: vec![term], column: own };
                out.push(if without && i == 0 { Piece::Without(phrase) } else { Piece::Phrase(phrase) });
            }
        }
    }

    /// Reads a query. `OR` binds more than the blank between two words.
    pub(super) fn parse(&self, text: &str, column: Option<usize>) -> Result<Parsed> {
        let malformed = || Error::sql(format!("malformed MATCH expression: [{text}]"));
        let mut phrases = Vec::new();
        let mut add = |phrase: Phrase| {
            phrases.push(phrase);
            Query::Phrase(phrases.len() - 1)
        };
        let mut all: Option<Query> = None;
        let mut without: Vec<Query> = Vec::new();
        let mut open: Option<Query> = None;
        let mut joins: Option<Piece> = None;
        for piece in self.pieces(text, column)? {
            match piece {
                Piece::Or | Piece::Near(_) => {
                    if open.is_none() || joins.is_some() {
                        return Err(malformed());
                    }
                    joins = Some(piece);
                }
                Piece::Without(phrase) => {
                    if joins.is_some() {
                        return Err(malformed());
                    }
                    without.push(add(phrase));
                }
                Piece::Phrase(phrase) => {
                    if phrase.terms.is_empty() {
                        continue;
                    }
                    let own = add(phrase);
                    open = Some(match (joins.take(), open.take()) {
                        (Some(Piece::Or), Some(left)) => Query::Or(Box::new(left), Box::new(own)),
                        (Some(Piece::Near(distance)), Some(left)) => near(left, own, distance),
                        (_, left) => {
                            all = and(all, left);
                            own
                        }
                    });
                }
            }
        }
        if joins.is_some() {
            return Err(malformed());
        }
        let mut query = and(all, open);
        for phrase in without {
            query = query.map(|q| Query::Not(Box::new(q), Box::new(phrase)));
            if query.is_none() {
                return Err(malformed());
            }
        }
        Ok(Parsed { phrases, query })
    }

    /// The documents that have a phrase, with the places of its last word.
    pub(super) fn find_phrase(
        &self,
        core: &mut Core,
        tables: &Tables<'_>,
        phrase: &Phrase,
        language: i64,
    ) -> Result<Documents> {
        let mut found: Option<Documents> = None;
        for term in &phrase.terms {
            let mut own = self.find_term(core, tables, term, language)?;
            if let Some(column) = phrase.column {
                own.values_mut().for_each(|places| places.retain(|(c, _)| *c == column as u32));
            }
            if term.is_first {
                own.values_mut().for_each(|places| places.retain(|(_, place)| *place == 0));
            }
            found = Some(match found {
                None => own,
                Some(before) => follow(before, &own),
            });
        }
        let mut found = found.unwrap_or_default();
        found.retain(|_, places| !places.is_empty());
        Ok(found)
    }

    fn find_term(
        &self,
        core: &mut Core,
        tables: &Tables<'_>,
        term: &Term,
        language: i64,
    ) -> Result<Documents> {
        let first = self.first_index(language);
        if term.is_prefix {
            // An index of the right prefix has the answer as one entry.
            let len = String::from_utf8_lossy(&term.text).chars().count();
            if let Some(i) = self.options.prefixes.iter().position(|p| *p == len) {
                return tables.find(core, first + i as i64 + 1, &term.text, false);
            }
        }
        debug_assert!(first < i64::MAX / LEVELS);
        tables.find(core, first, &term.text, term.is_prefix)
    }
}

fn and(left: Option<Query>, right: Option<Query>) -> Option<Query> {
    match (left, right) {
        (Some(left), Some(right)) => Some(Query::And(Box::new(left), Box::new(right))),
        (left, right) => left.or(right),
    }
}

/// `NEAR` binds only the phrase before it, not a whole `OR`.
fn near(left: Query, right: Query, distance: u32) -> Query {
    match left {
        Query::Or(first, last) => Query::Or(first, Box::new(near(*last, right, distance))),
        left => Query::Near(Box::new(left), Box::new(right), distance),
    }
}

/// The places of a word that come directly after those of the word before it.
fn follow(before: Documents, own: &Documents) -> Documents {
    let mut out = Documents::new();
    for (document, places) in before {
        let Some(next) = own.get(&document) else { continue };
        let places: Places = next
            .iter()
            .copied()
            .filter(|(c, p)| *p > 0 && places.binary_search(&(*c, p - 1)).is_ok())
            .collect();
        if !places.is_empty() {
            out.insert(document, places);
        }
    }
    out
}

/// What the phrases of a query have found.
pub(super) struct Found<'f> {
    pub phrases: &'f [Phrase],
    pub documents: &'f mut Vec<Documents>,
}

impl Query {
    /// Whether a document fits. The places that `NEAR` does not accept are removed.
    fn fits(&self, document: i64, found: &mut Found<'_>) -> bool {
        match self {
            Query::Phrase(i) => found.documents[*i].contains_key(&document),
            Query::And(a, b) => a.fits(document, found) && b.fits(document, found),
            Query::Or(a, b) => {
                // Both sides are looked at, because places of both are shown.
                let (a, b) = (a.fits(document, found), b.fits(document, found));
                a || b
            }
            Query::Not(a, b) => a.fits(document, found) && !b.fits(document, found),
            Query::Near(a, b, distance) => {
                a.fits(document, found) && b.fits(document, found) && a.is_near(b, document, *distance, found)
            }
        }
    }

    /// The phrase at the right end of a chain of `NEAR`.
    fn last(&self) -> Option<usize> {
        match self {
            Query::Phrase(i) => Some(*i),
            Query::Near(_, b, _) => b.last(),
            _ => None,
        }
    }

    fn is_near(&self, right: &Query, document: i64, distance: u32, found: &mut Found<'_>) -> bool {
        let (Some(a), Some(b)) = (self.last(), right.last()) else { return false };
        let (left, own) =
            (found.documents[a].get(&document).cloned(), found.documents[b].get(&document).cloned());
        let (Some(left), Some(own)) = (left, own) else { return false };
        let (la, lb) = (found.phrases[a].terms.len() as u32, found.phrases[b].terms.len() as u32);
        // Places are those of the last words, so the length of the later phrase counts also.
        let fits = |x: &(u32, u32), y: &(u32, u32)| {
            x.0 == y.0 && (y.1 > x.1 && y.1 - x.1 <= distance + lb || x.1 > y.1 && x.1 - y.1 <= distance + la)
        };
        let first: Places = left.iter().copied().filter(|x| own.iter().any(|y| fits(x, y))).collect();
        let second: Places = own.iter().copied().filter(|y| left.iter().any(|x| fits(x, y))).collect();
        let is_near = !first.is_empty() && !second.is_empty();
        found.documents[a].insert(document, first);
        found.documents[b].insert(document, second);
        is_near
    }

    /// The documents that can fit.
    fn candidates(&self, found: &Found<'_>) -> BTreeMap<i64, ()> {
        match self {
            Query::Phrase(i) => found.documents[*i].keys().map(|d| (*d, ())).collect(),
            Query::And(a, b) | Query::Near(a, b, _) => {
                let (mut a, b) = (a.candidates(found), b.candidates(found));
                a.retain(|d, ()| b.contains_key(d));
                a
            }
            Query::Or(a, b) => {
                let mut a = a.candidates(found);
                a.extend(b.candidates(found));
                a
            }
            Query::Not(a, _) => a.candidates(found),
        }
    }

    /// All documents that fit, in the order of their numbers.
    pub fn run(&self, found: &mut Found<'_>) -> Vec<i64> {
        self.candidates(found).into_keys().filter(|d| self.fits(*d, found)).collect()
    }
}
