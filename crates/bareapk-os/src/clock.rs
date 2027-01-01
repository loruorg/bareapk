//! Clocks. All times are nanoseconds in an `i64`, which lasts until the year 2262.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::wait::{Attempt, wait_for};

pub const NANOS: i64 = 1_000_000_000;

/// Seconds and nanoseconds, as `struct timespec`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time {
    pub sec: i64,
    pub nsec: i64,
}

impl Time {
    pub fn from_nanos(n: i64) -> Time {
        Time { sec: n.div_euclid(NANOS), nsec: n.rem_euclid(NANOS) }
    }

    pub fn as_nanos(self) -> i64 {
        self.sec.saturating_mul(NANOS).saturating_add(self.nsec)
    }

    pub fn now() -> Time {
        Time::from(SystemTime::now())
    }
}

impl From<SystemTime> for Time {
    fn from(t: SystemTime) -> Time {
        match t.duration_since(UNIX_EPOCH) {
            Ok(d) => Time { sec: d.as_secs() as i64, nsec: d.subsec_nanos() as i64 },
            Err(e) => {
                let d = e.duration();
                Time::from_nanos(-(d.as_nanos().min(i64::MAX as u128) as i64))
            }
        }
    }
}

impl From<Time> for SystemTime {
    fn from(t: Time) -> SystemTime {
        if t.sec >= 0 {
            UNIX_EPOCH + Duration::new(t.sec as u64, t.nsec.clamp(0, NANOS - 1) as u32)
        } else {
            UNIX_EPOCH - Duration::from_nanos(t.as_nanos().unsigned_abs())
        }
    }
}

/// Ties the time of the host since its start to an `Instant`.
pub(crate) struct Clocks {
    origin: Instant,
    /// Host time since boot at `origin`, without and with the time of suspension.
    monotonic: i64,
    boottime: i64,
}

impl Clocks {
    pub fn new() -> Clocks {
        // In this order, a time that somebody waits for never comes too early.
        let (monotonic, boottime) = host::since_boot();
        Clocks { origin: Instant::now(), monotonic, boottime }
    }

    /// Guest code can read the clock of the host by itself here, and both must agree.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn monotonic(&self) -> i64 {
        host::monotonic()
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn monotonic(&self) -> i64 {
        self.monotonic + self.origin.elapsed().as_nanos() as i64
    }

    pub fn instant_of_monotonic(&self, nanos: i64) -> Option<Instant> {
        let since = nanos.saturating_sub(self.monotonic);
        if since <= 0 {
            Some(self.origin)
        } else {
            self.origin.checked_add(Duration::from_nanos(since as u64))
        }
    }
}

/// Linux wakes a thread up to this time later than it asked for, so that several can wake at once. `/proc` tells it too.
const SLACK: Duration = Duration::from_micros(50);

impl Os {
    /// Reads one of the `CLOCK_*` clocks, in nanoseconds.
    pub fn clock_gettime(&self, clock: i32) -> Result<i64> {
        Ok(match clock {
            CLOCK_REALTIME | CLOCK_REALTIME_COARSE | CLOCK_REALTIME_ALARM => Time::now().as_nanos(),
            CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_MONOTONIC_COARSE => self.clocks.monotonic(),
            CLOCK_BOOTTIME | CLOCK_BOOTTIME_ALARM => {
                // The time that the host slept since `origin` is only in its own clock.
                let (_, boot) = host::since_boot();
                boot.max(self.clocks.boottime)
            }
            CLOCK_PROCESS_CPUTIME_ID => host::cpu_time(false),
            CLOCK_THREAD_CPUTIME_ID => host::cpu_time(true),
            _ => return Err(Errno::EINVAL),
        })
    }

    pub fn clock_getres(&self, clock: i32) -> Result<i64> {
        match clock {
            CLOCK_REALTIME_COARSE | CLOCK_MONOTONIC_COARSE => Ok(4_000_000),
            0..=9 => Ok(1),
            _ => Err(Errno::EINVAL),
        }
    }

    /// Nanoseconds since the start of the host without the time that it slept. The fast form of `CLOCK_MONOTONIC`.
    pub fn monotonic_nanos(&self) -> i64 {
        self.clocks.monotonic()
    }

    /// When a clock shows `nanos`, as a time of the host. `None` is "never".
    pub(crate) fn instant_of(&self, clock: i32, nanos: i64) -> Result<Option<Instant>> {
        Ok(match clock {
            CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_MONOTONIC_COARSE => {
                self.clocks.instant_of_monotonic(nanos)
            }
            _ => {
                let left = nanos.saturating_sub(self.clock_gettime(clock)?).max(0);
                Instant::now().checked_add(Duration::from_nanos(left as u64))
            }
        })
    }

    /// Sleeps until `deadline`. `EINTR` when somebody interrupts the thread.
    pub fn sleep_until(&self, deadline: Instant) -> Result<()> {
        let task = self.task();
        match wait_for(&task, &[], Some(deadline), || Attempt::<()>::Again(None)) {
            Err(Errno::ETIMEDOUT) => Ok(()),
            other => other,
        }
    }

    /// `clock_nanosleep`. `Err` has the time that is left when a relative sleep was interrupted.
    pub fn clock_nanosleep(&self, clock: i32, absolute: bool, nanos: i64) -> Result<(), (Errno, i64)> {
        let fail = |e| (e, 0);
        if nanos < 0 {
            return if absolute { Ok(()) } else { Err(fail(Errno::EINVAL)) };
        }
        let deadline = if absolute {
            self.instant_of(clock, nanos).map_err(fail)?
        } else {
            self.clock_getres(clock).map_err(fail)?;
            // Loops that ask for work all the time sleep for zero in each turn, and rest that long on a phone.
            Instant::now().checked_add(Duration::from_nanos(nanos as u64).max(SLACK))
        };
        let Some(deadline) = deadline else { return Err(fail(Errno::EINVAL)) };
        self.sleep_until(deadline)
            .map_err(|e| (e, deadline.saturating_duration_since(Instant::now()).as_nanos() as i64))
    }

    /// The thread of the caller. Its ID is what `gettid` returns.
    pub fn task(&self) -> Arc<crate::Task> {
        self.tasks.current()
    }
}

#[cfg(unix)]
mod host {
    // The fields are narrower on 32-bit hosts.
    #[allow(clippy::unnecessary_cast)]
    fn read(clock: libc::clockid_t) -> i64 {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `t` is a valid place for the result.
        unsafe { libc::clock_gettime(clock, &mut t) };
        t.tv_sec as i64 * super::NANOS + t.tv_nsec as i64
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn since_boot() -> (i64, i64) {
        (monotonic(), read(libc::CLOCK_BOOTTIME))
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn monotonic() -> i64 {
        read(libc::CLOCK_MONOTONIC)
    }

    /// `CLOCK_MONOTONIC` of macOS counts the time of sleep, `CLOCK_UPTIME_RAW` does not.
    #[cfg(target_vendor = "apple")]
    pub fn since_boot() -> (i64, i64) {
        (read(libc::CLOCK_UPTIME_RAW), read(libc::CLOCK_MONOTONIC))
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    pub fn since_boot() -> (i64, i64) {
        let t = read(libc::CLOCK_MONOTONIC);
        (t, t)
    }

    pub fn cpu_time(thread: bool) -> i64 {
        read(if thread { libc::CLOCK_THREAD_CPUTIME_ID } else { libc::CLOCK_PROCESS_CPUTIME_ID })
    }
}

/// A browser says how much time has passed, and not how much of it a thread had a processor. So both are the same here.
#[cfg(target_os = "wasi")]
mod host {
    use std::sync::OnceLock;
    use std::time::Instant;

    fn passed() -> i64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_nanos() as i64
    }

    pub fn since_boot() -> (i64, i64) {
        (passed(), passed())
    }

    pub fn cpu_time(_thread: bool) -> i64 {
        passed()
    }
}

/// Processor time of all threads of this process, in nanoseconds.
#[cfg(any(windows, target_os = "wasi"))]
pub(crate) fn process_time() -> i64 {
    host::cpu_time(false)
}

#[cfg(windows)]
mod host {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes,
    };
    use windows_sys::Win32::System::WindowsProgramming::{
        QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise,
    };

    pub fn since_boot() -> (i64, i64) {
        let (mut awake, mut all) = (0u64, 0u64);
        // SAFETY: both are valid places for the results, in units of 100 ns.
        unsafe {
            QueryUnbiasedInterruptTimePrecise(&mut awake);
            QueryInterruptTimePrecise(&mut all);
        }
        (awake as i64 * 100, all as i64 * 100)
    }

    pub fn cpu_time(thread: bool) -> i64 {
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut made, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the pseudo handles are always valid, and the four places are ours.
        unsafe {
            if thread {
                GetThreadTimes(GetCurrentThread(), &mut made, &mut ended, &mut kernel, &mut user);
            } else {
                GetProcessTimes(GetCurrentProcess(), &mut made, &mut ended, &mut kernel, &mut user);
            }
        }
        let ns = |t: FILETIME| ((t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64) * 100;
        ns(kernel) + ns(user)
    }
}
