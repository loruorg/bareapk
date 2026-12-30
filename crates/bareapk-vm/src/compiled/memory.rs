//! Memory for machine code that this process makes. It lies in the range of the runtime, so 32 bits name each place in it.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use super::{Link, LinkTarget, bridge};
use crate::mem::space::{CELLS_END, CELLS_RUN, CODE_END, CODE_RUN, LEAVE, Space};
use crate::mem::sys;

/// Code starts at multiples of this.
const ALIGN: u32 = 32;

struct Places {
    /// Free ranges by their start, with their lengths. No two of them touch.
    free: BTreeMap<u32, u32>,
    /// Pages up to here are usable.
    ready: u32,
    used: usize,
}

pub struct CodeMemory {
    space: Arc<Space>,
    places: Mutex<Places>,
    /// The next free cell, and where the usable pages end.
    cells: Mutex<(u32, u32)>,
}

impl CodeMemory {
    pub(crate) fn new(space: Arc<Space>) -> io::Result<CodeMemory> {
        let free = BTreeMap::from([(CODE_RUN, CODE_END - CODE_RUN)]);
        let places = Mutex::new(Places { free, ready: CODE_RUN, used: 0 });
        let memory = CodeMemory { space, places, cells: Mutex::new((CELLS_RUN, CELLS_RUN)) };
        // The first piece of code has the first place.
        let at = memory.add(&bridge::leave_stub())?;
        debug_assert_eq!(at, LEAVE);
        Ok(memory)
    }

    /// Memory without a runtime, for tests of a compiler.
    pub fn alone() -> io::Result<CodeMemory> {
        CodeMemory::new(Arc::new(Space::new(false)?))
    }

    /// Gives memory that a compiler has freed back to the system.
    pub fn give_back() {
        sys::give_back();
    }

    /// The address of a place.
    pub fn address(&self, offset: u32) -> usize {
        self.space.at(offset) as usize
    }

    /// Bytes that code takes.
    pub fn used(&self) -> usize {
        self.places.lock().unwrap_or_else(|e| e.into_inner()).used
    }

    /// Words of 64 bits that machine code uses to remember something, by the offset of the first one. They are zero.
    pub fn new_cells(&self, count: u32) -> io::Result<u32> {
        let mut cells = self.cells.lock().unwrap_or_else(|e| e.into_inner());
        let (at, ready) = *cells;
        let end = at + count * 8;
        if end > CELLS_END {
            return Err(io::Error::other("the memory for cells is full"));
        }
        if end > ready {
            let to = end.next_multiple_of(sys::PAGE as u32);
            // SAFETY: the pages lie between those that are usable and the end of the part for cells.
            unsafe { sys::commit(self.space.at(ready), (to - ready) as usize)? };
            cells.1 = to;
        }
        cells.0 = end;
        Ok(at)
    }

    /// Copies code to a free place and lets all processors see it. Other threads can run other code meanwhile. The result is
    /// the offset of the code from the start of the range.
    pub fn add(&self, code: &[u8]) -> io::Result<u32> {
        self.add_with(code.len(), |_| code.to_vec())
    }

    /// The same for code that depends on its place. `make` gets the offset and gives `len` bytes.
    pub fn add_with(&self, len: usize, make: impl FnOnce(u32) -> Vec<u8>) -> io::Result<u32> {
        let size = u32::try_from(len).ok().and_then(|n| n.max(1).checked_next_multiple_of(ALIGN));
        let size = size.ok_or_else(|| io::Error::other("the code of one method is too large"))?;
        let at = self.take(size)?;
        let to = self.space.at(at);
        let code = make(at);
        assert_eq!(code.len(), len, "the place was taken for this length");
        // SAFETY: the place was free, so nobody reads or runs it.
        writable(|| unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), to, code.len()) });
        publish(to, code.len());
        Ok(at)
    }

    fn take(&self, size: u32) -> io::Result<u32> {
        let mut places = self.places.lock().unwrap_or_else(|e| e.into_inner());
        let found = places.free.iter().find(|(_, len)| **len >= size).map(|(at, len)| (*at, *len));
        let (at, len) = found.ok_or_else(|| io::Error::other("the memory for code is full"))?;
        let end = at + size;
        if end > places.ready {
            let to = end.next_multiple_of(sys::PAGE as u32);
            // SAFETY: the pages lie between those that are usable and the end of the part for code.
            unsafe { sys::commit_code(self.space.at(places.ready), (to - places.ready) as usize)? };
            places.ready = to;
        }
        places.free.remove(&at);
        if len > size {
            places.free.insert(end, len - size);
        }
        places.used += size as usize;
        Ok(at)
    }

    /// Lets the direct call at a place reach other code. No thread may run the code meanwhile.
    pub(super) fn change_call(&self, at: u32, target: u32) {
        /// Bytes of the instructions of a call, or of the part with the distance.
        const CALL: usize = if cfg!(target_arch = "riscv64") { 8 } else { 4 };
        let place = self.space.at(at);
        let mut bytes = [0; CALL];
        // SAFETY: the place lies in code that is in use, and the caller keeps all threads away from it.
        unsafe { std::ptr::copy_nonoverlapping(place, bytes.as_mut_ptr(), CALL) };
        Link { at: 0, target: LinkTarget::Code(target) }.apply(&mut bytes, at, target);
        // SAFETY: as above.
        writable(|| unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), place, CALL) });
        publish(place, CALL);
    }

    /// Gives the place of code back.
    ///
    /// # Safety
    /// `at` and `len` are those of one [`add`](Self::add), and no thread runs the code or will return to it.
    pub unsafe fn remove(&self, at: u32, len: usize) {
        let mut places = self.places.lock().unwrap_or_else(|e| e.into_inner());
        let size = (len.max(1) as u32).next_multiple_of(ALIGN);
        places.used -= size as usize;
        let (mut start, mut end) = (at, at + size);
        if let Some((before, len)) = places.free.range(..at).next_back().map(|(a, l)| (*a, *l))
            && before + len == at
        {
            places.free.remove(&before);
            start = before;
        }
        if let Some(len) = places.free.remove(&end) {
            end += len;
        }
        places.free.insert(start, end - start);
    }
}

/// Runs `f` while this thread may write to code memory. Other threads can still run code.
fn writable(f: impl FnOnce()) {
    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    // SAFETY: between the calls this thread runs no code from that memory.
    unsafe {
        libc::pthread_jit_write_protect_np(0);
        f();
        libc::pthread_jit_write_protect_np(1);
    }
    #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64")))]
    f();
}

/// Makes the processors forget what they had for these addresses. Only some kinds of processors remember.
fn publish(at: *const u8, len: usize) {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn sys_icache_invalidate(start: *const std::ffi::c_void, len: usize);
        }
        // SAFETY: the range is code memory.
        unsafe { sys_icache_invalidate(at.cast(), len) };
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: the range is code memory of this process.
        unsafe { FlushInstructionCache(GetCurrentProcess(), at.cast(), len) };
    }
    #[cfg(all(unix, not(target_vendor = "apple"), target_arch = "aarch64"))]
    // SAFETY: programs may use these instructions on memory that they can read.
    unsafe {
        use std::arch::asm;
        let kinds: u64;
        asm!("mrs {}, ctr_el0", out(reg) kinds);
        let (data, code) = (4usize << (kinds >> 16 & 15), 4usize << (kinds & 15));
        let (start, end) = (at as usize, at as usize + len);
        for line in (start & !(data - 1)..end).step_by(data) {
            asm!("dc cvau, {}", in(reg) line);
        }
        asm!("dsb ish");
        for line in (start & !(code - 1)..end).step_by(code) {
            asm!("ic ivau, {}", in(reg) line);
        }
        asm!("dsb ish", "isb");
    }
    #[cfg(all(unix, not(target_vendor = "apple"), target_arch = "riscv64"))]
    // SAFETY: the system call only makes the harts of this process forget old instructions.
    unsafe {
        const FLUSH_ICACHE: libc::c_long = 259;
        libc::syscall(FLUSH_ICACHE, at, at.add(len), 0);
    }
    #[cfg(not(any(windows, target_vendor = "apple", target_arch = "aarch64", target_arch = "riscv64")))]
    let _ = (at, len);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_used_again() {
        let memory = CodeMemory::alone().unwrap();
        let stub = memory.used();
        let [a, b, c] = [40, 100, 7].map(|n| memory.add(&vec![0xc3; n]).unwrap());
        assert_eq!((b - a, c - b, memory.used() - stub), (64, 128, 224));
        // SAFETY: nobody runs the code.
        unsafe {
            memory.remove(a, 40);
            memory.remove(c, 7);
            memory.remove(b, 100);
        }
        assert_eq!(memory.used(), stub);
        assert_eq!(memory.places.lock().unwrap().free.len(), 1, "free places that touch become one");
        assert_eq!(memory.add(&[1; 200]).unwrap(), a);
        assert!(memory.add(&vec![0; (CODE_END - CODE_RUN) as usize]).is_err());
    }
}
