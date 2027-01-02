//! Which methods run most at the moment.
//!
//! A heavy computation that comes late in the start of a program has a small part of all notes, and a large part of the last ones.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// So many notes are a moment. One thread needs about 3 ms for them.
pub const MOMENT: u32 = 1024;
/// Only methods that run most of the time matter, and there are few. Two of them in one place take turns.
const PLACES: usize = 64;

/// The notes of the current moment, by method.
pub struct Recent {
    /// The number of the method in the high half, then 16 bits of the number of the moment and 16 bits of the count.
    places: [AtomicU64; PLACES],
}

impl Recent {
    pub fn new() -> Recent {
        Recent { places: [const { AtomicU64::new(0) }; PLACES] }
    }

    /// Notes a method. `now` counts the notes of all methods. The result is how many of this moment are about the method.
    pub fn note(&self, method: u32, now: u32) -> u32 {
        let place = &self.places[(method.wrapping_mul(0x9e37_79b1) >> 26) as usize];
        let moment = (now / MOMENT) & 0xffff;
        let here = u64::from(method) << 32 | u64::from(moment) << 16;
        let before = place.load(Relaxed);
        // A moment has fewer notes than the count has room for. Threads that come here together can lose one.
        let count = if before & !0xffff == here { (before & 0xffff) + 1 } else { 1 };
        place.store(here | count, Relaxed);
        count as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_moment_counts_from_the_start() {
        let recent = Recent::new();
        let counts: Vec<u32> = (0..MOMENT + 2).map(|now| recent.note(0x0010_0040, now)).collect();
        assert_eq!(counts[..3], [1, 2, 3]);
        assert_eq!(counts[MOMENT as usize - 1..], [MOMENT, 1, 2]);
    }

    #[test]
    fn each_method_has_its_own_count() {
        let recent = Recent::new();
        for now in 0..100 {
            let n = now + 1;
            assert_eq!((recent.note(0x0010_0040, now), recent.note(0x0010_0128, now)), (n, n));
        }
    }
}
