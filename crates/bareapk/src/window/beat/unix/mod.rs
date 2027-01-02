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

/// Learns the refreshes of a screen from the times of some of them. Screens without hardware say them late now and then.
struct Guess {
    /// What the monitor says.
    usual: i64,
    interval: i64,
    /// The last interval that was far from the others.
    odd: i64,
    /// The last time as the screen said it, and as it has to be after all those before it.
    last: Option<(i64, i64)>,
    /// How many times were far from what they had to be, one after the other.
    strays: u32,
    /// How many times came after an even number of refreshes, one after the other.
    evens: u32,
}

impl Guess {
    /// `usual` is the time between two refreshes as the monitor says it.
    fn new(usual: i64) -> Self {
        let usual = usual.max(1);
        Self { usual, interval: usual, odd: 0, last: None, strays: 0, evens: 0 }
    }

    /// The window can be on another monitor now, which says this time.
    fn expect(&mut self, usual: i64) {
        if usual.max(1) != self.usual {
            *self = Self::new(usual);
        }
    }

    /// Takes the time of a refresh. `count` says how many came since the last one, if the screen knows it.
    fn hear(&mut self, at: i64, count: Option<i64>) {
        /// After a longer time the next refresh can be anywhere.
        const MOST: i64 = 8;
        const STRAYS: u32 = 3;
        let Some((said, real)) = self.last else {
            self.last = Some((at, at));
            return;
        };
        let is_known = count.is_some();
        let count = count.unwrap_or_else(|| ((at - real + self.interval / 2) / self.interval).max(1));
        if at <= said || !(1..=MOST).contains(&count) {
            (self.last, self.strays) = (Some((at, at)), 0);
            return;
        }
        self.learn((at - said) / count);
        if !is_known {
            self.doubt(count);
        }
        let expected = real + count * self.interval;
        let off = at - expected;
        let is_near = off.abs() <= self.interval / 4;
        self.strays = if is_near { 0 } else { self.strays + 1 };
        let real = match self.strays {
            0 => expected + off / 8,
            STRAYS => at,
            _ => expected,
        };
        self.last = Some((at, real));
        self.strays %= STRAYS;
    }

    /// After a hitch of the computer two short times can follow each other, and then half of the real interval seems to be right. An app
    /// that draws so often sees each picture after two of these refreshes, or after four, and never after one.
    fn doubt(&mut self, count: i64) {
        const MANY: u32 = 16;
        self.evens = if count % 2 == 0 { self.evens + 1 } else { 0 };
        if self.evens == MANY {
            self.evens = 0;
            if self.interval * 2 <= self.usual + self.usual / 8 {
                self.interval *= 2;
            }
        }
    }

    fn learn(&mut self, found: i64) {
        let is_near = |known: i64| (found - known).abs() <= known / 8;
        // An app that draws late makes the time longer, never the screen. Believing it would make the app slower and slower.
        if found > self.usual + self.usual / 8 {
            return;
        }
        if is_near(self.interval) {
            self.interval += (found - self.interval) / 8;
        } else if is_near(self.odd) {
            // It was no accident: the window is on another screen.
            self.interval = found;
        }
        self.odd = found;
    }

    fn refresh(&self) -> Option<Refresh> {
        self.last.map(|(_, at)| Refresh { at, interval: self.interval })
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

    /// What is known after these times in milliseconds, on a monitor that says 60 refreshes in a second.
    fn guess(times: impl IntoIterator<Item = i64>) -> (i64, i64) {
        let mut own = Guess::new(16_666_667);
        times.into_iter().for_each(|at| own.hear(at * MS, None));
        own.refresh().map_or((0, 0), |r| (r.at, r.interval))
    }

    #[test]
    fn some_times_tell_the_refreshes() {
        let is_near = |(at, interval): (i64, i64), ms: i64| {
            (at - ms * MS).abs() < MS / 5 && (interval - 16 * MS).abs() < MS / 20
        };
        assert_eq!(guess([1000]), (1000 * MS, 16_666_667));
        // An app can draw for each refresh or for each second one.
        assert!(is_near(guess((0..=90).map(|i| 1000 + 16 * i)), 2440));
        assert!(is_near(guess((0..=90).map(|i| 1000 + 32 * i)), 3880));
        // Some of the times are late.
        let late = |i: i64| 1000 + 16 * i + if i % 20 == 10 { 6 } else { 0 };
        for last in [90, 91, 92] {
            let found = guess((0..=last).map(late));
            assert!((found.0 - (1000 + 16 * last) * MS).abs() < MS, "{last}: {found:?}");
        }
        // Nothing is known from a long time, or from times in the wrong order.
        assert_eq!(guess([1000, 9000]), (9000 * MS, 16_666_667));
        assert_eq!(guess([1000, 1000, 900]), (900 * MS, 16_666_667));
    }

    /// The app would draw two pictures for each refresh from then on.
    #[test]
    fn a_hitch_does_not_halve_the_interval_for_good() {
        let calm = (0..90).map(|i| 1000 + 16 * i);
        let hitch = [2432, 2440, 2448];
        let (_, interval) = guess(calm.clone().chain(hitch));
        assert!((interval - 8 * MS).abs() < MS / 5, "{interval}: two short times are believed at first");
        let (_, interval) = guess(calm.chain(hitch).chain((1..=20).map(|i| 2448 + 16 * i)));
        assert!((interval - 16 * MS).abs() < MS / 5, "{interval}");
    }

    #[test]
    fn a_monitor_says_what_to_expect() {
        let mut own = Guess::new(16_666_667);
        (0..90).for_each(|i| own.hear((1000 + 16 * i) * MS, None));
        let before = own.interval;
        own.expect(16_666_667);
        assert_eq!(own.interval, before, "it has learned this, and the monitor is the same");
        // The app drew for each second refresh of the faster screen until now.
        own.expect(8 * MS);
        (0..9).for_each(|i| own.hear((3000 + 16 * i) * MS, None));
        assert_eq!(own.interval, 8 * MS);
    }

    #[test]
    fn a_late_app_does_not_become_slower() {
        // The screen has a refresh each 8 ms and says 16.7. The app needs three or four of them.
        let (_, interval) = guess((0..200).scan(1000, |at, i| {
            *at += if i % 3 == 0 { 32 } else { 24 };
            Some(*at)
        }));
        assert!(interval <= 18 * MS, "{interval}");
    }

    #[test]
    fn a_window_on_another_screen_gets_its_refreshes() {
        let (at, interval) = guess((0..90).map(|i| 1000 + 16 * i).chain((0..12).map(|i| 2433 + 8 * i)));
        assert!((interval - 8 * MS).abs() < MS / 20 && (at - 2521 * MS).abs() < MS, "{at} {interval}");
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
