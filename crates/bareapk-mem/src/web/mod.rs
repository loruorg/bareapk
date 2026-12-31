//! What only a program in a browser needs. The other files here are modules of the crate with another body.

use std::cell::Cell;
use std::ffi::{c_int, c_void};

/// Room for the attributes of a thread, which has more than the C library of 32 bits needs.
#[repr(C, align(8))]
struct Attributes([u8; 128]);

unsafe extern "C" {
    fn pthread_self() -> *mut c_void;
    fn pthread_getattr_np(thread: *mut c_void, to: *mut Attributes) -> c_int;
    fn pthread_attr_getstack(of: *const Attributes, low: *mut *mut c_void, len: *mut usize) -> c_int;
    /// The linker gives these addresses: where the data of the program ends, and where the stack of the main thread begins.
    static __data_end: u8;
    static __heap_base: u8;
    static __global_base: u8;
}

/// The room for the stack of a thread that would get `wanted` bytes on another system. Numbers and addresses that a function
/// works with are locals of WebAssembly, so its frames are smaller, and the whole size counts for the limit of the memory.
pub(crate) fn stack_size(wanted: usize) -> usize {
    (wanted / 4).clamp(256 << 10, 4 << 20)
}

/// What lies at the end of a stack until somebody goes over it.
const MARK: [u64; 8] = [0x7e57_ab1e_5eed_c0de; 8];

fn mark() -> *mut [u64; 8] {
    std::ptr::with_exposed_provenance_mut(stack_bounds().0.next_multiple_of(16))
}

/// Runs `f`, and ends the program when the stack of this thread was too small for it. Nothing stops a thread at the end of its
/// stack there: it writes over the memory of somebody else, and the program fails later at a place that has done nothing wrong.
pub(crate) fn watch_stack<T>(f: impl FnOnce() -> T) -> T {
    let mark = mark();
    // SAFETY: these are the lowest bytes of the stack of this thread, far below those that it uses now.
    unsafe { mark.write_volatile(MARK) };
    let out = f();
    // SAFETY: as above.
    if unsafe { mark.read_volatile() } != MARK {
        let thread = std::thread::current();
        let (low, high) = stack_bounds();
        eprintln!(
            "the thread {} needs a larger stack than {} KB, and has written over the memory below it",
            thread.name().unwrap_or("without a name"),
            (high - low) >> 10
        );
        std::process::abort();
    }
    out
}

/// The lowest and highest address of the stack of this thread in the memory of the program. Locals of WebAssembly lie elsewhere.
pub(crate) fn stack_bounds() -> (usize, usize) {
    thread_local! {
        static KNOWN: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }
    if KNOWN.get().1 == 0 {
        KNOWN.set(of_thread().unwrap_or_else(of_program));
    }
    KNOWN.get()
}

/// The answer of the C library, which has made the stack.
fn of_thread() -> Option<(usize, usize)> {
    let mut all = Attributes([0; 128]);
    let (mut low, mut len) = (std::ptr::null_mut(), 0);
    // SAFETY: the first call fills the attributes, and the second one reads them.
    let is_known = unsafe {
        pthread_getattr_np(pthread_self(), &mut all) == 0
            && pthread_attr_getstack(&all, &mut low, &mut len) == 0
    };
    let (low, here) = (low as usize, std::ptr::from_ref(&all) as usize);
    (is_known && low < here && here < low + len).then_some((low, low + len))
}

/// The stack of the main thread. The linker puts it in front of the data, or behind it.
fn of_program() -> (usize, usize) {
    let here = 0u8;
    let here = std::ptr::from_ref(std::hint::black_box(&here)) as usize;
    let (data, end, heap) = (&raw const __global_base, &raw const __data_end, &raw const __heap_base);
    if here < data as usize { (0, data as usize) } else { (end as usize, heap as usize) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far the stack goes down in some calls that each keep 1 KB on it.
    #[inline(never)]
    fn lowest(calls: usize) -> usize {
        let room = std::hint::black_box([calls as u8; 1024]);
        let here = room.as_ptr() as usize;
        if calls == 0 { here } else { here.min(lowest(calls - 1)) }
    }

    fn check(least: usize, most: usize) -> (usize, usize) {
        let (low, high) = stack_bounds();
        let here = 0u8;
        let here = std::ptr::from_ref(std::hint::black_box(&here)) as usize;
        assert!(low < here && here < high, "{low:#x} {here:#x} {high:#x}");
        assert!((least..=most).contains(&(high - low)), "{} KB", (high - low) >> 10);
        // SAFETY: the bytes belong to the stack of this thread. For the test it does not matter who else marks them.
        let is_marked = || unsafe { mark().read_volatile() } == MARK;
        let was_marked = is_marked();
        // Each call needs a little more than its 1 KB.
        let calls = (here - low) / 1024 * 3 / 4;
        assert!((low..here - calls * 1024).contains(&lowest(calls)));
        assert_eq!(is_marked(), was_marked);
        (low, high)
    }

    #[test]
    fn each_thread_knows_its_stack() {
        // Tests run on a thread of the test program, which has the size that Rust gives.
        let own = check(64 << 10, 16 << 20);
        let start = |wanted: usize, gets: usize| {
            let work = move || check(gets - (64 << 10), gets + (64 << 10));
            crate::spawn("stack", wanted, work).unwrap()
        };
        let threads = [start(64 << 20, 4 << 20), start(2 << 20, 512 << 10), start(1 << 10, 256 << 10)];
        let mut all = threads.map(|t| t.join().unwrap()).to_vec();
        all.push(own);
        all.sort_unstable();
        assert!(all.windows(2).all(|two| two[0].1 <= two[1].0 || two[0] == two[1]), "{all:x?}");
    }

    #[test]
    fn the_main_thread_has_the_stack_of_the_linker() {
        let (low, high) = of_program();
        assert!(low < high && high - low <= 16 << 20, "{low:#x} {high:#x}");
        // The data of the program is not a part of it.
        static DATA: u8 = 7;
        assert!(!(low..high).contains(&(&raw const DATA as usize)));
    }
}
