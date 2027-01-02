//! The pictures that an open camera has to take: single ones first, then those that come again and again.

use std::collections::VecDeque;

/// `ICameraDeviceUser.NO_IN_FLIGHT_REPEATING_FRAMES`.
pub(crate) const NO_FRAME: i64 = -1;

/// Pictures that an app has asked for. `S` is one of them.
pub(crate) struct Work<S> {
    pub queue: VecDeque<S>,
    /// Pictures that come again and again, and the next one of them.
    repeating: Vec<S>,
    turn: usize,
    /// The number of the last picture of the repeated request.
    last_repeated: i64,
    /// The number of the next picture.
    next: i64,
}

impl<S> Default for Work<S> {
    fn default() -> Self {
        Self { queue: VecDeque::new(), repeating: Vec::new(), turn: 0, last_repeated: NO_FRAME, next: 0 }
    }
}

impl<S: Clone> Work<S> {
    /// The next picture with its number.
    pub fn take(&mut self) -> Option<(S, i64)> {
        let (shot, is_repeated) = match self.queue.pop_front() {
            Some(shot) => (shot, false),
            None => {
                let shot = self.repeating.get(self.turn)?.clone();
                self.turn = (self.turn + 1) % self.repeating.len();
                (shot, true)
            }
        };
        let number = self.next;
        self.next += 1;
        if is_repeated {
            self.last_repeated = number;
        }
        Some((shot, number))
    }

    /// Adds pictures that come once. Gives the number of the last one, when nothing comes between.
    pub fn add(&mut self, all: impl IntoIterator<Item = S>) -> i64 {
        self.queue.extend(all);
        self.next + self.queue.len() as i64 - 1
    }

    /// Takes these pictures again and again from now on. Gives the number of the last one of those before.
    pub fn repeat(&mut self, all: Vec<S>) -> i64 {
        let last = self.stop_repeating();
        self.repeating = all;
        last
    }

    pub fn repeating(&self) -> &[S] {
        &self.repeating
    }

    /// Ends the repeated request, and gives the number of its last picture.
    pub fn stop_repeating(&mut self) -> i64 {
        self.repeating.clear();
        self.turn = 0;
        std::mem::replace(&mut self.last_repeated, NO_FRAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_pictures_come_before_repeated_ones() {
        let mut work = Work::default();
        work.repeat(vec![(0, 0), (0, 1)]);
        let next = |work: &mut Work<(i32, i32)>| {
            work.take().map(|((request, place), number)| (request, place, number))
        };
        assert_eq!(
            [next(&mut work), next(&mut work), next(&mut work)],
            [Some((0, 0, 0)), Some((0, 1, 1)), Some((0, 0, 2))]
        );
        assert_eq!(work.add([(1, 0), (1, 1)]), 4);
        assert_eq!(
            [next(&mut work), next(&mut work), next(&mut work)],
            [Some((1, 0, 3)), Some((1, 1, 4)), Some((0, 1, 5))]
        );
        // The app hears the number of the last repeated picture once.
        assert_eq!((work.stop_repeating(), work.stop_repeating()), (5, NO_FRAME));
        assert!(next(&mut work).is_none());
    }
}
