//! Host pages on Unix. They may be larger than those of the guest.

use std::cell::Cell;
use std::fs::File;
use std::os::fd::AsRawFd;

use super::{Errno, Result, Table};
use crate::abi::{GUEST_PAGE, PROT_EXEC, PROT_READ, PROT_WRITE};

pub struct Host {
    page: usize,
    pub native_code: bool,
    /// The guest knows only addresses below this one.
    end: usize,
    /// The lowest place that [`below_end`](Self::below_end) has found.
    lowest: Cell<usize>,
}

/// So often a place below the end can be in use, each time twice as far from the one before.
const TRIES: usize = 100;

const RW: i32 = PROT_READ | PROT_WRITE;

impl Host {
    pub fn new(end: usize) -> Host {
        // SAFETY: the call only reads a constant of the system.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        Host { page: page.max(GUEST_PAGE), native_code: false, end, lowest: Cell::new(end) }
    }

    pub fn page_size(&self) -> usize {
        self.page
    }

    /// Works as on a host with such pages. What is mapped already lies at multiples of them.
    #[cfg(test)]
    pub fn use_pages_of(&mut self, size: usize) {
        self.page = self.page.max(size);
    }

    /// Where a shared mapping can begin: at multiples of this.
    pub fn view_unit(&self) -> usize {
        self.page_size()
    }

    /// Guest and host have the same bits for read, write and execute.
    fn bits(&self, prot: i32) -> i32 {
        if self.native_code || prot & PROT_EXEC == 0 { prot } else { prot & !PROT_EXEC | PROT_READ }
    }

    fn raw(&self, at: usize, len: usize, prot: i32, flags: i32, file: Option<(&File, u64)>) -> Result<usize> {
        let p = self.ask(at, len, prot, flags, file)?;
        if flags & libc::MAP_FIXED != 0 || p + len <= self.end {
            return Ok(p);
        }
        // SAFETY: the mapping was made two lines before, and nobody knows it.
        unsafe { libc::munmap(p as *mut _, len) };
        self.below_end(len, prot, flags, file)
    }

    /// Makes a mapping at a free place that the guest knows, from the last one downwards.
    fn below_end(&self, len: usize, prot: i32, flags: i32, file: Option<(&File, u64)>) -> Result<usize> {
        let (mut at, mut step) = (self.lowest.get(), len);
        for _ in 0..TRIES {
            at = match at.checked_sub(step) {
                Some(next) if next >= self.end / 4 => self.down(next),
                // Most of what was above is free again.
                _ => {
                    step = len;
                    self.down(self.end.checked_sub(len).ok_or(Errno::ENOMEM)?)
                }
            };
            // The system takes the wish when the place is free.
            let p = self.ask(at, len, prot, flags, file)?;
            if p == at {
                self.lowest.set(at);
                return Ok(p);
            }
            // SAFETY: as in `raw`.
            unsafe { libc::munmap(p as *mut _, len) };
            step = step.saturating_mul(2);
        }
        Err(Errno::ENOMEM)
    }

    fn ask(&self, at: usize, len: usize, prot: i32, flags: i32, file: Option<(&File, u64)>) -> Result<usize> {
        let (fd, offset) = file.map_or((-1, 0), |(f, o)| (f.as_raw_fd(), o));
        // SAFETY: with MAP_FIXED the callers pass only host pages whose guest areas they replace. Without it nothing changes.
        let p = unsafe { libc::mmap(at as *mut _, len, self.bits(prot), flags, fd, offset as libc::off_t) };
        if p == libc::MAP_FAILED { Err(Errno::last()) } else { Ok(p as usize) }
    }

    fn change(&self, at: usize, len: usize, prot: i32) -> Result<()> {
        // SAFETY: the range has whole host pages that belong to the guest.
        match unsafe { libc::mprotect(at as *mut _, len, self.bits(prot)) } {
            0 => Ok(()),
            _ => Err(Errno::last()),
        }
    }

    fn down(&self, at: usize) -> usize {
        at & !(self.page - 1)
    }

    fn up(&self, at: usize) -> usize {
        (at + self.page - 1) & !(self.page - 1)
    }

    pub fn map_zero(&mut self, hint: usize, len: usize, prot: i32) -> Result<usize> {
        let quiet = if prot == 0 { libc::MAP_NORESERVE } else { 0 };
        self.raw(self.down(hint), self.up(len), prot, libc::MAP_PRIVATE | libc::MAP_ANON | quiet, None)
    }

    pub fn map_file(
        &mut self,
        hint: usize,
        len: usize,
        prot: i32,
        file: &File,
        offset: u64,
        shared: bool,
    ) -> Result<usize> {
        let slack = offset as usize % self.page;
        let flags = if shared { libc::MAP_SHARED } else { libc::MAP_PRIVATE };
        let at = self.raw(
            self.down(hint),
            self.up(len + slack),
            prot,
            flags,
            Some((file, offset - slack as u64)),
        )?;
        Ok(at + slack)
    }

    /// Takes a free range, or fails when somebody has a part of it.
    pub fn claim(&mut self, at: usize, len: usize) -> Result<()> {
        let (from, to) = (self.down(at), self.up(at + len));
        if super::window::contains(from) {
            super::window::claim(from, to - from);
            return Ok(());
        }
        let got =
            self.raw(from, to - from, 0, libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE, None)?;
        if got == from {
            return Ok(());
        }
        // SAFETY: the mapping was made two lines before, at another place than the wanted one.
        unsafe { libc::munmap(got as *mut _, to - from) };
        Err(Errno::EEXIST)
    }

    /// Calls `whole` for the host pages that lie in the range, and `part` for each piece of a page at its edges.
    fn pieces(
        &self,
        at: usize,
        len: usize,
        mut whole: impl FnMut(usize, usize) -> Result<()>,
        mut part: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<()> {
        let end = at + len;
        let (first, last) = (self.up(at), self.down(end));
        if first > last {
            return part(at, end);
        }
        if at < first {
            part(at, first)?;
        }
        if first < last {
            whole(first, last)?;
        }
        if last < end {
            part(last, end)?;
        }
        Ok(())
    }

    /// Makes the host page of a piece writable, lets `write` change the piece, and sets the permissions of all in the page.
    fn edit(
        &self,
        table: &Table,
        from: usize,
        to: usize,
        prot: i32,
        write: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let page = self.down(from);
        match table.union(page, page + self.page) {
            None => {
                self.raw(page, self.page, RW, libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED, None)?;
            }
            Some(_) if table.overlapping(page, page + self.page).any(|a| a.shared) => {
                return Err(Errno::ENOMEM);
            }
            Some(_) => self.change(page, self.page, RW)?,
        }
        // SAFETY: the page was made writable above, and the piece belongs to the new mapping.
        unsafe { std::ptr::write_bytes(from as *mut u8, 0, to - from) };
        write()?;
        self.change(page, self.page, table.union(page, page + self.page).unwrap_or(0) | prot)
    }

    pub fn map_zero_at(&mut self, table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED;
        self.pieces(
            at,
            len,
            |from, to| self.raw(from, to - from, prot, flags, None).map(drop),
            |from, to| self.edit(table, from, to, prot, || Ok(())),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn map_file_at(
        &mut self,
        table: &Table,
        at: usize,
        len: usize,
        prot: i32,
        file: &File,
        offset: u64,
        shared: bool,
    ) -> Result<()> {
        let fits = (at as u64).wrapping_sub(offset).is_multiple_of(self.page as u64);
        if shared && !fits {
            return Err(Errno::EINVAL);
        }
        if shared {
            // A copy at an edge would not be shared, so the mapping gets the whole host page when nobody else has a part of it.
            let (from, to) = (self.down(at), self.up(at + len));
            let is_free = |from: usize, to: usize| from == to || table.union(from, to).is_none();
            if is_free(from, at) && is_free(at + len, to) {
                let place = Some((file, offset - (at - from) as u64));
                let flags = libc::MAP_SHARED | libc::MAP_FIXED;
                return self.raw(from, to - from, prot, flags, place).map(drop);
            }
            if prot & PROT_WRITE != 0 {
                return Err(Errno::ENOMEM);
            }
        }
        let copy = |from: usize, to: usize| {
            // SAFETY: the callers have made this range writable, and it belongs to the new mapping.
            let buf = unsafe { std::slice::from_raw_parts_mut(from as *mut u8, to - from) };
            read_full(file, buf, offset + (from - at) as u64)
        };
        let anon = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED;
        self.pieces(
            at,
            len,
            |from, to| {
                if fits {
                    let kind = if shared { libc::MAP_SHARED } else { libc::MAP_PRIVATE };
                    let place = Some((file, offset + (from - at) as u64));
                    return self.raw(from, to - from, prot, kind | libc::MAP_FIXED, place).map(drop);
                }
                self.raw(from, to - from, RW, anon, None)?;
                copy(from, to)?;
                self.change(from, to - from, prot)
            },
            |from, to| self.edit(table, from, to, prot, || copy(from, to)),
        )
    }

    /// Each mapping has a place of its own here.
    pub fn end_shared(&mut self, _at: usize, _len: usize) -> Option<bool> {
        None
    }

    /// Gives back the host pages in which no guest page is left. `left` tells the rights of what is still mapped in a range.
    pub fn unmap(&mut self, left: &dyn Fn(usize, usize) -> Option<i32>, at: usize, len: usize) -> Result<()> {
        let free = |from: usize, to: usize| {
            if super::window::contains(from) {
                // The window stays reserved.
                let quiet = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | libc::MAP_NORESERVE;
                self.raw(from, to - from, 0, quiet, None)?;
                super::window::give(from, to - from);
                return Ok(());
            }
            // SAFETY: no guest area lies in these host pages any more.
            match unsafe { libc::munmap(from as *mut _, to - from) } {
                0 => Ok(()),
                _ => Err(Errno::last()),
            }
        };
        self.pieces(at, len, free, |from, _| {
            let page = self.down(from);
            match left(page, page + self.page) {
                None => free(page, page + self.page),
                Some(prot) => self.change(page, self.page, prot),
            }
        })
    }

    /// `table` has the new permissions already, except for a mapping that is being made.
    pub fn protect(&mut self, table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        self.pieces(
            at,
            len,
            |from, to| self.change(from, to - from, prot),
            |from, _| {
                let page = self.down(from);
                self.change(page, self.page, table.union(page, page + self.page).unwrap_or(0) | prot)
            },
        )
    }

    /// Private anonymous memory becomes zero, and the host gets its pages back.
    pub fn discard(&mut self, table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        if cfg!(target_os = "linux") && self.page == GUEST_PAGE {
            // SAFETY: the caller asked for zeros in this range.
            return match unsafe { libc::madvise(at as *mut _, len, libc::MADV_DONTNEED) } {
                0 => Ok(()),
                _ => Err(Errno::last()),
            };
        }
        self.map_zero_at(table, at, len, prot)
    }

    /// The host may take the contents when it needs memory.
    pub fn offer(&mut self, at: usize, len: usize) {
        let (from, to) = (self.up(at), self.down(at + len));
        if from < to {
            // SAFETY: the guest said that it does not need the contents. A failure changes nothing.
            unsafe { libc::madvise(from as *mut _, to - from, libc::MADV_FREE) };
        }
    }

    pub fn sync(&self, at: usize, len: usize) -> Result<()> {
        let from = self.down(at);
        // SAFETY: the range is mapped.
        match unsafe { libc::msync(from as *mut _, at + len - from, libc::MS_SYNC) } {
            0 => Ok(()),
            _ => Err(Errno::last()),
        }
    }
}

/// Takes everything out of a range of whole pages that stays reserved.
///
/// # Safety
/// Nobody uses the range.
pub unsafe fn close(at: usize, len: usize) {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE | libc::MAP_FIXED;
    // SAFETY: the caller gives up the contents. When the call fails, they only stay.
    unsafe { libc::mmap(at as *mut _, len, libc::PROT_NONE, flags, -1, 0) };
}

/// Reserves `size` bytes at a multiple of `size`, with `guard` closed bytes on both sides.
pub fn reserve(size: usize, guard: usize, _views: std::ops::Range<usize>) -> Result<usize> {
    let all = 2 * size + 2 * guard;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE;
    // SAFETY: a new mapping without permissions changes nothing that exists.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), all, libc::PROT_NONE, flags, -1, 0) };
    if p == libc::MAP_FAILED {
        return Err(Errno::last());
    }
    let start = p as usize;
    let base = (start + guard).next_multiple_of(size);
    let (from, to) = (base - guard, base + size + guard);
    // SAFETY: both ranges lie in the mapping from above, and nobody knows it yet.
    unsafe {
        if from > start {
            libc::munmap(p, from - start);
        }
        if start + all > to {
            libc::munmap(to as *mut _, start + all - to);
        }
    }
    Ok(base)
}

fn read_full(file: &File, mut buf: &mut [u8], mut at: u64) -> Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        match file.read_at(buf, at) {
            Ok(0) => break,
            Ok(n) => {
                buf = &mut buf[n..];
                at += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a host whose pages are larger than those of the guest.
    #[test]
    fn a_shared_part_of_a_page_is_shared() {
        let page = 4 * Host::new(usize::MAX).page;
        let mut host = Host { page, ..Host::new(usize::MAX) };
        let file = tempfile::tempfile().unwrap();
        file.set_len(2 * page as u64).unwrap();
        let table = Table::default();
        let whole = host.map_zero(0, 3 * page, 0).unwrap();
        let start = whole.next_multiple_of(page);
        // At the start of a page, in its middle, and across the end of one.
        for (from, len) in [(0, GUEST_PAGE), (GUEST_PAGE, 2 * GUEST_PAGE), (GUEST_PAGE, page)] {
            let at = start + from;
            host.map_file_at(&table, at, len, RW, &file, from as u64, true).unwrap();
            let last = from + len - 8;
            // SAFETY: the range was mapped for writing in the line before.
            unsafe { ((start + last) as *mut u64).write_volatile(last as u64) };
            let mut seen = [0; 8];
            read_full(&file, &mut seen, last as u64).unwrap();
            assert_eq!(u64::from_ne_bytes(seen), last as u64, "{from:#x} with {len:#x} bytes");
        }
        // SAFETY: the mappings were made here, and nobody uses them any more.
        unsafe { libc::munmap(whole as *mut _, 3 * page) };
    }

    #[test]
    fn a_guest_gets_only_addresses_that_it_knows() {
        // Linux gives higher ones on x86-64 too, so this limit is below the real one.
        let mut host = Host::new(1 << 46);
        let page = host.page;
        let mut places = Vec::new();
        for i in 0..300 {
            // Somebody else has the next place now and then.
            if i % 50 == 49 && host.lowest.get() < host.end {
                let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
                let len = 3 * page;
                places.push((host.ask(host.lowest.get() - len, len, 0, flags, None).unwrap(), len, 0));
            }
            // A wish above the limit is only a wish.
            let (hint, len) = (if i % 2 == 0 { 0 } else { (1 << 46) + i * page }, (i % 7 + 1) * page);
            let at = host.map_zero(hint, len, RW).unwrap();
            assert!(at + len <= host.end, "{at:#x}");
            // SAFETY: the range was mapped for writing above.
            unsafe { ((at + len - 8) as *mut u64).write_volatile(i as u64) };
            places.push((at, len, i));
        }
        places.sort_unstable();
        assert!(places.windows(2).all(|two| two[0].0 + two[0].1 <= two[1].0));
        for (at, len, i) in places {
            // SAFETY: as above. Nobody uses a range after its end.
            unsafe {
                assert!(i == 0 || ((at + len - 8) as *const u64).read_volatile() == i as u64);
                libc::munmap(at as *mut _, len);
            }
        }
    }
}
