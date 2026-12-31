//! A reserved range of addresses that memory and files go into.
//!
//! Unix can put a mapping over any pages of a reservation. Windows cannot: there the range is a placeholder that is cut into
//! parts, and each part becomes memory or a view of a file once.

use std::fs::File;
use std::io;

#[cfg(target_vendor = "apple")]
use super::layout::{CODE_END, CODE_RUN};
use super::layout::{GUARD, GUESTS_START, RESERVED};
use super::sys;

/// What a session may do with a mapped file. It never changes the file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Read,
    /// Writes go to a copy of the page that belongs to this process.
    Copy,
    /// The file has machine code, and is open for that, see [`sys::open_code`]. Other systems map such files without a range.
    #[cfg(windows)]
    Run,
}

pub struct Range {
    base: *mut u8,
    len: usize,
    /// The range is the window of a guest with addresses of 32 bits, and only its ends belong to this value.
    is_window: bool,
    #[cfg(windows)]
    parts: std::sync::Mutex<windows::Parts>,
}

// SAFETY: the pointer names a reservation that lives as long as the value. Users synchronize its contents.
unsafe impl Send for Range {}
// SAFETY: as above.
unsafe impl Sync for Range {}

fn invalid(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}

/// For a program that runs in a browser: takes the memory of the runtime, which has a fixed place there. Call it first, before
/// the program allocates much. Elsewhere it does nothing.
pub fn prepare() -> io::Result<()> {
    Ok(())
}

impl Range {
    /// The window of a guest with addresses of 32 bits, whose ends are for the runtime.
    pub fn with_window() -> io::Result<Range> {
        let range = Range::ends_of_window(GUESTS_START as usize)
            .map_err(|e| io::Error::other(format!("a second runtime with 32-bit code: {e}")))?;
        #[cfg(target_vendor = "apple")]
        // SAFETY: the part belongs to the runtime, and nobody uses it yet.
        if !unsafe {
            sys::replace_with_code(range.base().add(CODE_RUN as usize), (CODE_END - CODE_RUN) as usize)
        } {
            return Err(io::Error::other("another thread took the addresses for code"));
        }
        Ok(range)
    }

    /// The whole range, with a part that can hold code of this process.
    pub fn whole() -> io::Result<Range> {
        #[cfg(target_vendor = "apple")]
        {
            // The system gives such memory only when it is new, and not at a fixed place. So the range gets a hole, and the memory
            // for code goes there. Another thread can take the hole first, and then a new range has to be made.
            const TRIES: usize = 16;
            let len = (CODE_END - CODE_RUN) as usize;
            for _ in 0..TRIES {
                let base = sys::reserve_aligned(RESERVED + GUARD, RESERVED)?;
                // SAFETY: the hole lies in the range that was reserved in the line above, and nobody uses it yet.
                if unsafe { sys::replace_with_code(base.add(CODE_RUN as usize), len) } {
                    // SAFETY: the reservation is new, and the hole in it is full again.
                    return Ok(unsafe { Range::from_reservation(base, RESERVED + GUARD) });
                }
                // SAFETY: as above. What another thread has put into the hole stays.
                unsafe {
                    sys::release(base, CODE_RUN as usize);
                    sys::release(base.add(CODE_END as usize), RESERVED + GUARD - CODE_END as usize);
                }
            }
            Err(io::Error::other("other threads took the addresses for code"))
        }
        #[cfg(all(unix, not(target_vendor = "apple")))]
        {
            let base = sys::reserve_aligned(RESERVED + GUARD, RESERVED)?;
            // SAFETY: the reservation is new, and nobody else has it.
            Ok(unsafe { Range::from_reservation(base, RESERVED + GUARD) })
        }
        #[cfg(windows)]
        Range::new(RESERVED + GUARD, RESERVED)
    }

    /// Takes over a reservation that starts at `base`, made by [`sys::reserve_aligned`] or cut out of one.
    ///
    /// # Safety
    /// The whole range belongs to the new value, which releases it at its end.
    #[cfg(unix)]
    pub unsafe fn from_reservation(base: *mut u8, len: usize) -> Range {
        Range { base, len, is_window: false }
    }

    #[cfg(windows)]
    pub fn new(len: usize, align: usize) -> io::Result<Range> {
        let base = windows::placeholder(len, align)?;
        Ok(Range { base, len, is_window: false, parts: std::sync::Mutex::new(windows::Parts::new(len)) })
    }

    /// The ends of the window that guests with addresses of 32 bits live in. Their own part starts at `first`.
    pub fn ends_of_window(first: usize) -> io::Result<Range> {
        const LEN: usize = 1 << 32;
        let base = bareapk_os::window::take_ends(first).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Range {
            base: std::ptr::with_exposed_provenance_mut(base as usize),
            len: LEN,
            is_window: true,
            #[cfg(windows)]
            parts: std::sync::Mutex::new(windows::Parts::new(LEN)),
        })
    }

    pub fn base(&self) -> *mut u8 {
        self.base
    }

    fn check(&self, at: usize, len: usize) -> io::Result<()> {
        let inside = at.checked_add(len).is_some_and(|end| end <= self.len);
        if !inside || len == 0 || !at.is_multiple_of(sys::PAGE) {
            return Err(invalid("a part that does not fit into the range"));
        }
        Ok(())
    }

    /// True if parts of the range can be views of files. The range for 32-bit guests is one reservation.
    #[cfg(windows)]
    pub fn has_views(&self) -> bool {
        !self.is_window
    }

    /// Lets [`sys::commit`] work on a part. Each part is opened once and is never the place of a file.
    pub fn open(&self, at: usize, len: usize) -> io::Result<()> {
        self.check(at, len)?;
        #[cfg(windows)]
        if !self.is_window {
            self.parts.lock().unwrap_or_else(|e| e.into_inner()).memory(self.base, at, len)?;
        }
        Ok(())
    }

    /// Maps `len` bytes of a file. The rest of the last page reads as zeros. The part is free, and `offset` is a multiple of
    /// 64 KB like its start.
    pub fn map_file(
        &self,
        at: usize,
        file: &File,
        offset: u64,
        len: usize,
        access: Access,
    ) -> io::Result<()> {
        self.check(at, len)?;
        if !offset.is_multiple_of(sys::PAGE as u64) {
            return Err(invalid("a part of a file that does not start at a multiple of 64 KB"));
        }
        // Pages behind the end of a file cannot be read, and that would show much later.
        if offset.checked_add(len as u64).is_none_or(|end| file.metadata().is_ok_and(|m| end > m.len())) {
            return Err(invalid("a part of a file behind its end"));
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let write = if access == Access::Copy { libc::PROT_WRITE } else { 0 };
            let flags = libc::MAP_PRIVATE | libc::MAP_FIXED;
            // SAFETY: the part lies in the reservation, which belongs to this value, and the caller says that it is free.
            let p = unsafe {
                let to = self.base.add(at).cast();
                libc::mmap(to, len, libc::PROT_READ | write, flags, file.as_raw_fd(), offset as libc::off_t)
            };
            if p == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(()) }
        }
        #[cfg(windows)]
        if self.is_window {
            // The window is one reservation, and a view needs a placeholder. So the part gets a copy.
            use std::os::windows::fs::FileExt;
            // SAFETY: the part lies in the reservation, and the caller says that it is free. After the first call it is memory.
            let to = unsafe {
                sys::commit(self.base.add(at), len.next_multiple_of(sys::PAGE))?;
                std::slice::from_raw_parts_mut(self.base.add(at), len)
            };
            let mut done = 0;
            while done < len {
                match file.seek_read(&mut to[done..], offset + done as u64)? {
                    0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                    n => done += n,
                }
            }
            Ok(())
        } else {
            self.parts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .view(self.base, at, file, offset, len, access)
        }
    }
}

impl Drop for Range {
    fn drop(&mut self) {
        if self.is_window {
            // SAFETY: the owner of the range is gone, and with it all that lies in its parts.
            return unsafe { bareapk_os::window::give_ends() };
        }
        #[cfg(unix)]
        // SAFETY: the reservation belongs to this value, and mappings of files in it go with it.
        unsafe {
            sys::release(self.base, self.len);
        }
        #[cfg(windows)]
        self.parts.lock().unwrap_or_else(|e| e.into_inner()).release(self.base);
    }
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Memory::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use super::{Access, invalid};

    /// Pages have this size on each Windows, and parts consist of whole ones.
    const PAGE: usize = 4096;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Kind {
        Placeholder,
        Memory,
        View,
    }

    /// All parts in their order: start, end and kind.
    pub struct Parts(Vec<(usize, usize, Kind)>);

    pub fn placeholder(len: usize, align: usize) -> io::Result<*mut u8> {
        let mut wanted = MEM_ADDRESS_REQUIREMENTS { Alignment: align, ..Default::default() };
        let mut parameter = MEM_EXTENDED_PARAMETER::default();
        parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
        parameter.Anonymous2.Pointer = (&raw mut wanted).cast();
        let how = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
        // SAFETY: a new reservation at an address that the system chooses touches no existing memory.
        let p =
            unsafe { VirtualAlloc2(GetCurrentProcess(), null(), len, how, PAGE_NOACCESS, &mut parameter, 1) };
        if p.is_null() { Err(io::Error::last_os_error()) } else { Ok(p.cast()) }
    }

    impl Parts {
        pub fn new(len: usize) -> Parts {
            Parts(vec![(0, len, Kind::Placeholder)])
        }

        /// Cuts a placeholder of exactly this place out of a larger one, and gives its number.
        fn cut(&mut self, base: *mut u8, at: usize, len: usize) -> io::Result<usize> {
            let (start, end) = (at, at + len);
            let i = self
                .0
                .iter()
                .position(|p| p.0 <= start && end <= p.1 && p.2 == Kind::Placeholder)
                .ok_or_else(|| invalid("a part of the range that is in use"))?;
            let (from, to, _) = self.0[i];
            if (from, to) == (start, end) {
                return Ok(i);
            }
            // SAFETY: the place lies in a placeholder of this range, which has no contents.
            let ok = unsafe { VirtualFree(base.add(at).cast(), len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let pieces = [(from, start), (start, end), (end, to)];
            let new = pieces.into_iter().filter(|(a, b)| a < b).map(|(a, b)| (a, b, Kind::Placeholder));
            self.0.splice(i..=i, new);
            Ok(i + usize::from(from < start))
        }

        pub fn memory(&mut self, base: *mut u8, at: usize, len: usize) -> io::Result<()> {
            let i = self.cut(base, at, len.next_multiple_of(PAGE))?;
            let how = MEM_RESERVE | MEM_REPLACE_PLACEHOLDER;
            let (to, len) = (base.wrapping_add(at).cast_const().cast(), len.next_multiple_of(PAGE));
            // SAFETY: the placeholder has exactly this place, and nobody uses it.
            let p = unsafe { VirtualAlloc2(GetCurrentProcess(), to, len, how, PAGE_NOACCESS, null_mut(), 0) };
            if p.is_null() {
                return Err(io::Error::last_os_error());
            }
            self.0[i].2 = Kind::Memory;
            Ok(())
        }

        pub fn view(
            &mut self,
            base: *mut u8,
            at: usize,
            file: &File,
            offset: u64,
            len: usize,
            access: Access,
        ) -> io::Result<()> {
            // The part has whole pages, and the view the exact length: one that is rounded up behind the end of the file is
            // refused. The system maps the last page completely.
            let i = self.cut(base, at, len.next_multiple_of(PAGE))?;
            let protection = match access {
                Access::Read => PAGE_READONLY,
                Access::Copy => PAGE_WRITECOPY,
                Access::Run => PAGE_EXECUTE_READ,
            };
            // SAFETY: the handle belongs to `file`. The section lives on through its view after its own handle is closed. The
            // placeholder has exactly the place of the view.
            unsafe {
                let handle = file.as_raw_handle() as HANDLE;
                let section = CreateFileMappingW(handle, null(), protection, 0, 0, null());
                if section.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let to = base.add(at).cast_const().cast();
                let how = MEM_REPLACE_PLACEHOLDER;
                let me = GetCurrentProcess();
                let view = MapViewOfFile3(section, me, to, offset, len, how, protection, null_mut(), 0);
                let error = io::Error::last_os_error();
                CloseHandle(section);
                if view.Value.is_null() {
                    return Err(error);
                }
            }
            self.0[i].2 = Kind::View;
            Ok(())
        }

        pub fn release(&mut self, base: *mut u8) {
            for (start, _, kind) in self.0.drain(..) {
                let p = base.wrapping_add(start);
                // SAFETY: each part was made once by this range, which goes away now.
                unsafe {
                    match kind {
                        Kind::View => UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: p.cast() }),
                        _ => VirtualFree(p.cast(), 0, MEM_RELEASE),
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEN: usize = 1 << 32;

    fn new() -> Range {
        #[cfg(unix)]
        // SAFETY: the reservation is new, and nobody else has it.
        unsafe {
            Range::from_reservation(sys::reserve_aligned(LEN, LEN).unwrap(), LEN)
        }
        #[cfg(windows)]
        Range::new(LEN, LEN).unwrap()
    }

    #[test]
    fn memory_and_files_lie_side_by_side() {
        let path = std::env::temp_dir().join(format!("bareapk-range-{}", std::process::id()));
        // Two units and a bit, so the last page is not full.
        let bytes: Vec<u8> = (0..sys::PAGE * 2 + 100).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let file = File::open(&path).unwrap();
        for _ in 0..3 {
            let range = new();
            let (base, page) = (range.base(), sys::PAGE);
            assert!(base.addr().is_multiple_of(LEN));
            range.open(page, page * 2).unwrap();
            range.map_file(page * 3, &file, 0, bytes.len(), Access::Read).unwrap();
            range.map_file(page * 8, &file, page as u64, page + 100, Access::Copy).unwrap();
            range.open(LEN - page, page).unwrap();
            // SAFETY: all places lie in parts that were made above.
            unsafe {
                sys::commit(base.add(page), page * 2).unwrap();
                base.add(page * 3 - 1).write(9);
                let seen = std::slice::from_raw_parts(base.add(page * 3), bytes.len());
                assert_eq!(seen, bytes);
                assert_eq!(base.add(page * 3 + bytes.len()).read(), 0, "behind the end of the file");
                let copy = base.add(page * 8);
                assert_eq!((copy.read(), copy.add(page + 99).read()), (bytes[page], bytes[page * 2 + 99]));
                copy.write(77);
                assert_eq!((copy.read(), seen[page]), (77, bytes[page]), "a write stays in its own part");
            }
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_ends_of_a_window_take_files_too() {
        const FIRST: usize = 0x8000_0000;
        let path = std::env::temp_dir().join(format!("bareapk-range-window-{}", std::process::id()));
        std::fs::write(&path, [7; 5000]).unwrap();
        let file = File::open(&path).unwrap();
        for _ in 0..2 {
            let range = Range::ends_of_window(FIRST).unwrap();
            assert!(Range::ends_of_window(FIRST).is_err(), "one runtime at a time");
            range.map_file(sys::PAGE, &file, 0, 5000, Access::Copy).unwrap();
            // SAFETY: the file was mapped there, and the part is new in each round.
            unsafe {
                let p = range.base().add(sys::PAGE);
                assert_eq!((p.read(), p.add(4999).read(), p.add(5000).read()), (7, 7, 0));
                p.write(1);
            }
        }
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn wrong_parts_are_refused() {
        let path = std::env::temp_dir().join(format!("bareapk-range-bad-{}", std::process::id()));
        std::fs::write(&path, [1; 100]).unwrap();
        let file = File::open(&path).unwrap();
        let range = new();
        let page = sys::PAGE;
        assert!(range.map_file(page, &file, 0, 101, Access::Read).is_err(), "longer than the file");
        assert!(range.map_file(page, &file, 100, 1, Access::Read).is_err(), "an odd place in the file");
        assert!(range.map_file(page + 1, &file, 0, 100, Access::Read).is_err(), "an odd place in memory");
        assert!(range.map_file(LEN, &file, 0, 100, Access::Read).is_err() && range.open(LEN, page).is_err());
        range.map_file(page, &file, 0, 100, Access::Read).unwrap();
        drop((range, file));
        std::fs::remove_file(&path).unwrap();
    }
}
