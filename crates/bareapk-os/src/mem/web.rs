//! Memory for mappings in a browser. It comes from the allocator, and there are no permissions. A private mapping of a file is a
//! copy. One that is shared is the place where the file itself has its bytes, so two of them have the same address.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::sync::Arc;

use super::{Errno, Result, Table};
use crate::abi::{GUEST_PAGE, PROT_WRITE};
use crate::own_files::{self, Keeper};

pub struct Host {
    pub native_code: bool,
    /// What the allocator gave: the length of each part by its start, and how much of it is unmapped.
    parts: BTreeMap<usize, (usize, usize)>,
    shared: Vec<Shared>,
}

/// A shared mapping of a file.
struct Shared {
    start: usize,
    len: usize,
    /// How much of it is unmapped.
    gone: usize,
    _keeper: Keeper,
}

fn layout(len: usize) -> Result<Layout> {
    Layout::from_size_align(len.next_multiple_of(GUEST_PAGE), GUEST_PAGE).map_err(|_| Errno::ENOMEM)
}

/// Behind the end of the file the rest stays zero.
fn read_full(file: &File, mut to: &mut [u8], mut at: u64) -> Result<()> {
    while !to.is_empty() {
        match crate::fs::native::read_at(file, to, at)? {
            0 => break,
            n => {
                to = &mut to[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

impl Host {
    pub fn new(_end: usize) -> Host {
        Host { native_code: false, parts: BTreeMap::new(), shared: Vec::new() }
    }

    pub fn page_size(&self) -> usize {
        GUEST_PAGE
    }

    /// Where a shared mapping can begin: at multiples of this.
    pub fn view_unit(&self) -> usize {
        GUEST_PAGE
    }

    pub fn map_zero(&mut self, _hint: usize, len: usize, _prot: i32) -> Result<usize> {
        let layout = layout(len)?;
        // SAFETY: the callers never ask for nothing, so the size is not zero.
        let at = unsafe { alloc_zeroed(layout) } as usize;
        if at == 0 {
            return Err(Errno::ENOMEM);
        }
        self.parts.insert(at, (layout.size(), 0));
        Ok(at)
    }

    /// The place of a shared mapping. None when a copy is as good.
    fn share(&mut self, len: usize, prot: i32, file: &File, offset: u64) -> Result<Option<usize>> {
        let number = file.as_raw_fd() as u32;
        let found = own_files::share(number, offset, len, prot & PROT_WRITE != 0).map_err(|e| match e {
            own_files::Error::Invalid => Errno::EINVAL,
            _ => Errno::ENOMEM,
        })?;
        Ok(found.map(|(at, keeper)| {
            self.shared.push(Shared { start: at, len, gone: 0, _keeper: keeper });
            at
        }))
    }

    pub fn map_file(
        &mut self,
        hint: usize,
        len: usize,
        prot: i32,
        file: &Arc<File>,
        offset: u64,
        shared: bool,
    ) -> Result<usize> {
        if shared && let Some(at) = self.share(len, prot, file, offset)? {
            return Ok(at);
        }
        let at = self.map_zero(hint, len, prot)?;
        // SAFETY: the part is new, and nobody else knows it.
        let to = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) };
        read_full(file, to, offset)?;
        Ok(at)
    }

    /// Nobody can choose an address here, because the allocator does.
    pub fn claim(&mut self, _at: usize, _len: usize) -> Result<()> {
        Err(Errno::EEXIST)
    }

    /// Zeros in the place of what is mapped already.
    pub fn map_zero_at(&mut self, table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        self.discard(table, at, len, prot)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn map_file_at(
        &mut self,
        table: &Table,
        at: usize,
        len: usize,
        prot: i32,
        file: &Arc<File>,
        offset: u64,
        shared: bool,
    ) -> Result<()> {
        // The place of a file that is shared cannot be chosen.
        if shared && prot & PROT_WRITE != 0 {
            return Err(Errno::ENODEV);
        }
        self.map_zero_at(table, at, len, prot)?;
        // SAFETY: `map_zero_at` has checked that the range is mapped, and it belongs to the new mapping.
        let to = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) };
        read_full(file, to, offset)
    }

    /// The part of the allocator that has all of a range.
    fn part_of(&mut self, at: usize, len: usize) -> Option<(usize, &mut (usize, usize))> {
        let (start, part) = self.parts.range_mut(..=at).next_back()?;
        (at + len <= start + part.0).then_some((*start, part))
    }

    /// `table` no longer has the range. The allocator gets a part back when all of it is unmapped.
    pub fn unmap(&mut self, _table: &Table, at: usize, len: usize) -> Result<()> {
        let is_in = |s: &Shared| s.start <= at && at + len <= s.start + s.len;
        if let Some(i) = self.shared.iter().position(is_in) {
            self.shared[i].gone += len;
            if self.shared[i].gone >= self.shared[i].len {
                self.shared.swap_remove(i);
            }
            return Ok(());
        }
        let Some((start, part)) = self.part_of(at, len) else { return Err(Errno::EINVAL) };
        part.1 += len;
        if part.1 < part.0 {
            return Ok(());
        }
        let layout = layout(part.0)?;
        self.parts.remove(&start);
        // SAFETY: `map_zero` made it with this layout, and nothing of it is mapped any more.
        unsafe { dealloc(start as *mut u8, layout) };
        Ok(())
    }

    /// There are no permissions here.
    pub fn protect(&mut self, _table: &Table, _at: usize, _len: usize, _prot: i32) -> Result<()> {
        Ok(())
    }

    /// Private anonymous memory becomes zero.
    pub fn discard(&mut self, _table: &Table, at: usize, len: usize, _prot: i32) -> Result<()> {
        self.part_of(at, len).ok_or(Errno::ENOMEM)?;
        // SAFETY: the range lies in a part of the allocator, and the caller asked for zeros in it.
        unsafe { std::ptr::write_bytes(at as *mut u8, 0, len) };
        Ok(())
    }

    pub fn offer(&mut self, _at: usize, _len: usize) {}

    /// Nothing that is mapped here changes a file.
    pub fn sync(&self, _at: usize, _len: usize) -> Result<()> {
        Ok(())
    }
}
