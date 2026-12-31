//! The scheduler for multimedia, and the priority of the thread where that service does not run.

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, GetCurrentThread, GetThreadPriority,
    SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows_sys::core::w;

pub enum Right {
    /// What the service has given for the thread.
    Service(HANDLE),
    /// The priority that the thread had before.
    Own(i32),
}

pub fn now() -> i32 {
    // SAFETY: the pseudo handle is always valid.
    unsafe { GetThreadPriority(GetCurrentThread()) }
}

fn set(priority: i32) -> bool {
    // SAFETY: the pseudo handle is always valid.
    unsafe { SetThreadPriority(GetCurrentThread(), priority) != 0 }
}

impl Right {
    pub fn take() -> Option<Right> {
        let mut group = 0;
        // SAFETY: the name ends with a zero, and `group` lives as long as the call.
        let given = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut group) };
        if !given.is_null() {
            return Some(Right::Service(given));
        }
        Right::take_at_once()
    }

    /// The same without the service, which takes a while to answer.
    pub fn take_at_once() -> Option<Right> {
        let before = now();
        set(THREAD_PRIORITY_HIGHEST).then_some(Right::Own(before))
    }
}

impl Drop for Right {
    fn drop(&mut self) {
        match self {
            // SAFETY: the handle is the one that this thread has got.
            Right::Service(given) => unsafe {
                AvRevertMmThreadCharacteristics(*given);
            },
            Right::Own(before) => {
                set(*before);
            }
        }
    }
}
