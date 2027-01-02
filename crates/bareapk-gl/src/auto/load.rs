//! How much an app draws, and when this is enough for the graphics card.

use std::time::{Duration, Instant};

/// The share of one processor that drawing may use for as long as it wants.
const SHARE: f32 = 0.5;

/// A picture that takes longer is late, if drawing needs most of this time. On a computer with much other work, drawing can be
/// late with a small share of a processor.
const LATE_PICTURE: Duration = Duration::from_millis(20);

/// Large pictures in a row that a person sees. Fewer are a page that opens, or something short that moves.
const RUN: u32 = 12;

/// The longest time between two pictures of a run.
const PAUSE: Duration = Duration::from_millis(100);

/// The driver of Apple keeps some hundred megabytes for each program that uses the card, also when it draws next to nothing. So
/// there an app only gets the card when the processor has too much to do.
pub const IS_DEAR: bool = cfg!(target_vendor = "apple");

pub struct Load {
    /// The card needs much memory while it only waits.
    is_dear: bool,
    /// The last look, and the time that the processors had spent until then.
    at: Instant,
    spent: Duration,
    /// Work beyond the share.
    beyond: Duration,
    /// The last picture of a window, and how long drawing had taken until then.
    shown: Instant,
    busy: Duration,
    /// The time of pictures that came late because of drawing. Pictures in time take it back.
    slow: Duration,
    /// Large pictures that came one after the other.
    run: u32,
}

impl Load {
    /// `spent` and `busy` are the values from which the counting starts.
    pub fn new(spent: Duration, busy: Duration, is_dear: bool) -> Self {
        let (at, zero) = (Instant::now(), Duration::ZERO);
        Self { is_dear, at, spent, beyond: zero, shown: at, busy, slow: zero, run: 0 }
    }

    /// Looks at the work until `at`.
    pub fn look(&mut self, at: Instant, spent: Duration) {
        let share = at.saturating_duration_since(self.at).mul_f32(SHARE);
        self.beyond = (self.beyond + spent.saturating_sub(self.spent)).saturating_sub(share);
        (self.at, self.spent) = (at, spent);
    }

    /// Notes the end of a picture at `at`. `large` tells that a person sees little else.
    pub fn show(&mut self, at: Instant, busy: Duration, large: bool) {
        let (all, own) = (at.saturating_duration_since(self.shown), busy.saturating_sub(self.busy));
        self.run = if large && all <= PAUSE { self.run + 1 } else { 0 };
        (self.shown, self.busy) = (at, busy);
        self.slow =
            if all > LATE_PICTURE && own * 2 > all { self.slow + all } else { self.slow.saturating_sub(all) };
    }

    /// `patience` is the work beyond the share that an app may have. Late pictures count half. A game that fills its window
    /// needs no patience, because it goes on for long.
    pub fn wants_card(&self, patience: Duration) -> bool {
        let goes_on = self.run >= RUN && !self.is_dear;
        goes_on || self.beyond >= patience || self.slow >= patience * 2
    }
}

#[cfg(test)]
mod tests {
    use super::super::PATIENCE;
    use super::*;

    /// Milliseconds of each picture: the time until the next one, the work of all threads, and how long the app waited for it.
    struct Pace(u32, u32, u32);

    /// Seconds until an app wants the card. None when a minute is not enough.
    fn wants_after(pace: Pace) -> Option<f32> {
        let mut load = Load::new(Duration::ZERO, Duration::ZERO, false);
        let (start, each) = (load.at, Duration::from_millis(1));
        let first = (1..=60_000 / pace.0).find(|n| {
            let at = start + each * pace.0 * *n;
            load.look(at, each * pace.1 * *n);
            load.show(at, each * pace.2 * *n, false);
            load.wants_card(PATIENCE)
        })?;
        Some((each * pace.0 * first).as_secs_f32())
    }

    #[test]
    fn only_an_app_with_much_work_wants_the_card() {
        assert_eq!((wants_after(Pace(16, 3, 3)), wants_after(Pace(16, 7, 7))), (None, None));
        assert!((4.0..8.0).contains(&wants_after(Pace(16, 11, 5)).unwrap()));
        // One processor is not enough for its pictures.
        assert!(wants_after(Pace(17, 17, 17)).unwrap() < 2.2);
        assert!(wants_after(Pace(60, 240, 60)).unwrap() < 0.4);
    }

    #[test]
    fn an_app_with_late_pictures_wants_the_card() {
        // Other programs take the processor away.
        assert!(wants_after(Pace(40, 15, 32)).unwrap() < 2.2);
        // The app itself is slow, wants few pictures, or has them in time.
        assert!(wants_after(Pace(40, 10, 12)).is_none());
        assert!(wants_after(Pace(1000, 60, 80)).is_none());
        assert!(wants_after(Pace(17, 6, 14)).is_none());
    }

    #[test]
    fn a_game_that_fills_its_window_wants_the_card_at_once() {
        // Pictures until the card is wanted, with this time between two of them.
        let pictures = |gap: u32, large: bool, is_dear: bool| {
            let mut load = Load::new(Duration::ZERO, Duration::ZERO, is_dear);
            let start = load.at;
            (1..=600).find(|n| {
                load.show(start + Duration::from_millis(1) * gap * *n, Duration::ZERO, large);
                load.wants_card(PATIENCE)
            })
        };
        assert_eq!([8, 16, 33].map(|gap| pictures(gap, true, false)), [Some(12); 3]);
        // A small surface, and one that changes only now and then.
        assert_eq!((pictures(16, false, false), pictures(500, true, false)), (None, None));
        // The processor can do this, and the card costs much.
        assert_eq!(pictures(16, true, true), None);
    }
}
