//! Holds back threads that draw as fast as they can. On a device they wait for a free buffer, so they never make more
//! pictures than the screen shows.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use crate::session::Session;

const SECOND: f64 = 1e9;

/// The turn of the last picture of a surface, in nanoseconds of the monotonic clock.
#[derive(Default)]
pub(crate) struct Pace(AtomicI64);

impl Pace {
    /// Gives a picture of now its turn. The thread has to wait for the result, because only one picture may be ahead.
    fn turn(&self, now: i64, interval: i64) -> i64 {
        let next = |last: i64| now.max(last.saturating_add(interval));
        let turn = next(self.0.load(Ordering::Relaxed));
        self.0.store(turn, Ordering::Relaxed);
        (turn - now - interval).max(0)
    }

    /// Waits after a picture until the next one can begin. `clock` is the monotonic time in nanoseconds.
    pub fn wait(&self, session: &Session, clock: i64) {
        let rate = f64::from(session.device.state().display.refresh_rate.clamp(1.0, 1000.0));
        let wait = self.turn(clock, (SECOND / rate) as i64);
        if wait > 0 {
            std::thread::sleep(Duration::from_nanos(wait as u64));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fast_thread_waits_and_a_slow_one_does_not() {
        let pace = Pace::default();
        // Three pictures without any work between them: the second is ahead, the third waits.
        assert_eq!([pace.turn(100, 10), pace.turn(100, 10), pace.turn(100, 10)], [0, 0, 10]);
        // After the wait it goes on with one picture for each interval.
        assert_eq!([pace.turn(110, 10), pace.turn(120, 10)], [10, 10]);
        // A pause gives no right to many pictures at once.
        assert_eq!([pace.turn(1000, 10), pace.turn(1000, 10), pace.turn(1000, 10)], [0, 0, 10]);
        assert_eq!([pace.turn(1050, 10), pace.turn(1065, 10), pace.turn(1080, 10)], [0, 0, 0]);
    }
}
