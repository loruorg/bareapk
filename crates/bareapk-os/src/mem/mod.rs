//! `mmap` and its relatives. Guests share the address space of the session, so a guest address is a host address.
//!
//! Guests have pages of 4 KB. A host may have larger ones (macOS and some Linux on arm64) or may place mappings only at
//! multiples of 64 KB (Windows). A table of areas says what the guest asked for. The `host` module makes the host pages fit:
//! a host page gets the union of the permissions of its guest pages, and contents are copied where they cannot be mapped.
//! System calls keep to the permissions of each guest page, see `strict`.
//!
//! No page is executable for the host unless `native_code` is set, because guest code is translated or copied before it runs.

mod copies;
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "wasi", path = "web.rs")]
mod host;
#[cfg(test)]
mod model;
mod rest;
#[cfg(any(test, target_os = "wasi"))]
mod shared;
pub(crate) mod strict;
pub(crate) mod turns;
#[cfg_attr(target_os = "wasi", path = "window_web.rs")]
pub mod window;

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::{Arc, OnceLock};

use bareapk_mem::Cold;
use parking_lot::{MappedMutexGuard, Mutex, MutexGuard};

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::MapSource;
use copies::Member;
pub(crate) use rest::Use;
pub use turns::Neighbor;
use turns::Turns;

/// What is mapped at a range of guest pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Area {
    pub start: usize,
    pub end: usize,
    /// `PROT_*` bits as the guest gave them.
    pub prot: i32,
    pub shared: bool,
    /// A path, or a name such as `[anon:scudo:primary]`. Empty for plain anonymous memory.
    pub name: Arc<str>,
    pub file: bool,
    /// Memory of somebody else, from [`Memory::note`].
    pub foreign: bool,
    pub offset: u64,
    pub ino: u64,
}

#[derive(Default)]
struct Table {
    areas: BTreeMap<usize, Area>,
}

impl Table {
    fn overlapping(&self, start: usize, end: usize) -> impl Iterator<Item = &Area> {
        let first = self.areas.range(..=start).next_back().map_or(start, |(s, _)| *s);
        self.areas
            .range(first..end.max(first))
            .map(|(_, a)| a)
            .filter(move |a| a.end > start && a.start < end)
    }

    /// Splits areas so that none crosses `at`.
    fn split(&mut self, at: usize) {
        let Some((_, a)) = self.areas.range_mut(..at).next_back() else { return };
        if a.end > at {
            let mut upper = a.clone();
            upper.start = at;
            if upper.file {
                upper.offset += (at - a.start) as u64;
            }
            a.end = at;
            self.areas.insert(at, upper);
        }
    }

    /// Takes the areas in a range out.
    fn cut(&mut self, start: usize, end: usize) -> Vec<Area> {
        self.split(start);
        self.split(end);
        let keys: Vec<usize> = self.areas.range(start..end).map(|(s, _)| *s).collect();
        keys.iter().filter_map(|k| self.areas.remove(k)).collect()
    }

    /// Adds an area, joined with equal neighbours.
    fn add(&mut self, mut new: Area) {
        let same = |a: &Area, b: &Area| {
            a.prot == b.prot
                && a.shared == b.shared
                && a.name == b.name
                && a.ino == b.ino
                && a.file == b.file
                && a.foreign == b.foreign
        };
        if let Some((_, before)) = self.areas.range(..new.start).next_back()
            && before.end == new.start
            && same(before, &new)
            && (!new.file || before.offset + (before.end - before.start) as u64 == new.offset)
        {
            (new.start, new.offset) = (before.start, before.offset);
        }
        if let Some(after) = self.areas.get(&new.end)
            && same(after, &new)
            && (!new.file || new.offset + (new.end - new.start) as u64 == after.offset)
        {
            let key = new.end;
            new.end = after.end;
            self.areas.remove(&key);
        }
        self.areas.insert(new.start, new);
    }

    /// The permissions that a host page needs: `None` when no guest page in it is mapped.
    // Pages have no permissions in a browser.
    #[cfg_attr(target_os = "wasi", allow(dead_code))]
    fn union(&self, start: usize, end: usize) -> Option<i32> {
        self.overlapping(start, end).map(|a| a.prot).reduce(|a, b| a | b)
    }
}

struct State {
    host: host::Host,
    /// The guest has addresses of 32 bits, so all of its memory lies in the window.
    small: bool,
    /// The processes with the same addresses, by their numbers here. All but the first came from `fork`.
    members: BTreeMap<u32, Member>,
    /// The highest number so far. The first is 1.
    last: u32,
    /// The process whose contents are in their place. 0 when it is gone.
    here: u32,
    /// What that one had, when it is gone: the rights that the places have.
    left: Option<Table>,
}

/// All mappings of a process.
pub struct Memory {
    state: Arc<Mutex<State>>,
    /// Its number among those with the same addresses.
    me: u32,
    /// The order of those.
    turns: OnceLock<Arc<Turns>>,
    /// What is packed. It is there from the first long rest on.
    cold: OnceLock<Option<Cold>>,
}

/// True for a guest with addresses of 32 bits.
pub(crate) fn is_small(machine: &str) -> bool {
    machine.starts_with("armv")
}

/// Where the addresses of a guest end. Programs for x86-64 know only 47 bits: some keep other data in the rest, and the kernel
/// refuses a thread register above them. Linux on arm64 gives higher ones. The last page stays free, so that the address behind a
/// mapping is a good one too.
fn end_of(machine: &str) -> usize {
    if machine == "x86_64" {
        usize::try_from((1u64 << 47) - GUEST_PAGE as u64).unwrap_or(usize::MAX)
    } else {
        usize::MAX
    }
}

fn round(len: usize) -> Result<usize> {
    len.checked_add(GUEST_PAGE - 1).map(|l| l & !(GUEST_PAGE - 1)).filter(|&l| l > 0).ok_or(Errno::ENOMEM)
}

fn range(addr: usize, len: usize) -> Result<(usize, usize)> {
    if !addr.is_multiple_of(GUEST_PAGE) {
        return Err(Errno::EINVAL);
    }
    let end = addr.checked_add(round(len)?).ok_or(Errno::ENOMEM)?;
    Ok((addr, end))
}

impl Memory {
    /// `machine` is the processor of the guest, as `uname` names it.
    pub(crate) fn new(machine: &str) -> Memory {
        let (small, host) = (is_small(machine), host::Host::new(end_of(machine)));
        let members = BTreeMap::from([(1, Member::default())]);
        let state = State { host, small, members, last: 1, here: 1, left: None };
        Memory { state: Arc::new(Mutex::new(state)), me: 1, turns: OnceLock::new(), cold: OnceLock::new() }
    }

    fn table(&self) -> MappedMutexGuard<'_, Table> {
        MutexGuard::map(self.state.lock(), |state| &mut state.member(self.me).table)
    }

    /// Lets guest pages with `PROT_EXEC` run on the host processor.
    pub fn set_native_code(&self, on: bool) {
        self.state.lock().host.native_code = on;
    }

    /// The area at an address.
    pub fn area(&self, addr: usize) -> Option<Area> {
        self.table().overlapping(addr, addr + 1).next().cloned()
    }

    /// All areas, lowest first.
    pub fn areas(&self) -> Vec<Area> {
        self.table().areas.values().cloned().collect()
    }

    /// Bytes in the memory of the computer that only this process has. Zero where the system does not say it.
    pub(crate) fn own_bytes(&self) -> u64 {
        let page = bareapk_mem::page_size();
        let areas = self.areas().into_iter().filter(|a| !a.shared && !a.foreign && a.prot != 0);
        // The pages of the host can be larger than those of the guest.
        let pages = areas.map(|a| (a.start & !(page - 1), a.end.next_multiple_of(page)));
        bareapk_mem::own_bytes(&bareapk_mem::joined(pages.map(|(start, end)| (start, end - start)).collect()))
    }

    /// True when every byte of the range is mapped with all bits of `prot`.
    pub fn allows(&self, addr: usize, len: usize, prot: i32) -> bool {
        let Some(end) = addr.checked_add(len) else { return false };
        let table = self.table();
        let mut at = addr;
        for a in table.overlapping(addr, end) {
            if a.start > at || a.prot & prot != prot {
                return false;
            }
            at = a.end;
        }
        at >= end
    }

    /// True when a page of the range is mapped with one of the bits of `prot`.
    pub fn any(&self, addr: usize, len: usize, prot: i32) -> bool {
        self.table().overlapping(addr, addr.saturating_add(len)).any(|a| a.prot & prot != 0)
    }

    /// True for memory that processes can have in common.
    pub(crate) fn is_shared(&self, addr: usize) -> bool {
        self.table().overlapping(addr, addr.saturating_add(1)).any(|a| a.shared)
    }

    /// The file that a shared mapping has at an address, by its number, and the place in it.
    pub(crate) fn place_in_file(&self, addr: usize) -> Option<(u64, u64)> {
        let table = self.table();
        let area = table.overlapping(addr, addr.saturating_add(1)).find(|a| a.shared && a.file)?;
        Some((area.ino, area.offset + (addr - area.start) as u64))
    }

    /// Calls `f` with the start and the length of each private mapping of a file that the guest cannot write to. No guest thread
    /// can change a mapping meanwhile.
    pub fn with_read_only_files<R>(&self, f: impl FnOnce(&[(usize, usize)]) -> R) -> R {
        let mut state = self.state.lock();
        // With large pages of the host a neighbour can lie on the same page, and it can be written.
        let is_alone = state.host.page_size() == GUEST_PAGE;
        let is_meant = |a: &&Area| is_alone && a.file && !a.shared && a.prot & PROT_WRITE == 0;
        let areas = state.member(self.me).table.areas.values();
        let parts: Vec<_> = areas.filter(is_meant).map(|a| (a.start, a.end - a.start)).collect();
        f(&parts)
    }

    /// Notes memory that somebody else owns, for `/proc/self/maps`. Unmapping it only removes the note.
    pub fn note(&self, start: usize, len: usize, prot: i32, name: &str) {
        let Ok(len) = round(len) else { return };
        let mut table = self.table();
        table.cut(start, start + len);
        table.add(Area {
            start,
            end: start + len,
            prot,
            shared: false,
            name: name.into(),
            file: false,
            foreign: true,
            offset: 0,
            ino: 0,
        });
    }

    pub fn forget(&self, start: usize, len: usize) {
        if let Ok(len) = round(len) {
            self.table().cut(start, start + len);
        }
    }

    /// The text of `/proc/self/maps`, or of `smaps`.
    pub(crate) fn maps(&self, long: bool) -> String {
        let mut s = String::new();
        let mut state = self.state.lock();
        // A guest with 32 bits sees its own addresses.
        let is_small = state.small;
        let shown = |at: usize| if is_small { (at as u64 - window::base()) as usize } else { at };
        for a in state.member(self.me).table.areas.values() {
            let bit = |b: i32, c: char| if a.prot & b != 0 { c } else { '-' };
            let head = format!(
                "{:x}-{:x} {}{}{}{} {:08x} {} {}",
                shown(a.start),
                shown(a.end),
                bit(PROT_READ, 'r'),
                bit(PROT_WRITE, 'w'),
                bit(PROT_EXEC, 'x'),
                if a.shared { 's' } else { 'p' },
                a.offset,
                if a.file { "fe:00" } else { "00:00" },
                a.ino
            );
            let _ =
                if a.name.is_empty() { writeln!(s, "{head} ") } else { writeln!(s, "{head:<72} {}", a.name) };
            if long {
                let kb = (a.end - a.start) / 1024;
                let _ = writeln!(
                    s,
                    "Size:           {kb:8} kB\nKernelPageSize:        4 kB\nMMUPageSize:           4 kB\n\
                     Rss:            {kb:8} kB\nPss:            {kb:8} kB\nShared_Clean:          0 kB\n\
                     Shared_Dirty:          0 kB\nPrivate_Clean:         0 kB\nPrivate_Dirty:  {kb:8} kB\n\
                     Referenced:     {kb:8} kB\nAnonymous:      {kb:8} kB\nSwap:                  0 kB\n\
                     SwapPss:               0 kB\nVmFlags: rd wr mr mw me ac"
                );
            }
        }
        s
    }
}

impl Os {
    /// `mmap`. `fd` is ignored with `MAP_ANONYMOUS`. Compilers ask for `MAP_32BIT` when jumps with 32 bits must reach from each
    /// piece of their code to the others. Such pieces get places in the window, which lie as near to each other.
    ///
    /// # Safety
    /// With `MAP_FIXED` the range replaces what is there. Nobody may use the old contents any more.
    pub unsafe fn mmap(
        &self,
        addr: usize,
        len: usize,
        prot: i32,
        flags: i32,
        fd: Fd,
        offset: i64,
    ) -> Result<usize> {
        if len == 0 || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
            return Err(Errno::EINVAL);
        }
        let len = round(len)?;
        let shared = match flags & MAP_TYPE {
            MAP_SHARED | MAP_SHARED_VALIDATE => true,
            MAP_PRIVATE => false,
            _ => return Err(Errno::EINVAL),
        };
        let fixed = flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
        if fixed && !addr.is_multiple_of(GUEST_PAGE) {
            return Err(Errno::EINVAL);
        }
        let hint = addr & !(GUEST_PAGE - 1);
        let end = hint.checked_add(len).ok_or(Errno::ENOMEM)?;
        let file = if flags & MAP_ANONYMOUS == 0 { Some(self.file(fd)?) } else { None };
        let mut area = Area {
            start: 0,
            end: 0,
            prot,
            shared,
            name: "".into(),
            file: false,
            foreign: false,
            offset: 0,
            ino: 0,
        };
        let mut source = MapSource::Zero;
        if let Some(f) = &file {
            if offset < 0 || !(offset as usize).is_multiple_of(GUEST_PAGE) {
                return Err(Errno::EINVAL);
            }
            if !f.can_read() || shared && prot & PROT_WRITE != 0 && !f.can_write() {
                return Err(Errno::EACCES);
            }
            if let Some(m) = f.downcast::<crate::shm::SharedMemory>() {
                m.check_map(len, prot, shared)?;
            }
            source = f.object.map_source(self, shared)?;
            area.name = f.path().into();
            area.file = true;
            area.offset = offset as u64;
            area.ino = f.object.stat()?.ino;
            if let Some(m) = f.downcast::<crate::shm::SharedMemory>() {
                // Its descriptor can have the number of a device, which all of its kind have.
                area.ino = m.number();
            }
            if shared {
                self.file_futexes.expect_others();
            }
        }
        let mut state = self.memory.state.lock();
        let me = self.memory.me;
        let (mut fixed, mut hint, mut end, mut flags) = (fixed, hint, end, flags);
        let near = flags & MAP_32BIT != 0 && !fixed;
        if state.small || near {
            window::open()?;
            if fixed {
                if !window::is_for_guests(hint, end) {
                    return Err(Errno::ENOMEM);
                }
                if flags & MAP_FIXED_NOREPLACE == 0 {
                    window::claim(hint, len);
                }
            } else {
                // A place that is free is a fixed place. Files can be mapped there when both have the same part of a page.
                let is_view = shared && matches!(source, MapSource::Host(_) | MapSource::Hidden(_));
                let page = if is_view { state.host.view_unit() } else { state.host.page_size() };
                let slack = area.offset as usize % page;
                hint = window::take((len + slack).next_multiple_of(page), page, is_view)? + slack;
                (end, fixed, flags) = (hint + len, true, flags & !MAP_FIXED_NOREPLACE);
            }
        }
        if flags & MAP_FIXED_NOREPLACE != 0
            && (state.is_common(me, hint, end)
                || state.member(me).table.overlapping(hint, end).next().is_some())
        {
            return Err(Errno::EEXIST);
        }
        if fixed {
            state.make_room(me, hint, end, !shared && matches!(source, MapSource::Zero))?;
        }
        let State { members, host, .. } = &mut *state;
        let table = &mut members.entry(me).or_default().table;
        let offset = area.offset;
        let start = if fixed {
            if flags & MAP_FIXED_NOREPLACE != 0 {
                host.claim(hint, len)?;
            }
            self.memory.let_go(hint, end);
            // The pages at the edges belong to the neighbours too, so the host needs the table without the new area.
            table.cut(hint, end);
            match &source {
                MapSource::Host(file) => host.map_file_at(table, hint, len, prot, file, offset, shared)?,
                MapSource::Hidden(file) => host.map_file_at(table, hint, len, prot, file, offset, shared)?,
                MapSource::Zero => host.map_zero_at(table, hint, len, prot)?,
                MapSource::Bytes(bytes) => {
                    host.map_zero_at(table, hint, len, PROT_READ | PROT_WRITE)?;
                    // SAFETY: the range was mapped for writing in the line before.
                    unsafe { fill(hint, len, bytes, offset) };
                    host.protect(table, hint, len, prot)?;
                }
            }
            hint
        } else {
            match &source {
                MapSource::Host(file) => host.map_file(hint, len, prot, file, offset, shared)?,
                MapSource::Hidden(file) => host.map_file(hint, len, prot, file, offset, shared)?,
                MapSource::Zero => host.map_zero(hint, len, prot)?,
                MapSource::Bytes(bytes) => {
                    let at = host.map_zero(hint, len, PROT_READ | PROT_WRITE)?;
                    // SAFETY: the range was mapped for writing in the line before.
                    unsafe { fill(at, len, bytes, offset) };
                    host.protect(table, at, len, prot)?;
                    at
                }
            }
        };
        table.cut(start, start + len);
        (area.start, area.end) = (start, start + len);
        table.add(area);
        state.note_rights(me, start, start + len);
        Ok(start)
    }

    /// `munmap`.
    ///
    /// # Safety
    /// Nobody may use the range any more.
    pub unsafe fn munmap(&self, addr: usize, len: usize) -> Result<()> {
        let (start, end) = range(addr, len).map_err(|_| Errno::EINVAL)?;
        let mut state = self.memory.state.lock();
        self.memory.let_go(start, end);
        let result = state.unmap(self.memory.me, start, end);
        state.note_rights(self.memory.me, start, end);
        result
    }

    /// `mprotect`. `ENOMEM` when a part of the range is not mapped.
    ///
    /// # Safety
    /// Nobody may count on permissions that go away.
    pub unsafe fn mprotect(&self, addr: usize, len: usize, prot: i32) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let (start, end) = range(addr, len)?;
        let mut state = self.memory.state.lock();
        self.memory.let_go(start, end);
        let table = &mut state.member(self.memory.me).table;
        let old = table.cut(start, end);
        let mut at = start;
        let mut whole = true;
        for a in &old {
            whole &= a.start == at;
            at = a.end;
            table.add(Area { prot, ..a.clone() });
        }
        for a in old.into_iter().filter(|a| a.prot != prot) {
            state.set_rights(self.memory.me, &Area { prot, ..a.clone() }, a.prot)?;
        }
        state.note_rights(self.memory.me, start, end);
        if whole && at >= end { Ok(()) } else { Err(Errno::ENOMEM) }
    }

    /// `madvise`. Only `MADV_DONTNEED` and `MADV_REMOVE` change what a guest can see.
    ///
    /// # Safety
    /// `MADV_DONTNEED` replaces private anonymous memory with zeros.
    pub unsafe fn madvise(&self, addr: usize, len: usize, advice: i32) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let (start, end) = range(addr, len)?;
        let mut state = self.memory.state.lock();
        let me = self.memory.me;
        if matches!(advice, MADV_DONTNEED | MADV_FREE) {
            self.memory.bring_back(start, end);
        }
        let areas: Vec<Area> = state.member(me).table.overlapping(start, end).cloned().collect();
        for a in &areas {
            let (s, e) = (a.start.max(start), a.end.min(end));
            match advice {
                MADV_DONTNEED if !a.shared && !a.file => state.empty(me, s..e, a.prot)?,
                // What others have there has to stay.
                MADV_FREE if !a.shared && !a.file && !state.is_common(me, s, e) => state.host.offer(s, e - s),
                MADV_WILLNEED | MADV_SEQUENTIAL | MADV_RANDOM | MADV_NORMAL => {}
                _ => {}
            }
        }
        if areas.is_empty() { Err(Errno::ENOMEM) } else { Ok(()) }
    }

    /// Gives back what the program of the process has written into its own memory, which is zero then. For a process that goes on
    /// after that program.
    ///
    /// # Safety
    /// No code of the guest runs any more, and nobody uses what it has left.
    pub unsafe fn empty_memory_of_app(&self) {
        let is_own = |area: &Area| !area.shared && !area.file && !area.foreign;
        for area in self.memory.areas().into_iter().filter(is_own) {
            // SAFETY: as the caller says. An area that is gone by now has nothing to give back.
            let _ = unsafe { self.madvise(area.start, area.end - area.start, MADV_DONTNEED) };
        }
    }

    /// `mremap`. A mapping that grows moves to a new place when it may.
    ///
    /// # Safety
    /// Nobody may use the old range after it has moved.
    pub unsafe fn mremap(
        &self,
        addr: usize,
        old_len: usize,
        new_len: usize,
        flags: i32,
        target: usize,
    ) -> Result<usize> {
        let (start, end) = range(addr, old_len).map_err(|_| Errno::EINVAL)?;
        let (old_len, new_len) = (end - start, round(new_len).map_err(|_| Errno::EINVAL)?);
        let area = self.memory.area(addr).filter(|a| a.end >= end).ok_or(Errno::EFAULT)?;
        if flags & MREMAP_FIXED == 0 && new_len <= old_len {
            if new_len < old_len {
                // SAFETY: the caller gives up the end of the range.
                unsafe { self.munmap(start + new_len, old_len - new_len)? };
            }
            return Ok(start);
        }
        if flags & MREMAP_MAYMOVE == 0 {
            return Err(Errno::ENOMEM);
        }
        if area.shared || area.file {
            // The contents are not ours to copy, and the descriptor may be closed.
            return Err(Errno::EINVAL);
        }
        let place = if flags & MREMAP_FIXED != 0 { MAP_FIXED } else { 0 };
        let rw = PROT_READ | PROT_WRITE;
        // SAFETY: the new range does not meet the old one, which Linux demands too, and the caller promises that nobody uses
        // the old one after the call. Both ranges are mapped for the copy.
        unsafe {
            if place != 0 && target < end && start < target.saturating_add(new_len) {
                return Err(Errno::EINVAL);
            }
            let new = self.mmap(target, new_len, rw, MAP_PRIVATE | MAP_ANONYMOUS | place, -1, 0)?;
            if area.prot & PROT_READ == 0 {
                self.mprotect(start, old_len, PROT_READ)?;
            }
            std::ptr::copy_nonoverlapping(start as *const u8, new as *mut u8, old_len.min(new_len));
            if area.prot != rw {
                self.mprotect(new, new_len, area.prot)?;
            }
            self.memory.set_name(new, new_len, &area.name);
            if flags & MREMAP_DONTUNMAP == 0 {
                self.munmap(start, old_len)?
            } else {
                self.madvise(start, old_len, MADV_DONTNEED)?
            }
            Ok(new)
        }
    }

    /// `msync`.
    pub fn msync(&self, addr: usize, len: usize, _flags: i32) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let (start, end) = range(addr, len)?;
        let mut state = self.memory.state.lock();
        let State { members, host, .. } = &mut *state;
        let mut at = start;
        for a in members.entry(self.memory.me).or_default().table.overlapping(start, end) {
            if a.start > at {
                return Err(Errno::ENOMEM);
            }
            at = a.end;
            if a.shared && a.file {
                host.sync(a.start.max(start), a.end.min(end) - a.start.max(start))?;
            }
        }
        if at >= end { Ok(()) } else { Err(Errno::ENOMEM) }
    }
}

impl Memory {
    /// Names anonymous memory, as `prctl(PR_SET_VMA)` does.
    pub fn set_name(&self, addr: usize, len: usize, name: &str) {
        let Ok((start, end)) = range(addr, len) else { return };
        let mut table = self.table();
        for mut a in table.cut(start, end) {
            if !a.file {
                a.name = name.into();
            }
            table.add(a);
        }
    }
}

/// Copies file contents into a fresh mapping.
///
/// # Safety
/// The range must be mapped for writing.
unsafe fn fill(at: usize, len: usize, bytes: &[u8], offset: u64) {
    let from = usize::try_from(offset).unwrap_or(usize::MAX).min(bytes.len());
    let n = len.min(bytes.len() - from);
    // SAFETY: `from + n` is inside of `bytes`, and the caller gives `len` writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes[from..].as_ptr(), at as *mut u8, n) };
}
