//! Memory of a session that does nothing. Its changed pages are packed and come back all at once.
//!
//! macOS and Windows pack cold pages by themselves when memory gets scarce, but they still count them in full. Linux does it
//! only where somebody has set it up.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::*};

/// Pages next to each other are packed together, up to this many bytes.
const RUN: usize = 64 << 10;
/// Less than this is not worth the time.
const WORTH: usize = 256 << 10;

/// Closed parts lose all of their pages, so noise is copied. Elsewhere it stays where it is.
const CLOSES_ALL: bool = cfg!(windows);

const OPEN: u32 = 0;
const CHANGING: u32 = 1;
const CLOSED: u32 = 2;

/// Those whose pages [`on_fault`] can bring back.
static ALL: [AtomicPtr<Cold>; 32] = [const { AtomicPtr::new(std::ptr::null_mut()) }; 32];

/// Parts of the memory that are packed together.
pub struct Cold {
    state: AtomicU32,
    /// Belongs to whoever has changed the state to `CHANGING`.
    inner: UnsafeCell<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Start and length of each part.
    parts: Vec<(usize, usize)>,
    runs: Vec<Run>,
    bytes: Vec<u8>,
}

/// Pages that were packed.
struct Run {
    start: usize,
    len: usize,
    /// The end in `bytes`. It starts where the one before ends. Noise has as many bytes there as in its pages.
    end: usize,
}

/// What a fault was about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Touch {
    /// Packed pages came back.
    Closed,
    /// A page of a table from [`commit_late`](crate::commit_late) came.
    Late,
    /// Another thread has brought the page back in the meantime.
    Done,
}

// SAFETY: only the thread that has set the state to `CHANGING` uses `inner`.
unsafe impl Send for Cold {}
// SAFETY: as above.
unsafe impl Sync for Cold {}

impl Cold {
    /// `None` when the process has too many of them. Then a fault could not find the pages.
    pub fn new() -> Option<Box<Cold>> {
        let new = Box::into_raw(Box::new(Cold { state: AtomicU32::new(OPEN), inner: UnsafeCell::default() }));
        let null = std::ptr::null_mut();
        let known = ALL.iter().any(|place| place.compare_exchange(null, new, AcqRel, Relaxed).is_ok());
        // SAFETY: the pointer comes from the box above, and nobody else frees it.
        let new = unsafe { Box::from_raw(new) };
        known.then_some(new)
    }

    pub fn is_closed(&self) -> bool {
        self.state.load(Acquire) == CLOSED
    }

    /// Packs the changed pages of these parts, gives their memory back, and closes the parts. Returns the bytes of the pages and
    /// what is left of them, or `None` when everything is as before.
    ///
    /// # Safety
    /// Each part has whole pages of private memory that can be read and written. The system does not touch them until they are
    /// open again, as it would for a call that writes into a buffer. A thread that touches them gets a fault, which has to go to
    /// [`on_fault`].
    pub unsafe fn close(&self, parts: Vec<(usize, usize)>) -> Option<(usize, usize)> {
        self.state.compare_exchange(OPEN, CHANGING, AcqRel, Acquire).ok()?;
        // SAFETY: the state says that this thread has it.
        let inner = unsafe { &mut *self.inner.get() };
        inner.parts = parts;
        let packed = inner.pack();
        let done = packed.is_some_and(|(before, after)| before - after >= WORTH);
        if done {
            // SAFETY: the caller gives the parts away, and the runs are packed.
            unsafe { inner.shut() };
            self.state.store(CLOSED, Release);
            return packed;
        }
        inner.parts.iter().for_each(|&(start, len)| make_usable(start, len));
        *inner = Inner::default();
        self.state.store(OPEN, Release);
        None
    }

    /// Brings everything back. It takes no memory from the allocator, so a handler for faults can call it. When another thread
    /// does it already, this waits for the end.
    pub fn open(&self) {
        loop {
            match self.state.compare_exchange(CLOSED, CHANGING, AcqRel, Acquire) {
                Ok(_) => break,
                Err(OPEN) => return,
                Err(_) => std::thread::yield_now(),
            }
        }
        // SAFETY: the state says that this thread has it.
        unsafe { (*self.inner.get()).bring_back() };
        self.state.store(OPEN, Release);
    }

    /// Frees the packed bytes after [`open`](Self::open).
    pub fn forget(&self) {
        if self.state.compare_exchange(OPEN, CHANGING, AcqRel, Acquire).is_ok() {
            // SAFETY: the state says that this thread has it.
            let inner = unsafe { &mut *self.inner.get() };
            // The parts stay, for a thread whose fault is still on its way to the handler.
            (inner.runs, inner.bytes) = (Vec::new(), Vec::new());
            self.state.store(OPEN, Release);
        }
    }

    /// Whether the address lies in a part that is or was closed.
    fn has(&self, address: usize) -> bool {
        while self.state.load(Acquire) == CHANGING {
            std::thread::yield_now();
        }
        // SAFETY: only `close` changes the parts. It comes seconds after the last `open`, and a fault takes microseconds.
        let parts = unsafe { &(*self.inner.get()).parts };
        parts.iter().any(|&(start, len)| (start..start + len).contains(&address))
    }
}

impl Drop for Cold {
    fn drop(&mut self) {
        self.open();
        let own = std::ptr::from_mut(self);
        for place in &ALL {
            let _ = place.compare_exchange(own, std::ptr::null_mut(), AcqRel, Relaxed);
        }
    }
}

/// For the handler of memory faults: brings a page back, or gives a table its page. Then the instruction can run again. None
/// when the address belongs to nothing of that.
pub fn on_fault(address: usize) -> Option<Touch> {
    let mut known = false;
    for place in &ALL {
        // SAFETY: a `Cold` leaves the list before its memory goes away, and its owner uses the pages for longer than that.
        if let Some(cold) = unsafe { place.load(Acquire).as_ref() }
            && cold.has(address)
        {
            if cold.is_closed() {
                cold.open();
                return Some(Touch::Closed);
            }
            known = true;
        }
    }
    if crate::late::commit_at(address) {
        return Some(Touch::Late);
    }
    known.then_some(Touch::Done)
}

impl Inner {
    /// Packs the changed pages. The parts can only be read afterwards.
    fn pack(&mut self) -> Option<(usize, usize)> {
        let mut found = Vec::new();
        for &(start, len) in &self.parts {
            found.extend(crate::map::changed_pages(start, len)?);
        }
        let all: usize = found.iter().map(|(_, len)| len).sum();
        if all < WORTH {
            return None;
        }
        for &(start, len) in &self.parts {
            if !protect(start, len, Access::Read) {
                return None;
            }
        }
        // Pages of it that stay unused cost nothing.
        self.bytes = Vec::with_capacity(all + RUN);
        let mut before = 0;
        for (first, len) in found {
            for start in (first..first + len).step_by(RUN) {
                let len = RUN.min(first + len - start);
                // SAFETY: these pages lie in a part, which can be read, and nobody can write to it now.
                let pages = unsafe { std::slice::from_raw_parts(start as *const u8, len) };
                let at = self.bytes.len();
                if crate::pack(pages, &mut self.bytes, len / 8 * 7) {
                    self.runs.push(Run { start, len, end: self.bytes.len() });
                    before += len;
                } else {
                    self.bytes.truncate(at);
                    if CLOSES_ALL {
                        self.bytes.extend_from_slice(pages);
                        self.runs.push(Run { start, len, end: self.bytes.len() });
                        before += len;
                    }
                }
            }
        }
        Some((before, self.bytes.len()))
    }

    /// Closes the parts and drops the pages that are packed.
    ///
    /// # Safety
    /// As for [`Cold::close`].
    unsafe fn shut(&mut self) {
        for &(start, len) in &self.parts {
            // If the system refuses, the pages can still be read, and wrong reads are not noticed. Nobody makes them.
            protect(start, len, Access::Nothing);
        }
        for run in &self.runs {
            // SAFETY: the contents are packed, and the caller says that nobody uses the pages.
            unsafe { drop_pages(run.start, run.len) };
        }
    }

    fn bring_back(&mut self) {
        let mut runs = self.runs.iter().peekable();
        let mut from = 0;
        for &(start, len) in &self.parts {
            let mut open = start;
            while let Some(run) = runs.next_if(|run| (start..start + len).contains(&run.start)) {
                // Pages behind the run stay closed until they are right, for threads that touch them meanwhile.
                let end = run.start + run.len;
                make_usable(open, end - open);
                populate(run.start, run.len);
                // SAFETY: the pages belong to the part and are open now.
                let pages = unsafe { std::slice::from_raw_parts_mut(run.start as *mut u8, run.len) };
                let bytes = &self.bytes[from..run.end];
                if bytes.len() == run.len {
                    pages.copy_from_slice(bytes);
                } else if !crate::unpack(bytes, pages) {
                    // Somebody has written over the packed bytes.
                    std::process::abort();
                }
                (from, open) = (run.end, end);
            }
            if open < start + len {
                make_usable(open, start + len - open);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Nothing,
    Read,
    Write,
}

/// Opens closed pages. When the system refuses that, the memory of the program is lost, and it cannot go on.
fn make_usable(start: usize, len: usize) {
    if !protect(start, len, Access::Write) {
        std::process::abort();
    }
}

fn protect(start: usize, len: usize, access: Access) -> bool {
    #[cfg(unix)]
    {
        let how = match access {
            Access::Nothing => libc::PROT_NONE,
            Access::Read => libc::PROT_READ,
            Access::Write => libc::PROT_READ | libc::PROT_WRITE,
        };
        // SAFETY: the range belongs to a part, whose owner has given it to `Cold::close`.
        unsafe { libc::mprotect(start as *mut _, len, how) == 0 }
    }
    #[cfg(windows)]
    // SAFETY: as above. Pages that are committed again contain zeros.
    unsafe {
        use windows_sys::Win32::System::Memory::*;
        let (p, mut old) = (start as *mut std::ffi::c_void, 0);
        match access {
            Access::Nothing => VirtualFree(p, len, MEM_DECOMMIT) != 0,
            Access::Read => VirtualProtect(p, len, PAGE_READONLY, &mut old) != 0,
            Access::Write => {
                !VirtualAlloc(p, len, MEM_COMMIT, PAGE_READWRITE).is_null()
                    && VirtualProtect(p, len, PAGE_READWRITE, &mut old) != 0
            }
        }
    }
}

/// Takes all pages of a range at once, which is cheaper than a fault for each. Without it they come one by one.
fn populate(start: usize, len: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the call does not change the contents of the pages.
    unsafe {
        const MADV_POPULATE_WRITE: i32 = 23;
        let _ = libc::madvise(start as *mut _, len, MADV_POPULATE_WRITE);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = (start, len);
}

/// # Safety
/// The range has whole private pages that nobody can touch, and whose contents nobody needs.
unsafe fn drop_pages(start: usize, len: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the caller owns the range. If the system refuses, the pages only stay in memory.
    unsafe {
        libc::madvise(start as *mut _, len, libc::MADV_DONTNEED);
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    // SAFETY: the caller owns the range, and a new mapping takes its place.
    unsafe {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | libc::MAP_NORESERVE;
        libc::mmap(start as *mut _, len, libc::PROT_NONE, flags, -1, 0);
    }
    #[cfg(windows)]
    let _ = (start, len);
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEN: usize = 4 << 20;

    /// Memory with numbers in each third part of 100 KB, and noise at the end.
    fn area() -> *mut u8 {
        let p = crate::pages::reserve(LEN).unwrap();
        // SAFETY: the memory is new.
        unsafe {
            assert!(crate::pages::commit(p, LEN));
            // A session has small pages, too.
            #[cfg(target_os = "linux")]
            libc::madvise(p.cast(), LEN, libc::MADV_NOHUGEPAGE);
            let bytes = std::slice::from_raw_parts_mut(p, LEN);
            for part in bytes.chunks_mut(100_000).step_by(3) {
                part.iter_mut().enumerate().for_each(|(i, b)| *b = (i / 7) as u8);
            }
            let mut seed = 1u32;
            for b in &mut bytes[LEN - 100_000..] {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                *b = (seed >> 16) as u8;
            }
        }
        p
    }

    fn sum(p: *const u8) -> u64 {
        // SAFETY: the area has this length and is open.
        let bytes = unsafe { std::slice::from_raw_parts(p, LEN) };
        bytes.iter().enumerate().map(|(i, b)| (i as u64 + 1) * u64::from(*b)).fold(0, u64::wrapping_add)
    }

    fn resident(p: *const u8) -> usize {
        crate::map::changed_pages(p as usize, LEN).unwrap().iter().map(|r| r.1).sum()
    }

    #[test]
    fn pages_go_and_come_back() {
        let (p, cold) = (area(), Cold::new().unwrap());
        assert!(resident(p) < LEN * 2 / 3, "pages that nobody has touched are left out");
        let before = sum(p);
        let other = p as usize + (2 << 20);
        for _ in 0..3 {
            // Pages that were only read are in the list, too.
            let pages = resident(p);
            let parts = vec![(p as usize, 1 << 20), (other, LEN - (2 << 20))];
            // SAFETY: nobody else knows the memory.
            let (from, to) = unsafe { cold.close(parts) }.expect("it is worth it");
            assert!(cold.is_closed() && to < from / 4, "{from} bytes became {to}");
            // Closed pages of Windows cannot be read.
            assert!(cfg!(windows) || resident(p) <= pages - from);
            // SAFETY: as above. It is closed already.
            assert!(unsafe { cold.close(Vec::new()) }.is_none());
            assert_eq!(on_fault(p as usize + (1 << 20)), None, "it lies between the parts");
            assert_eq!(on_fault(other + 5), Some(Touch::Closed));
            assert_eq!(on_fault(other + 5), Some(Touch::Done), "a second thread with the same fault goes on");
            cold.forget();
            assert_eq!(sum(p), before);
            // SAFETY: the memory is open again.
            unsafe { p.write(p.read()) };
        }
        drop(cold);
        assert_eq!(on_fault(other), None);
    }

    #[test]
    fn little_memory_stays() {
        let (p, cold) = (area(), Cold::new().unwrap());
        let before = sum(p);
        // SAFETY: nobody else knows the memory.
        assert!(unsafe { cold.close(vec![(p as usize, 128 << 10)]) }.is_none());
        assert!(!cold.is_closed());
        assert_eq!(sum(p), before);
        // SAFETY: as above. The end of a closed part comes back when its owner goes away.
        assert!(unsafe { cold.close(vec![(p as usize, LEN)]) }.is_some());
        drop(cold);
        assert_eq!(sum(p), before);
    }
}
