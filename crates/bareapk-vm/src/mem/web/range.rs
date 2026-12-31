//! The range of the runtime in a browser: a fixed part of the one memory that the program has.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::layout::{META_START, RESERVED};
use super::sys;

/// What a session may do with a mapped file. It never changes the file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Read,
    /// Writes stay in the memory of the program, as all do here.
    Copy,
}

pub struct Range(());

const BASE: *mut u8 = std::ptr::with_exposed_provenance_mut(0);

/// Whether a runtime has the range. It has a fixed place, so there is one at a time.
static IS_TAKEN: AtomicBool = AtomicBool::new(false);
/// Whether an earlier runtime has left something there.
static IS_USED: AtomicBool = AtomicBool::new(false);

fn invalid(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}

/// Takes the memory of the range, and behind it all the rest up to the limit that the page has set, for the allocator. It has to
/// be the first memory that the program asks for, because the range has a fixed place. No thread may run yet, see
/// [`bareapk_mem::reserve`]. The memory never grows after this, so an app that needs more hears that there is none.
pub fn prepare() -> io::Result<()> {
    const PAGE: usize = 1 << 16;
    /// The limit of the program. No page can set a higher one. Pages that nobody touches cost the computer nothing.
    const MOST: usize = 1 << 30;
    static DONE: OnceLock<Result<(), String>> = OnceLock::new();
    let take = || {
        let start = META_START as usize;
        match std::arch::wasm32::memory_grow::<0>((RESERVED - start) / PAGE) {
            usize::MAX => Err(format!("the browser does not give {} MB of memory", RESERVED >> 20)),
            page if page * PAGE == start => {
                bareapk_mem::reserve(MOST - RESERVED);
                // The pages behind the last piece are too few for another one. Nobody uses them, but they could still grow.
                while std::arch::wasm32::memory_grow::<0>(1) != usize::MAX {}
                Ok(())
            }
            page => Err(format!("the program has {} MB before the runtime starts", (page * PAGE) >> 20)),
        }
    };
    DONE.get_or_init(take).clone().map_err(io::Error::other)
}

impl Range {
    pub fn whole() -> io::Result<Range> {
        prepare()?;
        if IS_TAKEN.swap(true, AcqRel) {
            return Err(io::Error::other("a second runtime in the same program"));
        }
        if IS_USED.swap(true, AcqRel) {
            let start = META_START as usize;
            // SAFETY: the owner of the range is gone, and with it all that lay in its parts.
            unsafe { std::ptr::write_bytes(BASE.wrapping_add(start), 0, RESERVED - start) };
        }
        Ok(Range(()))
    }

    pub fn with_window() -> io::Result<Range> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "machine code of apps does not run in a browser"))
    }

    pub fn base(&self) -> *mut u8 {
        BASE
    }

    fn check(at: usize, len: usize) -> io::Result<()> {
        let is_inside = at >= META_START as usize && at.checked_add(len).is_some_and(|end| end <= RESERVED);
        if !is_inside || len == 0 || !at.is_multiple_of(sys::PAGE) {
            return Err(invalid("a part that does not fit into the range"));
        }
        Ok(())
    }

    /// Lets [`sys::commit`] work on a part, which needs nothing here.
    pub fn open(&self, _at: usize, _len: usize) -> io::Result<()> {
        Ok(())
    }

    /// Reads `len` bytes of a file to a place. The rest of the last page reads as zeros, because nobody has used it.
    pub fn map_file(
        &self,
        at: usize,
        mut file: &File,
        offset: u64,
        len: usize,
        _access: Access,
    ) -> io::Result<()> {
        /// Two threads can read the same file, and it has one position.
        static READS: Mutex<()> = Mutex::new(());
        Self::check(at, len)?;
        let to = self.base().wrapping_add(at);
        // SAFETY: the part lies in the range, which belongs to this value, and the caller says that it is free.
        let to = unsafe { std::slice::from_raw_parts_mut(to, len) };
        let _turn = READS.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(to)
    }
}

impl Drop for Range {
    /// Whoever comes next writes zeros. Mostly nobody does, because the program ends.
    fn drop(&mut self) {
        IS_TAKEN.store(false, Release);
    }
}
