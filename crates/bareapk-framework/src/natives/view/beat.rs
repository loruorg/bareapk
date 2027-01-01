//! Which refreshes of the host's screen get a new picture of the app.

use bareapk_control::Beat;

/// Frames begin so long after a refresh, at most. The host takes its pictures at the refresh or some milliseconds later. One
/// that is ready at that moment would be in time for it once and too late another time.
const LATE: i64 = 4_000_000;

/// The refreshes of a screen as an app sees them, in nanoseconds of the monotonic clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Grid {
    /// The next time at which a frame can begin.
    next: i64,
    /// The time from a refresh to the frame that begins after it.
    late: i64,
    /// Time between two refreshes of the screen.
    refresh: i64,
    /// Time between two pictures of an app.
    pub interval: i64,
}

impl Grid {
    /// `wanted` is the rate of the phone, if it has one of its own.
    pub fn new(beat: Beat, wanted: Option<f32>, now: i64) -> Self {
        let refresh = (beat.interval.as_nanos() as i64).max(1);
        let rate = 1e9 / refresh as f32;
        let every = match wanted {
            Some(wanted) => bareapk_control::every_near(rate, wanted),
            None => bareapk_control::every(rate),
        };
        let late = LATE.min(refresh / 4);
        let until = beat.until.as_nanos() as i64 + late;
        let until = if until > refresh { until - refresh } else { until };
        Self { next: now + until, late, refresh, interval: refresh * i64::from(every) }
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

    /// The first beat after the host has taken a picture that it gets now.
    fn taken(&self, now: i64) -> i64 {
        // The refresh of the next beat can be over.
        if now >= self.next - self.late { self.next + self.refresh } else { self.next }
    }

    /// Small errors of the clocks must not make two frames of one refresh.
    fn soonest(&self, last: i64) -> i64 {
        last.saturating_add(self.interval - self.refresh / 2)
    }
}

/// The pictures of a program that draws by itself, on their way to the screen. All times are those of the monotonic clock.
#[derive(Default)]
pub(super) struct Line {
    /// When the program gets its next buffer. The last picture is on the screen one beat later.
    free: i64,
    /// When the host has surely taken the last picture.
    taken: i64,
}

impl Line {
    /// How long a picture has to wait that is ready now. Right before the host takes the last one, it would be shown in the place
    /// of that, and the refresh after it would have nothing new. Long before, it is only the newer one.
    pub fn before(&self, grid: Option<Grid>, now: i64) -> i64 {
        let left = self.taken - now;
        grid.filter(|grid| left < grid.interval / 2).map_or(0, |_| left.max(0))
    }

    /// The host has a new picture. `usual` is the time between two pictures on a screen that says nothing.
    pub fn add(&mut self, grid: Option<Grid>, now: i64, usual: i64) {
        *self = match grid {
            Some(grid) => {
                Self { free: grid.shown(self.free + grid.interval) - grid.interval, taken: grid.taken(now) }
            }
            None => Self { free: (self.free + usual).clamp(now - usual, now + usual), taken: 0 },
        };
    }

    /// How long the program has to wait until its next buffer is there. The screen takes one picture at each of its beats, and
    /// one more can wait in line. Without this a game that draws as fast as it can takes a whole core.
    pub fn after(&self, now: i64) -> i64 {
        (self.free - now).max(0)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MS: i64 = 1_000_000;

    /// A screen with a refresh each 10 ms, at a time in milliseconds. Its frames begin 2.5 ms later.
    fn at(now: f64) -> (i64, Grid) {
        let now = (now * 1e6) as i64;
        let until = Duration::from_nanos((10 * MS - now.rem_euclid(10 * MS)) as u64);
        (now, Grid::new(Beat { until, interval: Duration::from_millis(10) }, None, now))
    }

    /// The beat after the refresh with this number.
    fn beat(number: i64) -> i64 {
        number * 10 * MS + 2_500_000
    }

    #[test]
    fn each_refresh_gets_one_frame() {
        let (mut last, mut ticks) = (beat(0), Vec::new());
        // Each frame takes another time.
        for work in [0.2, 3.0, 9.0, 1.0, 9.9, 5.0] {
            let now = last as f64 / 1e6 + work;
            last = at(now).1.tick(last);
            ticks.push(last);
        }
        assert_eq!(ticks, [1, 2, 3, 4, 5, 6].map(beat));
        assert_eq!(at(62.4).1.tick(beat(6)), beat(7), "the clock woke early");
        assert_eq!(at(62.5).1.tick(beat(6)), beat(7));
    }

    #[test]
    fn a_late_frame_begins_at_once() {
        // The frame of the first beat took 13 ms. The second beat has no frame yet.
        assert_eq!(at(15.5).1.tick(beat(0)), beat(1));
        assert_eq!(at(16.0).1.tick(beat(1)), beat(2));
        // The screen stood still for a second.
        assert_eq!(at(1004.0).1.tick(beat(0)), beat(100));
        assert_eq!(at(1001.0).1.tick(beat(0)), beat(99));
    }

    #[test]
    fn one_picture_waits_behind_the_next() {
        let shown = |now, last| at(now).1.shown(beat(last));
        assert_eq!(shown(4.0, 0), beat(1));
        assert_eq!(shown(5.0, 1), beat(2));
        assert_eq!(shown(6.0, 2), beat(2), "the third one in 10 ms takes the place of the second");
        assert_eq!(shown(500.0, 2), beat(50));
    }

    #[test]
    fn a_screen_that_is_too_fast_gets_each_second_picture() {
        const REFRESH: i64 = 4_000_000;
        let grid = |now: i64| {
            let interval = Duration::from_nanos(REFRESH as u64);
            let until = Duration::from_nanos((REFRESH - now % REFRESH) as u64);
            Grid::new(Beat { until, interval }, None, now)
        };
        // Frames begin 1 ms after a refresh.
        assert_eq!(grid(0).interval, 8 * MS);
        assert_eq!(grid(MS).tick(MS), 9 * MS);
        assert_eq!(grid(6 * MS).tick(MS), 9 * MS);
        assert_eq!(grid(9 * MS).tick(9 * MS), 17 * MS);
        assert_eq!(grid(2 * MS).shown(MS), 9 * MS);
    }

    #[test]
    fn a_phone_has_even_pictures_on_each_screen() {
        // Refreshes of the computer for each picture, for phones with 60, 90 and 120 pictures in a second.
        let every = |screen: f64| {
            let interval = Duration::from_secs_f64(1.0 / screen);
            [60.0, 90.0, 120.0].map(|phone| {
                let grid = Grid::new(Beat { until: interval, interval }, Some(phone), 0);
                grid.interval / grid.refresh
            })
        };
        assert_eq!(every(60.0), [1, 1, 1]);
        assert_eq!((every(120.0), every(144.0)), ([2, 1, 1], [2, 2, 1]));
        assert_eq!((every(240.0), every(90.0)), ([4, 3, 2], [2, 1, 1]));
    }

    /// Lets a program draw 1000 pictures: `ready` says when one is, from its number and the time at which it could begin. Gives
    /// the pictures that nobody saw, the refreshes without a new one, and the longest way of a picture to the screen.
    fn run(ready: impl Fn(i64, i64) -> i64) -> (usize, usize, i64) {
        let (mut line, mut now, mut shown) = (Line::default(), 20 * MS, Vec::new());
        let grid = |now: i64| Some(at(now as f64 / 1e6).1);
        for number in 0..1000 {
            let done = ready(number, now).max(now);
            now = done + line.before(grid(done), done);
            shown.push((now, done));
            line.add(grid(now), now, 0);
            now += line.after(now);
        }
        // The host takes the last picture that it has at each refresh.
        let refreshes = shown[0].0 / (10 * MS) + 1..=shown[999].0 / (10 * MS);
        let seen: Vec<_> =
            refreshes.map(|r| (r * 10 * MS, shown.partition_point(|(at, _)| *at < r * 10 * MS))).collect();
        let doubled = seen.windows(2).filter(|w| w[0].1 == w[1].1).count();
        let lost = seen.windows(2).map(|w| w[1].1.saturating_sub(w[0].1 + 1)).sum();
        let new = seen.windows(2).filter(|w| w[0].1 != w[1].1).map(|w| w[1]);
        let way = new.map(|(at, n)| at - shown[n - 1].1).max().unwrap_or(0);
        (lost, doubled, way)
    }

    #[test]
    fn a_program_that_draws_all_the_time_has_one_picture_for_each_refresh() {
        // Each picture takes between 1 and 7 ms. It goes to the screen at the next refresh.
        let (lost, doubled, way) = run(|number, begin| begin + (1 + number * 5 % 7) * MS);
        // The second one is ready before the host has taken the first.
        assert!(lost <= 1 && doubled == 0 && way <= 7 * MS, "{lost} {doubled} {way}");
    }

    #[test]
    fn a_program_with_a_clock_of_its_own_loses_nothing() {
        // Its clock has the rate of the screen, and its pictures are ready up to 1 ms before or after a refresh.
        for middle in [0, 2, 5, 9] {
            let (lost, doubled, way) = run(|number, _| {
                let early_or_late = number * 7 % 21 - 10;
                (100 + number * 10 + middle) * MS + early_or_late * MS / 10
            });
            assert!(lost == 0 && doubled <= 1 && way <= 15 * MS, "{middle}: {lost} {doubled} {way}");
        }
        // It is a little slower than the screen: 1 of 100 refreshes has nothing new.
        let (lost, doubled, _) =
            run(|number, _| 100 * MS + number * 10_100_000 + (number * 7 % 21 - 10) * MS / 10);
        assert!(lost <= 1 && (9..=12).contains(&doubled), "{lost} {doubled}");
    }

    #[test]
    fn a_program_without_a_clock_goes_on_after_a_pause() {
        // One picture of 100 takes 25 ms. The others are as new as before it.
        let (lost, doubled, way) = run(|number, begin| begin + if number % 100 == 50 { 25 } else { 3 } * MS);
        assert!(lost <= 10 && doubled <= 30 && way <= 7 * MS, "{lost} {doubled} {way}");
    }

    #[test]
    fn a_screen_that_says_nothing_has_a_beat_too() {
        let mut line = Line::default();
        line.add(None, 1000 * MS, 10 * MS);
        assert_eq!((line.before(None, 1000 * MS), line.after(1000 * MS)), (0, 0));
        line.add(None, 1001 * MS, 10 * MS);
        assert_eq!(line.after(1001 * MS), 0);
        line.add(None, 1002 * MS, 10 * MS);
        assert_eq!(line.after(1002 * MS), 8 * MS);
        // A program that does not wait does not wait for more than one later.
        (0..50).for_each(|_| line.add(None, 1003 * MS, 10 * MS));
        assert_eq!(line.after(1003 * MS), 10 * MS);
    }
}
