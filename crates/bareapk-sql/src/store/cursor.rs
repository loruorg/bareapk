//! Goes through a b-tree in order and finds places in it.

use std::cmp::Ordering;

use super::node::{Cell, Head, Kind};
use super::pager::{Page, Pager};
use super::record::{self, KeyOrder};
use super::u32_at;
use crate::error::{Error, Result};
use crate::value::Value;

/// No tree of a valid file is deeper.
pub(crate) const MAX_DEPTH: usize = 24;

struct Level {
    page: Page,
    head: Head,
    at: usize,
}

/// A place in a table or an index. It keeps the pages that it saw, also when they change.
pub(crate) struct Cursor {
    pub root: u32,
    levels: Vec<Level>,
    valid: bool,
    /// The edition of the pages.
    seen: u64,
    /// The payload of the current entry, if it is longer than its part in the page.
    long: Vec<u8>,
}

impl Cursor {
    pub fn new(root: u32) -> Cursor {
        Cursor { root, levels: Vec::with_capacity(4), valid: false, seen: 0, long: Vec::new() }
    }

    /// Whether the cursor is at an entry.
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// Goes to no entry, and forgets the pages.
    pub fn reset(&mut self) {
        self.valid = false;
        self.levels.clear();
    }

    fn enter(&mut self, pager: &mut Pager, number: u32) -> Result<&mut Level> {
        if self.levels.len() >= MAX_DEPTH {
            return Err(Error::corrupt());
        }
        let page = pager.page(number)?;
        let head = Head::read(&page, number)?;
        self.levels.push(Level { page, head, at: 0 });
        self.levels.last_mut().ok_or_else(Error::corrupt)
    }

    fn restart(&mut self, pager: &mut Pager) -> Result<()> {
        self.reset();
        self.seen = pager.edition;
        self.enter(pager, self.root).map(|_| ())
    }

    fn down_first(&mut self, pager: &mut Pager) -> Result<()> {
        while let Some(top) = self.levels.last_mut().filter(|l| !l.head.kind.is_leaf()) {
            let child = top.head.child(&top.page, top.at);
            self.enter(pager, child)?;
        }
        Ok(())
    }

    fn down_last(&mut self, pager: &mut Pager) -> Result<()> {
        while let Some(top) = self.levels.last_mut().filter(|l| !l.head.kind.is_leaf()) {
            let child = top.head.child(&top.page, top.at);
            let level = self.enter(pager, child)?;
            level.at = level.head.count;
        }
        if let Some(leaf) = self.levels.last_mut() {
            leaf.at = leaf.head.count.saturating_sub(1);
        }
        Ok(())
    }

    pub fn first(&mut self, pager: &mut Pager) -> Result<bool> {
        self.restart(pager)?;
        self.down_first(pager)?;
        self.settle(pager)
    }

    pub fn last(&mut self, pager: &mut Pager) -> Result<bool> {
        self.restart(pager)?;
        if let Some(top) = self.levels.last_mut() {
            top.at = top.head.count;
        }
        self.down_last(pager)?;
        self.valid = self.levels.last().is_some_and(|l| l.head.count > 0);
        Ok(self.valid)
    }

    /// If the place is after the end of a leaf, goes to the entry that follows.
    fn settle(&mut self, pager: &mut Pager) -> Result<bool> {
        self.valid = true;
        while let Some(top) = self.levels.last_mut() {
            if top.at < top.head.count {
                if top.head.kind == Kind::TableInner {
                    top.at += 1;
                    self.down_first(pager)?;
                    continue;
                }
                return Ok(true);
            }
            self.levels.pop();
        }
        self.valid = false;
        Ok(false)
    }

    #[inline]
    pub fn next(&mut self, pager: &mut Pager) -> Result<bool> {
        let Some(top) = self.levels.last_mut().filter(|_| self.valid) else { return Ok(false) };
        top.at += 1;
        if top.head.kind.is_leaf() {
            if top.at < top.head.count {
                return Ok(true);
            }
        } else {
            self.down_first(pager)?;
        }
        self.settle(pager)
    }

    pub fn previous(&mut self, pager: &mut Pager) -> Result<bool> {
        let Some(top) = self.levels.last_mut().filter(|_| self.valid) else { return Ok(false) };
        if top.head.kind == Kind::IndexInner {
            self.down_last(pager)?;
            return Ok(true);
        }
        loop {
            let Some(top) = self.levels.last_mut() else {
                self.valid = false;
                return Ok(false);
            };
            if top.at > 0 {
                top.at -= 1;
                if top.head.kind == Kind::TableInner {
                    self.down_last(pager)?;
                }
                return Ok(true);
            }
            self.levels.pop();
        }
    }

    /// Goes to the first row whose number is not below `rowid`. Gives true if it is the row itself.
    pub fn seek_row(&mut self, pager: &mut Pager, rowid: i64) -> Result<bool> {
        let near = self.levels.last_mut().filter(|l| l.head.kind == Kind::TableLeaf);
        let near = near.filter(|_| self.valid && self.seen == pager.edition);
        if let Some(leaf) = near
            && leaf.head.rowid(&leaf.page, 0) <= rowid
            && leaf.head.rowid(&leaf.page, leaf.head.count - 1) >= rowid
        {
            // Many joins go to a row that is near the last one.
            leaf.at = lower_row(&leaf.page, &leaf.head, rowid);
            return Ok(leaf.head.rowid(&leaf.page, leaf.at) == rowid);
        }
        self.restart(pager)?;
        loop {
            let Some(top) = self.levels.last_mut() else { return Err(Error::corrupt()) };
            if !top.head.kind.is_table() {
                return Err(Error::corrupt());
            }
            top.at = lower_row(&top.page, &top.head, rowid);
            if top.head.kind.is_leaf() {
                break;
            }
            let child = top.head.child(&top.page, top.at);
            self.enter(pager, child)?;
        }
        Ok(self.settle(pager)? && self.rowid() == rowid)
    }

    /// Goes to the first entry that is not before the key, or with `after` to the first one behind all that start with
    /// the key.
    pub fn seek_key(
        &mut self,
        pager: &mut Pager,
        key: &[Value],
        order: &KeyOrder,
        after: bool,
    ) -> Result<bool> {
        self.restart(pager)?;
        loop {
            let Some(top) = self.levels.last_mut() else { return Err(Error::corrupt()) };
            if top.head.kind.is_table() {
                return Err(Error::corrupt());
            }
            top.at = lower_key(pager, &top.page, &top.head, key, order, after)?.0;
            if top.head.kind.is_leaf() {
                break;
            }
            let child = top.head.child(&top.page, top.at);
            self.enter(pager, child)?;
        }
        self.settle(pager)
    }

    /// The number of the current row.
    #[inline]
    pub fn rowid(&self) -> i64 {
        self.levels.last().map_or(0, |l| l.head.rowid(&l.page, l.at))
    }

    /// The payload of the current entry, or a part from its start that has the first `columns` values.
    #[inline]
    pub fn payload(&mut self, pager: &mut Pager, columns: usize) -> Result<&[u8]> {
        let Some(top) = self.levels.last().filter(|_| self.valid) else { return Err(Error::corrupt()) };
        let cell = top.head.cell(&top.page, top.at, pager.usable)?;
        let local = &top.page[cell.start..cell.start + cell.local];
        if cell.overflow == 0 {
            // The borrow checker does not see that this return ends the borrow of `self`.
            let top = self.levels.last().ok_or_else(Error::corrupt)?;
            return Ok(&top.page[cell.start..cell.start + cell.local]);
        }
        let most = record::needed(local, columns).unwrap_or(cell.payload).min(cell.payload);
        read_long(pager, &top.page, &cell, most, &mut self.long)?;
        Ok(&self.long)
    }

    /// The size of the payload without a look at it.
    pub fn payload_len(&self, usable: usize) -> Result<usize> {
        let Some(top) = self.levels.last().filter(|_| self.valid) else { return Err(Error::corrupt()) };
        Ok(top.head.cell(&top.page, top.at, usable)?.payload)
    }

    /// Compares the current entry with a key.
    pub fn compare(&mut self, pager: &mut Pager, key: &[Value], order: &KeyOrder) -> Result<Ordering> {
        record::compare(self.payload(pager, key.len())?, key, order)
    }
}

/// Reads at least `most` bytes of a payload that goes on in other pages.
pub(crate) fn read_long(
    pager: &mut Pager,
    page: &[u8],
    cell: &Cell,
    most: usize,
    out: &mut Vec<u8>,
) -> Result<()> {
    out.clear();
    out.extend_from_slice(&page[cell.start..cell.start + cell.local]);
    let mut next = cell.overflow;
    while out.len() < most {
        let page = pager.page(next)?;
        let part = (cell.payload - out.len()).min(pager.usable - 4);
        out.extend_from_slice(&page[4..4 + part]);
        next = u32_at(&page, 0);
    }
    Ok(())
}

/// The first cell of a node whose row number is not below `rowid`.
#[inline]
pub(crate) fn lower_row(page: &[u8], head: &Head, rowid: i64) -> usize {
    let (mut low, mut high) = (0, head.count);
    // Rows are often added at the end.
    if high > 0 && head.rowid(page, high - 1) < rowid {
        return high;
    }
    while low < high {
        let middle = (low + high) / 2;
        if head.rowid(page, middle) < rowid {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// The first cell of a node that is not before a key, and whether it is equal to it.
pub(crate) fn lower_key(
    pager: &mut Pager,
    page: &[u8],
    head: &Head,
    key: &[Value],
    order: &KeyOrder,
    after: bool,
) -> Result<(usize, bool)> {
    let (mut low, mut high, mut found) = (0, head.count, false);
    let mut long = Vec::new();
    while low < high {
        let middle = (low + high) / 2;
        let cell = head.cell(page, middle, pager.usable)?;
        let mut data = &page[cell.start..cell.start + cell.local];
        if cell.overflow != 0 {
            let most = record::needed(data, key.len()).unwrap_or(cell.payload).min(cell.payload);
            if most > cell.local {
                read_long(pager, page, &cell, most, &mut long)?;
                data = &long;
            }
        }
        let result = record::compare(data, key, order)?;
        if result == Ordering::Less || after && result == Ordering::Equal {
            low = middle + 1;
        } else {
            high = middle;
            found = result == Ordering::Equal;
        }
    }
    Ok((low, found))
}

/// Number of entries in a tree.
pub(crate) fn count(pager: &mut Pager, root: u32) -> Result<i64> {
    fn add(pager: &mut Pager, number: u32, depth: usize) -> Result<i64> {
        if depth > MAX_DEPTH {
            return Err(Error::corrupt());
        }
        let page = pager.page(number)?;
        let head = Head::read(&page, number)?;
        if head.kind.is_leaf() {
            return Ok(head.count as i64);
        }
        let mut sum = if head.kind == Kind::IndexInner { head.count as i64 } else { 0 };
        for i in 0..=head.count {
            sum += add(pager, head.child(&page, i), depth + 1)?;
        }
        Ok(sum)
    }
    add(pager, root, 0)
}
