//! Whether the picture that shows is certainly the present one. Only the answer to a question is certain, because the browser
//! draws the page for it. A picture that it sends by itself can show less than its time says, and when the browser is busy it
//! leaves some out and tells nobody. So a still page is asked for once more, until an answer has confirmed what shows.

use std::time::{Duration, Instant};

use super::flow::Step;

/// The page is still when no other picture has come for so long. A clock with seconds never is.
const STILL: Duration = Duration::from_millis(1500);
/// So often the time doubles when the answers and the pictures that come with them never agree.
const MOST: u32 = 5;

#[derive(Debug, Default)]
pub struct Late {
    due: Option<Instant>,
    /// Questions in a row that have not ended the doubt.
    rounds: u32,
}

impl Late {
    /// What shows is not confirmed. `is_new` is false for a picture that only came because of a question.
    pub fn doubt(&mut self, now: Instant, is_new: bool) {
        if is_new {
            self.rounds = 0;
        }
        self.due = Some(now + self.pause());
    }

    /// An answer shows, or it is the same as what shows.
    pub fn confirm(&mut self) {
        self.due = None;
    }

    fn pause(&self) -> Duration {
        STILL * (1 << self.rounds.min(MOST))
    }

    pub fn next(&mut self, now: Instant) -> Step {
        match self.due {
            Some(due) if now < due => Step::Wait(due),
            Some(_) => {
                self.rounds += 1;
                // A question can stay without an answer.
                self.due = Some(now + self.pause());
                Step::Ask
            }
            None => Step::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_until_an_answer_confirms() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut late = Late::default();
        assert_eq!(late.next(at(0)), Step::Nothing);
        late.doubt(at(10), true);
        // A page that moves has no last picture yet.
        late.doubt(at(1010), true);
        assert_eq!(late.next(at(1600)), Step::Wait(at(2510)));
        assert_eq!(late.next(at(2510)), Step::Ask);
        // Nobody answers.
        assert_eq!(late.next(at(2520)), Step::Wait(at(5510)));
        assert_eq!(late.next(at(5510)), Step::Ask);
        late.confirm();
        assert_eq!(late.next(at(90_000)), Step::Nothing);
        // The picture that came with the answer is another one, each time.
        late.doubt(at(90_000), false);
        assert_eq!(late.next(at(90_000)), Step::Wait(at(96_000)));
        late.doubt(at(100_000), true);
        assert_eq!(late.next(at(100_000)), Step::Wait(at(101_500)));
    }
}
