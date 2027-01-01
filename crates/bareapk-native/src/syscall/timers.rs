//! `timer_create` and its relatives, and `setitimer`: timers of a process that send a signal.
//!
//! One thread of the host serves all timers of a process, and it is only there while one of them runs.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_os::{Errno, NANOS, Os, Result};
use parking_lot::{Condvar, Mutex};

use super::files::{here, not_here};
use super::time::{nanos, pair};
use super::{Answer, Args, ok};
use crate::process::Process;
use crate::signal::{self, Info};
use crate::thread::Thread;
use crate::user;

/// Most timers of a process. The limit of Linux is that of its waiting signals.
const MOST: usize = 4096;
const SIGALRM: i32 = 14;
/// `CLOCK_MONOTONIC`, which `setitimer` counts with.
const CLOCK: i32 = 1;
/// `si_code` of a signal from a timer.
const SI_TIMER: i32 = -2;
const TIMER_ABSTIME: u64 = 1;
/// The number of the timer from `setitimer`, which each process has once.
const REAL: i32 = -1;
/// `si_code` of its signal.
const SI_KERNEL: i32 = 0x80;

/// Whom a timer tells, as `sigev_notify` says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tell {
    Process,
    Nobody,
    Thread(i32),
}

struct Timer {
    clock: i32,
    tell: Tell,
    signal: i32,
    value: u64,
    /// The next end, as a time of the clock.
    next: Option<i64>,
    /// Zero for a timer that ends once.
    interval: i64,
    /// Ends that got no signal of their own, because the one before still waited.
    missed: i32,
}

#[derive(Default)]
struct State {
    all: BTreeMap<i32, Timer>,
    has_thread: bool,
    is_over: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

/// The timers of a process. Their thread ends with this.
#[derive(Default)]
pub(crate) struct Timers(Arc<Shared>);

impl Drop for Timers {
    fn drop(&mut self) {
        self.0.state.lock().is_over = true;
        self.0.changed.notify_all();
    }
}

impl Timers {
    fn add(&self, timer: Timer) -> Result<i32> {
        let mut state = self.0.state.lock();
        if state.all.len() == MOST {
            return Err(Errno::EAGAIN);
        }
        let known = state.all.range(0..).map(|(n, _)| *n);
        let number = (0..).zip(known.map(Some).chain([None])).find(|(n, known)| Some(*n) != *known);
        let number = number.map_or(0, |(n, _)| n);
        state.all.insert(number, timer);
        Ok(number)
    }

    fn put(&self, number: i32, timer: Timer) {
        self.0.state.lock().all.insert(number, timer);
        self.0.changed.notify_all();
    }

    /// Runs `f` with a timer, and lets the thread look at it.
    fn with<R>(&self, number: u64, f: impl FnOnce(&mut Timer) -> R) -> Result<R> {
        let mut state = self.0.state.lock();
        let timer = state.all.get_mut(&(number as i32)).ok_or(Errno::EINVAL)?;
        let out = f(timer);
        drop(state);
        self.0.changed.notify_all();
        Ok(out)
    }

    fn remove(&self, number: u64) -> Result<()> {
        self.0.state.lock().all.remove(&(number as i32)).map(drop).ok_or(Errno::EINVAL)
    }

    /// Starts the thread if there is none.
    fn serve(&self, process: &Arc<Process>) -> Result<()> {
        let mut state = self.0.state.lock();
        if !state.has_thread {
            let (own, process, os) = (self.0.clone(), Arc::downgrade(process), process.os().clone());
            let thread = std::thread::Builder::new().name("timers".into());
            thread.spawn(move || own.run(&process, &os)).map_err(|_| Errno::EAGAIN)?;
            state.has_thread = true;
        }
        Ok(())
    }
}

impl Shared {
    fn run(&self, process: &Weak<Process>, os: &Os) {
        let mut state = self.state.lock();
        while !state.is_over {
            let mut wait = None;
            let mut due = Vec::new();
            for (number, timer) in &mut state.all {
                let (Some(next), Ok(now)) = (timer.next, os.clock_gettime(timer.clock)) else { continue };
                if next <= now {
                    due.push((*number, timer.end(now), timer.tell, timer.info(*number)));
                }
                if let Some(next) = timer.next {
                    let left = next.saturating_sub(now).max(0);
                    wait = Some(wait.map_or(left, |w: i64| w.min(left)));
                }
            }
            if !due.is_empty() {
                // A signal takes locks of the process, whose threads ask for timers.
                drop(state);
                let Some(process) = process.upgrade() else { return };
                let missed: Vec<_> = due
                    .into_iter()
                    .filter_map(|(n, more, tell, info)| Some((n, send(&process, tell, info, more)?)))
                    .collect();
                drop(process);
                state = self.state.lock();
                for (number, missed) in missed {
                    if let Some(timer) = state.all.get_mut(&number) {
                        timer.missed = missed;
                    }
                }
                continue;
            }
            match wait {
                Some(left) => _ = self.changed.wait_until(&mut state, later(left)),
                None => {
                    // The next timer that runs makes a new thread.
                    state.has_thread = false;
                    return;
                }
            }
        }
    }
}

fn later(nanos: i64) -> Instant {
    let left = Duration::from_nanos(nanos as u64);
    // A clock that somebody sets must not make a timer late for ever.
    Instant::now() + left.min(Duration::from_secs(60))
}

impl Timer {
    /// Goes on to the next end after `now`, and gives how many were left out.
    fn end(&mut self, now: i64) -> i32 {
        let Some(next) = self.next else { return 0 };
        if self.interval == 0 {
            self.next = None;
            return 0;
        }
        let more = now.saturating_sub(next) / self.interval;
        self.next = Some(next.saturating_add(more.saturating_add(1).saturating_mul(self.interval)));
        i32::try_from(more).unwrap_or(i32::MAX)
    }

    fn info(&self, number: i32) -> Info {
        if number == REAL {
            return Info { signal: self.signal, code: SI_KERNEL, ..Info::default() };
        }
        Info { signal: self.signal, code: SI_TIMER, address: u64::from(number as u32), value: self.value }
    }

    /// Period and time left.
    fn left(&self, os: &Os) -> Result<[i64; 2]> {
        let now = os.clock_gettime(self.clock)?;
        // Zero says that the timer does not run.
        Ok([self.interval, self.next.map_or(0, |next| self.left_until(next - now))])
    }

    /// The time left when it is this much by the clock, which can be over before somebody has looked.
    fn left_until(&self, left: i64) -> i64 {
        match left {
            1.. => left,
            _ if !matches!(self.tell, Tell::Nobody) => 1,
            // No signal comes, so the end of one that tells nobody is the time itself.
            _ if self.interval == 0 => 0,
            _ => Some(left.rem_euclid(self.interval)).filter(|left| *left > 0).unwrap_or(self.interval),
        }
    }
}

/// Sends the signal of a timer, and gives how many ends it stands for beside its own. A timer has at most one signal that waits.
fn send(process: &Arc<Process>, tell: Tell, info: Info, more: i32) -> Option<i32> {
    let links: Vec<_> = {
        let threads = process.threads.lock();
        match tell {
            Tell::Nobody => return None,
            Tell::Thread(id) => threads.get(&id).into_iter().cloned().collect(),
            Tell::Process => threads.values().cloned().collect(),
        }
    };
    if info.code == SI_KERNEL {
        // One that waits already stands for all.
        process.signal(info);
        return None;
    }
    let with = |missed: i32| info.address | u64::from(missed as u32) << 32;
    for link in &links {
        let is_here = link.pending.load(Ordering::Acquire) & signal::bit(info.signal) != 0;
        let mut queue = link.queued.lock();
        let waits = |i: &&mut Info| {
            i.signal == info.signal && i.code == SI_TIMER && i.address as u32 == info.address as u32
        };
        if let Some(old) = queue.iter_mut().find(waits).filter(|_| is_here) {
            let missed = ((old.address >> 32) as i32).saturating_add(more).saturating_add(1);
            old.address = with(missed);
            return Some(missed);
        }
    }
    let info = Info { address: with(more), ..info };
    match tell {
        // A thread that has ended gets nothing.
        Tell::Thread(_) => signal::send(process, links.first()?, info),
        _ => process.signal(info),
    }
    Some(more)
}

/// Reads a `sigevent`: whom it tells, the signal and the value.
fn event(t: &Thread, at: u64) -> Result<(Tell, i32, Option<u64>)> {
    if at == 0 {
        return Ok((Tell::Process, SIGALRM, None));
    }
    let word = t.abi().word();
    let value = t.read_address(at)?;
    let [signal, tell, thread]: [i32; 3] = user::read(at + word)?;
    let tell = match tell {
        // The C library makes the thread for `SIGEV_THREAD` itself.
        0 | 2 => Tell::Process,
        1 => return Ok((Tell::Nobody, 0, Some(value))),
        4 if t.process().threads.lock().contains_key(&thread) => Tell::Thread(thread),
        _ => return Err(Errno::EINVAL),
    };
    if !(1..=64).contains(&signal) {
        return Err(Errno::EINVAL);
    }
    Ok((tell, signal, Some(value)))
}

fn create(t: &Thread, a: Args) -> Result<Answer> {
    let clock = a[0] as i32;
    // The clocks of processor time would need a look at the work of each thread.
    if matches!(clock, 8 | 9) {
        // An app may not wake the phone with them.
        return Err(Errno::EPERM);
    }
    if !matches!(clock, 0 | 1 | 7) {
        if matches!(clock, 2 | 3) || clock < 0 {
            t.process().note_missing(format!("timer_create for processor time (clock {clock})"));
        }
        return Err(Errno::EINVAL);
    }
    let (tell, signal, value) = event(t, a[1])?;
    let timers = &t.process().timers;
    let timer = Timer { clock, tell, signal, value: value.unwrap_or(0), next: None, interval: 0, missed: 0 };
    let number = timers.add(timer)?;
    if value.is_none() {
        timers.with(number as u64, |timer| timer.value = number as u64)?;
    }
    user::write(a[2], number).inspect_err(|_| _ = timers.remove(number as u64))?;
    Ok(0u64.into())
}

fn set(t: &Thread, a: Args) -> Result<Answer> {
    let word = t.abi().word();
    let (interval, value) = (nanos(t, a[2])?, nanos(t, a[2] + 2 * word)?);
    let timers = &t.process().timers;
    let os = t.os();
    let old = timers.with(a[0], |timer| -> Result<[i64; 2]> {
        let old = timer.left(os)?;
        let start = if a[1] & TIMER_ABSTIME != 0 { 0 } else { os.clock_gettime(timer.clock)? };
        timer.next = (value != 0).then(|| start.saturating_add(value));
        (timer.interval, timer.missed) = (interval, 0);
        Ok(old)
    })??;
    if value != 0 {
        timers.serve(t.process())?;
    }
    if a[3] != 0 { put(t, a[3], old) } else { Ok(0u64.into()) }
}

fn put(t: &Thread, at: u64, [interval, left]: [i64; 2]) -> Result<Answer> {
    let ([a, b], [c, d]) = (pair(interval), pair(left));
    ok(t.put_longs(at, [a, b, c, d]))
}

/// Seconds and microseconds of an `itimerval`, as nanoseconds.
fn micros(t: &Thread, at: u64) -> Result<i64> {
    let [sec, usec]: [i64; 2] = t.longs(at)?;
    if sec < 0 || !(0..1_000_000).contains(&usec) {
        return Err(Errno::EINVAL);
    }
    Ok(sec.saturating_mul(NANOS).saturating_add(usec * 1000))
}

/// `getitimer`, and `setitimer` with a new value.
fn real(t: &Thread, kind: u64, new: Option<u64>, old: u64) -> Result<Answer> {
    if kind != 0 {
        if matches!(kind, 1 | 2) {
            t.process().note_missing(format!("setitimer for processor time (kind {kind})"));
        }
        return Err(Errno::EINVAL);
    }
    let new = match new.filter(|at| *at != 0) {
        Some(at) => Some([micros(t, at)?, micros(t, at + 2 * t.abi().word())?]),
        None => new.map(|_| [0; 2]),
    };
    let timers = &t.process().timers;
    let left = timers.with(REAL as u64, |timer| timer.left(t.os()));
    let left = left.unwrap_or(Ok([0; 2]))?;
    if let Some([interval, value]) = new {
        let next = (value != 0).then_some(t.os().clock_gettime(CLOCK)?.saturating_add(value));
        let timer =
            Timer { clock: CLOCK, tell: Tell::Process, signal: SIGALRM, value: 0, next, interval, missed: 0 };
        timers.put(REAL, timer);
        if value != 0 {
            timers.serve(t.process())?;
        }
    }
    if old == 0 {
        return Ok(0u64.into());
    }
    let ([a, b], [c, d]) = (pair(left[0]), pair(left[1]));
    ok(t.put_longs(old, [a, b / 1000, c, ((d + 999) / 1000).min(999_999)]))
}

pub(super) fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let run = || -> Result<Answer> {
        match number {
            // The timer of `setitimer` has no number that a program may use.
            108..=111 if (a[0] as i32) < 0 => Err(Errno::EINVAL),
            102 => real(t, a[0], None, a[1]),
            103 => real(t, a[0], Some(a[1]), a[2]),
            107 => create(t, a),
            108 => {
                let left = t.process().timers.with(a[0], |timer| timer.left(t.os()))??;
                put(t, a[1], left)
            }
            109 => t.process().timers.with(a[0], |timer| timer.missed.into()),
            110 => set(t, a),
            111 => ok(t.process().timers.remove(a[0])),
            _ => not_here(),
        }
    };
    here(run())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_ends_are_counted() {
        let timer = |next, interval| Timer {
            clock: 1,
            tell: Tell::Nobody,
            signal: 0,
            value: 0,
            next: Some(next),
            interval,
            missed: 0,
        };
        let mut once = timer(100, 0);
        assert_eq!((once.end(500), once.next), (0, None));
        let mut often = timer(100, 50);
        assert_eq!((often.end(100), often.next), (0, Some(150)));
        assert_eq!((often.end(301), often.next), (3, Some(350)));
        assert_eq!((timer(i64::MIN, 1).end(i64::MAX - 1)), i32::MAX);
    }

    #[test]
    fn a_timer_that_tells_nobody_is_over_with_its_time() {
        let timer = |tell, interval| Timer {
            clock: 1,
            tell,
            signal: 0,
            value: 0,
            next: Some(0),
            interval,
            missed: 0,
        };
        let all = [7, 0, -10, -50, i64::MIN];
        assert_eq!(all.map(|left| timer(Tell::Nobody, 0).left_until(left)), [7, 0, 0, 0, 0]);
        assert_eq!(all.map(|left| timer(Tell::Process, 50).left_until(left)), [7, 1, 1, 1, 1]);
        assert_eq!(
            all[..4].iter().map(|left| timer(Tell::Nobody, 50).left_until(*left)).collect::<Vec<_>>(),
            [7, 50, 40, 50]
        );
        assert!((1..=50).contains(&timer(Tell::Nobody, 50).left_until(i64::MIN)));
    }

    #[test]
    fn numbers_come_back() {
        let timers = Timers::default();
        let add = || {
            let tell = Tell::Nobody;
            timers.add(Timer { clock: 1, tell, signal: 0, value: 0, next: None, interval: 0, missed: 0 })
        };
        assert_eq!([add(), add(), add()], [Ok(0), Ok(1), Ok(2)]);
        assert_eq!((timers.remove(1), timers.remove(1)), (Ok(()), Err(Errno::EINVAL)));
        assert_eq!([add(), add()], [Ok(1), Ok(3)]);
    }
}
