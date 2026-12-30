//! Adds documents to an index and removes them.

use super::doclist::{Places, put_varint, varint};
use super::segment::{LEVELS, Words};
use super::tables::Tables;
use super::{Fts, Options};
use crate::error::Result;
use crate::exec::Core;
use crate::value::Value;
use crate::virt::Pending;

/// How many documents and words an index has: documents, words of each column, and bytes.
pub(super) type Totals = Vec<i64>;

/// The words of the documents that a transaction has changed. They become one list at its end.
pub(super) struct Changes {
    pub db: usize,
    pub options: std::sync::Arc<Options>,
    /// For each index its words. The first index has whole words.
    pub words: std::collections::BTreeMap<i64, Words>,
    size: usize,
}

/// More bytes than these are written before the end of the transaction.
const MAX_SIZE: usize = 16 << 20;

impl Pending for Changes {
    fn write(&mut self, core: &mut Core) -> Result<()> {
        let options = self.options.clone();
        let tables = Tables::new(core, self.db, &options);
        for (index, words) in std::mem::take(&mut self.words) {
            tables.write_words(core, index * LEVELS, &words)?;
        }
        self.size = 0;
        Ok(())
    }

    fn any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A document cut into words.
struct Document {
    /// The words with their places.
    words: std::collections::BTreeMap<Vec<u8>, Places>,
    /// The number of words of each column.
    counts: Vec<i64>,
    bytes: i64,
}

fn numbers(data: &[u8], count: usize) -> Vec<i64> {
    let mut rest = data;
    (0..count)
        .map(|_| {
            let (value, len) = varint(rest);
            rest = &rest[len..];
            value as i64
        })
        .collect()
}

fn blob(numbers: &[i64]) -> Value {
    let mut out = Vec::new();
    numbers.iter().for_each(|n| put_varint(&mut out, *n as u64));
    Value::Blob(out.into())
}

impl Fts {
    fn cut(&self, texts: &[Value]) -> Document {
        let count = self.options.columns.len();
        let mut out = Document { words: Default::default(), counts: vec![0; count], bytes: 0 };
        for (column, value) in texts.iter().take(count).enumerate() {
            if self.options.not_indexed.contains(&column) || value.is_null() {
                continue;
            }
            let text = value.to_text();
            out.bytes += text.len() as i64;
            for (place, token) in self.options.tokenizer.tokens(&text.text()).into_iter().enumerate() {
                out.words.entry(token.text).or_default().push((column as u32, place as u32));
                out.counts[column] += 1;
            }
        }
        out
    }

    /// The number of the first index for a language.
    pub(super) fn first_index(&self, language: i64) -> i64 {
        language * (self.options.prefixes.len() as i64 + 1)
    }

    fn change_words(
        &self,
        core: &mut Core,
        db: usize,
        rowid: i64,
        document: Document,
        language: i64,
        removes: bool,
    ) -> Result<()> {
        let key = (db, crate::schema::lower(&self.options.name));
        let mut pending = core.pending.remove(&key).unwrap_or_else(|| {
            Box::new(Changes { db, options: self.options.clone(), words: Default::default(), size: 0 })
        });
        let first = self.first_index(language);
        if let Some(changes) = pending.any().downcast_mut::<Changes>() {
            let mut add = |index: i64, word: Vec<u8>, places: Places| {
                changes.size += word.len() + places.len() * 8 + 32;
                let own = changes
                    .words
                    .entry(index)
                    .or_default()
                    .entry(word)
                    .or_default()
                    .entry(rowid)
                    .or_default();
                if removes {
                    own.clear();
                } else {
                    own.extend(places);
                    own.sort_unstable();
                }
            };
            for (word, places) in document.words {
                let text = String::from_utf8_lossy(&word).into_owned();
                for (i, len) in self.options.prefixes.iter().enumerate() {
                    if let Some((end, last)) = text.char_indices().nth(len - 1) {
                        let start = text.as_bytes()[..end + last.len_utf8()].to_vec();
                        add(first + i as i64 + 1, start, places.clone());
                    }
                }
                add(first, word, places);
            }
            if changes.size > MAX_SIZE {
                changes.write(core)?;
            }
        }
        core.pending.insert(key, pending);
        Ok(())
    }

    /// Writes what the transaction has kept until now, so that a search finds it.
    pub(super) fn flush(&self, core: &mut Core, db: usize) -> Result<()> {
        if let Some(mut pending) = core.pending.remove(&(db, crate::schema::lower(&self.options.name))) {
            pending.write(core)?;
        }
        Ok(())
    }

    pub(super) fn totals(&self, core: &mut Core, tables: &Tables<'_>) -> Result<Totals> {
        let count = self.options.columns.len() + 2;
        if !self.options.is_fts4 {
            return Ok(vec![0; count]);
        }
        let row = tables.row(core, "_stat", 0)?;
        Ok(row.map_or_else(|| vec![0; count], |r| numbers(r[1].to_text().bytes(), count)))
    }

    /// The number of words in each column of a document.
    pub(super) fn sizes(&self, core: &mut Core, tables: &Tables<'_>, rowid: i64) -> Result<Vec<i64>> {
        let row = tables.row(core, "_docsize", rowid)?;
        let count = self.options.columns.len();
        Ok(row.map_or_else(|| vec![0; count], |r| numbers(r[1].to_text().bytes(), count)))
    }

    fn count(&self, core: &mut Core, tables: &Tables<'_>, document: &Document, by: i64) -> Result<()> {
        if !self.options.is_fts4 {
            return Ok(());
        }
        let mut totals = self.totals(core, tables)?;
        let changes = document.counts.iter().chain(std::iter::once(&document.bytes));
        totals[0] += by;
        for (total, change) in totals[1..].iter_mut().zip(changes) {
            *total = (*total + by * change).max(0);
        }
        tables.put(core, "_stat", 0, vec![Value::Int(0), blob(&totals)])
    }

    /// Adds the words of a document. `texts` has the language at its end.
    pub(super) fn add(&self, core: &mut Core, db: usize, rowid: i64, texts: &[Value]) -> Result<()> {
        let options = self.options.clone();
        let tables = Tables::new(core, db, &options);
        let document = self.cut(texts);
        if self.options.has_sizes {
            tables.put(core, "_docsize", rowid, vec![Value::Int(rowid), blob(&document.counts)])?;
        }
        self.count(core, &tables, &document, 1)?;
        let language = texts.last().map_or(0, Value::to_int);
        self.change_words(core, db, rowid, document, language, false)
    }

    /// Removes the words of a document.
    pub(super) fn remove(&self, core: &mut Core, db: usize, rowid: i64, texts: &[Value]) -> Result<()> {
        let options = self.options.clone();
        let tables = Tables::new(core, db, &options);
        let document = self.cut(texts);
        if self.options.has_sizes {
            tables.remove(core, "_docsize", rowid)?;
        }
        self.count(core, &tables, &document, -1)?;
        let language = texts.last().map_or(0, Value::to_int);
        self.change_words(core, db, rowid, document, language, true)
    }
}
