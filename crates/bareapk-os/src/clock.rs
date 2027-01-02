//! Clocks. All times are nanoseconds in an `i64`, which lasts until the year 2262.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::file::Stat;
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

    /// The clock of the host. What an app sees comes from [`Os::wall`].
    pub fn now() -> Time {
        Time::from(SystemTime::now())
    }

    fn later(self, nanos: i64) -> Time {
        Time::from_nanos(self.as_nanos().saturating_add(nanos))
    }
}

fn nanos_of(millis: i64) -> i64 {
    millis.saturating_mul(1_000_000)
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

/// What a phone says of its time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhoneClock {
    /// Milliseconds that are added to the clock of the host.
    pub offset_ms: i64,
    /// When the phone was switched on, in milliseconds since 1970 by its own clock. Without it, that is the start of the host.
    pub started_at_ms: Option<i64>,
    /// The start that an earlier process of the same session has settled. It wins, because the clock can be another one since.
    pub settled: Option<PhoneStart>,
}

/// When somebody has switched a phone on. Nobody moves that, whatever its clock shows later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhoneStart {
    /// How much longer than the host the phone runs, in nanoseconds: without and with the time of suspension.
    longer: (i64, i64),
    /// The moment in nanoseconds since 1970 by the clock of the host. None is the start of the host.
    moment: Option<i64>,
}

/// Ties the time of the host since its start to an `Instant`, and the clocks of a phone to those of the host.
pub(crate) struct Clocks {
    origin: Instant,
    /// Host time since boot at `origin`, without and with the time of suspension.
    monotonic: i64,
    boottime: i64,
    /// It stays for the whole session, so nobody who waits notices anything.
    start: PhoneStart,
    wall: Arc<Wall>,
}

/// The clock on the wall, which all processes of a session have in common.
#[derive(Default)]
struct Wall {
    /// Nanoseconds that it is ahead of that of the host.
    ahead: AtomicI64,
    /// A program reads the clock of the host by itself.
    has_readers: AtomicBool,
}

/// The time of the host since its start, without and with the time of suspension, and an `Instant` of the same moment. The system can
/// put the thread aside between the two, and then the clocks of two processes would differ by that time. So the closest of some looks
/// counts.
fn look() -> (i64, i64, Instant) {
    const LOOKS: usize = 4;
    let look = |_| {
        let before = Instant::now();
        // In this order, a time that somebody waits for never comes too early.
        let (monotonic, boottime) = host::since_boot();
        let origin = Instant::now();
        (origin - before, (monotonic, boottime, origin))
    };
    (0..LOOKS).map(look).min_by_key(|(gap, _)| *gap).expect("there is more than one look").1
}

impl Clocks {
    pub fn new(phone: PhoneClock) -> Clocks {
        let (monotonic, boottime, origin) = look();
        let ahead = nanos_of(phone.offset_ms);
        let begin = |started: i64| {
            let moment = nanos_of(started).saturating_sub(ahead);
            let running = Time::now().as_nanos().saturating_sub(moment);
            let longer = (running.saturating_sub(monotonic), running.saturating_sub(boottime));
            PhoneStart { longer, moment: Some(moment) }
        };
        let start = phone.settled.or_else(|| phone.started_at_ms.map(begin)).unwrap_or_default();
        Clocks {
            origin,
            monotonic,
            boottime,
            start,
            wall: Arc::new(Wall { ahead: ahead.into(), ..Wall::default() }),
        }
    }

    /// Those of another process of the same phone.
    pub fn of_child(&self) -> Clocks {
        Clocks { wall: self.wall.clone(), ..*self }
    }

    /// Guest code can read the clock of the host by itself here, and both must agree.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn monotonic(&self) -> i64 {
        host::monotonic() + self.start.longer.0
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn monotonic(&self) -> i64 {
        self.monotonic + self.start.longer.0 + self.origin.elapsed().as_nanos() as i64
    }

    fn boottime(&self) -> i64 {
        // The time that the host slept since `origin` is only in its own clock.
        let (_, boot) = host::since_boot();
        boot.max(self.boottime) + self.start.longer.1
    }

    fn ahead(&self) -> i64 {
        self.wall.ahead.load(Ordering::Relaxed)
    }

    fn wall_time(&self) -> Time {
        let now = Time::now();
        match self.ahead() {
            0 => now,
            ahead => now.later(ahead),
        }
    }

    pub fn instant_of_monotonic(&self, nanos: i64) -> Option<Instant> {
        let since = nanos.saturating_sub(self.monotonic + self.start.longer.0);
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
            CLOCK_REALTIME | CLOCK_REALTIME_COARSE | CLOCK_REALTIME_ALARM => {
                self.clocks.wall_time().as_nanos()
            }
            CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_MONOTONIC_COARSE => self.clocks.monotonic(),
            CLOCK_BOOTTIME | CLOCK_BOOTTIME_ALARM => self.clocks.boottime(),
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

    /// The clock on the wall, the fast form of `CLOCK_REALTIME`.
    pub fn wall(&self) -> Time {
        self.clocks.wall_time()
    }

    /// The same in milliseconds since 1970.
    pub fn wall_millis(&self) -> i64 {
        self.clocks.wall_time().as_nanos().div_euclid(1_000_000)
    }

    /// Milliseconds that the clock on the wall is ahead of that of the host.
    pub fn clock_offset(&self) -> i64 {
        self.clocks.ahead() / 1_000_000
    }

    /// Sets the clock on the wall for all processes of the session. Who waits goes on to wait as long as before, so somebody
    /// must wake those who wait for a time of day.
    pub fn set_clock_offset(&self, millis: i64) {
        self.clocks.wall.ahead.store(nanos_of(millis), Ordering::Relaxed);
    }

    /// Whether a program may read the clock of the host by itself, which costs less than a call. A phone can get another time
    /// while the program runs, and then it has to ask.
    pub fn opens_clock(&self) -> bool {
        let is_open = self.hardware().is_none()
            && self.clocks.ahead() == 0
            && self.clocks.start == PhoneStart::default();
        self.clocks.wall.has_readers.fetch_or(is_open, Ordering::Relaxed);
        is_open
    }

    /// If a program goes by the clock of the host, whatever the phone says.
    pub fn has_clock_readers(&self) -> bool {
        self.clocks.wall.has_readers.load(Ordering::Relaxed)
    }

    /// When the phone was switched on, for a later process of the same session.
    pub fn start(&self) -> PhoneStart {
        self.clocks.start
    }

    /// The same in nanoseconds since 1970, as the clock of the phone counts now.
    pub fn started_at(&self) -> i64 {
        let of_host = || Time::now().as_nanos() - self.clocks.boottime();
        self.clocks.start.moment.unwrap_or_else(of_host).saturating_add(self.clocks.ahead())
    }

    /// Nanoseconds since somebody has switched the phone on. None for one that runs as long as the host.
    pub fn runs_since(&self) -> Option<i64> {
        (self.clocks.start != PhoneStart::default()).then(|| self.clocks.boottime())
    }

    /// A file as the phone shows it. Its times are by the clock of the host, where it is written.
    pub(crate) fn by_clock(&self, mut stat: Stat) -> Stat {
        let ahead = self.clocks.ahead();
        let given = stat.is_phone_time.then_some(stat.mtime);
        for time in [&mut stat.atime, &mut stat.mtime, &mut stat.ctime] {
            // Files that the kernel makes up have no time at all.
            if ahead != 0 && given != Some(*time) && *time != Time::default() {
                *time = time.later(ahead);
            }
        }
        stat
    }

    /// A time of a file that the app sets, by the clock of the host.
    pub(crate) fn by_host(&self, time: Option<Time>) -> Option<Time> {
        time.map(|time| time.later(-self.clocks.ahead()))
    }

    /// Nanoseconds since the start of the phone without the time that the host slept. The fast form of `CLOCK_MONOTONIC`.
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
