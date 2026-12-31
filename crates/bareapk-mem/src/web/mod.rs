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
