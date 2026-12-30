//! Host pages on Windows. Mappings begin at multiples of 64 KB, and a mapped file cannot be cut or replaced in part.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::os::windows::io::AsRawHandle;
use std::ptr::null;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_COPY, FILE_MAP_READ, FILE_MAP_WRITE, FlushViewOfFile, MEM_COMMIT,
    MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, MEM_RESET, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS,
    MapViewOfFileEx, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_NOACCESS,
    PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, UnmapViewOfFile, VirtualAlloc, VirtualFree,
    VirtualProtect, VirtualQuery,
};

use super::{Errno, Result, Table};
use crate::abi::{GUEST_PAGE, PROT_EXEC, PROT_READ, PROT_WRITE};

const UNIT: usize = 0x10000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// From `VirtualAlloc`. Pages are committed when the guest may use them.
    Private,
    SharedView,
    CopyView,
}

pub struct Host {
    /// Start, length and kind of every allocation of the host.
    blocks: BTreeMap<usize, (usize, Kind)>,
    pub native_code: bool,
}

/// Takes everything out of a range of whole pages that stays reserved.
///
/// # Safety
/// Nobody uses the range.
pub unsafe fn close(at: usize, len: usize) {
    // SAFETY: the caller gives up the contents. When the call fails, they only stay.
    unsafe { VirtualFree(at as *mut _, len, MEM_DECOMMIT) };
}

/// Reserves `size` bytes at a multiple of `size`, with `guard` closed bytes on both sides.
pub fn reserve(size: usize, guard: usize) -> Result<usize> {
    for _ in 0..16 {
        // SAFETY: a reservation changes nothing that exists, and it is given back at once.
        let found = unsafe {
            let p = VirtualAlloc(null(), 2 * size + 2 * guard, MEM_RESERVE, PAGE_NOACCESS);
            if p.is_null() {
                return Err(Errno::ENOMEM);
            }
            VirtualFree(p, 0, MEM_RELEASE);
            p as usize
        };
        let base = (found + guard).next_multiple_of(size);
        // SAFETY: a reservation fails when somebody has taken a part of the range in the meantime.
        let p =
            unsafe { VirtualAlloc((base - guard) as *const _, size + 2 * guard, MEM_RESERVE, PAGE_NOACCESS) };
        if !p.is_null() {
            return Ok(base);
        }
    }
    Err(Errno::ENOMEM)
}

impl Host {
    pub fn new() -> Host {
        Host { blocks: BTreeMap::new(), native_code: false }
    }

    pub fn page_size(&self) -> usize {
        GUEST_PAGE
    }

    fn bits(&self, prot: i32, kind: Kind) -> u32 {
        let exec = prot & PROT_EXEC != 0 && self.native_code;
        if prot & PROT_WRITE != 0 {
            match (exec, kind == Kind::CopyView) {
                (false, false) => PAGE_READWRITE,
                (false, true) => PAGE_WRITECOPY,
                (true, false) => PAGE_EXECUTE_READWRITE,
                (true, true) => PAGE_EXECUTE_WRITECOPY,
            }
        } else if exec {
            PAGE_EXECUTE_READ
        } else if prot & (PROT_READ | PROT_EXEC) != 0 {
            PAGE_READONLY
        } else {
            PAGE_NOACCESS
        }
    }

    fn block_at(&self, at: usize) -> Option<(usize, usize, Kind)> {
        if super::window::contains(at) {
            // The whole window is one reservation.
            return Some((super::window::base() as usize, 1 << 32, Kind::Private));
        }
        let (&start, &(len, kind)) = self.blocks.range(..=at).next_back()?;
        (at < start + len).then_some((start, len, kind))
    }

    /// The parts of a range by the block that they are in. `None` for a part that no block has.
    fn parts(&self, at: usize, len: usize) -> Vec<(usize, usize, Option<Kind>)> {
        let (mut at, end) = (at, at + len);
        let mut all = vec![];
        while at < end {
            let (stop, kind) = match self.block_at(at) {
                Some((start, len, kind)) => (end.min(start + len), Some(kind)),
                None => (self.blocks.range(at..end).next().map_or(end, |(s, _)| *s), None),
            };
            all.push((at, stop, kind));
            at = stop;
        }
        all
    }

    pub fn map_zero(&mut self, hint: usize, len: usize, prot: i32) -> Result<usize> {
        let mode = if prot == 0 { MEM_RESERVE } else { MEM_RESERVE | MEM_COMMIT };
        let bits = self.bits(prot, Kind::Private);
        // SAFETY: a new allocation changes nothing that exists. The hint is only a wish: when it fails, any place will do.
        let mut p = unsafe { VirtualAlloc((hint & !(UNIT - 1)) as *const _, len, mode, bits) };
        if p.is_null() && hint != 0 {
            // SAFETY: as above.
            p = unsafe { VirtualAlloc(null(), len, mode, bits) };
        }
        if p.is_null() {
            return Err(Errno::ENOMEM);
        }
        self.blocks.insert(p as usize, (len, Kind::Private));
        Ok(p as usize)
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
        let size = file.metadata()?.len();
        if offset >= size {
            return self.map_zero(hint, len, prot);
        }
        let slack = offset as usize % UNIT;
        let from = offset - slack as u64;
        // Pages behind the end of the file cannot be mapped. A guest that touches them gets a fault, as on Linux.
        let bytes = ((len + slack) as u64).min(size - from) as usize;
        let handle = file.as_raw_handle();
        // SAFETY: the handle belongs to `file`. The section stays alive through its view after its handle is closed.
        unsafe {
            let (section, access, kind) = if shared {
                let rw = CreateFileMappingW(handle, null(), PAGE_READWRITE, 0, 0, null());
                if rw.is_null() {
                    let r = CreateFileMappingW(handle, null(), PAGE_READONLY, 0, 0, null());
                    (r, FILE_MAP_READ, Kind::SharedView)
                } else {
                    (rw, FILE_MAP_READ | FILE_MAP_WRITE, Kind::SharedView)
                }
            } else {
                let c = CreateFileMappingW(handle, null(), PAGE_WRITECOPY, 0, 0, null());
                (c, FILE_MAP_COPY, Kind::CopyView)
            };
            if section.is_null() {
                return Err(Errno::last());
            }
            let place = (hint & !(UNIT - 1)) as *const _;
            let (high, low) = ((from >> 32) as u32, from as u32);
            let mut view = MapViewOfFileEx(section, access, high, low, bytes, place);
            if view.Value.is_null() && hint != 0 {
                view = MapViewOfFileEx(section, access, high, low, bytes, null());
            }
            let error = Errno::last();
            CloseHandle(section);
            if view.Value.is_null() {
                return Err(error);
            }
            let base = view.Value as usize;
            self.blocks.insert(base, (bytes.next_multiple_of(GUEST_PAGE), kind));
            self.set(base, bytes, self.bits(prot, kind))?;
            Ok(base + slack)
        }
    }

    fn set(&self, at: usize, len: usize, bits: u32) -> Result<()> {
        let mut old = 0;
        // SAFETY: the range lies in a block of ours.
        if unsafe { VirtualProtect(at as *const _, len, bits, &mut old) } == 0 {
            Err(Errno::last())
        } else {
            Ok(())
        }
    }

    pub fn claim(&mut self, at: usize, len: usize) -> Result<()> {
        if super::window::contains(at) {
            super::window::claim(at, len);
            return Ok(());
        }
        let from = at & !(UNIT - 1);
        // SAFETY: a reservation fails when somebody has a part of the range.
        let p = unsafe { VirtualAlloc(from as *const _, at + len - from, MEM_RESERVE, PAGE_NOACCESS) };
        if p.is_null() {
            return Err(Errno::EEXIST);
        }
        self.blocks.insert(from, (at + len - from, Kind::Private));
        Ok(())
    }

    /// Commits pages of a private block. Their contents stay when they were committed before.
    fn commit(&self, at: usize, len: usize, bits: u32) -> Result<()> {
        // SAFETY: the range lies in a private block of ours.
        let p = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT, bits) };
        if p.is_null() { Err(Errno::ENOMEM) } else { Ok(()) }
    }

    pub fn map_zero_at(&mut self, _table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        for (from, to, kind) in self.parts(at, len) {
            match kind {
                None => {
                    self.claim(from, to - from).map_err(|_| Errno::ENOMEM)?;
                    if prot != 0 {
                        self.commit(from, to - from, self.bits(prot, Kind::Private))?;
                    }
                }
                Some(Kind::Private) => {
                    // SAFETY: the guest replaces this range, which lies in a private block.
                    unsafe { VirtualFree(from as *mut _, to - from, MEM_DECOMMIT) };
                    if prot != 0 {
                        self.commit(from, to - from, self.bits(prot, Kind::Private))?;
                    }
                }
                Some(Kind::CopyView) => {
                    self.set(from, to - from, PAGE_WRITECOPY)?;
                    // SAFETY: the range was made writable, and the pages become private copies.
                    unsafe { std::ptr::write_bytes(from as *mut u8, 0, to - from) };
                    self.set(from, to - from, self.bits(prot, Kind::CopyView))?;
                }
                // Zeros would go to the file.
                Some(Kind::SharedView) => return Err(Errno::ENOMEM),
            }
        }
        Ok(())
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
        if shared {
            if !at.is_multiple_of(UNIT) || !offset.is_multiple_of(UNIT as u64) || self.block_at(at).is_some()
            {
                return Err(Errno::ENOMEM);
            }
            let got = self.map_file(at, len, prot, file, offset, true)?;
            if got == at {
                return Ok(());
            }
            self.unmap(table, got, len)?;
            return Err(Errno::ENOMEM);
        }
        self.map_zero_at(table, at, len, PROT_READ | PROT_WRITE)?;
        // SAFETY: the range was mapped for writing in the line before, and nobody else knows it yet.
        let mut buf = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, len) };
        let mut from = offset;
        while !buf.is_empty() {
            match file.seek_read(buf, from) {
                Ok(0) => break,
                Ok(n) => {
                    buf = &mut buf[n..];
                    from += n as u64;
                }
                Err(e)
                    if e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_HANDLE_EOF as i32) =>
                {
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        self.protect(table, at, len, prot)
    }

    pub fn unmap(&mut self, table: &Table, at: usize, len: usize) -> Result<()> {
        for (from, to, kind) in self.parts(at, len) {
            let Some(kind) = kind else { continue };
            if super::window::contains(from) {
                // SAFETY: the guest gave this range back. The window stays reserved.
                unsafe { VirtualFree(from as *mut _, to - from, MEM_DECOMMIT) };
                super::window::give(from, to - from);
                continue;
            }
            let Some((start, size, _)) = self.block_at(from) else { continue };
            if table.union(start, start + size).is_none() {
                self.blocks.remove(&start);
                // SAFETY: no guest area lies in this block any more, and it was made by the matching call.
                unsafe {
                    if kind == Kind::Private {
                        VirtualFree(start as *mut _, 0, MEM_RELEASE);
                    } else {
                        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: start as *mut _ });
                    }
                }
            } else if kind == Kind::Private {
                // SAFETY: the guest gave this range back.
                unsafe { VirtualFree(from as *mut _, to - from, MEM_DECOMMIT) };
            } else {
                self.set(from, to - from, PAGE_NOACCESS)?;
            }
        }
        Ok(())
    }

    pub fn protect(&mut self, _table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        for (from, to, kind) in self.parts(at, len) {
            let Some(kind) = kind else { continue };
            if kind != Kind::Private {
                self.set(from, to - from, self.bits(prot, kind))?;
            } else if prot != 0 {
                self.commit(from, to - from, self.bits(prot, kind))?;
            } else {
                self.close(from, to)?;
            }
        }
        Ok(())
    }

    /// Takes all permissions from the pages in a range that are committed. Reserved pages have none.
    fn close(&self, from: usize, to: usize) -> Result<()> {
        let mut at = from;
        while at < to {
            // SAFETY: the structure is plain data, and the call only reads the tables of the system.
            let mut i: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: `i` has the size that is given.
            if unsafe { VirtualQuery(at as *const _, &mut i, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
                return Err(Errno::last());
            }
            let stop = (i.BaseAddress as usize + i.RegionSize).min(to);
            if i.State == MEM_COMMIT {
                self.set(at, stop - at, PAGE_NOACCESS)?;
            }
            at = stop;
        }
        Ok(())
    }

    pub fn discard(&mut self, table: &Table, at: usize, len: usize, prot: i32) -> Result<()> {
        self.map_zero_at(table, at, len, prot)
    }

    pub fn offer(&mut self, at: usize, len: usize) {
        if self.parts(at, len).iter().all(|p| p.2 == Some(Kind::Private)) {
            // SAFETY: the guest said that it does not need the contents. A failure changes nothing.
            unsafe { VirtualAlloc(at as *const _, len, MEM_RESET, PAGE_NOACCESS) };
        }
    }

    pub fn sync(&self, at: usize, len: usize) -> Result<()> {
        // SAFETY: the range is mapped.
        if unsafe { FlushViewOfFile(at as *const _, len) } == 0 { Err(Errno::last()) } else { Ok(()) }
    }
}
