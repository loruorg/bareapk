//! Databases that shrink by themselves. A map in the file says what each page is and which page points to it, so that a
//! page can move.

use std::collections::BTreeSet;

use super::alloc;
use super::node::Head;
use super::pager::{Note, Pager, header};
use super::{btree, put_u32, u32_at};
use crate::error::{Error, Result};

/// What a page is.
mod kind {
    pub const ROOT: u8 = 1;
    pub const FREE: u8 = 2;
    /// The first page with the rest of a payload. A node points to it.
    pub const FIRST_REST: u8 = 3;
    /// The next one. The page before points to it.
    pub const NEXT_REST: u8 = 4;
    pub const NODE: u8 = 5;
}

/// The page of the map that has the entry for a page.
fn map_page(pager: &Pager, number: u32) -> u32 {
    if number < 2 {
        return 0;
    }
    let group = (pager.usable / 5) as u32 + 1;
    let page = (number - 2) / group * group + 2;
    if page == pager.lock_page() { page + 1 } else { page }
}

/// Whether a page is a part of the map.
pub(crate) fn is_map(pager: &Pager, number: u32) -> bool {
    pager.auto_vacuum > 0 && number > 1 && map_page(pager, number) == number
}

fn has_no_content(pager: &Pager, number: u32) -> bool {
    number == pager.lock_page() || is_map(pager, number)
}

fn entry(pager: &mut Pager, number: u32) -> Result<(u8, u32)> {
    let map = map_page(pager, number);
    let at = (number - map).checked_sub(1).ok_or_else(Error::corrupt)? as usize * 5;
    let page = pager.page(map)?;
    Ok((page[at], u32_at(&page, at + 1)))
}

fn put(pager: &mut Pager, number: u32, kind: u8, parent: u32) -> Result<()> {
    if entry(pager, number)? == (kind, parent) {
        return Ok(());
    }
    let map = map_page(pager, number);
    let at = (number - map - 1) as usize * 5;
    let page = pager.page_mut(map)?;
    page[at] = kind;
    put_u32(page, at + 1, parent);
    Ok(())
}

/// Sets the entry of a page, now and also when the notes of the transaction are written.
fn set(pager: &mut Pager, number: u32, kind: u8, parent: u32) -> Result<()> {
    pager.note(number, Note { own: Some((kind, parent)), ..Note::default() });
    put(pager, number, kind, parent)
}

/// The pages to which a node points, with what they are.
fn targets(pager: &mut Pager, number: u32) -> Result<Vec<(u32, u8)>> {
    let page = pager.page(number)?;
    let head = Head::read(&page, number)?;
    let mut out = Vec::new();
    for i in 0..head.count {
        let cell = head.cell(&page, i, pager.usable)?;
        if cell.overflow != 0 {
            out.push((cell.overflow, kind::FIRST_REST));
        }
        if !head.kind.is_leaf() {
            out.push((cell.child, kind::NODE));
        }
    }
    if !head.kind.is_leaf() {
        out.push((head.right(&page), kind::NODE));
    }
    Ok(out)
}

impl Note {
    /// A node with new content.
    pub const NODE: Note = Note { own: None, is_node: true, is_new: false };
    /// The first page of a tree.
    pub const ROOT: Note = Note { own: Some((kind::ROOT, 0)), is_node: true, is_new: false };
    pub const FREE: Note = Note { own: Some((kind::FREE, 0)), is_node: false, is_new: true };
    /// A page that got a new use. What it was does not count.
    pub const TAKEN: Note = Note { own: None, is_node: false, is_new: true };

    /// A part of a payload that comes after another page.
    pub fn after(number: u32) -> Note {
        Note { own: Some((kind::NEXT_REST, number)), ..Note::default() }
    }
}

/// Writes what the transaction has noted into the map.
fn write_notes(pager: &mut Pager) -> Result<()> {
    let notes = pager.all_notes();
    for (number, note) in &notes {
        if let Some((kind, parent)) = note.own {
            put(pager, *number, kind, parent)?;
        }
    }
    for (number, _) in notes.iter().filter(|(_, note)| note.is_node) {
        for (target, kind) in targets(pager, *number)? {
            put(pager, target, kind, *number)?;
        }
    }
    Ok(())
}

/// Moves a page to another place and changes everything that points to it.
fn relocate(pager: &mut Pager, from: u32, to: u32) -> Result<()> {
    let (kind, parent) = entry(pager, from)?;
    let page = pager.page(from)?;
    pager.page_mut(to)?.copy_from_slice(&page);
    if kind == kind::NEXT_REST || kind == kind::FIRST_REST {
        let next = u32_at(&page, 0);
        if next != 0 {
            set(pager, next, kind::NEXT_REST, to)?;
        }
    } else {
        pager.note(to, Note::NODE);
        for (target, kind) in targets(pager, to)? {
            set(pager, target, kind, to)?;
        }
    }
    drop(page);
    match kind {
        kind::ROOT => {}
        kind::NEXT_REST => put_u32(pager.page_mut(parent)?, 0, to),
        kind::FIRST_REST | kind::NODE => point_to(pager, parent, from, to)?,
        _ => return Err(Error::corrupt()),
    }
    set(pager, to, kind, parent)
}

/// Changes the pointer of a node from one page to another.
fn point_to(pager: &mut Pager, node: u32, from: u32, to: u32) -> Result<()> {
    let page = pager.page(node)?;
    let head = Head::read(&page, node)?;
    let mut place = None;
    for i in 0..head.count {
        let cell = head.cell(&page, i, pager.usable)?;
        if cell.overflow == from {
            place = Some(cell.start + cell.local);
        } else if !head.kind.is_leaf() && cell.child == from {
            place = Some(cell.at);
        }
    }
    if place.is_none() && !head.kind.is_leaf() && head.right(&page) == from {
        place = Some(head.base + 8);
    }
    drop(page);
    put_u32(pager.page_mut(node)?, place.ok_or_else(Error::corrupt)?, to);
    Ok(())
}

/// A page for a new tree. The first pages of all trees are at the start of the file.
pub(crate) fn allocate_root(pager: &mut Pager) -> Result<u32> {
    if pager.auto_vacuum == 0 {
        return alloc::allocate(pager);
    }
    let mut number = u32_at(&pager.page(1)?, header::LARGEST_ROOT) + 1;
    while has_no_content(pager, number) {
        number += 1;
    }
    if number > pager.count() {
        let added = alloc::add(pager)?;
        if added != number {
            return Err(Error::corrupt());
        }
    } else if alloc::take(pager, number)? {
        pager.page_mut(number)?.fill(0);
    } else {
        write_notes(pager)?;
        let other = alloc::allocate(pager)?;
        relocate(pager, number, other)?;
        pager.page_mut(number)?.fill(0);
    }
    pager.note(number, Note::TAKEN);
    put_u32(pager.page_mut(1)?, header::LARGEST_ROOT, number);
    Ok(number)
}

/// Removes a tree. The last tree can move to its place, and then its old and new first pages are given.
pub(crate) fn drop_root(pager: &mut Pager, root: u32) -> Result<Option<(u32, u32)>> {
    btree::clear(pager, root)?;
    if pager.auto_vacuum == 0 {
        alloc::free(pager, root)?;
        return Ok(None);
    }
    let last = u32_at(&pager.page(1)?, header::LARGEST_ROOT);
    let mut moved = None;
    if last != root {
        write_notes(pager)?;
        pager.note(root, Note::TAKEN);
        relocate(pager, last, root)?;
        moved = Some((last, root));
    }
    alloc::free(pager, last)?;
    let mut largest = last - 1;
    while has_no_content(pager, largest) {
        largest -= 1;
    }
    put_u32(pager.page_mut(1)?, header::LARGEST_ROOT, largest);
    Ok(moved)
}

/// Brings the map up to date, and makes the file as short as possible if it is set to do so.
pub(crate) fn before_commit(pager: &mut Pager) -> Result<()> {
    if pager.auto_vacuum == 0 {
        return Ok(());
    }
    write_notes(pager)?;
    if pager.auto_vacuum == 1 { shrink(pager, None) } else { Ok(()) }
}

/// Moves pages from the end of the file to free places and cuts the end off.
pub(crate) fn shrink(pager: &mut Pager, most: Option<u32>) -> Result<()> {
    let mut free: BTreeSet<u32> = alloc::free_pages(pager)?.into_iter().collect();
    if free.is_empty() {
        return Ok(());
    }
    write_notes(pager)?;
    let mut steps = most.unwrap_or(u32::MAX);
    let mut last = pager.count();
    while steps > 0 && !free.is_empty() {
        if has_no_content(pager, last) {
            last -= 1;
            continue;
        }
        if !free.remove(&last) {
            let Some(place) = free.pop_first() else { break };
            pager.note(place, Note::TAKEN);
            relocate(pager, last, place)?;
        }
        pager.note(last, Note::FREE);
        last -= 1;
        steps -= 1;
    }
    while has_no_content(pager, last) {
        last -= 1;
    }
    alloc::write_free_list(pager, &free)?;
    pager.forget_notes_after(last);
    pager.cut(last)
}
