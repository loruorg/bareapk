//! A last look at a page that has become still. The browser leaves pictures out when it is busy, and it tells nobody. `flow.rs`
//! knows when that happens. If it is ever wrong, the page must not keep an old picture until somebody touches it.

use std::time::{Duration, Instant};

use super::flow::Step;

/// The page is still when no picture has come by itself for so long. A clock with seconds never is.
const STILL: Duration = Duration::from_millis(1500);
/// The browser draws the page again for the look, and that picture comes by itself within this time. Its pixels can differ a
/// little from those of the answer.
const ECHO: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct Late {
    due: Option<Instant>,
    looked: Option<Instant>,
}

impl Late {
    /// Counts a picture with a change that the browser took at `taken` and sent by itself.
    pub fn came(&mut self, taken: Instant, now: Instant) {
        let is_echo = self.looked.is_some_and(|looked| taken >= looked && taken < looked + ECHO);
        if !is_echo {
            self.due = Some(now + STILL);
        }
    }

    pub fn next(&mut self, now: Instant) -> Step {
        match self.due {
            Some(due) if now < due => Step::Wait(due),
            Some(_) => {
                (self.due, self.looked) = (None, Some(now));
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
    fn looks_once_after_each_change() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut late = Late::default();
        assert_eq!(late.next(at(0)), Step::Nothing);
        late.came(at(0), at(10));
        // A page that moves has no last picture yet.
        late.came(at(1000), at(1010));
        assert_eq!(late.next(at(1600)), Step::Wait(at(2510)));
        assert_eq!(late.next(at(2510)), Step::Ask);
        late.came(at(2530), at(2560));
        assert_eq!(late.next(at(9000)), Step::Nothing);
        late.came(at(9000), at(9010));
        assert_eq!(late.next(at(9020)), Step::Wait(at(10510)));
    }
}
