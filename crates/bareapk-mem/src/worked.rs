//! How long a processor has worked for a thread, as another thread sees it.

use std::time::Duration;

/// Made by a thread for itself. It may live longer than the thread.
pub struct Worked(host::Thread);

impl Worked {
    /// For the thread that calls this.
    pub fn of_this_thread() -> Worked {
        Worked(host::this())
    }

    /// The time so far. None when the thread has ended, or when the system does not tell.
    pub fn time(&self) -> Option<Duration> {
        host::time(&self.0)
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod host {
    use std::time::Duration;

    pub type Thread = Option<libc::clockid_t>;

    pub fn this() -> Thread {
        let mut clock = 0;
        // SAFETY: the thread that runs exists, and the place is ours.
        let failed = unsafe { libc::pthread_getcpuclockid(libc::pthread_self(), &raw mut clock) };
        (failed == 0).then_some(clock)
    }

    pub fn time(thread: &Thread) -> Option<Duration> {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the kernel refuses a number of a thread that has ended, and the place is ours.
        let failed = unsafe { libc::clock_gettime((*thread)?, &raw mut time) };
        (failed == 0).then(|| Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
    }
}

#[cfg(target_vendor = "apple")]
mod host {
    use std::time::Duration;

    pub type Thread = libc::mach_port_t;

    pub fn this() -> Thread {
        // SAFETY: the thread that runs exists.
        unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) }
    }

    pub fn time(thread: &Thread) -> Option<Duration> {
        // SAFETY: numbers only, for which zeros are valid.
        let mut info: libc::thread_basic_info_data_t = unsafe { std::mem::zeroed() };
        let mut count = libc::THREAD_BASIC_INFO_COUNT;
        let out = (&raw mut info).cast();
        // SAFETY: the kernel refuses the name of a thread that has ended, and writes at most `count` words.
        let failed = unsafe { libc::thread_info(*thread, libc::THREAD_BASIC_INFO as _, out, &raw mut count) };
        let of = |t: libc::time_value_t| Duration::new(t.seconds as u64, t.microseconds as u32 * 1000);
        (failed == 0).then(|| of(info.user_time) + of(info.system_time))
    }
}

#[cfg(windows)]
mod host {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

    /// The times of Windows have steps of 16 ms, so this counts cycles. About so many make a microsecond.
    const CYCLES: u64 = 2500;

    pub struct Thread(HANDLE);

    // SAFETY: every thread may use a handle.
    unsafe impl Send for Thread {}
    // SAFETY: as above.
    unsafe impl Sync for Thread {}

    impl Drop for Thread {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle is ours, and it is closed once.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub fn this() -> Thread {
        // SAFETY: no memory is given. An answer without a handle is known below.
        Thread(unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, GetCurrentThreadId()) })
    }

    pub fn time(thread: &Thread) -> Option<Duration> {
        let mut cycles = 0;
        // SAFETY: the handle is open, and the place is ours.
        let done = !thread.0.is_null() && unsafe { QueryThreadCycleTime(thread.0, &raw mut cycles) } != 0;
        done.then(|| Duration::from_micros(cycles / CYCLES))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple", windows)))]
mod host {
    use std::time::Duration;

    pub struct Thread;

    pub fn this() -> Thread {
        Thread
    }

    pub fn time(_: &Thread) -> Option<Duration> {
        None
    }
}

#[cfg(all(test, any(target_os = "linux", target_vendor = "apple", windows)))]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Instant;

    use super::*;

    #[test]
    fn work_counts_and_sleep_does_not() {
        let ((tell, told), (go, wait)) = (channel(), channel::<()>());
        let thread = std::thread::spawn(move || {
            tell.send(Worked::of_this_thread()).unwrap();
            wait.recv().unwrap();
            let begin = Instant::now();
            let own = Worked::of_this_thread();
            while own.time().unwrap() < Duration::from_millis(30) && begin.elapsed() < Duration::from_secs(20)
            {
                std::hint::spin_loop();
            }
            tell.send(own).unwrap();
            wait.recv().unwrap();
        });
        let clock = told.recv().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(clock.time().unwrap() < Duration::from_millis(20), "{:?}", clock.time());
        go.send(()).unwrap();
        assert!(told.recv().is_ok());
        assert!(clock.time().unwrap() >= Duration::from_millis(30), "{:?}", clock.time());
        go.send(()).unwrap();
        thread.join().unwrap();
    }
}
