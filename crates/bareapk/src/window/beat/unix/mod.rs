//! The refreshes of a screen with X11 or Wayland. Its server says when it has shown a picture of this window, and the time of
//! the next refresh is counted on from there.

mod wayland;
mod x11;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bareapk_control::Beat;
use winit::window::Window;

/// After this time the clocks of the host and of its screen can differ too much.
const FRESH: i64 = 5_000_000_000;

/// Time of a refresh on the monotonic clock, and the time between two, in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Refresh {
    at: i64,
    interval: i64,
}

/// Learns the time between two refreshes from the times of some of them. Screens without hardware are late now and then.
struct Interval {
    nanos: i64,
    /// The last answer that was far from the others.
    odd: i64,
}

impl Interval {
    /// `usual` is what the monitor says.
    fn new(usual: i64) -> Self {
        Self { nanos: usual.max(1), odd: 0 }
    }

    /// So many refreshes took this time.
    fn learn(&mut self, time: i64, count: i64) {
        /// A long time has other things in it.
        const MOST: i64 = 8;
        if time <= 0 || !(1..=MOST).contains(&count) {
            return;
        }
        let found = time / count;
        let is_near = |known: i64| (found - known).abs() <= known / 8;
        if is_near(self.nanos) {
            self.nanos += (found - self.nanos) / 8;
        } else if is_near(self.odd) {
            // It was no accident: the window is on another screen.
            self.nanos = found;
        }
        self.odd = found;
    }
}

/// A server that shows the window.
trait Server: Send {
    /// A picture comes right after this.
    fn picture(&mut self) -> Result<(), String>;

    /// The last refresh that is known.
    fn last(&mut self) -> Result<Option<Refresh>, String>;
}

#[derive(Default)]
pub struct Beats {
    server: Mutex<Option<Box<dyn Server>>>,
}

impl Beats {
    fn server(&self) -> MutexGuard<'_, Option<Box<dyn Server>>> {
        self.server.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn now() -> Option<i64> {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the place for the answer is valid.
    (unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) } == 0)
        .then(|| nanos(now.tv_sec, now.tv_nsec))
}

// The parts of a time have other sizes on machines with 32 bits.
#[allow(clippy::useless_conversion)]
fn nanos(seconds: impl Into<i64>, nanos: impl Into<i64>) -> i64 {
    seconds.into().saturating_mul(1_000_000_000).saturating_add(nanos.into())
}

/// The refresh after `now`, when the last one is fresh enough.
fn after(last: Refresh, now: i64) -> Option<Beat> {
    let ago = now.saturating_sub(last.at);
    (-FRESH..FRESH).contains(&ago).then(|| super::next(ago, last.interval))?
}

impl super::Refreshes for Beats {
    fn follow(&self, window: &Arc<Window>, rate: f32) {
        let usual = (1e9 / f64::from(rate)) as i64;
        let server = wayland::Feedback::open(window, usual).or_else(|_| x11::Present::open(window, usual));
        // Without an answer the app has a clock of its own.
        *self.server() = server.ok();
    }

    fn leave(&self) {
        *self.server() = None;
    }

    fn picture(&self) {
        let mut server = self.server();
        if server.as_mut().is_some_and(|s| s.picture().is_err()) {
            *server = None;
        }
    }

    fn next(&self) -> Option<Beat> {
        let mut server = self.server();
        match server.as_mut()?.last() {
            Ok(last) => after(last?, now()?),
            // A connection that is gone also ends the window.
            Err(_) => {
                *server = None;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn some_times_tell_the_interval() {
        let learn = |times: &[(i64, i64)]| {
            let mut own = Interval::new(16_666_667);
            times.iter().for_each(|(time, count)| own.learn(time * MS, *count));
            own.nanos
        };
        let is_16 = |nanos: i64| (nanos - 16 * MS).abs() < MS / 50;
        assert!(is_16(learn(&[(16, 1); 60])) && is_16(learn(&[(32, 2); 60])));
        assert_eq!(learn(&[(8, 1), (8, 1)]), 8 * MS, "the window has come to another screen");
        let steady = [(16, 1); 60];
        assert!(is_16(learn(&[&steady[..], &[(21, 1)], &steady[..1], &[(11, 1)]].concat())), "late once");
        assert_eq!(learn(&[(8000, 480), (0, 1), (-5, 1), (16, 0), (16, -1)]), 16_666_667);
    }

    #[test]
    fn a_refresh_counts_on_for_some_time() {
        let last = Refresh { at: 1_000_000_000, interval: 10_000_000 };
        let until = |now| after(last, now).map(|b| b.until);
        assert_eq!(until(1_003_000_000), Some(Duration::from_millis(7)));
        // A server can name the refresh that is still to come.
        assert_eq!(until(998_000_000), Some(Duration::from_millis(2)));
        assert_eq!(until(4_001_000_000), Some(Duration::from_millis(9)));
        assert_eq!(until(7_000_000_000), None);
        assert_eq!(after(Refresh { interval: 0, ..last }, 1_000_000_001), None, "a screen without a rate");
    }
}
