//! The sleep of one thread, with a wake-up that is remembered when it comes first.

use std::time::Instant;

#[cfg(not(windows))]
pub(crate) use portable::Parker;
#[cfg(windows)]
pub(crate) use windows::Parker;

#[cfg_attr(windows, allow(dead_code))]
mod portable {
    use super::Instant;
    use parking_lot::{Condvar, Mutex};
    use std::sync::atomic::{AtomicBool, Ordering};

    pub struct Parker {
        token: AtomicBool,
        lock: Mutex<()>,
        wake: Condvar,
    }

    impl Parker {
        pub fn new() -> Parker {
            Parker { token: AtomicBool::new(false), lock: Mutex::new(()), wake: Condvar::new() }
        }

        pub fn park(&self, deadline: Option<Instant>) {
            if self.token.swap(false, Ordering::SeqCst) {
                return;
            }
            let mut guard = self.lock.lock();
            while !self.token.swap(false, Ordering::SeqCst) {
                match deadline {
                    None => self.wake.wait(&mut guard),
                    Some(at) => {
                        if self.wake.wait_until(&mut guard, at).timed_out() {
                            self.token.store(false, Ordering::SeqCst);
                            return;
                        }
                    }
                }
            }
        }

        pub fn unpark(&self) {
            if !self.token.swap(true, Ordering::SeqCst) {
                drop(self.lock.lock());
                self.wake.notify_one();
            }
        }
    }
}

/// The timed waits of Windows end at the next tick of 15.6 ms. A high-resolution timer beside the event ends them on time,
/// which frame pacing needs.
#[cfg(windows)]
mod windows {
    use super::Instant;
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, INFINITE, SetEvent,
        SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects, WaitForSingleObject,
    };

    pub struct Parker {
        token: AtomicBool,
        event: HANDLE,
        timer: HANDLE,
    }

    // SAFETY: both handles name kernel objects that every thread may use.
    unsafe impl Send for Parker {}
    // SAFETY: as above. Only the owner of the parker waits, everybody may signal.
    unsafe impl Sync for Parker {}

    impl Parker {
        pub fn new() -> Parker {
            // SAFETY: plain calls that make kernel objects. A null timer is checked for in `park`.
            let (event, timer) = unsafe {
                (
                    CreateEventW(null(), 0, 0, null()),
                    CreateWaitableTimerExW(
                        null(),
                        null(),
                        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                        TIMER_ALL_ACCESS,
                    ),
                )
            };
            assert!(!event.is_null(), "no event object: {}", std::io::Error::last_os_error());
            Parker { token: AtomicBool::new(false), event, timer }
        }

        pub fn park(&self, deadline: Option<Instant>) {
            while !self.token.swap(false, Ordering::SeqCst) {
                let Some(at) = deadline else {
                    // SAFETY: the event lives as long as `self`.
                    unsafe { WaitForSingleObject(self.event, INFINITE) };
                    continue;
                };
                let left = at.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return;
                }
                if self.timer.is_null() {
                    let ms = left.as_millis().clamp(1, 0x7fff_ffff) as u32;
                    // SAFETY: the event lives as long as `self`.
                    unsafe { WaitForSingleObject(self.event, ms) };
                    continue;
                }
                // Negative means relative, in units of 100 ns.
                let due = -(left.as_nanos().div_ceil(100).min(i64::MAX as u128) as i64);
                let handles = [self.event, self.timer];
                // SAFETY: both handles live as long as `self`, and `due` lives through the call.
                unsafe {
                    SetWaitableTimer(self.timer, &due, 0, None, null(), 0);
                    WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
                }
            }
        }

        pub fn unpark(&self) {
            if !self.token.swap(true, Ordering::SeqCst) {
                // SAFETY: the event lives as long as `self`.
                unsafe { SetEvent(self.event) };
            }
        }
    }

    impl Drop for Parker {
        fn drop(&mut self) {
            // SAFETY: nobody uses the handles after the last reference is gone.
            unsafe {
                CloseHandle(self.event);
                if !self.timer.is_null() {
                    CloseHandle(self.timer);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn a_wake_up_before_the_sleep_counts() {
        let p = Parker::new();
        p.unpark();
        p.park(None);
        let start = Instant::now();
        p.park(Some(start + Duration::from_millis(5)));
        assert!(start.elapsed() >= Duration::from_millis(4));
    }

    #[test]
    fn two_threads_wake_each_other() {
        let (a, b) = (Arc::new(Parker::new()), Arc::new(Parker::new()));
        let (a2, b2) = (a.clone(), b.clone());
        let t = std::thread::spawn(move || {
            for _ in 0..2000 {
                a2.park(None);
                b2.unpark();
            }
        });
        for _ in 0..2000 {
            a.unpark();
            b.park(None);
        }
        t.join().unwrap();
    }
}
