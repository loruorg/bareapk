//! Changes b-trees: adds and removes entries and keeps the pages well filled.

use std::ops::Range;

use super::alloc::{allocate, free};
use super::cursor::{MAX_DEPTH, lower_key, lower_row, read_long};
use super::node::{self, Cell, Head, Kind, base_of};
use super::pager::{Note, Page, Pager};
use super::record::{self, KeyOrder};
use super::{put_u32, put_varint, u32_at};
use crate::error::{Error, Result};
use crate::value::Value;

/// A page on the way from the root, and the place in it.
#[derive(Clone, Copy, Debug)]
struct Step {
    page: u32,
    at: usize,
}

type Path = Vec<Step>;

/// Makes an empty tree and gives its first page.
pub(crate) fn create(pager: &mut Pager, is_table: bool) -> Result<u32> {
    let number = super::vacuum::allocate_root(pager)?;
    let usable = pager.usable;
    node::clear(
        &mut pager.page_mut(number)?[..usable],
        0,
        if is_table { Kind::TableLeaf } else { Kind::IndexLeaf },
    );
    pager.note(number, Note::ROOT);
    Ok(number)
}

fn find_row(pager: &mut Pager, root: u32, rowid: i64) -> Result<(Path, bool)> {
    let mut path = Path::with_capacity(6);
    let mut number = root;
    loop {
        let page = pager.page(number)?;
        let head = Head::read(&page, number)?;
        if !head.kind.is_table() || path.len() > MAX_DEPTH {
            return Err(Error::corrupt());
        }
        let at = lower_row(&page, &head, rowid);
        path.push(Step { page: number, at });
        if head.kind.is_leaf() {
            return Ok((path, at < head.count && head.rowid(&page, at) == rowid));
        }
        number = head.child(&page, at);
    }
}

fn find_key(pager: &mut Pager, root: u32, key: &[Value], order: &KeyOrder) -> Result<(Path, bool)> {
    let mut path = Path::with_capacity(6);
    let mut number = root;
    loop {
        let page = pager.page(number)?;
        let head = Head::read(&page, number)?;
        if head.kind.is_table() || path.len() > MAX_DEPTH {
            return Err(Error::corrupt());
        }
        let (at, found) = lower_key(pager, &page, &head, key, order, false)?;
        path.push(Step { page: number, at });
        if head.kind.is_leaf() || found {
            return Ok((path, found));
        }
        number = head.child(&page, at);
    }
}

/// Writes a payload as a leaf cell. What does not fit goes to pages of its own.
fn make_cell(pager: &mut Pager, rowid: Option<i64>, payload: &[u8]) -> Result<Vec<u8>> {
    let local = node::local_size(payload.len(), rowid.is_some(), pager.usable);
    let mut cell = Vec::with_capacity(local + 22);
    put_varint(&mut cell, payload.len() as u64);
    if let Some(rowid) = rowid {
        put_varint(&mut cell, rowid as u64);
    }
    cell.extend_from_slice(&payload[..local]);
    if local < payload.len() {
        let parts: Vec<&[u8]> = payload[local..].chunks(pager.usable - 4).collect();
        let pages = parts.iter().map(|_| allocate(pager)).collect::<Result<Vec<u32>>>()?;
        for (i, part) in parts.iter().enumerate() {
            let page = pager.page_mut(pages[i])?;
            put_u32(page, 0, pages.get(i + 1).copied().unwrap_or(0));
            page[4..4 + part.len()].copy_from_slice(part);
            if i > 0 {
                pager.note(pages[i], Note::after(pages[i - 1]));
            }
        }
        cell.extend(pages[0].to_be_bytes());
    }
    Ok(cell)
}

/// Gives back the pages with the rest of a payload.
fn free_long(pager: &mut Pager, cell: &Cell) -> Result<()> {
    if cell.overflow == 0 {
        return Ok(());
    }
    let mut next = cell.overflow;
    for _ in 0..(cell.payload - cell.local).div_ceil(pager.usable - 4) {
        let number = next;
        next = u32_at(&pager.page(number)?, 0);
        free(pager, number)?;
    }
    Ok(())
}

/// Adds a row, or changes the one that has its number.
pub(crate) fn insert_row(pager: &mut Pager, root: u32, rowid: i64, payload: &[u8]) -> Result<()> {
    let (path, found) = find_row(pager, root, rowid)?;
    if found {
        let step = path[path.len() - 1];
        let page = pager.page(step.page)?;
        let head = Head::read(&page, step.page)?;
        let old = head.cell(&page, step.at, pager.usable)?;
        drop(page);
        if old.overflow == 0 && old.payload == payload.len() {
            pager.page_mut(step.page)?[old.start..old.start + old.local].copy_from_slice(payload);
            return Ok(());
        }
        free_long(pager, &old)?;
        let usable = pager.usable;
        node::remove(pager.page_mut(step.page)?, step.page, step.at, usable)?;
    }
    let cell = make_cell(pager, Some(rowid), payload)?;
    place(pager, path, &cell)
}

/// Adds an entry to an index. `key` has the values of the record that count for the order.
pub(crate) fn insert_key(
    pager: &mut Pager,
    root: u32,
    record: &[u8],
    key: &[Value],
    order: &KeyOrder,
) -> Result<()> {
    let (mut path, found) = find_key(pager, root, key, order)?;
    if found {
        remove_found(pager, root, path, order)?;
        path = find_key(pager, root, key, order)?.0;
    }
    let cell = make_cell(pager, None, record)?;
    place(pager, path, &cell)
}

/// Removes a row. Gives false if there is none.
pub(crate) fn delete_row(pager: &mut Pager, root: u32, rowid: i64) -> Result<bool> {
    let (path, found) = find_row(pager, root, rowid)?;
    if found {
        remove_found(pager, root, path, &KeyOrder::default())?;
    }
    Ok(found)
}

/// Removes an entry of an index. Gives false if there is none.
pub(crate) fn delete_key(pager: &mut Pager, root: u32, key: &[Value], order: &KeyOrder) -> Result<bool> {
    let (path, found) = find_key(pager, root, key, order)?;
    if found {
        remove_found(pager, root, path, order)?;
    }
    Ok(found)
}

fn remove_found(pager: &mut Pager, root: u32, mut path: Path, order: &KeyOrder) -> Result<()> {
    let usable = pager.usable;
    let step = path[path.len() - 1];
    let page = pager.page(step.page)?;
    let head = Head::read(&page, step.page)?;
    let cell = head.cell(&page, step.at, usable)?;
    free_long(pager, &cell)?;
    if head.kind.is_leaf() {
        drop(page);
        node::remove(pager.page_mut(step.page)?, step.page, step.at, usable)?;
        pager.note(step.page, Note::NODE);
        return refill(pager, path);
    }
    // The entry divides two children. The one before it, which is in a leaf, takes its place.
    let mut number = cell.child;
    let (leaf, leaf_head) = loop {
        let page = pager.page(number)?;
        let head = Head::read(&page, number)?;
        if head.kind.is_leaf() {
            break (page, head);
        }
        number = head.right(&page);
    };
    if leaf_head.count == 0 {
        return Err(Error::corrupt());
    }
    let last = leaf_head.cell(&leaf, leaf_head.count - 1, usable)?;
    let mut new = cell.child.to_be_bytes().to_vec();
    new.extend_from_slice(&leaf[last.at..last.at + last.len]);
    let mut payload = Vec::new();
    read_long(pager, &leaf, &last, last.payload, &mut payload)?;
    let mut key = record::decode(&payload, order.encoding)?;
    key.truncate(order.parts.len().max(1));
    drop((page, leaf));
    node::remove(pager.page_mut(number)?, number, leaf_head.count - 1, usable)?;
    pager.note(number, Note::NODE);
    let inner = pager.page_mut(step.page)?;
    node::remove(inner, step.page, step.at, usable)?;
    place(pager, path, &new)?;
    // The pages between may be others now.
    path = find_key(pager, root, &key, order)?.0;
    let mut number = {
        let step = path[path.len() - 1];
        let page = pager.page(step.page)?;
        let head = Head::read(&page, step.page)?;
        if head.kind.is_leaf() {
            return refill(pager, path);
        }
        head.child(&page, step.at)
    };
    loop {
        let page = pager.page(number)?;
        let head = Head::read(&page, number)?;
        path.push(Step { page: number, at: head.count });
        if head.kind.is_leaf() || path.len() > MAX_DEPTH {
            return refill(pager, path);
        }
        number = head.right(&page);
    }
}

/// Joins a page with its neighbours if little is left in it.
fn refill(pager: &mut Pager, path: Path) -> Result<()> {
    if path.len() == 1 {
        return Ok(());
    }
    let number = path[path.len() - 1].page;
    let page = pager.page(number)?;
    let head = Head::read(&page, number)?;
    if head.count > 0 && node::free_space(&page, &head, pager.usable)? * 3 <= pager.usable * 2 {
        return Ok(());
    }
    let content = Content::read(page, number, pager.usable)?;
    settle(pager, path, content)
}

/// Puts a cell at the end of a path.
fn place(pager: &mut Pager, path: Path, cell: &[u8]) -> Result<()> {
    let step = path[path.len() - 1];
    let usable = pager.usable;
    pager.note(step.page, Note::NODE);
    if node::insert(pager.page_mut(step.page)?, step.page, step.at, cell, usable)? {
        return Ok(());
    }
    let page = pager.page(step.page)?;
    let head = Head::read(&page, step.page)?;
    if head.kind.is_leaf() && step.at == head.count && head.count > 1 && path.len() > 1 {
        return append(pager, path, page, &head, cell);
    }
    let mut content = Content::read(page, step.page, usable)?;
    let piece = content.own(cell);
    content.cells.insert(step.at, piece);
    settle(pager, path, content)
}

/// Starts a new leaf with a cell that belongs behind all of a full one. That one stays full, so entries that come in their
/// order fill the pages, and no other cell moves.
fn append(pager: &mut Pager, mut path: Path, leaf: Page, head: &Head, cell: &[u8]) -> Result<()> {
    let usable = pager.usable;
    let new = allocate(pager)?;
    node::build(pager.page_mut(new)?, 0, head.kind, [cell].into_iter(), 0, usable)?;
    pager.note(new, Note::NODE);
    let number = path.pop().map_or(0, |step| step.page);
    let mut divider = number.to_be_bytes().to_vec();
    let last = head.cell(&leaf, head.count - 1, usable)?;
    if head.kind.is_table() {
        put_varint(&mut divider, last.rowid as u64);
    } else {
        // The entry between two leaves of an index is in none of them.
        divider.extend_from_slice(&leaf[last.at..last.at + last.len]);
        drop(leaf);
        node::remove(pager.page_mut(number)?, number, head.count - 1, usable)?;
    }
    let Some(step) = path.last().copied() else { return Err(Error::corrupt()) };
    // What led to the full leaf leads to the new one, and the divider in front of it to the full one.
    let page = pager.page_mut(step.page)?;
    let parent = Head::read(page, step.page)?;
    let at = if step.at < parent.count { parent.place(page, step.at) } else { base_of(step.page) + 8 };
    put_u32(page, at, new);
    place(pager, path, &divider)
}

/// A cell in one of the sources of a [`Content`].
#[derive(Clone, Copy)]
struct Piece {
    source: usize,
    start: usize,
    len: usize,
}

/// What a node should have in it. It can be more than fits in a page.
struct Content {
    kind: Kind,
    /// Cells that are in no page. Source 0.
    owned: Vec<u8>,
    pages: Vec<Page>,
    cells: Vec<Piece>,
    right: u32,
}

impl Content {
    fn empty(kind: Kind) -> Content {
        Content { kind, owned: Vec::new(), pages: Vec::new(), cells: Vec::new(), right: 0 }
    }

    fn read(page: Page, number: u32, usable: usize) -> Result<Content> {
        let head = Head::read(&page, number)?;
        let mut content = Content::empty(head.kind);
        content.cells.reserve(head.count + 1);
        for i in 0..head.count {
            let cell = head.cell(&page, i, usable)?;
            content.cells.push(Piece { source: 1, start: cell.at, len: cell.len });
        }
        if !head.kind.is_leaf() {
            content.right = head.right(&page);
        }
        content.pages.push(page);
        Ok(content)
    }

    fn own(&mut self, bytes: &[u8]) -> Piece {
        let start = self.owned.len();
        self.owned.extend_from_slice(bytes);
        Piece { source: 0, start, len: bytes.len() }
    }

    fn bytes(&self, piece: Piece) -> &[u8] {
        let source = if piece.source == 0 { &self.owned[..] } else { &self.pages[piece.source - 1][..] };
        &source[piece.start..piece.start + piece.len]
    }

    fn size(&self) -> usize {
        self.kind.head_size() + self.cells.iter().map(|c| c.len.max(4) + 2).sum::<usize>()
    }

    /// Adds the cells of the node that comes next.
    fn join(&mut self, other: Content) {
        let (bytes, pages) = (self.owned.len(), self.pages.len());
        self.owned.extend(other.owned);
        self.pages.extend(other.pages);
        self.cells.extend(other.cells.into_iter().map(|c| match c.source {
            0 => Piece { start: c.start + bytes, ..c },
            n => Piece { source: n + pages, ..c },
        }));
        self.right = other.right;
    }

    fn write(&self, pager: &mut Pager, number: u32, cells: Range<usize>, right: u32) -> Result<()> {
        let usable = pager.usable;
        let cells = self.cells[cells].iter().map(|c| self.bytes(*c));
        node::build(pager.page_mut(number)?, base_of(number), self.kind, cells, right, usable)?;
        pager.note(number, Note::NODE);
        Ok(())
    }
}

/// Writes a node, and changes its neighbours and the nodes above it until all of them fit and none is too empty.
fn settle(pager: &mut Pager, mut path: Path, mut content: Content) -> Result<()> {
    let usable = pager.usable;
    loop {
        let number = path[path.len() - 1].page;
        let size = content.size();
        if path.len() == 1 {
            let room = usable - base_of(number);
            if size <= room {
                if !content.kind.is_leaf() && content.cells.is_empty() {
                    let child = Content::read(pager.page(content.right)?, content.right, usable)?;
                    if child.size() <= room {
                        free(pager, content.right)?;
                        content = child;
                        continue;
                    }
                }
                return content.write(pager, number, 0..content.cells.len(), content.right);
            }
            // The first page of a tree keeps its number, so its content moves down.
            let child = allocate(pager)?;
            let kind = if content.kind.is_table() { Kind::TableInner } else { Kind::IndexInner };
            Content::empty(kind).write(pager, number, 0..0, child)?;
            path[0].at = 0;
            path.push(Step { page: child, at: 0 });
        } else if size <= usable && size * 3 >= usable && !content.cells.is_empty() {
            return content.write(pager, number, 0..content.cells.len(), content.right);
        }
        content = spread(pager, &path, content)?;
        path.pop();
    }
}

/// Spreads the cells of a node and its neighbours over as many pages as they need. Gives the new content of the parent.
fn spread(pager: &mut Pager, path: &Path, content: Content) -> Result<Content> {
    let usable = pager.usable;
    let parent_step = path[path.len() - 2];
    let mut parent = Content::read(pager.page(parent_step.page)?, parent_step.page, usable)?;
    let own = parent_step.at.min(parent.cells.len());
    let width = (parent.cells.len() + 1).min(3);
    let first = own.saturating_sub(1).min(parent.cells.len() + 1 - width);
    let last = first + width - 1;
    let kind = content.kind;
    let keeps_dividers = kind != Kind::TableLeaf;

    let mut all = Content::empty(kind);
    let mut numbers = Vec::with_capacity(width + 2);
    let mut given = Some(content);
    for i in first..=last {
        let number = match parent.cells.get(i) {
            Some(cell) => u32_at(parent.bytes(*cell), 0),
            None => parent.right,
        };
        numbers.push(number);
        let part = match given.take_if(|_| i == own) {
            Some(content) => content,
            None => Content::read(pager.page(number)?, number, usable)?,
        };
        if part.kind != kind {
            return Err(Error::corrupt());
        }
        all.join(part);
        if i < last && keeps_dividers {
            let divider = parent.bytes(parent.cells[i]);
            let piece = if kind.is_leaf() {
                all.own(&divider[4..])
            } else {
                let mut bytes = all.right.to_be_bytes().to_vec();
                bytes.extend_from_slice(&divider[4..]);
                all.own(&bytes)
            };
            all.cells.push(piece);
        }
    }

    let ends = divide(&all, usable - kind.head_size())?;
    while numbers.len() < ends.len() {
        numbers.push(allocate(pager)?);
    }
    for number in numbers.split_off(ends.len()) {
        free(pager, number)?;
    }
    numbers.sort_unstable();
    let mut dividers = Vec::with_capacity(ends.len());
    let mut start = 0;
    for (i, end) in ends.iter().copied().enumerate() {
        let number = numbers[i];
        let is_last = i + 1 == ends.len();
        let mut right = 0;
        if !kind.is_leaf() {
            right = if is_last { all.right } else { u32_at(all.bytes(all.cells[end]), 0) };
        }
        all.write(pager, number, start..end, right)?;
        if !is_last {
            let mut divider = number.to_be_bytes().to_vec();
            if keeps_dividers {
                let cell = all.bytes(all.cells[end]);
                divider.extend_from_slice(if kind.is_leaf() { cell } else { &cell[4..] });
            } else {
                let cell = node::parse(all.bytes(all.cells[end - 1]), 0, kind, usable)?;
                put_varint(&mut divider, cell.rowid as u64);
            }
            dividers.push(parent.own(&divider));
        }
        start = if keeps_dividers { end + 1 } else { end };
    }
    let end_page = numbers[numbers.len() - 1];
    if last < parent.cells.len() {
        let mut cell = parent.bytes(parent.cells[last]).to_vec();
        put_u32(&mut cell, 0, end_page);
        parent.cells[last] = parent.own(&cell);
    } else {
        parent.right = end_page;
    }
    parent.cells.splice(first..last, dividers);
    Ok(parent)
}

/// Finds how many cells each page gets. The numbers are the ends of the ranges. In all trees but tables the cell at an
/// end goes to the parent. A tenth of the pages stays free, because full neighbours would have to be divided again after a few
/// more entries.
fn divide(all: &Content, room: usize) -> Result<Vec<usize>> {
    let limit = room - room / 10;
    let size = |i: usize| all.cells[i].len.max(4) + 2;
    let is_leaf_data = all.kind == Kind::TableLeaf;
    let (mut ends, mut sizes) = (Vec::with_capacity(5), Vec::with_capacity(5));
    let mut sum = 0;
    for i in 0..all.cells.len() {
        // A cell can be larger than the limit, but no cell is larger than a page.
        if sum > 0 && sum + size(i) > limit {
            ends.push(i);
            sizes.push(sum);
            sum = if is_leaf_data { size(i) } else { 0 };
        } else {
            sum += size(i);
        }
    }
    ends.push(all.cells.len());
    sizes.push(sum);
    // The last page can be almost empty now. Cells move to the right until neighbours are about equal.
    for i in (1..ends.len()).rev() {
        while ends[i - 1] > 0 {
            let leaves = ends[i - 1] - 1;
            let comes = if is_leaf_data { leaves } else { leaves + 1 };
            let (left, right) = (sizes[i - 1] - size(leaves), sizes[i] + size(comes));
            if sizes[i] > 0 && right > left {
                break;
            }
            (sizes[i - 1], sizes[i], ends[i - 1]) = (left, right, leaves);
        }
        if ends[i - 1] == 0 || sizes[i] > room {
            return Err(Error::corrupt());
        }
    }
    Ok(ends)
}

/// Removes all entries and keeps the first page.
pub(crate) fn clear(pager: &mut Pager, root: u32) -> Result<()> {
    let page = pager.page(root)?;
    let head = Head::read(&page, root)?;
    empty(pager, root, 0)?;
    let usable = pager.usable;
    let kind = if head.kind.is_table() { Kind::TableLeaf } else { Kind::IndexLeaf };
    node::clear(&mut pager.page_mut(root)?[..usable], base_of(root), kind);
    pager.note(root, Note::ROOT);
    Ok(())
}

fn empty(pager: &mut Pager, number: u32, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::corrupt());
    }
    let page = pager.page(number)?;
    let head = Head::read(&page, number)?;
    for i in 0..head.count {
        let cell = head.cell(&page, i, pager.usable)?;
        free_long(pager, &cell)?;
        if !head.kind.is_leaf() {
            empty(pager, cell.child, depth + 1)?;
            free(pager, cell.child)?;
        }
    }
    if !head.kind.is_leaf() {
        empty(pager, head.right(&page), depth + 1)?;
        free(pager, head.right(&page))?;
    }
    Ok(())
}

/// Copies a tree to another database. Gives its first page there.
pub(crate) fn copy(from: &mut Pager, root: u32, to: &mut Pager) -> Result<u32> {
    let mut cursor = super::cursor::Cursor::new(root);
    let page = from.page(root)?;
    let is_table = Head::read(&page, root)?.kind.is_table();
    let new = create(to, is_table)?;
    let mut valid = cursor.first(from)?;
    // The entries are in order already, so each one goes to the end.
    let mut path: Path = vec![Step { page: new, at: 0 }];
    while valid {
        let rowid = is_table.then(|| cursor.rowid());
        let cell = make_cell(to, rowid, cursor.payload(from, usize::MAX)?)?;
        path = last_place(to, new, path)?;
        place(to, path.clone(), &cell)?;
        valid = cursor.next(from)?;
    }
    Ok(new)
}

/// The path to the end of a tree.
fn last_place(pager: &mut Pager, root: u32, mut path: Path) -> Result<Path> {
    path.clear();
    let mut number = root;
    loop {
        let page = pager.page(number)?;
        let head = Head::read(&page, number)?;
        path.push(Step { page: number, at: head.count });
        if head.kind.is_leaf() || path.len() > MAX_DEPTH {
            return Ok(path);
        }
        number = head.right(&page);
    }
}
