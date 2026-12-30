//! `PRAGMA integrity_check`: looks at each page of the file.

use super::cursor::MAX_DEPTH;
use super::node::{self, Head};
use super::pager::{Pager, header};
use super::{u32_at, vacuum};
use crate::error::Result;

pub(crate) struct Check<'a> {
    pager: &'a mut Pager,
    used: Vec<bool>,
    pub problems: Vec<String>,
    most: usize,
}

impl<'a> Check<'a> {
    pub fn new(pager: &'a mut Pager, most: usize) -> Check<'a> {
        let used = vec![false; pager.count() as usize + 1];
        Check { pager, used, problems: Vec::new(), most }
    }

    fn say(&mut self, text: String) {
        if self.problems.len() < self.most {
            self.problems.push(text);
        }
    }

    fn take(&mut self, number: u32, place: &str) -> bool {
        match self.used.get_mut(number as usize) {
            Some(used) if number > 0 => {
                if std::mem::replace(used, true) {
                    self.say(format!("{place}2nd reference to page {number}"));
                    return false;
                }
                true
            }
            _ => {
                self.say(format!("{place}invalid page number {number}"));
                false
            }
        }
    }

    /// Looks at the list of free pages.
    pub fn free_list(&mut self) -> Result<()> {
        let head = self.pager.page(1)?;
        let mut trunk = u32_at(&head, header::FREE_LIST);
        let expected = u32_at(&head, header::FREE_COUNT);
        let mut found = 0;
        while trunk != 0 && self.take(trunk, "Freelist: ") {
            let page = self.pager.page(trunk)?;
            let leaves = u32_at(&page, 4);
            if leaves as usize > self.pager.usable / 4 - 2 {
                self.say(format!("Freelist: freelist leaf count too big on page {trunk}"));
                break;
            }
            for i in 0..leaves as usize {
                self.take(u32_at(&page, 8 + i * 4), "Freelist: ");
            }
            found += leaves + 1;
            trunk = u32_at(&page, 0);
        }
        if found != expected {
            self.say(format!("Freelist: size is {found} but should be {expected}"));
        }
        Ok(())
    }

    /// Looks at a tree.
    pub fn tree(&mut self, root: u32) -> Result<()> {
        self.node(root, root, 0, None, None).map(|_| ())
    }

    /// Looks at a node and all below it. Gives its height.
    fn node(
        &mut self,
        root: u32,
        number: u32,
        depth: usize,
        low: Option<i64>,
        high: Option<i64>,
    ) -> Result<usize> {
        let place = format!("Tree {root} page {number}: ");
        if !self.take(number, &place) {
            return Ok(0);
        }
        let page = self.pager.page(number)?;
        let usable = self.pager.usable;
        let Ok(head) = Head::read(&page, number) else {
            self.say(format!("{place}btreeInitPage() returns error code 11"));
            return Ok(0);
        };
        let (mut used, mut height) = (head.base + head.kind.head_size(), 0);
        let mut low = low;
        let mut ranges = Vec::with_capacity(head.count);
        for i in 0..head.count {
            let Ok(cell) = head.cell(&page, i, usable) else {
                self.say(format!("{place}Extends off end of page"));
                return Ok(0);
            };
            used += cell.size() + 2;
            ranges.push((cell.at, cell.at + cell.size()));
            if head.kind.is_table() {
                if low.is_some_and(|l| cell.rowid <= l) || high.is_some_and(|h| cell.rowid > h) {
                    self.say(format!("{place}Rowid {} out of order", cell.rowid));
                }
            }
            if cell.overflow != 0 {
                let mut next = cell.overflow;
                for _ in 0..(cell.payload - cell.local).div_ceil(usable - 4) {
                    if !self.take(next, &place) {
                        break;
                    }
                    next = u32_at(&self.pager.page(next)?, 0);
                }
            }
            if !head.kind.is_leaf() && depth < MAX_DEPTH {
                let below = self.node(
                    root,
                    cell.child,
                    depth + 1,
                    low,
                    Some(cell.rowid).filter(|_| head.kind.is_table()),
                )?;
                if i > 0 && below != height {
                    self.say(format!("{place}Child page depth differs"));
                }
                height = below;
            }
            if head.kind.is_table() {
                low = Some(cell.rowid);
            }
        }
        if !head.kind.is_leaf() && depth < MAX_DEPTH {
            let below = self.node(root, head.right(&page), depth + 1, low, high)?;
            if head.count > 0 && below != height {
                self.say(format!("{place}Child page depth differs"));
            }
            height = below;
        }
        if depth > 0 && head.count == 0 && head.kind.is_leaf() {
            self.say(format!("{place}empty leaf"));
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
            self.say(format!("{place}Multiple uses for byte of page"));
        }
        match node::free_space(&page, &head, usable) {
            Ok(free) if free + used == usable => {}
            Ok(free) => self
                .say(format!("{place}Fragmentation: {} bytes are free, {free} are in lists", usable - used)),
            Err(_) => self.say(format!("{place}free space corruption")),
        }
        Ok(height + 1)
    }

    /// Looks for pages that nobody uses.
    pub fn unused(&mut self) -> Result<()> {
        for number in 1..self.used.len() {
            let page = number as u32;
            if !self.used[number] && page != self.pager.lock_page() && !vacuum::is_map(self.pager, page) {
                self.say(format!("Page {number} is never used"));
            }
        }
        Ok(())
    }
}
