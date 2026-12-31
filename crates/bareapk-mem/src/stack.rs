//! Threads whose stacks have a name in the list of parts.

use std::io;
use std::thread::{Builder, JoinHandle};

/// Room for the stack of a usual thread.
pub const STACK: usize = 2 << 20;

/// The lowest and highest address of the stack of this thread.
pub fn stack_bounds() -> (usize, usize) {
    #[cfg(target_vendor = "apple")]
    // SAFETY: both calls only read facts about the calling thread.
    unsafe {
        let me = libc::pthread_self();
        let high = libc::pthread_get_stackaddr_np(me) as usize;
        (high - libc::pthread_get_stacksize_np(me), high)
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: `attr` is filled by the first call before the others read it, and destroyed once.
    unsafe {
        let mut attr = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
        if libc::pthread_getattr_np(libc::pthread_self(), attr.as_mut_ptr()) != 0 {
            let here = std::ptr::from_ref(&attr) as usize;
            return (here.saturating_sub(0x4_0000), here + 0x1000);
        }
        let (mut low, mut size) = (std::ptr::null_mut(), 0);
        libc::pthread_attr_getstack(attr.as_ptr(), &mut low, &mut size);
        libc::pthread_attr_destroy(attr.as_mut_ptr());
        (low as usize, low as usize + size)
    }
    #[cfg(windows)]
    {
        let (mut low, mut high) = (0, 0);
        // SAFETY: the call writes two integers.
        unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high) };
        (low, high)
    }
    #[cfg(target_os = "wasi")]
    crate::web::stack_bounds()
}

/// Gives the part of the stack that this thread does not use now back to the system. The start of an app needs much more of it
/// than the time after that.
pub fn trim_stack() {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        /// The call below, and the zone under the stack pointer that code may use. A signal that comes later gets new pages.
        const ROOM: usize = 4 << 10;
        let marker = std::hint::black_box(0u8);
        let here = std::ptr::from_ref(&marker) as usize;
        let page = crate::pages::page_size();
        let (low, high) = stack_bounds();
        let end = here.saturating_sub(ROOM) / page * page;
        let start = low.next_multiple_of(page);
        if low < here && here < high && start < end {
            // SAFETY: the range is a part of the stack of this thread, below everything that is in use. New calls get zeros.
            unsafe { libc::madvise(start as *mut _, end - start, libc::MADV_DONTNEED) };
        }
    }
}

/// Takes the name of a stack away when the thread ends.
struct Named(usize, usize);

impl Drop for Named {
    fn drop(&mut self) {
        crate::forget_range(self.0 as *const u8, self.1 - self.0);
    }
}

/// Runs `f` with a name for the stack of this thread.
pub fn with_named_stack<R>(f: impl FnOnce() -> R) -> R {
    let (low, high) = stack_bounds();
    crate::name_range(low as *const u8, high - low, "stacks of threads");
    let _named = Named(low, high);
    f()
}

/// Starts a thread of the runtime. `stack` is the most that it can use. Only pages that it touches cost memory. A program in a
/// browser gives it less, see `web::stack_size`.
pub fn spawn<T: Send + 'static>(
    name: &str,
    stack: usize,
    f: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    #[cfg(target_os = "wasi")]
    let (stack, f) = (crate::web::stack_size(stack), || crate::web::watch_stack(f));
    Builder::new().name(name.to_owned()).stack_size(stack).spawn(move || with_named_stack(f))
}

// In a browser no stack is given back, and that of the test would be too small for its calls.
#[cfg(all(test, not(target_os = "wasi")))]
mod tests {
    use super::*;

    #[inline(never)]
    fn deep(level: usize) -> usize {
        let room = std::hint::black_box([level as u8; 4096]);
        if level == 0 { 0 } else { deep(level - 1) + usize::from(room[level % 4096] == level as u8) }
    }

    #[test]
    fn an_old_stack_is_given_back() {
        let work = || {
            let own = || crate::parts().iter().find(|p| p.name == "stacks of threads").map_or(0, |p| p.dirty);
            assert_eq!(deep(200), 200);
            let before = own();
            trim_stack();
            let after = own();
            if cfg!(target_os = "linux") {
                assert!(before > 800 << 10 && after + (600 << 10) < before, "{before} {after}");
            }
            assert_eq!(deep(200), 200);
        };
        spawn("deep", STACK, work).unwrap().join().unwrap();
    }
}
