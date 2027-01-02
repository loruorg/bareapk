//! A page can have an animation that nobody sees, for example behind something else. The browser packs a picture for each of its
//! steps, and all of them are the same. It packs no more than a few without an answer, so after some of them the answers wait.

use std::time::{Duration, Instant};

/// So many equal pictures in a row, which are half a second of an animation, make a page rest.
const MANY: u32 = 30;
/// The same for a page that has rested before.
const AGAIN: u32 = 8;
/// While it rests, the browser gets one answer in this time. A change of the page shows that much later at most.
const PAUSE: Duration = Duration::from_millis(100);

#[derive(Debug, Default)]
pub struct Rest {
    same: u32,
    /// The stream of pictures and its answers that wait.
    stream: i64,
    held: u32,
    due: Option<Instant>,
    /// No picture has come since the last answer.
    is_quiet: bool,
    has_rested: bool,
}

/// What the browser gets now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Release {
    pub stream: i64,
    pub answers: u32,
    /// The animation has ended, and the browser can have left out its last picture.
    pub looks: bool,
}

impl Rest {
    /// Counts a picture of a stream.
    pub fn came(&mut self, stream: i64, is_same: bool, now: Instant) -> Release {
        if stream != self.stream {
            (self.stream, self.held, self.due) = (stream, 0, None);
        }
        self.is_quiet = false;
        self.held += 1;
        if !is_same {
            return self.end();
        }
        self.same += 1;
        if self.is_on() {
            self.due.get_or_insert(now + PAUSE);
            return Release::default();
        }
        self.give(self.held)
    }

    pub fn is_on(&self) -> bool {
        self.same >= if self.has_rested { AGAIN } else { MANY }
    }

    /// The page rests, and another stream begins for that.
    pub fn begins(&mut self) {
        (self.held, self.due, self.is_quiet, self.has_rested) = (0, None, false, true);
    }

    /// The page has changed, or it can change now.
    pub fn end(&mut self) -> Release {
        (self.same, self.due) = (0, None);
        self.give(self.held)
    }

    /// When to look again, and what the browser gets before that.
    pub fn next(&mut self, now: Instant) -> (Option<Instant>, Release) {
        let Some(due) = self.due else { return (None, Release::default()) };
        if now < due {
            return (self.due, Release::default());
        }
        if self.held == 0 || std::mem::replace(&mut self.is_quiet, true) {
            return (None, Release { looks: true, ..self.end() });
        }
        self.due = Some(now + PAUSE);
        (self.due, self.give(1))
    }

    fn give(&mut self, answers: u32) -> Release {
        self.held -= answers;
        Release { stream: self.stream, answers, looks: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_wait_while_all_pictures_are_the_same() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let one = Release { stream: 1, answers: 1, looks: false };
        let mut rest = Rest::default();
        for n in 1..u64::from(MANY) {
            assert_eq!(rest.came(1, true, at(n * 16)), one);
            assert_eq!(rest.next(at(n * 16)), (None, Release::default()));
        }
        for _ in 0..3 {
            assert_eq!(rest.came(1, true, at(500)).answers, 0);
        }
        assert_eq!(rest.next(at(550)), (Some(at(600)), Release::default()));
        assert_eq!(rest.next(at(600)), (Some(at(700)), Release { stream: 1, answers: 1, looks: false }));
        assert_eq!(rest.came(1, true, at(610)).answers, 0);
        // Something has changed.
        assert_eq!(rest.came(1, false, at(620)), Release { stream: 1, answers: 4, looks: false });
        assert!(!rest.is_on());
        assert_eq!(rest.next(at(900)), (None, Release::default()));
    }

    #[test]
    fn looks_once_more_when_the_animation_ends() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut rest = Rest::default();
        for _ in 0..MANY + 2 {
            rest.came(1, true, at(0));
        }
        assert_eq!(rest.next(at(100)).1.answers, 1);
        // No other picture came for that answer.
        assert_eq!(rest.next(at(200)), (None, Release { stream: 1, answers: 2, looks: true }));
        assert_eq!(rest.next(at(300)), (None, Release::default()));
        // A new stream owes no answers for the old one.
        for _ in 0..MANY {
            rest.came(1, true, at(400));
        }
        assert_eq!(rest.came(2, false, at(410)), Release { stream: 2, answers: 1, looks: false });
    }
}
