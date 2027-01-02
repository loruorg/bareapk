//! Counts the calls that are under way, and lets none in after the end.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const CLOSED: usize = 1 << (usize::BITS - 1);

/// The number of calls inside, and [`CLOSED`].
#[derive(Default)]
pub struct Gate(AtomicUsize);

/// A call, until it is dropped.
pub struct Inside<'a>(&'a Gate);

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::Release);
    }
}

impl Gate {
    /// None after the end.
    pub fn enter(&self) -> Option<Inside<'_>> {
        let before = self.0.fetch_add(1, Ordering::Acquire);
        let inside = Inside(self);
        (before & CLOSED == 0).then_some(inside)
    }

    pub fn close(&self) {
        self.0.fetch_or(CLOSED, Ordering::AcqRel);
    }

    /// Waits until nobody is inside. False when somebody stays longer than `limit`.
    pub fn wait(&self, limit: Duration) -> bool {
        let start = Instant::now();
        while self.0.load(Ordering::Acquire) & !CLOSED != 0 {
            if start.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_comes_in_after_the_end() {
        let gate = Gate::default();
        let (first, second) = (gate.enter(), gate.enter());
        assert!(first.is_some());
        drop(second);
        gate.close();
        assert!(gate.enter().is_none());
        assert!(!gate.wait(Duration::from_millis(5)), "one is still inside");
        drop(first);
        assert!(gate.wait(Duration::ZERO));
        assert!(gate.enter().is_none());
    }
}
