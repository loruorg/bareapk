//! The right of a thread to run before others. The host hears only of threads that make sound, because everybody hears when one
//! of them is late, and of a thread that has stopped all others for a moment. All others share the processors as the host sees fit.

use std::cell::RefCell;

#[cfg_attr(any(target_os = "linux", target_os = "android"), path = "linux.rs")]
#[cfg_attr(target_vendor = "apple", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "wasi", path = "web.rs")]
mod host;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod rtkit;

/// `THREAD_PRIORITY_AUDIO`. A thread with this nice value, or with a lower one, makes sound.
pub const SOUND: i32 = -16;

thread_local! {
    static RIGHT: RefCell<Option<host::Right>> = const { RefCell::new(None) };
}

/// Lets the calling thread run before others of the computer, or not any more. A system that does not allow it changes nothing.
/// The right ends with the thread.
pub fn make_urgent(urgent: bool) {
    // A thread that ends has no right to give back.
    let _ = RIGHT.try_with(|right| {
        let mut right = right.borrow_mut();
        if right.is_some() != urgent {
            *right = if urgent { host::Right::take() } else { None };
        }
    });
}

/// The right to run before others, for as long as this exists. It stays on its thread.
pub struct Hurry {
    _right: host::Right,
    _stays: std::marker::PhantomData<*const ()>,
}

/// Takes the right for a short work that all threads of an app wait for. Whoever has it gives it back at once after that work,
/// so no other program is late. None when the thread has it already, or when it would take long to get it.
pub fn hurry() -> Option<Hurry> {
    let has_it = RIGHT.try_with(|right| right.borrow().is_some()).unwrap_or(true);
    let right = if has_it { None } else { host::Right::take_at_once() };
    Some(Hurry { _right: right?, _stays: std::marker::PhantomData })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_gives_its_right_back() {
        std::thread::spawn(|| {
            let before = host::now();
            make_urgent(true);
            make_urgent(true);
            // Not every system lets this test have it.
            assert!(host::now() == before || RIGHT.with_borrow(Option::is_some));
            make_urgent(false);
            assert_eq!(host::now(), before);
            drop(hurry());
            assert_eq!(host::now(), before);
        })
        .join()
        .unwrap();
    }
}
