//! When an animator starts, how far it is, and when it ends.
//!
//! The app asks for changes at any time. A frame takes them over and moves on.

use super::Curve;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    New,
    Forward,
    Backward,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wish {
    Start,
    Reverse,
    Reset,
    Cancel,
    End,
}

/// What happens in the frame after a wish that ends an animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    First,
    Final,
}

/// Times are milliseconds.
#[derive(Clone, Debug)]
pub struct Timeline {
    pub duration: i64,
    pub delay: i64,
    pub curve: Curve,
    wishes: Vec<Wish>,
    /// The phase that the app has asked for.
    wanted: Phase,
    phase: Phase,
    last: Option<Last>,
    begun: i64,
    played: i64,
}

/// What a frame does.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Step {
    /// The place in the time of the animation. Negative before the delay is over.
    pub time: Option<i64>,
    /// The part of the way.
    pub part: Option<f32>,
    /// The animator is no longer needed.
    pub over: bool,
    /// The app must hear that the animation has ended.
    pub ended: bool,
}

impl Default for Timeline {
    fn default() -> Timeline {
        Timeline {
            duration: 300,
            delay: 0,
            curve: Curve::default(),
            wishes: Vec::new(),
            wanted: Phase::New,
            phase: Phase::New,
            last: None,
            begun: 0,
            played: 0,
        }
    }
}

impl Timeline {
    pub fn start(&mut self) {
        self.wish(Wish::Start, Phase::Forward);
    }

    pub fn reverse(&mut self) {
        self.wish(Wish::Reverse, Phase::Backward);
    }

    /// Ends the animation where it is.
    pub fn cancel(&mut self) {
        self.wish(Wish::Cancel, Phase::Done);
    }

    /// Ends the animation and goes back to its first picture.
    pub fn reset(&mut self) {
        self.wish(Wish::Reset, Phase::Done);
    }

    /// Ends the animation with its last picture.
    pub fn end(&mut self) {
        self.wish(Wish::End, Phase::Done);
    }

    fn wish(&mut self, wish: Wish, phase: Phase) {
        self.wishes.push(wish);
        self.wanted = phase;
    }

    /// The app has asked for a start that was not followed by an end.
    pub fn is_wanted(&self) -> bool {
        matches!(self.wanted, Phase::Forward | Phase::Backward)
    }

    fn moves(&self) -> bool {
        matches!(self.phase, Phase::Forward | Phase::Backward)
    }

    /// Takes over what the app has asked for. True when it must hear that the animation has ended.
    pub fn take_wishes(&mut self, now: i64) -> bool {
        if self.wishes.is_empty() {
            return false;
        }
        let (before, played) = (self.phase, self.played);
        for wish in std::mem::take(&mut self.wishes) {
            self.last = match wish {
                Wish::Reset => Some(Last::First),
                Wish::End => Some(Last::Final),
                _ => None,
            };
            match wish {
                Wish::Start if !self.moves() => self.played = 0,
                Wish::Reverse if !self.moves() => self.played = self.duration,
                Wish::Reset => self.played = 0,
                Wish::End => self.played = if self.phase == Phase::Backward { 0 } else { self.duration },
                _ => {}
            }
            self.phase = match wish {
                Wish::Start => Phase::Forward,
                Wish::Reverse => Phase::Backward,
                _ => Phase::Done,
            };
        }
        if self.wanted == Phase::Done {
            return true;
        }
        if before != self.wanted || played != self.played {
            self.begun = match self.phase {
                Phase::Backward => now - (self.duration - self.played),
                _ if self.played == 0 => now + self.delay,
                _ => now - self.played,
            };
        }
        false
    }

    /// Moves on to the time of a frame.
    pub fn step(&mut self, now: i64) -> Step {
        match self.phase {
            Phase::New => Step::default(),
            Phase::Done => {
                let mut out = match self.last.take() {
                    Some(Last::First) => self.play(0),
                    Some(Last::Final) => self.play(self.duration),
                    None => Step::default(),
                };
                out.over = true;
                out
            }
            Phase::Forward | Phase::Backward => {
                let mut out = self.play(now - self.begun);
                if out.over {
                    self.phase = Phase::Done;
                    out.ended = true;
                }
                out
            }
        }
    }

    fn play(&mut self, time: i64) -> Step {
        let backward = self.phase == Phase::Backward;
        self.played = if backward { self.duration - time } else { time };
        if time < 0 {
            return Step { time: Some(self.played), ..Step::default() };
        }
        let part =
            if self.moves() && self.duration > 0 { self.played as f32 / self.duration as f32 } else { 1.0 };
        let part = self.curve.at(part.clamp(0.0, 1.0));
        Step { time: Some(self.played), part: Some(part), over: time >= self.duration, ended: false }
    }

    /// Ends at once. True when the app must hear about it.
    pub fn stop(&mut self) -> bool {
        let running = self.phase != Phase::Done;
        self.phase = Phase::Done;
        running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(duration: i64, delay: i64) -> Timeline {
        Timeline { duration, delay, curve: Curve::Linear, ..Timeline::default() }
    }

    #[test]
    fn waits_runs_and_ends_once() {
        let mut t = line(100, 50);
        assert_eq!(t.step(0), Step::default());
        t.start();
        assert!(!t.take_wishes(1000));
        assert_eq!(t.step(1020).part, None);
        assert_eq!(t.step(1100).part, Some(0.5));
        let last = t.step(1160);
        assert_eq!((last.part, last.over, last.ended), (Some(1.0), true, true));
        assert_eq!(t.step(1200), Step { over: true, ..Step::default() });
    }

    #[test]
    fn turns_around_where_it_is() {
        let mut t = line(100, 0);
        t.start();
        t.take_wishes(0);
        assert_eq!(t.step(30).part, Some(0.3));
        t.reverse();
        assert!(!t.take_wishes(30));
        assert_eq!(t.step(30).part, Some(0.3));
        assert_eq!(t.step(50).part, Some(0.1));
        assert!(t.step(60).ended);
    }

    #[test]
    fn a_reset_shows_the_first_picture() {
        let mut t = line(100, 0);
        t.start();
        t.take_wishes(0);
        t.step(40);
        t.reset();
        assert!(t.take_wishes(50));
        let step = t.step(50);
        assert_eq!((step.time, step.over, step.ended), (Some(0), true, false));
        t.end();
        assert!(t.take_wishes(60));
        assert_eq!(t.step(60).time, Some(100));
    }
}
