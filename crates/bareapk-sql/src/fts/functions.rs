//! `snippet`, `offsets`, `matchinfo` and `optimize`.

use super::doclist::Places;
use super::tables::Tables;
use super::{Fts, Match};
use crate::error::{Error, Result};
use crate::exec::Core;
use crate::func::{Context, Functions};
use crate::value::Value;

/// A snippet has no more parts.
const MAX_PARTS: usize = 4;
/// A part has no more words, because each has a bit in a number.
const MAX_WORDS: i64 = 64;

/// A part of a text for a snippet.
#[derive(Clone, Copy, Debug, Default)]
struct Part {
    column: usize,
    /// The number of its first word.
    start: usize,
    /// The phrases in it, one bit for each.
    covered: u64,
    /// The words that belong to a phrase.
    marks: u64,
}

fn no_match(name: &str) -> Error {
    Error::sql(format!("illegal first argument to {name}"))
}

/// Runs a function with the document at which the search is.
fn with_match<T>(
    core: &mut Core,
    value: &Value,
    name: &str,
    inner: impl FnOnce(&mut Core, &Match) -> Result<T>,
) -> Result<Option<T>> {
    let Value::Blob(handle) = value else {
        return if value.is_null() { Ok(None) } else { Err(no_match(name)) };
    };
    let handle: [u8; 8] = handle.bytes().try_into().map_err(|_| no_match(name))?;
    let handle = u64::from_le_bytes(handle) as usize;
    let own = core.matches.get_mut(handle).and_then(Option::take).ok_or_else(|| no_match(name))?;
    let result = own.downcast_ref::<Match>().map(|m| inner(core, m));
    core.matches[handle] = Some(own);
    result.transpose()
}

impl Match {
    /// The numbers of the last words of a phrase in a column.
    fn places(&self, phrase: usize, column: usize) -> Vec<usize> {
        let all: Option<&Places> = self.documents[phrase].get(&self.rowid);
        all.into_iter().flatten().filter(|(c, _)| *c as usize == column).map(|(_, p)| *p as usize).collect()
    }

    /// The part with so many words that has the most of the phrases that are missing until now.
    fn best_part(&self, words: usize, column: usize, covered: u64, seen: &mut u64) -> (Part, i64) {
        let places: Vec<Vec<usize>> = (0..self.phrases.len()).map(|p| self.places(p, column)).collect();
        for (i, _) in places.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
            *seen |= 1 << (i % 64);
        }
        let mut best = (Part { column, ..Part::default() }, -1);
        let mut ends: Vec<usize> = places.iter().flatten().copied().filter(|p| *p >= words).collect();
        ends.sort_unstable();
        ends.dedup();
        for start in std::iter::once(0).chain(ends.into_iter().map(|e| e + 1 - words)) {
            let (mut score, mut own, mut marks) = (0, 0u64, 0u64);
            for (i, places) in places.iter().enumerate() {
                let bit = 1u64 << (i % 64);
                for place in places.iter().filter(|p| (start..start + words).contains(p)) {
                    score += if (own | covered) & bit != 0 { 1 } else { 1000 };
                    own |= bit;
                    for back in 0..self.phrases[i].terms.len().min(words) {
                        marks |= (1u64 << (place - start)) >> back;
                    }
                }
            }
            if score > best.1 {
                best = (Part { column, start, covered: own, marks }, score);
            }
        }
        best
    }

    fn snippet(&self, open: &str, close: &str, dots: &str, column: i64, count: i64) -> String {
        let count = count.clamp(-MAX_WORDS, MAX_WORDS);
        let mut parts: Vec<Part> = Vec::new();
        let mut words = 0;
        for total in 1..=MAX_PARTS {
            words = if count >= 0 { (count as usize).div_ceil(total) } else { count.unsigned_abs() as usize };
            let (mut covered, mut seen) = (0u64, 0u64);
            parts.clear();
            for _ in 0..total {
                let (mut best, mut score) = (Part::default(), -1);
                for own in 0..self.options.columns.len() {
                    if column >= 0 && own as i64 != column {
                        continue;
                    }
                    let (part, points) = self.best_part(words, own, covered, &mut seen);
                    if points > score {
                        (best, score) = (part, points);
                    }
                }
                covered |= best.covered;
                parts.push(best);
            }
            if seen == covered {
                break;
            }
        }
        let mut out = String::new();
        let last = parts.len() - 1;
        for (i, part) in parts.into_iter().enumerate() {
            self.write_part(part, i, i == last, words, (open, close, dots), &mut out);
        }
        out
    }

    fn write_part(
        &self,
        mut part: Part,
        number: usize,
        is_last: bool,
        words: usize,
        (open, close, dots): (&str, &str, &str),
        out: &mut String,
    ) {
        let value = &self.texts[part.column];
        if value.is_null() {
            return;
        }
        let text = value.to_text().text().into_owned();
        let tokens = self.options.tokenizer.tokens(&text);
        if part.marks != 0 && words > 0 {
            // The marked words should be in the middle.
            let left = part.marks.trailing_zeros() as i64;
            let right = words as i64 - 1 - (63 - i64::from(part.marks.leading_zeros()));
            let wanted = (left - right) / 2;
            if wanted > 0 {
                let after = tokens.len().saturating_sub(part.start);
                let shift = (after as i64 - words as i64).clamp(0, wanted) as usize;
                part.start += shift;
                part.marks >>= shift;
            }
        }
        let mut end = None;
        for (i, token) in tokens.iter().enumerate().skip(part.start) {
            match end {
                None if part.start > 0 || number > 0 => out.push_str(dots),
                None => out.push_str(&text[..token.start]),
                Some(_) if i >= part.start + words => {
                    if is_last {
                        out.push_str(dots);
                    }
                    return;
                }
                Some(end) => out.push_str(&text[end..token.start]),
            }
            let is_marked = part.marks & 1 << (i - part.start) != 0;
            if is_marked {
                out.push_str(open);
            }
            out.push_str(&text[token.start..token.end]);
            if is_marked {
                out.push_str(close);
            }
            end = Some(token.end);
        }
        if let Some(end) = end {
            out.push_str(&text[end..]);
        }
    }

    fn offsets(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        for column in 0..self.options.columns.len() {
            let mut hits: Vec<(usize, usize)> = Vec::new();
            let mut first = 0;
            for (i, phrase) in self.phrases.iter().enumerate() {
                let len = phrase.terms.len();
                for place in self.places(i, column) {
                    hits.extend((0..len).map(|t| (place + 1 + t - len, first + t)));
                }
                first += len;
            }
            if hits.is_empty() || self.texts[column].is_null() {
                continue;
            }
            hits.sort_unstable();
            let tokens = self.options.tokenizer.tokens(&self.texts[column].to_text().text());
            for (place, term) in hits {
                if let Some(token) = tokens.get(place) {
                    out.push(format!("{column} {term} {} {}", token.start, token.end - token.start));
                }
            }
        }
        out.join(" ")
    }

    fn info(&self, core: &mut Core, format: &str) -> Result<Vec<u32>> {
        let fts = Fts { options: self.options.clone() };
        let tables = Tables::new(core, self.db, &self.options);
        let (phrases, columns) = (self.phrases.len(), self.options.columns.len());
        let totals = fts.totals(core, &tables)?;
        let mut out: Vec<u32> = Vec::new();
        for letter in format.chars() {
            let needs_totals = matches!(letter, 'n' | 'a') && !self.options.is_fts4;
            let needs_sizes = letter == 'l' && !self.options.has_sizes;
            if needs_totals || needs_sizes {
                return Err(Error::sql(format!("unrecognized matchinfo request: {letter}")));
            }
            match letter {
                'p' => out.push(phrases as u32),
                'c' => out.push(columns as u32),
                'n' => out.push(totals[0] as u32),
                'a' => {
                    let documents = totals[0].max(1);
                    out.extend(totals[1..=columns].iter().map(|t| ((t + documents / 2) / documents) as u32));
                }
                'l' => out.extend(fts.sizes(core, &tables, self.rowid)?.iter().map(|s| *s as u32)),
                's' => out.extend((0..columns).map(|c| self.longest_run(c))),
                'x' => {
                    for phrase in 0..phrases {
                        for column in 0..columns {
                            let count =
                                |p: &Places| p.iter().filter(|(c, _)| *c as usize == column).count() as u32;
                            let all = self.documents[phrase].values().map(count);
                            out.push(self.places(phrase, column).len() as u32);
                            out.push(all.clone().sum());
                            out.push(all.filter(|n| *n > 0).count() as u32);
                        }
                    }
                }
                'y' => {
                    for phrase in 0..phrases {
                        out.extend((0..columns).map(|c| self.places(phrase, c).len() as u32));
                    }
                }
                'b' => {
                    let width = columns.div_ceil(32);
                    for phrase in 0..phrases {
                        let mut bits = vec![0u32; width];
                        for column in (0..columns).filter(|c| !self.places(phrase, *c).is_empty()) {
                            bits[column / 32] |= 1 << (column % 32);
                        }
                        out.extend(bits);
                    }
                }
                _ => return Err(Error::sql(format!("unrecognized matchinfo request: {letter}"))),
            }
        }
        Ok(out)
    }

    /// How many phrases of the query follow each other in a column in the same way.
    fn longest_run(&self, column: usize) -> u32 {
        let all: Vec<Vec<usize>> = (0..self.phrases.len()).map(|p| self.places(p, column)).collect();
        let mut best = 0;
        for first in 0..all.len() {
            for start in &all[first] {
                let (mut place, mut run) = (*start, 1);
                for (next, places) in all.iter().enumerate().skip(first + 1) {
                    place += self.phrases[next].terms.len();
                    if !places.contains(&place) {
                        break;
                    }
                    run += 1;
                }
                best = best.max(run);
            }
        }
        best
    }
}

fn text(args: &[Value], i: usize, default: &str) -> String {
    args.get(i)
        .filter(|a| !a.is_null())
        .map_or_else(|| default.to_owned(), |a| a.to_text().text().into_owned())
}

pub(crate) fn register(f: &mut Functions) {
    f.scalar("snippet", (1, 6), |c: &mut Context<'_>, a| {
        let (open, close, dots) = (text(a, 1, "<b>"), text(a, 2, "</b>"), text(a, 3, "<b>...</b>"));
        let (column, count) = (a.get(4).map_or(-1, Value::to_int), a.get(5).map_or(-15, Value::to_int));
        if count == 0 {
            return Ok("".into());
        }
        let result =
            with_match(c.core, &a[0], "snippet", |_, m| Ok(m.snippet(&open, &close, &dots, column, count)))?;
        Ok(result.unwrap_or_default().into())
    });
    f.scalar("offsets", (1, 1), |c, a| {
        Ok(with_match(c.core, &a[0], "offsets", |_, m| Ok(m.offsets()))?.unwrap_or_default().into())
    });
    f.scalar("matchinfo", (1, 2), |c, a| {
        let format = text(a, 1, "pcx");
        let numbers =
            with_match(c.core, &a[0], "matchinfo", |core, m| m.info(core, &format))?.unwrap_or_default();
        // The numbers are as C has them in memory, and all of Android is little-endian.
        Ok(Value::Blob(numbers.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>().into()))
    });
    f.scalar("match", (2, 2), |_, _| {
        Err(Error::sql("unable to use function MATCH in the requested context"))
    });
    f.scalar("regexp", (2, 2), |_, _| Err(Error::sql("no such function: REGEXP")));
    f.make_volatile(&["snippet", "offsets", "matchinfo", "match"]);
}
