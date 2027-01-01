//! Memory for mappings in a browser. It comes from the allocator, and there are no permissions. A shared mapping of a file is the
//! place where the file itself has its bytes, and one that nobody writes to is the copy that all readers of the file have. So two of
//! them have the same address. All others are copies.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::sync::Arc;

use bareapk_mem::MappedFile;

use super::shared::Shared;
use super::{Errno, Result, Table};
use crate::abi::{GUEST_PAGE, PROT_WRITE};
use crate::own_files::{self, Keeper};

pub struct Host {
    pub native_code: bool,
    /// What the allocator gave: the length of each part by its start, and how much of it is unmapped.
    parts: BTreeMap<usize, (usize, usize)>,
    shared: Shared<Bytes>,
}

/// What keeps the bytes of a mapping at their place.
enum Bytes {
    /// The file itself.
    File { _keeper: Keeper },
    /// The copy for all readers.
    Copy { _bytes: MappedFile },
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
        Host { native_code: false, parts: BTreeMap::new(), shared: Shared::new() }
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
            self.shared.add(at, len, Bytes::File { _keeper: keeper });
            at
        }))
    }

    /// The place of a mapping in the copy that all readers of a file have. None when the mapping is a small part of the file, or
    /// longer than it.
    fn read(&mut self, len: usize, file: &File, offset: u64) -> Option<usize> {
        let size = usize::try_from(file.metadata().ok()?.len()).ok()?;
        let offset = usize::try_from(offset).ok()?;
        // The copy has zeros up to the end of its last page.
        if len < size / 2 || offset.checked_add(len)? > size.next_multiple_of(GUEST_PAGE) {
            return None;
        }
        let bytes = MappedFile::of(file).ok().filter(|b| b.len() == size)?;
        let at = bytes.as_ptr() as usize + offset;
        self.shared.add(at, len, Bytes::Copy { _bytes: bytes });
        Some(at)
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
        if prot & PROT_WRITE == 0
            && let Some(at) = self.read(len, file, offset)
        {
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

    /// The allocator gets a part back when all of it is unmapped.
    pub fn unmap(
        &mut self,
        _left: &dyn Fn(usize, usize) -> Option<i32>,
        at: usize,
        len: usize,
    ) -> Result<()> {
        if self.shared.release(at, len) {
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

    /// Ends a mapping whose place others can have too. See [`Shared::end`].
    pub fn end_shared(&mut self, at: usize, len: usize) -> Option<bool> {
        self.shared.end(at, len)
    }

    /// There are no permissions here. But nobody may write to the copy that others read, and another one would have another place.
    pub fn protect(&mut self, _table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        let is_read = self.shared.keepers(at, len).any(|bytes| matches!(bytes, Bytes::Copy { .. }));
        if is_read && prot & PROT_WRITE != 0 { Err(Errno::EACCES) } else { Ok(()) }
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
