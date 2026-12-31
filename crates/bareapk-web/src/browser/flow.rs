//! When a picture of a page is asked for. The browser sends pictures by itself while a page moves, but it leaves some out while
//! others are on their way, also the last one before the page is still. It sends none of a page that does not change.

use std::time::{Duration, Instant};

/// Pictures that come closer than this belong to a movement.
const MOVEMENT: Duration = Duration::from_millis(120);
/// The same on a computer that needs very long for a picture.
const LONGEST: Duration = Duration::from_secs(2);
/// After this time without a picture, one is asked for.
const STILL: Duration = Duration::from_millis(80);
/// So many pictures of a movement make the page a fast one.
const FEW: u32 = 3;
/// So often in a row one is asked for.
const TRIES: u32 = 5;
/// So long after a question one picture also comes by itself, if any do.
const SIGN: Duration = Duration::from_millis(500);
/// So often in a row the browser is told again to send pictures.
const STARTS: u32 = 3;

struct Wish {
    /// A picture has to be newer than this.
    since: Instant,
    due: Instant,
}

/// What to do now for the picture of a page.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Look again at this time.
    Wait(Instant),
    /// Ask for a picture.
    Ask,
    /// Tell the browser again to send pictures: sharp ones, because the page is still, or because it has stopped to send them.
    Start,
    Nothing,
}

/// How pictures come: sharp ones of a still page, fast ones of a moving page.
#[derive(Default)]
pub struct Flow {
    is_fast: bool,
    /// When the browser took the newest picture.
    last: Option<Instant>,
    /// When the picture before was read here. Until then the browser leaves others out.
    read: Option<Instant>,
    close_ones: u32,
    /// Without a picture for this time the movement is over.
    pause: Duration,
    wish: Option<Wish>,
    /// When one was asked for. The browser draws the page again for that, and so another one comes by itself.
    asked: Option<Instant>,
    tries: u32,
    starts: u32,
}

impl Flow {
    pub fn is_fast(&self) -> bool {
        self.is_fast
    }

    /// Wants a picture of the page as it is now. Gives the time to look for it.
    pub fn want(&mut self, now: Instant) -> Instant {
        self.wish = Some(Wish { since: now, due: now + STILL });
        now + STILL
    }

    /// Wants a picture again, if that has not been in vain too often.
    pub fn want_again(&mut self, now: Instant) -> Option<Instant> {
        (self.tries < TRIES).then(|| self.want(now))
    }

    /// Counts a picture that came by itself. True if the page needs fast pictures from now on.
    pub fn came(&mut self, taken: Instant, now: Instant) -> bool {
        let was_asked_for = self.asked.take_if(|asked| *asked <= taken).is_some();
        self.starts = 0;
        // Three can be on their way at the same time.
        self.pause = (now.saturating_duration_since(taken) * FEW).clamp(MOVEMENT, LONGEST);
        let gap = self.last.map(|last| taken.saturating_duration_since(last));
        self.last = self.last.max(Some(taken));
        let can_miss_one = self.read.replace(now).is_some_and(|read| taken < read);
        if !can_miss_one && (was_asked_for || gap.is_none_or(|gap| gap >= self.pause)) {
            self.close_ones = 0;
            return false;
        }
        (self.close_ones, self.tries) = (self.close_ones + 1, 0);
        let turns = !self.is_fast && self.close_ones >= FEW;
        self.is_fast |= turns;
        if !self.is_fast && self.wish.as_ref().is_none_or(|wish| wish.since < taken) {
            self.wish = Some(Wish { since: taken, due: taken + self.pause });
        }
        turns
    }

    /// If no picture that was taken later has come.
    pub fn is_newest(&self, taken: Instant) -> bool {
        self.last.is_none_or(|last| last <= taken)
    }

    /// Counts a picture that was asked for at this time.
    pub fn answered(&mut self, asked: Instant) {
        if self.is_newest(asked) {
            self.last = Some(asked);
            self.is_right();
        }
    }

    /// Somebody asks for a picture now, whatever is wanted. Another one comes by itself with the answer.
    pub fn asks(&mut self, now: Instant) {
        self.asked = Some(now);
    }

    /// Whether a picture is wanted that nobody has asked for yet.
    pub fn is_awaited(&self) -> bool {
        self.wish.is_some()
    }

    /// The picture that shows is the present one.
    pub fn is_right(&mut self) {
        self.tries = 0;
    }

    pub fn next(&mut self, now: Instant) -> Step {
        if self.wish.as_ref().is_some_and(|wish| self.last.is_some_and(|last| last > wish.since)) {
            self.wish = None;
        }
        if let Some(wish) = &self.wish {
            if now < wish.due {
                return Step::Wait(wish.due);
            }
            (self.wish, self.asked) = (None, Some(now));
            self.tries += 1;
            return Step::Ask;
        }
        if let Some(asked) = self.asked {
            if now < asked + SIGN {
                return Step::Wait(asked + SIGN);
            }
            self.asked = None;
            if self.starts < STARTS {
                self.starts += 1;
                return Step::Start;
            }
        }
        match self.last {
            Some(last) if self.is_fast => {
                if now < last + self.pause {
                    return Step::Wait(last + self.pause);
                }
                *self = Flow { last: self.last, ..Flow::default() };
                Step::Start
            }
            _ => Step::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times() -> impl Fn(u64) -> Instant {
        let start = Instant::now();
        move |ms| start + Duration::from_millis(ms)
    }

    #[test]
    fn asks_for_a_picture_of_a_still_page() {
        let at = times();
        let mut flow = Flow::default();
        assert_eq!(flow.want(at(0)), at(80));
        assert_eq!(flow.next(at(10)), Step::Wait(at(80)));
        assert_eq!(flow.next(at(80)), Step::Ask);
        assert!(!flow.came(at(85), at(95)));
        flow.answered(at(80));
        assert_eq!(flow.next(at(100)), Step::Nothing);
        // One that came by itself is as good.
        flow.want(at(200));
        flow.came(at(210), at(230));
        assert_eq!(flow.next(at(300)), Step::Nothing);
    }

    #[test]
    fn asks_after_a_short_movement() {
        let at = times();
        let mut flow = Flow::default();
        assert!(!flow.came(at(0), at(20)));
        assert_eq!(flow.next(at(500)), Step::Nothing);
        assert!(!flow.came(at(1000), at(1020)) && !flow.came(at(1016), at(1040)));
        assert_eq!(flow.next(at(1040)), Step::Wait(at(1136)));
        assert_eq!(flow.next(at(1136)), Step::Ask);
        // The browser draws the page for the question. That is no movement, and so the questions end.
        assert!(!flow.came(at(1140), at(1160)));
        assert!(!flow.is_newest(at(1136)));
        flow.answered(at(1136));
        flow.is_right();
        assert_eq!(flow.next(at(1200)), Step::Nothing);
    }

    #[test]
    fn a_slow_computer_gets_more_time() {
        let at = times();
        let mut flow = Flow::default();
        // Each picture needs 300 ms, so these three belong together.
        assert!(!flow.came(at(0), at(300)) && !flow.came(at(400), at(700)));
        assert_eq!(flow.next(at(700)), Step::Wait(at(1300)));
    }

    #[test]
    fn asks_after_a_standstill() {
        let at = times();
        let mut flow = Flow::default();
        // Nobody read the first picture until the second one was there, so the browser can have left out a third one.
        assert!(!flow.came(at(0), at(3000)) && !flow.came(at(2500), at(3010)));
        assert!(matches!(flow.next(at(3010)), Step::Wait(_)));
        assert_eq!(flow.next(at(4100)), Step::Ask);
        // The answer is read before the next one is taken, and that is the end.
        assert!(!flow.came(at(4110), at(4130)));
        flow.answered(at(4100));
        assert_eq!(flow.next(at(5000)), Step::Nothing);
    }

    #[test]
    fn a_page_that_moves_gets_fast_pictures() {
        let at = times();
        let mut flow = Flow::default();
        let turns: Vec<_> = (0..6).map(|i| flow.came(at(i * 16), at(i * 16 + 10))).collect();
        assert_eq!(turns, [false, false, false, true, false, false]);
        flow.want(at(81));
        flow.came(at(96), at(106));
        assert_eq!(flow.next(at(106)), Step::Wait(at(216)));
        assert_eq!(flow.next(at(216)), Step::Start);
        assert!(!flow.is_fast());
    }

    #[test]
    fn starts_again_when_nothing_comes_by_itself() {
        let at = times();
        let mut flow = Flow::default();
        for round in 0..4 {
            let start = round * 1000;
            flow.want(at(start));
            assert_eq!(flow.next(at(start + 80)), Step::Ask);
            flow.answered(at(start + 80));
            assert_eq!(flow.next(at(start + 100)), Step::Wait(at(start + 580)));
            let expected = if round < 3 { Step::Start } else { Step::Nothing };
            assert_eq!(flow.next(at(start + 580)), expected);
        }
        flow.want(at(5000));
        flow.came(at(5010), at(5020));
        assert_eq!(flow.next(at(5080)), Step::Nothing);
    }

    #[test]
    fn does_not_ask_for_ever() {
        let at = times();
        let mut flow = Flow::default();
        flow.want(at(0));
        let mut asked = 0;
        for i in 1..20 {
            if flow.next(at(i * 100)) == Step::Ask {
                asked += 1;
                flow.want_again(at(i * 100));
            }
        }
        assert_eq!(asked, TRIES);
    }
}
