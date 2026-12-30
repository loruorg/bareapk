//! Memory of a session that does nothing. Its changed pages are packed and come back all at once.
//!
//! Only sessions on Linux do it. macOS and Windows pack cold pages by themselves when memory gets scarce, and Linux does so
//! only where somebody has set it up.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

/// Pages next to each other are packed together, up to this many bytes.
const RUN: usize = 64 << 10;
/// Less than this is not worth the time.
const WORTH: usize = 256 << 10;

/// Closed parts lose all of their pages, so noise is copied. Elsewhere it stays where it is.
const CLOSES_ALL: bool = cfg!(windows);

const OPEN: u32 = 0;
const CHANGING: u32 = 1;
const CLOSED: u32 = 2;

/// All that there can be in a process. They are never freed, because a fault in any thread looks at each of them.
static ALL: [Place; 32] = [const { Place::new() }; 32];

/// Parts of the memory that are packed together.
pub struct Cold(&'static Place);

struct Place {
    is_taken: AtomicBool,
    state: AtomicU32,
    /// Belongs to whoever has changed the state to `CHANGING`.
    inner: UnsafeCell<Inner>,
}

struct Inner {
    /// Start and length of each part.
    parts: Vec<(usize, usize)>,
    /// Start and length of the pages between those that are changed.
    unchanged: Vec<(usize, usize)>,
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
unsafe impl Sync for Place {}

impl Place {
    const fn new() -> Place {
        let inner =
            Inner { parts: Vec::new(), unchanged: Vec::new(), runs: Vec::new(), bytes: Vec::new() };
        Place { is_taken: AtomicBool::new(false), state: AtomicU32::new(OPEN), inner: UnsafeCell::new(inner) }
    }

    /// Calls `f` with the state and the contents. `f` returns the new state. Others wait meanwhile, also in a handler for faults.
    fn change<R>(&self, f: impl FnOnce(u32, &mut Inner) -> (u32, R)) -> R {
        let before = loop {
            let now = self.state.load(Relaxed);
            if now != CHANGING && self.state.compare_exchange_weak(now, CHANGING, Acquire, Relaxed).is_ok() {
                break now;
            }
            std::thread::yield_now();
        };
        // SAFETY: the state says that this thread has it.
        let (after, result) = f(before, unsafe { &mut *self.inner.get() });
        self.state.store(after, Release);
        result
    }

    fn open(&self) {
        self.change(|state, inner| {
            if state == CLOSED {
                inner.bring_back();
            }
            (OPEN, ())
        });
    }
}

impl Cold {
    /// `None` when the process has too many of them. Then a fault could not find the pages.
    pub fn new() -> Option<Cold> {
        if !cfg!(any(target_os = "linux", target_os = "android")) {
            // The other systems pack cold pages by themselves.
            return None;
        }
        ALL.iter().find(|place| !place.is_taken.swap(true, AcqRel)).map(Cold)
    }

    pub fn is_closed(&self) -> bool {
        self.0.state.load(Acquire) == CLOSED
    }

    /// Packs the changed pages of these parts, gives their memory back, and closes the parts. Returns the bytes of the pages and
    /// what is left of them, or `None` when everything is as before.
    ///
    /// # Safety
    /// Each part has whole pages of private memory that can be read and written. The system does not touch them until they are
    /// open again, as it would for a call that writes into a buffer. A thread that touches them gets a fault, which has to go to
    /// [`on_fault`].
    pub unsafe fn close(&self, parts: Vec<(usize, usize)>) -> Option<(usize, usize)> {
        self.0.change(|state, inner| {
            if state == CLOSED {
                return (CLOSED, None);
            }
            inner.parts = parts;
            match inner.pack() {
                Some((before, after)) if before >= after + WORTH => {
                    // SAFETY: the caller gives the parts away, and the runs are packed.
                    unsafe { inner.shut() };
                    (CLOSED, Some((before, after)))
                }
                _ => {
                    inner.parts.iter().for_each(|&(start, len)| make_usable(start, len));
                    inner.forget();
                    (OPEN, None)
                }
            }
        })
    }

    /// Brings everything back. It takes no memory from the allocator, so a handler for faults can call it. When another thread
    /// does it already, this waits for the end.
    pub fn open(&self) {
        self.0.open();
    }

    /// Frees the packed bytes after [`open`](Self::open). The parts stay known, for a thread whose fault is still on its way to
    /// the handler.
    pub fn forget(&self) {
        self.0.change(|state, inner| {
            if state == OPEN {
                inner.forget();
            }
            (state, ())
        });
    }
}

impl Drop for Cold {
    fn drop(&mut self) {
        self.0.open();
        self.0.change(|state, inner| {
            inner.forget();
            inner.parts = Vec::new();
            (state, ())
        });
        self.0.is_taken.store(false, Release);
    }
}

/// For the handler of memory faults: brings a page back, or gives a table its page. Then the instruction can run again. None
/// when the address belongs to nothing of that.
pub fn on_fault(address: usize) -> Option<Touch> {
    let mut known = false;
    for place in ALL.iter().filter(|place| place.is_taken.load(Acquire)) {
        let found = place.change(|state, inner| {
            if !inner.parts.iter().any(|&(start, len)| (start..start + len).contains(&address)) {
                return (state, None);
            }
            if state == CLOSED {
                inner.bring_back();
            }
            (OPEN, Some(state == CLOSED))
        });
        match found {
            Some(true) => return Some(Touch::Closed),
            Some(false) => known = true,
            None => {}
        }
    }
    if crate::late::commit_at(address) {
        return Some(Touch::Late);
    }
    known.then_some(Touch::Done)
}

impl Inner {
    fn forget(&mut self) {
        (self.unchanged, self.runs, self.bytes) = (Vec::new(), Vec::new(), Vec::new());
    }

    /// Packs the changed pages. The parts can only be read afterwards.
    fn pack(&mut self) -> Option<(usize, usize)> {
        let mut found = Vec::new();
        for &(start, len) in &self.parts {
            // First the protection, so that no change comes after the list.
            if !protect(start, len, Access::Read) {
                return None;
            }
            let changed = crate::map::changed_pages(start, len)?;
            self.unchanged.extend(gaps((start, len), &changed));
            found.extend(changed);
        }
        let all: usize = found.iter().map(|(_, len)| len).sum();
        if all < WORTH {
            return None;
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
        for &(start, len) in &self.unchanged {
            forget_pages(start, len);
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

/// The places between pages that lie in a part, in order. All are start and length.
fn gaps((start, len): (usize, usize), pages: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut from = start;
    let mut out = Vec::with_capacity(pages.len() + 1);
    for &(at, size) in pages.iter().chain(&[(start + len, 0)]) {
        if at > from {
            out.push((from, at - from));
        }
        from = at + size;
    }
    out
}

/// Takes pages that are as in their file out of the memory of this process. A later use brings them back.
///
/// # Safety
/// Each part has whole pages of private memory, and nobody writes to them until this returns, also not the system.
pub unsafe fn release_unchanged(parts: &[(usize, usize)]) {
    for &(start, len) in parts {
        let Some(changed) = crate::map::changed_pages(start, len) else { return };
        for (start, len) in gaps((start, len), &changed) {
            forget_pages(start, len);
        }
    }
}

/// Drops pages without a change. Only Linux says surely which ones have none.
fn forget_pages(start: usize, len: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the range has pages as they are in a file, or as zeros, and the system brings them back in the same way.
    unsafe {
        libc::madvise(start as *mut _, len, libc::MADV_DONTNEED);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = (start, len);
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

#[cfg(all(test, target_os = "linux"))]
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
    fn unchanged_pages_of_a_file_go_too() {
        let path = std::env::temp_dir().join(format!("bareapk-cold-{}", std::process::id()));
        let bytes: Vec<u8> = (0..LEN).map(|i| (i / 5) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        // SAFETY: nobody changes the file, and nobody else knows the mapping.
        unsafe {
            use std::os::fd::AsRawFd;
            let (all, flags) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE);
            let p = libc::mmap(std::ptr::null_mut(), LEN, all, flags, file.as_raw_fd(), 0).cast::<u8>();
            std::ptr::write_bytes(p, 7, 1 << 20);
            let before = sum(p);
            let parts = vec![(p as usize, LEN)];
            release_unchanged(&parts);
            assert_eq!(sum(p), before);
            let cold = Cold::new().unwrap();
            assert!(cold.close(parts).is_some());
            cold.open();
            assert_eq!(sum(p), before);
            assert_eq!((*p, *p.add(LEN - 1)), (7, bytes[LEN - 1]));
            libc::munmap(p.cast(), LEN);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn gaps_lie_between_pages() {
        assert_eq!(gaps((10, 30), &[]), [(10, 30)]);
        assert_eq!(gaps((10, 30), &[(10, 5), (20, 10)]), [(15, 5), (30, 10)]);
        assert_eq!(gaps((10, 30), &[(12, 28)]), [(10, 2)]);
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
