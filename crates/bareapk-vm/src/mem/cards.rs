//! Notes about which objects got a reference since the last collection.
//!
//! There is a byte for each 512 bytes of the range up to the end of the heap. Whoever stores a reference sets the byte for
//! the start of the object, after the store. So a collection that only follows new objects finds the ones that an old object
//! leads to, without a look at all old objects. A static field can set the byte for its own place, because the search
//! includes an object that starts in front of the 512 bytes, in the same block.
//!
//! New objects need no note, but it does no harm.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::*};

use super::space::{CARD_SHIFT, CARDS_START, HEAP_LIMIT, Space};
use super::sys;

/// Bytes of the heap for each word of the table.
const WORD: u32 = 8 << CARD_SHIFT;

pub struct Cards(*mut u8);

// SAFETY: the bytes are atomic, and the memory lives as long as the value.
unsafe impl Send for Cards {}
// SAFETY: as above.
unsafe impl Sync for Cards {}

impl Cards {
    pub fn new(space: &Space) -> std::io::Result<Cards> {
        space.commit_late(CARDS_START, (HEAP_LIMIT >> CARD_SHIFT).next_multiple_of(sys::PAGE as u32))?;
        Ok(Cards(space.at(CARDS_START)))
    }

    /// Notes that an object got a reference.
    #[inline(always)]
    pub fn note(&self, object: u32) {
        debug_assert!(object < HEAP_LIMIT);
        // SAFETY: the table has a byte for each place of the heap and in front of it.
        unsafe { AtomicU8::from_ptr(self.0.add((object >> CARD_SHIFT) as usize)) }.store(1, Release);
    }

    fn words(&self, from: u32, to: u32) -> impl Iterator<Item = (u32, &AtomicU64)> {
        let first = from & !(WORD - 1);
        (first..to).step_by(WORD as usize).map(|place| {
            // SAFETY: as above. The table is aligned to a page.
            (place, unsafe { AtomicU64::from_ptr(self.0.add((place >> CARD_SHIFT) as usize).cast()) })
        })
    }

    /// Calls `f` with the start of each 512 bytes that have a note, and takes the note away.
    pub fn take(&self, from: u32, to: u32, mut f: impl FnMut(u32)) {
        for (place, word) in self.words(from, to) {
            if word.load(Relaxed) == 0 {
                continue;
            }
            let notes = word.swap(0, AcqRel).to_le_bytes();
            for (i, note) in notes.into_iter().enumerate() {
                if note != 0 {
                    f(place + ((i as u32) << CARD_SHIFT));
                }
            }
        }
    }

    /// Takes all notes away.
    pub fn clear(&self, from: u32, to: u32) {
        for (_, word) in self.words(from, to) {
            // Pages of the table that are all zero stay as they are.
            if word.load(Relaxed) != 0 {
                word.store(0, Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::space::HEAP_START;

    #[test]
    fn finds_each_note_once() {
        let space = Space::new(false).unwrap();
        let cards = Cards::new(&space).unwrap();
        let places = [HEAP_START, HEAP_START + 8, HEAP_START + 0x1234 * 8, HEAP_LIMIT - 8];
        // A store without an object has the place zero.
        cards.note(0);
        places.iter().for_each(|p| cards.note(*p));
        let take = |from, to| {
            let mut found = Vec::new();
            cards.take(from, to, |p| found.push(p));
            found
        };
        assert_eq!(take(HEAP_START, HEAP_START + 0x1000), [HEAP_START]);
        assert_eq!(take(HEAP_START, HEAP_LIMIT), [places[2] & !511, HEAP_LIMIT - 512]);
        assert_eq!(take(HEAP_START, HEAP_LIMIT), []);
        cards.note(HEAP_START + 512);
        cards.clear(HEAP_START, HEAP_START + 0x1000);
        assert_eq!(take(HEAP_START, HEAP_LIMIT), []);
    }
}
