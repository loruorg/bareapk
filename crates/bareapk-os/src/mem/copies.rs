//! Processes that share their addresses.
//!
//! A process that `fork` makes has the same memory at the same addresses as its parent, and this program has each address only
//! once. So such processes take turns, see [`turns`](super::turns). The one whose turn it is has its contents in their place,
//! and the others keep theirs in images meanwhile.
//!
//! One rule holds for each page of a process: its image has the contents, or else those in the place are right. So nothing is
//! copied before somebody could change it, and what only one process has is never copied.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use super::{Area, State, Table, strict};
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fault;

/// A process with more memory of its own than this is not copied.
const MOST: usize = 256 << 20;
const OPEN: i32 = PROT_READ | PROT_WRITE;

type Page = [u8; GUEST_PAGE];

static EMPTY: Page = [0; GUEST_PAGE];

/// What one process has.
#[derive(Default)]
pub(super) struct Member {
    pub table: Table,
    /// Pages whose contents are not in their place. `None` stands for zeros.
    image: BTreeMap<usize, Option<Arc<Page>>>,
    /// Its threads have ended, so it does not need its contents any more.
    is_over: bool,
}

impl Member {
    fn forget_image(&mut self, start: usize, end: usize) {
        // Most processes never have one.
        if !self.image.is_empty() {
            self.image.retain(|at, _| !(start..end).contains(at));
        }
    }

    /// The parts of a range with contents that belong to this process alone.
    fn own(&self, range: &Range<usize>) -> Vec<Range<usize>> {
        let areas = self.table.overlapping(range.start, range.end).filter(|a| is_private(a));
        areas.map(|a| a.start.max(range.start)..a.end.min(range.end)).collect()
    }
}

fn is_private(a: &Area) -> bool {
    !a.shared && !a.foreign
}

fn contents(page: &Option<Arc<Page>>) -> &Page {
    page.as_deref().unwrap_or(&EMPTY)
}

impl State {
    pub fn member(&mut self, me: u32) -> &mut Member {
        self.members.entry(me).or_default()
    }

    /// The areas of the other processes in a range.
    fn theirs(&self, me: u32, start: usize, end: usize) -> impl Iterator<Item = &Area> {
        let others = self.members.iter().filter(move |(id, _)| **id != me);
        others.flat_map(move |(_, member)| member.table.overlapping(start, end))
    }

    pub fn is_common(&self, me: u32, start: usize, end: usize) -> bool {
        self.theirs(me, start, end).next().is_some()
    }

    /// Cuts a range into the parts that others have too and those that they do not have.
    fn parts(&self, me: u32, start: usize, end: usize) -> Vec<(Range<usize>, bool)> {
        let mut cuts = BTreeSet::from([start, end]);
        for a in self.theirs(me, start, end) {
            cuts.extend([a.start.max(start), a.end.min(end)]);
        }
        let cuts: Vec<usize> = cuts.into_iter().collect();
        cuts.windows(2).map(|w| (w[0]..w[1], self.is_common(me, w[0], w[1]))).collect()
    }

    /// Remembers where the host gives more rights than a process has in a range. For a place that several have, the one counts whose
    /// turn it is.
    pub fn note_rights(&mut self, me: u32, start: usize, end: usize) {
        if self.here == me || !self.is_common(me, start, end) {
            let page = self.host.page_size();
            strict::note(&self.member(me).table, page, start, end);
        }
    }

    fn protect(&mut self, me: u32, range: &Range<usize>, prot: i32) -> Result<()> {
        let State { members, host, .. } = self;
        host.protect(&members.entry(me).or_default().table, range.start, range.end - range.start, prot)
    }

    /// Prepares private memory for the process whose turn it is. Its contents come to their place, and others get what they
    /// have there into their images when it can change. `now` has the rights of the place when they are known. True when
    /// contents have changed.
    fn settle(&mut self, me: u32, range: Range<usize>, prot: i32, now: Option<i32>) -> Result<bool> {
        let mut image = std::mem::take(&mut self.member(me).image);
        let mut others = vec![];
        if prot != 0 {
            let all = self.members.iter().filter(|(id, member)| **id != me && !member.is_over);
            others
                .extend(all.map(|(id, member)| (*id, member.own(&range))).filter(|(_, own)| !own.is_empty()));
        }
        let pages: Vec<usize> = if prot & PROT_WRITE != 0 && !others.is_empty() {
            range.clone().step_by(GUEST_PAGE).collect()
        } else if prot != 0 && !image.is_empty() {
            image.range(range.clone()).map(|(at, _)| *at).collect()
        } else {
            // What a process cannot use waits in its image.
            vec![]
        };
        // A neighbour on the same page of the host can have changed the rights since.
        let page = self.host.page_size();
        let now = now.filter(|_| range.start.is_multiple_of(page) && range.end.is_multiple_of(page));
        let must_open = !pages.is_empty() && now.is_none_or(|now| now & OPEN != OPEN);
        if must_open {
            // A page that stays closed is left out below.
            let _ = self.protect(me, &range, OPEN);
        }
        let mut is_changed = false;
        let mut there = EMPTY;
        for at in pages {
            let mine = image.remove(&at);
            let counts = |(id, own): &&(u32, Vec<Range<usize>>)| {
                own.iter().any(|part| part.contains(&at))
                    && self.members.get(id).is_some_and(|member| !member.image.contains_key(&at))
            };
            let counting: Vec<u32> = others.iter().filter(counts).map(|(id, _)| *id).collect();
            if mine.is_none() && counting.is_empty() {
                continue;
            }
            // A file can be shorter than its mapping. Nobody has contents there.
            if fault::copy_from(at, &mut there).is_err() {
                image.extend(mine.map(|mine| (at, mine)));
                continue;
            }
            let is_same = mine.as_ref().is_some_and(|mine| *contents(mine) == there);
            if !counting.is_empty() {
                let kept = match &mine {
                    Some(mine) if is_same => mine.clone(),
                    _ => (there != EMPTY).then(|| Arc::new(there)),
                };
                for id in counting {
                    self.member(id).image.insert(at, kept.clone());
                }
            }
            if let Some(mine) = mine
                && !is_same
            {
                if fault::copy_to(at, contents(&mine)).is_ok() {
                    is_changed = true;
                } else {
                    image.insert(at, mine);
                }
            }
        }
        self.member(me).image = image;
        if must_open || now != Some(prot) {
            self.protect(me, &range, prot)?;
        }
        Ok(is_changed)
    }

    /// Begins the turn of a process. Returns the code that is not the same as before.
    pub fn show(&mut self, me: u32) -> Vec<Range<usize>> {
        struct Piece {
            range: Range<usize>,
            prot: i32,
            shared: bool,
            now: Option<i32>,
        }
        if self.here == me {
            return vec![];
        }
        let none = Table::default();
        let before = self.members.get(&self.here).map(|member| &member.table);
        let before = before.or(self.left.as_ref()).unwrap_or(&none);
        let mut pieces = vec![];
        for a in self.members.get(&me).unwrap_or(&Member::default()).table.areas.values() {
            if a.foreign {
                continue;
            }
            let piece = |range, now| Piece { range, prot: a.prot, shared: a.shared, now };
            let mut at = a.start;
            for b in before.overlapping(a.start, a.end).filter(|b| !b.foreign) {
                let (start, end) = (b.start.max(a.start), b.end.min(a.end));
                if at < start {
                    pieces.push(piece(at..start, None));
                }
                pieces.push(piece(start..end, Some(b.prot)));
                at = end;
            }
            if at < a.end {
                pieces.push(piece(at..a.end, None));
            }
        }
        let mut changed: Vec<Range<usize>> = vec![];
        if self.host.page_size() > GUEST_PAGE {
            let own = self.members.get(&me).into_iter().flat_map(|member| member.table.areas.values());
            changed.extend(before.areas.values().chain(own).map(|a| a.start..a.end));
        }
        (self.here, self.left) = (me, None);
        changed.iter().for_each(|r| self.note_rights(me, r.start, r.end));
        let mut code = vec![];
        for Piece { range, prot, shared, now } in pieces {
            // A place that does not get its rights faults when the guest uses it.
            if shared {
                if now != Some(prot) {
                    let _ = self.protect(me, &range, prot);
                }
            } else if self.settle(me, range.clone(), prot, now) == Ok(true) && prot & PROT_EXEC != 0 {
                code.push(range);
            }
        }
        code
    }

    /// Makes a copy of the process whose turn it is, and gives the turn to it. `ENOMEM` when the process has too much memory.
    pub fn copy(&mut self, me: u32) -> Result<u32> {
        let parent = self.member(me);
        let writes = |a: &&Area| is_private(a) && a.prot & PROT_WRITE != 0;
        let own: Vec<Area> = parent.table.areas.values().filter(writes).cloned().collect();
        if own.iter().map(|a| a.end - a.start).sum::<usize>() > MOST {
            return Err(Errno::ENOMEM);
        }
        let areas = parent.table.areas.clone();
        let copy = Member { table: Table { areas }, image: parent.image.clone(), is_over: false };
        self.last += 1;
        let id = self.last;
        self.members.insert(id, copy);
        self.here = id;
        for a in own {
            self.settle(id, a.start..a.end, a.prot, Some(a.prot))?;
        }
        Ok(id)
    }

    /// Nobody needs the contents of a process any more.
    pub fn give_up(&mut self, me: u32) {
        let member = self.member(me);
        member.is_over = true;
        member.image.clear();
    }

    /// Prepares a range for new memory of a process. `ENOMEM` when others have something there that cannot come back: new
    /// memory that is not plain can take only a place that nobody else has.
    pub fn make_room(&mut self, me: u32, start: usize, end: usize, is_plain: bool) -> Result<()> {
        self.member(me).forget_image(start, end);
        // The neighbours on the same pages of the host go with the range.
        let page = self.host.page_size();
        let (from, to) = (start & !(page - 1), end.next_multiple_of(page));
        if !self.is_common(me, from, to) {
            return Ok(());
        }
        if !is_plain || self.here != me || self.theirs(me, start, end).any(|a| !is_private(a)) {
            return Err(Errno::ENOMEM);
        }
        for (part, is_common) in self.parts(me, from, to) {
            if is_common {
                self.settle(me, part, OPEN, None)?;
            }
        }
        Ok(())
    }

    /// Makes private memory of a process zero. The table has the area.
    pub fn empty(&mut self, me: u32, range: Range<usize>, prot: i32) -> Result<()> {
        let is_common = self.is_common(me, range.start, range.end);
        if is_common {
            self.make_room(me, range.start, range.end, true)?;
        }
        let State { members, host, .. } = self;
        let member = members.entry(me).or_default();
        member.forget_image(range.start, range.end);
        host.discard(&member.table, range.start, range.end - range.start, prot)?;
        if is_common { self.protect(me, &range, prot) } else { Ok(()) }
    }

    /// Gives an area the rights that the table has for it already. `before` has the old ones.
    pub fn set_rights(&mut self, me: u32, area: &Area, before: i32) -> Result<()> {
        for (part, is_common) in self.parts(me, area.start, area.end) {
            if self.here == me && is_private(area) {
                self.settle(me, part, area.prot, Some(before))?;
            } else if self.here == me || !is_common {
                self.protect(me, &part, area.prot)?;
            }
            // Else they come with the turn.
        }
        Ok(())
    }

    pub fn unmap(&mut self, me: u32, start: usize, end: usize) -> Result<()> {
        if !self.is_common(me, start, end)
            && let Some(is_used) = self.host.end_shared(start, end - start)
        {
            // The range can still belong to another mapping.
            if !is_used {
                self.member(me).table.cut(start, end);
            }
            return Ok(());
        }
        let member = self.member(me);
        let gone = member.table.cut(start, end);
        member.forget_image(start, end);
        self.give_back(me, &gone)
    }

    /// Gives the host what a process has no more. What others have stays for them.
    fn give_back(&mut self, me: u32, gone: &[Area]) -> Result<()> {
        let page = self.host.page_size();
        // Areas that share a page of the host go in one step. In two, the page could belong to another thread already when
        // it is given back for the second time.
        let mut ranges: Vec<Range<usize>> = vec![];
        for a in gone.iter().filter(|a| !a.foreign) {
            for (part, is_common) in self.parts(me, a.start, a.end) {
                if is_common {
                    if self.here == me {
                        let _ = self.protect(me, &part, PROT_NONE);
                    }
                    continue;
                }
                let is_near = |r: &Range<usize>| {
                    part.start <= r.end.next_multiple_of(page) && !self.is_common(me, r.end, part.start)
                };
                match ranges.last_mut() {
                    Some(r) if is_near(r) => r.end = part.end,
                    _ => ranges.push(part),
                }
            }
        }
        let State { members, host, .. } = self;
        let left =
            |start, end| members.values().filter_map(|m| m.table.union(start, end)).reduce(|a, b| a | b);
        let mut result = Ok(());
        for r in ranges {
            result = result.and(host.unmap(&left, r.start, r.end - r.start));
        }
        result
    }

    /// The code that only this process has.
    pub fn own_code(&self, me: u32) -> Vec<Range<usize>> {
        let Some(member) = self.members.get(&me) else { return vec![] };
        let code = member.table.areas.values().filter(|a| a.prot & PROT_EXEC != 0);
        let parts = code.flat_map(|a| self.parts(me, a.start, a.end));
        parts.filter(|(_, is_common)| !is_common).map(|(part, _)| part).collect()
    }

    /// Takes all memory from a process that has no threads any more.
    pub fn clear(&mut self, me: u32) {
        let table = std::mem::take(self.member(me)).table;
        let is_here = self.here == me;
        if is_here {
            self.here = 0;
        }
        let mut gone = vec![];
        for a in table.areas.values() {
            if self.is_common(me, a.start, a.end) {
                gone.push(a.clone());
                continue;
            }
            let mut ended = self.host.end_shared(a.start, a.end - a.start);
            while ended == Some(true) {
                ended = self.host.end_shared(a.start, a.end - a.start);
            }
            if ended.is_none() {
                gone.push(a.clone());
            }
        }
        // What the host does not take stays in the address space, and nobody uses it.
        let _ = self.give_back(me, &gone);
        table.areas.values().for_each(|a| self.note_rights(me, a.start, a.end));
        if is_here {
            self.left = Some(table);
        }
    }
}
