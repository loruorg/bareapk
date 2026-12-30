//! One page of a b-tree: its cells and the free space between them.

use super::{put_u16, put_u32, u16_at, u32_at, varint};
use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    IndexInner = 2,
    TableInner = 5,
    IndexLeaf = 10,
    TableLeaf = 13,
}

impl Kind {
    fn of(byte: u8) -> Result<Kind> {
        Ok(match byte {
            2 => Kind::IndexInner,
            5 => Kind::TableInner,
            10 => Kind::IndexLeaf,
            13 => Kind::TableLeaf,
            _ => return Err(Error::corrupt()),
        })
    }

    pub fn is_leaf(self) -> bool {
        matches!(self, Kind::IndexLeaf | Kind::TableLeaf)
    }

    pub fn is_table(self) -> bool {
        matches!(self, Kind::TableInner | Kind::TableLeaf)
    }

    pub fn head_size(self) -> usize {
        if self.is_leaf() { 8 } else { 12 }
    }
}

/// The start of a page, read once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Head {
    /// Where the b-tree part starts: 100 in page 1.
    pub base: usize,
    pub kind: Kind,
    pub count: usize,
}

/// A cell, taken apart.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    pub child: u32,
    pub rowid: i64,
    /// Bytes of the whole payload.
    pub payload: usize,
    /// Where the part in this page starts, and its size.
    pub start: usize,
    pub local: usize,
    /// The first page with the rest, or 0.
    pub overflow: u32,
    /// Where the cell starts and how long it is.
    pub at: usize,
    pub len: usize,
}

impl Cell {
    /// The space that the cell takes. A free block needs 4 bytes, so no cell takes less.
    pub fn size(&self) -> usize {
        self.len.max(4)
    }
}

pub(crate) fn base_of(number: u32) -> usize {
    if number == 1 { 100 } else { 0 }
}

impl Head {
    #[inline]
    pub fn read(page: &[u8], number: u32) -> Result<Head> {
        let base = base_of(number);
        let kind = Kind::of(page[base])?;
        let count = u16_at(page, base + 3);
        if base + kind.head_size() + count * 2 > page.len() {
            return Err(Error::corrupt());
        }
        Ok(Head { base, kind, count })
    }

    #[inline]
    fn slot(&self, index: usize) -> usize {
        self.base + self.kind.head_size() + index * 2
    }

    /// Where a cell starts.
    #[inline]
    pub fn place(&self, page: &[u8], index: usize) -> usize {
        u16_at(page, self.slot(index))
    }

    /// The child that comes after all cells.
    pub fn right(&self, page: &[u8]) -> u32 {
        u32_at(page, self.base + 8)
    }

    /// The child before a cell, or the last child.
    #[inline]
    pub fn child(&self, page: &[u8], index: usize) -> u32 {
        if index >= self.count { self.right(page) } else { u32_at(page, self.place(page, index)) }
    }

    /// The row number of a cell in a table.
    #[inline]
    pub fn rowid(&self, page: &[u8], index: usize) -> i64 {
        let mut at = self.place(page, index);
        if self.kind == Kind::TableInner {
            at += 4;
        } else {
            at += varint(page.get(at..).unwrap_or_default()).1;
        }
        varint(page.get(at..).unwrap_or_default()).0 as i64
    }

    #[inline]
    pub fn cell(&self, page: &[u8], index: usize, usable: usize) -> Result<Cell> {
        parse(page, self.place(page, index), self.kind, usable)
    }
}

/// How much of a payload stays in the page.
#[inline]
pub(crate) fn local_size(payload: usize, is_table: bool, usable: usize) -> usize {
    let most = if is_table { usable - 35 } else { (usable - 12) * 64 / 255 - 23 };
    if payload <= most {
        return payload;
    }
    let least = (usable - 12) * 32 / 255 - 23;
    let rest = least + (payload - least) % (usable - 4);
    if rest <= most { rest } else { least }
}

/// Reads a cell at a place.
#[inline]
pub(crate) fn parse(page: &[u8], at: usize, kind: Kind, usable: usize) -> Result<Cell> {
    let mut cell = Cell { child: 0, rowid: 0, payload: 0, start: at, local: 0, overflow: 0, at, len: 0 };
    let bad = Error::corrupt;
    if !kind.is_leaf() {
        cell.child = u32_at(page, cell.start);
        cell.start += 4;
    }
    if kind != Kind::TableInner {
        let (size, len) = varint(page.get(cell.start..).ok_or_else(bad)?);
        cell.payload = usize::try_from(size).ok().filter(|s| *s < 1 << 31 && len > 0).ok_or_else(bad)?;
        cell.start += len;
    }
    if kind.is_table() {
        let (rowid, len) = varint(page.get(cell.start..).ok_or_else(bad)?);
        if len == 0 {
            return Err(bad());
        }
        cell.rowid = rowid as i64;
        cell.start += len;
    }
    cell.local = local_size(cell.payload, kind.is_table(), usable);
    let mut end = cell.start + cell.local;
    if cell.local < cell.payload {
        cell.overflow = u32_at(page, end);
        end += 4;
    }
    if end > page.len() {
        return Err(bad());
    }
    cell.len = end - at;
    Ok(cell)
}

/// Makes an empty node.
pub(crate) fn clear(page: &mut [u8], base: usize, kind: Kind) {
    let usable = page.len();
    page[base..base + kind.head_size()].fill(0);
    page[base] = kind as u8;
    // 65536 is written as 0.
    put_u16(page, base + 5, usable);
}

fn content_start(page: &[u8], base: usize) -> usize {
    match u16_at(page, base + 5) {
        0 => 65536,
        n => n,
    }
}

/// Bytes that a new cell and its place can use, after a clean-up.
pub(crate) fn free_space(page: &[u8], head: &Head, usable: usize) -> Result<usize> {
    let start = content_start(page, head.base);
    let list_end = head.slot(head.count);
    let mut free = (start.min(usable)).checked_sub(list_end).ok_or_else(Error::corrupt)?;
    free += usize::from(page[head.base + 7]);
    let mut block = u16_at(page, head.base + 1);
    while block != 0 {
        if block + 4 > usable {
            return Err(Error::corrupt());
        }
        free += u16_at(page, block + 2);
        let next = u16_at(page, block);
        if next != 0 && next <= block {
            return Err(Error::corrupt());
        }
        block = next;
    }
    if free > usable { Err(Error::corrupt()) } else { Ok(free) }
}

/// Moves all cells to the end of the page, so that the free space is in one piece.
fn compact(page: &mut [u8], head: &Head, usable: usize) -> Result<()> {
    let old = page.to_vec();
    let mut end = usable;
    for i in 0..head.count {
        let cell = head.cell(&old, i, usable)?;
        let from = old.get(cell.at..cell.at + cell.len).ok_or_else(Error::corrupt)?;
        end = end
            .checked_sub(cell.size())
            .filter(|e| *e >= head.slot(head.count))
            .ok_or_else(Error::corrupt)?;
        page[end..end + cell.len].copy_from_slice(from);
        put_u16(page, head.slot(i), end);
    }
    put_u16(page, head.base + 1, 0);
    put_u16(page, head.base + 5, end);
    page[head.base + 7] = 0;
    Ok(())
}

/// Adds a cell. Gives false if there is no room.
pub(crate) fn insert(page: &mut [u8], number: u32, index: usize, cell: &[u8], usable: usize) -> Result<bool> {
    let head = Head::read(page, number)?;
    let size = cell.len().max(4);
    let gap_start = head.slot(head.count);
    let mut start = content_start(page, head.base);
    if start < gap_start || start > usable || index > head.count {
        return Err(Error::corrupt());
    }
    if start - gap_start < size + 2 {
        if free_space(page, &head, usable)? < size + 2 {
            return Ok(false);
        }
        compact(page, &head, usable)?;
        start = content_start(page, head.base);
        if start < gap_start + size + 2 {
            return Err(Error::corrupt());
        }
    }
    start -= size;
    page[start..start + cell.len()].copy_from_slice(cell);
    page[start + cell.len()..start + size].fill(0);
    let slot = head.slot(index);
    page.copy_within(slot..gap_start, slot + 2);
    put_u16(page, slot, start);
    put_u16(page, head.base + 3, head.count + 1);
    put_u16(page, head.base + 5, start);
    Ok(true)
}

/// Removes a cell. Its bytes become a free block.
pub(crate) fn remove(page: &mut [u8], number: u32, index: usize, usable: usize) -> Result<()> {
    let head = Head::read(page, number)?;
    if index >= head.count {
        return Err(Error::corrupt());
    }
    let cell = head.cell(page, index, usable)?;
    let slot = head.slot(index);
    page.copy_within(slot + 2..head.slot(head.count), slot);
    put_u16(page, head.base + 3, head.count - 1);
    if head.count == 1 {
        put_u16(page, head.base + 1, 0);
        put_u16(page, head.base + 5, usable);
        page[head.base + 7] = 0;
        return Ok(());
    }
    release(page, &head, cell.at, cell.size(), usable)
}

/// Puts a range on the list of free blocks, which is in order and has no neighbours that touch.
fn release(page: &mut [u8], head: &Head, at: usize, len: usize, usable: usize) -> Result<()> {
    let base = head.base;
    let (mut start, mut end) = (at, at + len);
    if end > usable {
        return Err(Error::corrupt());
    }
    let mut before = base + 1;
    let mut next = u16_at(page, before);
    while next != 0 && next < start {
        if next + 4 > usable || u16_at(page, next) != 0 && u16_at(page, next) <= next {
            return Err(Error::corrupt());
        }
        before = next;
        next = u16_at(page, before);
    }
    let mut lost = 0;
    if next != 0 && next <= end + 3 {
        if next < end || next + 4 > usable {
            return Err(Error::corrupt());
        }
        lost += next - end;
        end = next + u16_at(page, next + 2);
        next = u16_at(page, next);
    }
    if before != base + 1 {
        let before_end = before + u16_at(page, before + 2);
        if before_end > start {
            return Err(Error::corrupt());
        }
        if start - before_end <= 3 {
            lost += start - before_end;
            start = before;
        }
    }
    if end > usable || lost > usize::from(page[base + 7]) {
        return Err(Error::corrupt());
    }
    page[base + 7] -= lost as u8;
    if start <= content_start(page, base) {
        put_u16(page, base + 1, next);
        put_u16(page, base + 5, end);
        return Ok(());
    }
    if start != before {
        put_u16(page, before, start);
    }
    put_u16(page, start, next);
    put_u16(page, start + 2, end - start);
    Ok(())
}

/// Writes a node from its cells.
pub(crate) fn build<'a>(
    page: &mut [u8],
    base: usize,
    kind: Kind,
    cells: impl ExactSizeIterator<Item = &'a [u8]>,
    right: u32,
    usable: usize,
) -> Result<()> {
    clear(&mut page[..usable], base, kind);
    let list = base + kind.head_size();
    let count = cells.len();
    let mut end = usable;
    for (i, cell) in cells.enumerate() {
        let size = cell.len().max(4);
        end = end.checked_sub(size).filter(|e| *e >= list + count * 2).ok_or_else(Error::corrupt)?;
        page[end..end + cell.len()].copy_from_slice(cell);
        page[end + cell.len()..end + size].fill(0);
        put_u16(page, list + i * 2, end);
    }
    put_u16(page, base + 3, count);
    put_u16(page, base + 5, end);
    if !kind.is_leaf() {
        put_u32(page, base + 8, right);
    }
    Ok(())
}
