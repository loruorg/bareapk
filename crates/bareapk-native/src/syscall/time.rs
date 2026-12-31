//! Clocks and sleep.

use std::time::Duration;

use bareapk_os::{Errno, NANOS, Result};

use super::files::{here, not_here};
use super::{Answer, Args, ok, x86_64};
use crate::thread::Thread;
use crate::{signal, user};

pub(super) fn pair(nanos: i64) -> [i64; 2] {
    [nanos.div_euclid(NANOS), nanos.rem_euclid(NANOS)]
}

pub(super) fn nanos(t: &Thread, at: u64) -> Result<i64> {
    let [sec, nsec]: [i64; 2] = t.longs(at)?;
    if sec < 0 || !(0..NANOS).contains(&nsec) {
        return Err(Errno::EINVAL);
    }
    Ok(sec.saturating_mul(NANOS).saturating_add(nsec))
}

/// The clock of a thread or process other than the caller has a negative number.
fn plain_clock(clock: i32) -> i32 {
    match clock {
        c if c >= 0 => c,
        // Bit 2 marks a thread. Its time is that of the process as far as we can tell.
        c if c & 4 != 0 => 3,
        _ => 2,
    }
}

pub fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let os = t.os().clone();
    let run = || -> Result<Answer> {
        match number {
            101 | 115 => {
                let (clock, absolute, request, left) = if number == 101 {
                    (1, false, a[0], a[1])
                } else {
                    (plain_clock(a[0] as i32), a[1] & 1 != 0, a[2], a[3])
                };
                let mut time = nanos(t, request)?;
                // A signal that is blocked or ignored wakes the thread, but it ends no sleep.
                let goes_on = || {
                    signal::waiting(t).is_none() && t.process().exit_code().is_none() && !os.has_ended()
                };
                loop {
                    match os.clock_nanosleep(clock, absolute, time) {
                        Ok(()) => return Ok(0u64.into()),
                        Err((Errno::EINTR, rest)) if goes_on() => {
                            if !absolute {
                                time = rest;
                            }
                        }
                        Err((e, rest)) => {
                            if e == Errno::EINTR && !absolute && left != 0 {
                                t.put_longs(left, pair(rest))?;
                            }
                            return Err(e);
                        }
                    }
                }
            }
            x86_64::TIME => {
                let now = os.clock_gettime(0)?.div_euclid(NANOS);
                if a[0] != 0 {
                    t.put_longs(a[0], [now])?;
                }
                Ok((now as u64).into())
            }
            112 => Err(Errno::EPERM),
            113 => {
                let now = os.clock_gettime(plain_clock(a[0] as i32))?;
                ok(t.put_longs(a[1], pair(now)))
            }
            114 => {
                let r = os.clock_getres(plain_clock(a[0] as i32))?;
                if a[1] == 0 { Ok(0u64.into()) } else { ok(t.put_longs(a[1], pair(r))) }
            }
            169 => {
                if a[0] != 0 {
                    let now = os.clock_gettime(0)?;
                    t.put_longs(a[0], [now.div_euclid(NANOS), now.rem_euclid(NANOS) / 1000])?;
                }
                if a[1] != 0 {
                    user::write(a[1], [0i32; 2])?;
                }
                Ok(0u64.into())
            }
            153 => {
                let ticks = Duration::from_nanos(os.clock_gettime(2)? as u64).as_millis() as i64 / 10;
                if a[0] != 0 {
                    t.put_longs(a[0], [ticks, 0, 0, 0])?;
                }
                Ok(((os.clock_gettime(7)? / (NANOS / 100)) as u64).into())
            }
            _ => not_here(),
        }
    };
    here(run())
}
