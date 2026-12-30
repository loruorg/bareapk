//! Sorted lists of words in the tables of an index. New ones are small, and many small ones become a larger one.

use std::collections::BTreeMap;

use super::doclist::{self, Documents, put_varint, varint};
use super::tables::Tables;
use crate::error::{Error, Result};
use crate::exec::Core;
use crate::value::Value;

/// So many lists of one level become one of the next level.
const MERGE_COUNT: i64 = 16;
/// Levels of one index. The next index has the levels after them.
pub(super) const LEVELS: i64 = 1024;

pub(super) type Words = BTreeMap<Vec<u8>, Documents>;

/// A row of the table with all lists.
#[derive(Clone, Debug)]
struct Segment {
    level: i64,
    number: i64,
    /// The first and the last block with words, or 0 if all are in `root`.
    leaves: (i64, i64),
    root: Vec<u8>,
}

/// Takes a word and the list of its documents. Gives false when no more are wanted.
type EachWord<'e> = dyn FnMut(&[u8], &[u8]) -> Result<bool> + 'e;

fn take<'d>(data: &mut &'d [u8], len: u64) -> Result<&'d [u8]> {
    let len = usize::try_from(len).ok().filter(|l| *l <= data.len()).ok_or_else(Error::corrupt)?;
    let (own, rest) = data.split_at(len);
    *data = rest;
    Ok(own)
}

fn number(data: &mut &[u8]) -> Result<u64> {
    let (value, len) = varint(data);
    if len == 0 {
        return Err(Error::corrupt());
    }
    *data = &data[len..];
    Ok(value)
}

/// Calls `each` with the words of a block and their documents. Gives false if `each` wants no more.
fn read_leaf(mut data: &[u8], each: &mut EachWord<'_>) -> Result<bool> {
    if number(&mut data)? != 0 {
        return Err(Error::corrupt());
    }
    let mut word: Vec<u8> = Vec::new();
    let mut is_first = true;
    while !data.is_empty() {
        let prefix = if is_first { 0 } else { number(&mut data)? as usize };
        is_first = false;
        let len = number(&mut data)?;
        word.truncate(prefix);
        word.extend_from_slice(take(&mut data, len)?);
        let len = number(&mut data)?;
        let documents = take(&mut data, len)?;
        if !each(&word, documents)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The child of a node that can have a word.
fn child_for(mut data: &[u8], word: &[u8]) -> Result<i64> {
    number(&mut data)?;
    let mut child = number(&mut data)? as i64;
    let mut own: Vec<u8> = Vec::new();
    let mut is_first = true;
    while !data.is_empty() {
        let prefix = if is_first { 0 } else { number(&mut data)? as usize };
        is_first = false;
        let len = number(&mut data)?;
        own.truncate(prefix);
        own.extend_from_slice(take(&mut data, len)?);
        if own.as_slice() > word {
            break;
        }
        child += 1;
    }
    Ok(child)
}

impl Tables<'_> {
    /// The lists of some levels, the newest first.
    fn segments(&self, core: &mut Core, levels: std::ops::Range<i64>) -> Result<Vec<Segment>> {
        let sql = format!(
            "SELECT level, idx, start_block, leaves_end_block, root FROM {} WHERE level >= ? AND level < ? \
             ORDER BY level, idx DESC",
            self.name("_segdir")
        );
        let rows = core.internal(&sql, &[Value::Int(levels.start), Value::Int(levels.end)])?;
        Ok(rows
            .into_iter()
            .map(|r| Segment {
                level: r[0].to_int(),
                number: r[1].to_int(),
                leaves: (r[2].to_int(), r[3].to_int()),
                root: r[4].to_text().bytes().to_vec(),
            })
            .collect())
    }

    fn block(&self, core: &mut Core, id: i64) -> Result<Vec<u8>> {
        let row = self.row(core, "_segments", id)?.ok_or_else(Error::corrupt)?;
        Ok(row[1].to_text().bytes().to_vec())
    }

    /// Goes through the words of a list from a word on.
    fn words_from(
        &self,
        core: &mut Core,
        segment: &Segment,
        from: &[u8],
        each: &mut EachWord<'_>,
    ) -> Result<()> {
        if segment.leaves.0 == 0 {
            return read_leaf(&segment.root, each).map(|_| ());
        }
        let mut node = segment.root.clone();
        let mut first = segment.leaves.0;
        while varint(&node).0 > 0 {
            let height = varint(&node).0;
            let child = child_for(&node, from)?;
            if height == 1 {
                first = child;
                break;
            }
            node = self.block(core, child)?;
        }
        for id in first..=segment.leaves.1 {
            let block = self.block(core, id)?;
            if !read_leaf(&block, each)? {
                break;
            }
        }
        Ok(())
    }

    /// The documents of a word, or of all words that start with it.
    pub fn find(&self, core: &mut Core, index: i64, word: &[u8], is_prefix: bool) -> Result<Documents> {
        let mut out = Documents::new();
        for segment in self.segments(core, index * LEVELS..(index + 1) * LEVELS)? {
            // Of two entries for one document the newer list wins, but in one list all words with the prefix count.
            let mut own = Documents::new();
            self.words_from(core, &segment, word, &mut |found, documents| {
                if found < word {
                    return Ok(true);
                }
                if found == word || is_prefix && found.starts_with(word) {
                    let mut more = Documents::new();
                    doclist::read(documents, self.descending, &mut more)?;
                    for (document, places) in more {
                        own.entry(document).or_default().extend(places);
                    }
                    return Ok(is_prefix);
                }
                Ok(false)
            })?;
            for (document, mut places) in own {
                places.sort_unstable();
                out.entry(document).or_insert(places);
            }
        }
        out.retain(|_, places| !places.is_empty());
        Ok(out)
    }

    /// All words of some levels.
    pub fn all_words(&self, core: &mut Core, levels: std::ops::Range<i64>) -> Result<Words> {
        let mut out = Words::new();
        for segment in self.segments(core, levels)? {
            self.words_from(core, &segment, b"", &mut |word, documents| {
                doclist::read(documents, self.descending, out.entry(word.to_vec()).or_default())
                    .map(|()| true)
            })?;
        }
        Ok(out)
    }

    fn remove_segments(&self, core: &mut Core, levels: std::ops::Range<i64>) -> Result<()> {
        for segment in self.segments(core, levels.clone())? {
            if segment.leaves.0 != 0 {
                let sql =
                    format!("SELECT end_block FROM {} WHERE level = ? AND idx = ?", self.name("_segdir"));
                let end = core.internal(&sql, &[Value::Int(segment.level), Value::Int(segment.number)])?;
                let end = end.first().map_or(segment.leaves.1, |r| r[0].to_int()).max(segment.leaves.1);
                let sql = format!("DELETE FROM {} WHERE blockid BETWEEN ? AND ?", self.name("_segments"));
                core.internal(&sql, &[Value::Int(segment.leaves.0), Value::Int(end)])?;
            }
        }
        let sql = format!("DELETE FROM {} WHERE level >= ? AND level < ?", self.name("_segdir"));
        core.internal(&sql, &[Value::Int(levels.start), Value::Int(levels.end)]).map(|_| ())
    }

    /// The number of the next list of a level. A full level becomes one list of the next level.
    fn next_number(&self, core: &mut Core, level: i64) -> Result<i64> {
        let sql = format!("SELECT coalesce(max(idx) + 1, 0) FROM {} WHERE level = ?", self.name("_segdir"));
        let next = core.internal(&sql, &[Value::Int(level)])?[0][0].to_int();
        if next < MERGE_COUNT {
            return Ok(next);
        }
        let mut words = self.all_words(core, level..level + 1)?;
        let end = (level / LEVELS + 1) * LEVELS;
        if self.segments(core, level + 1..end)?.is_empty() {
            forget_deleted(&mut words);
        }
        self.remove_segments(core, level..level + 1)?;
        self.write_words(core, level + 1, &words)?;
        Ok(0)
    }

    /// Makes one list of all lists of an index.
    pub fn optimize(&self, core: &mut Core, index: i64) -> Result<()> {
        let levels = index * LEVELS..(index + 1) * LEVELS;
        let all = self.segments(core, levels.clone())?;
        if all.len() < 2 {
            return Ok(());
        }
        let last = all.iter().map(|s| s.level).max().unwrap_or(levels.start);
        let mut words = self.all_words(core, levels.clone())?;
        forget_deleted(&mut words);
        self.remove_segments(core, levels)?;
        self.write_words(core, last, &words)
    }

    /// Writes words as a new list of a level.
    pub fn write_words(&self, core: &mut Core, level: i64, words: &Words) -> Result<()> {
        if words.is_empty() {
            return Ok(());
        }
        let most = core.dbs[self.db].pager.usable - 35;
        let mut leaves: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let (mut leaf, mut first, mut last): (Vec<u8>, Vec<u8>, Vec<u8>) = (vec![0], Vec::new(), Vec::new());
        let mut total = 0;
        for (word, documents) in words {
            let documents = doclist::write(documents, self.descending);
            let prefix = word.iter().zip(&last).take_while(|(a, b)| a == b).count();
            if leaf.len() > 1 && leaf.len() + word.len() - prefix + documents.len() + 15 > most {
                total += leaf.len();
                leaves.push((std::mem::replace(&mut leaf, vec![0]), std::mem::take(&mut first)));
                // The nodes above need only what tells the two words apart.
                first = word[..word.len().min(prefix + 1)].to_vec();
            }
            if leaf.len() == 1 {
                put_varint(&mut leaf, word.len() as u64);
                leaf.extend_from_slice(word);
            } else {
                put_varint(&mut leaf, prefix as u64);
                put_varint(&mut leaf, (word.len() - prefix) as u64);
                leaf.extend_from_slice(&word[prefix..]);
            }
            put_varint(&mut leaf, documents.len() as u64);
            leaf.extend_from_slice(&documents);
            last.clone_from(word);
        }
        total += leaf.len();
        let number = self.next_number(core, level)?;
        let mut row = [level, number, 0, 0].map(Value::Int).to_vec();
        if leaves.is_empty() && leaf.len() <= most {
            row.extend([format!("0 {total}").into(), Value::blob(&leaf)]);
        } else {
            leaves.push((leaf, first));
            let (first_leaf, last_leaf, last_block, root) = self.write_tree(core, leaves, most)?;
            (row[2], row[3]) = (Value::Int(first_leaf), Value::Int(last_leaf));
            row.extend([format!("{last_block} {total}").into(), Value::Blob(root.into())]);
        }
        let sql = format!("INSERT INTO {} VALUES (?, ?, ?, ?, ?, ?)", self.name("_segdir"));
        core.internal(&sql, &row).map(|_| ())
    }

    /// Writes blocks and the nodes above them. Gives the first and the last block with words, the last of all blocks and
    /// the root.
    fn write_tree(
        &self,
        core: &mut Core,
        leaves: Vec<(Vec<u8>, Vec<u8>)>,
        most: usize,
    ) -> Result<(i64, i64, i64, Vec<u8>)> {
        let sql = format!("SELECT coalesce(max(blockid), 0) + 1 FROM {}", self.name("_segments"));
        let first = core.internal(&sql, &[])?[0][0].to_int();
        let (mut next, count) = (first, leaves.len() as i64);
        let mut nodes = leaves;
        let mut height = 1;
        loop {
            let start = next;
            // Each node of the next level has the numbers of some nodes, which follow each other.
            let mut above: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            let mut last: Vec<u8> = Vec::new();
            for (i, (block, word)) in nodes.into_iter().enumerate() {
                let id = start + i as i64;
                self.put(core, "_segments", id, vec![Value::Int(id), Value::Blob(block.into())])?;
                next = id + 1;
                let begins = above.last().is_none_or(|(node, _)| node.len() + word.len() + 10 > most);
                if begins {
                    let mut node = Vec::new();
                    put_varint(&mut node, height);
                    put_varint(&mut node, id as u64);
                    above.push((node, word));
                    last.clear();
                    continue;
                }
                let Some((node, _)) = above.last_mut() else { continue };
                let prefix = word.iter().zip(&last).take_while(|(a, b)| a == b).count();
                if !last.is_empty() {
                    put_varint(node, prefix as u64);
                }
                let prefix = if last.is_empty() { 0 } else { prefix };
                put_varint(node, (word.len() - prefix) as u64);
                node.extend_from_slice(&word[prefix..]);
                last = word;
            }
            if above.len() == 1 {
                return Ok((first, first + count - 1, next - 1, above.remove(0).0));
            }
            nodes = above;
            height += 1;
        }
    }
}

/// Removes the marks of deleted documents, when no older list has them.
fn forget_deleted(words: &mut Words) {
    words.retain(|_, documents| {
        documents.retain(|_, places| !places.is_empty());
        !documents.is_empty()
    });
}
