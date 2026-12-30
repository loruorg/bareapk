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

/// Starts a thread of the runtime. `stack` is the most that it can use. Only pages that it touches cost memory.
pub fn spawn<T: Send + 'static>(
    name: &str,
    stack: usize,
    f: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    Builder::new().name(name.to_owned()).stack_size(stack).spawn(move || with_named_stack(f))
}
