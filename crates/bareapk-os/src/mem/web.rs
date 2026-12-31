//! Memory for mappings in a browser. It comes from the allocator, and there are no permissions. A mapped file is a copy. What
//! somebody writes to a shared one goes back to the file with `msync`, and at the end of the mapping. Two mappings of a file do
//! not see each other's changes before that.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::BTreeMap;
use std::fs::File;
use std::sync::Arc;

use super::{Errno, Result, Table};
use crate::abi::{GUEST_PAGE, PROT_WRITE};

pub struct Host {
    pub native_code: bool,
    /// What the allocator gave, by its start.
    parts: BTreeMap<usize, Part>,
}

struct Part {
    len: usize,
    /// How much of it is unmapped.
    gone: usize,
    /// The file that gets what is written, its place there, and how much of the file is mapped.
    file: Option<(Arc<File>, u64, usize)>,
}

impl Part {
    /// Writes a range back to the file. `start` is the address of the part.
    fn save(&self, start: usize, at: usize, len: usize) -> Result<()> {
        let Some((file.clone(), offset, most)) = &self.file else { return Ok(()) };
        let (from, end) = (at - start, (at + len - start).min(*most));
        if from >= end {
            return Ok(());
        }
        // SAFETY: the range lies in the part, which nobody has given back.
        let mut bytes = unsafe { std::slice::from_raw_parts(at as *const u8, end - from) };
        let mut to = offset + from as u64;
        while !bytes.is_empty() {
            let n = crate::fs::native::write_at(file, bytes, to)?;
            (bytes, to) = (&bytes[n..], to + n as u64);
        }
        Ok(())
    }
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
        Host { native_code: false, parts: BTreeMap::new() }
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
        self.parts.insert(at, Part { len: layout.size(), gone: 0, file: None });
        Ok(at)
    }

    /// Notes where changes of a mapping go. The end of the file is the end of them.
    fn keep_file(&mut self, at: usize, len: usize, file: &Arc<File>, offset: u64) -> Result<()> {
        let left = file.metadata()?.len().saturating_sub(offset);
        let most = usize::try_from(left).unwrap_or(usize::MAX).min(len);
        self.parts.get_mut(&at).ok_or(Errno::ENODEV)?.file = Some((file.clone(), offset, most));
        Ok(())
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
        let at = self.map_zero(hint, len, prot)?;
        // SAFETY: the part is new, and nobody else knows it.
        let to = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) };
        read_full(file, to, offset)?;
        if shared && prot & PROT_WRITE != 0 {
            self.keep_file(at, len, file, offset)?;
        }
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
        self.map_zero_at(table, at, len, prot)?;
        // SAFETY: `map_zero_at` has checked that the range is mapped, and it belongs to the new mapping.
        let to = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) };
        read_full(file, to, offset)?;
        // Only a mapping that replaces a whole other one can keep its file.
        if shared && prot & PROT_WRITE != 0 { self.keep_file(at, len, file, offset) } else { Ok(()) }
    }

    /// The part of the allocator that has all of a range.
    fn part_of(&mut self, at: usize, len: usize) -> Option<(usize, &mut Part)> {
        let (start, part) = self.parts.range_mut(..=at).next_back()?;
        (at + len <= start + part.len).then_some((*start, part))
    }

    /// `table` no longer has the range. The allocator gets a part back when all of it is unmapped.
    pub fn unmap(&mut self, _table: &Table, at: usize, len: usize) -> Result<()> {
        let Some((start, part)) = self.part_of(at, len) else { return Err(Errno::EINVAL) };
        let saved = part.save(start, at, len);
        part.gone += len;
        if part.gone < part.len {
            return saved;
        }
        let layout = layout(part.len)?;
        self.parts.remove(&start);
        // SAFETY: `map_zero` made it with this layout, and nothing of it is mapped any more.
        unsafe { dealloc(start as *mut u8, layout) };
        saved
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

    pub fn sync(&self, at: usize, len: usize) -> Result<()> {
        let found = self.parts.range(..=at).next_back().filter(|(start, part)| at + len <= **start + part.len);
        found.map_or(Err(Errno::ENOMEM), |(start, part)| part.save(*start, at, len))
    }
}
