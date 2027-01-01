//! New objects with a finalizer. Some apps keep only what such an object owns, for example the descriptor of an open file, and
//! use it at once. A phone collects so seldom that the finalizer comes long after that.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long an object stays although nobody has it.
const GRACE: Duration = Duration::from_secs(2);
/// Only the last ones stay, because an app can make thousands.
const MOST: usize = 32;

/// The last objects with a finalizer, the oldest one first. Each collection marks them or forgets them, so each place in the list
/// has its object.
#[derive(Default)]
pub(crate) struct Recent(Mutex<VecDeque<(u32, Instant)>>);

impl Recent {
    fn lock(&self) -> MutexGuard<'_, VecDeque<(u32, Instant)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn add(&self, object: u32) {
        self.add_at(object, Instant::now());
    }

    fn add_at(&self, object: u32, now: Instant) {
        let mut all = self.lock();
        if all.len() == MOST {
            all.pop_front();
        }
        all.push_back((object, now));
    }

    /// Shows a collection what has to stay. The others are forgotten.
    pub fn keep(&self, now: Instant, mut mark: impl FnMut(u32)) {
        let mut all = self.lock();
        while all.front().is_some_and(|(_, made)| now.saturating_duration_since(*made) > GRACE) {
            all.pop_front();
        }
        all.iter().for_each(|(object, _)| mark(*object));
    }

    /// For a collection that somebody has asked for, or that needs all the memory there is.
    pub fn forget(&self) {
        self.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_object_stays_for_a_while() {
        let (all, start) = (Recent::default(), Instant::now());
        let kept = |after: Duration| {
            let mut kept = Vec::new();
            all.keep(start + after, |object| kept.push(object));
            kept
        };
        all.add_at(8, start);
        all.add_at(16, start + GRACE / 2);
        assert_eq!(kept(GRACE / 2), [8, 16]);
        assert_eq!(kept(GRACE + GRACE / 4), [16]);
        assert!(kept(GRACE * 2).is_empty());
        (0..100).for_each(|object| all.add_at(object * 8, start));
        assert_eq!(kept(GRACE).len(), MOST);
        all.forget();
        assert!(kept(GRACE).is_empty());
    }
}
