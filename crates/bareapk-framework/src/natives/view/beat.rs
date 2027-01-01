//! Which refreshes of the host's screen get a new picture of the app.

use bareapk_control::Beat;

/// Frames begin so long after a refresh, at most. The host takes its pictures at the refresh or later. One that is ready
/// right at that moment would be in time for it once and too late another time.
const LATE: i64 = 2_000_000;

/// The refreshes of a screen as an app sees them, in nanoseconds of the monotonic clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Grid {
    /// The next time at which a frame can begin.
    next: i64,
    /// Time between two refreshes of the screen.
    refresh: i64,
    /// Time between two pictures of an app.
    pub interval: i64,
}

impl Grid {
    pub fn new(beat: Beat, now: i64) -> Self {
        let refresh = (beat.interval.as_nanos() as i64).max(1);
        let every = bareapk_control::every(1e9 / refresh as f32);
        let until = beat.until.as_nanos() as i64 + LATE.min(refresh / 4);
        let until = if until > refresh { until - refresh } else { until };
        Self { next: now + until, refresh, interval: refresh * i64::from(every) }
    }

    /// When a frame begins if the one before it began at `last`. This time is over when no frame has used it: whoever asks late
    /// is not late for the next one.
    pub fn tick(&self, last: i64) -> i64 {
        let before = self.next - self.refresh;
        if before >= self.soonest(last) { before } else { self.shown(last) }
    }

    /// The beat that shows a picture which is ready now, when the picture before it is shown at `last`.
    pub fn shown(&self, last: i64) -> i64 {
        let more = (self.soonest(last) - self.next).max(0);
        // One more can wait behind the next one. A picture that nobody waits for takes the place of that.
        let waits = (more + self.refresh - 1) / self.refresh * self.refresh;
        self.next + waits.min(self.interval)
    }

    /// Small errors of the clocks must not make two frames of one refresh.
    fn soonest(&self, last: i64) -> i64 {
        last.saturating_add(self.interval - self.refresh / 2)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MS: i64 = 1_000_000;

    /// A screen with a refresh each 10 ms, at a time in milliseconds. Its frames begin 2 ms later.
    fn at(now: f64) -> (i64, Grid) {
        let now = (now * 1e6) as i64;
        let until = Duration::from_nanos((10 * MS - now.rem_euclid(10 * MS)) as u64);
        (now, Grid::new(Beat { until, interval: Duration::from_millis(10) }, now))
    }

    #[test]
    fn each_refresh_gets_one_frame() {
        let (mut last, mut ticks) = (2 * MS, Vec::new());
        // Each frame takes another time.
        for work in [0.2, 3.0, 9.0, 1.0, 9.9, 5.0] {
            let now = last as f64 / 1e6 + work;
            last = at(now).1.tick(last);
            ticks.push(last / MS);
        }
        assert_eq!(ticks, [12, 22, 32, 42, 52, 62]);
        assert_eq!(at(61.9).1.tick(62 * MS), 72 * MS, "the clock woke early");
        assert_eq!(at(62.0).1.tick(62 * MS), 72 * MS);
    }

    #[test]
    fn a_late_frame_begins_at_once() {
        // The frame of 2 took 13 ms. The beat at 12 has no frame yet.
        assert_eq!(at(15.0).1.tick(2 * MS), 12 * MS);
        assert_eq!(at(16.0).1.tick(12 * MS), 22 * MS);
        // The screen stood still for a second.
        assert_eq!(at(1004.0).1.tick(2 * MS), 1002 * MS);
        assert_eq!(at(1001.0).1.tick(2 * MS), 992 * MS);
    }

    #[test]
    fn one_picture_waits_behind_the_next() {
        let shown = |now, last| at(now).1.shown(last * MS) / MS;
        assert_eq!(shown(4.0, 2), 12);
        assert_eq!(shown(5.0, 12), 22);
        assert_eq!(shown(6.0, 22), 22, "the third one in 10 ms takes the place of the second");
        assert_eq!(shown(500.0, 22), 502);
    }

    #[test]
    fn a_screen_that_is_too_fast_gets_each_second_picture() {
        const REFRESH: i64 = 4_000_000;
        let grid = |now: i64| {
            let interval = Duration::from_nanos(REFRESH as u64);
            let until = Duration::from_nanos((REFRESH - now % REFRESH) as u64);
            Grid::new(Beat { until, interval }, now)
        };
        // Frames begin 1 ms after a refresh.
        assert_eq!(grid(0).interval, 8 * MS);
        assert_eq!(grid(MS).tick(MS), 9 * MS);
        assert_eq!(grid(6 * MS).tick(MS), 9 * MS);
        assert_eq!(grid(9 * MS).tick(9 * MS), 17 * MS);
        assert_eq!(grid(2 * MS).shown(MS), 9 * MS);
    }
}
