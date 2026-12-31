//! The mappings of files whose bytes others have too, for a system where such a mapping is these bytes. So several can have the
//! same address, and a release does not say which one it means.

use crate::abi::GUEST_PAGE;

pub struct Shared<K>(Vec<Mapping<K>>);

struct Mapping<K> {
    start: usize,
    /// Whole pages.
    len: usize,
    /// How much of it is released.
    gone: usize,
    keeper: K,
}

impl<K> Mapping<K> {
    fn overlaps(&self, at: usize, len: usize) -> bool {
        self.start < at + len && at < self.start + self.len
    }
}

impl<K> Shared<K> {
    pub const fn new() -> Self {
        Shared(Vec::new())
    }

    /// `keeper` lives as long as the mapping.
    pub fn add(&mut self, start: usize, len: usize, keeper: K) {
        self.0.push(Mapping { start, len: len.next_multiple_of(GUEST_PAGE), gone: 0, keeper });
    }

    /// What keeps the bytes of a range.
    pub fn keepers(&self, at: usize, len: usize) -> impl Iterator<Item = &K> {
        self.0.iter().filter(move |m| m.overlaps(at, len)).map(|m| &m.keeper)
    }

    /// Ends the mapping that has exactly this range, and says whether others still have a part of it. None if there is no such
    /// mapping.
    pub fn end(&mut self, at: usize, len: usize) -> Option<bool> {
        let i = self.0.iter().position(|m| (m.start, m.len, m.gone) == (at, len, 0))?;
        self.0.swap_remove(i);
        Some(self.0.iter().any(|m| m.overlaps(at, len)))
    }

    /// Releases a range. False if it belongs to no mapping.
    pub fn release(&mut self, at: usize, len: usize) -> bool {
        let len = len.next_multiple_of(GUEST_PAGE);
        let fits = |m: &Mapping<K>| m.start <= at && at + len <= m.start + m.len;
        let all = self.0.iter().enumerate().filter(|(_, m)| fits(m));
        // The release of a whole mapping must find that one, and not use up a larger one with the same bytes.
        let Some((i, _)) = all.min_by_key(|(_, m)| m.len) else { return false };
        let mapping = &mut self.0[i];
        mapping.gone += len;
        if mapping.gone >= mapping.len {
            self.0.swap_remove(i);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    const PAGE: usize = GUEST_PAGE;

    #[test]
    fn each_mapping_of_the_same_bytes_ends_by_itself() {
        let keeper = Rc::new(());
        let ranges = [(0, 2 * PAGE), (0, PAGE), (PAGE, 100), (0, 2 * PAGE)];
        for first in 0..ranges.len() {
            let mut shared = Shared::new();
            ranges.iter().for_each(|&(at, len)| shared.add(at, len, keeper.clone()));
            for i in 0..ranges.len() {
                let (at, len) = ranges[(first + i) % ranges.len()];
                assert!(shared.release(at, len), "{at} {len}, from {first}");
            }
            assert_eq!(Rc::strong_count(&keeper), 1, "all are gone");
            assert!(!shared.release(0, PAGE));
        }
    }

    #[test]
    fn the_last_one_takes_the_place_with_it() {
        let mut shared = Shared::new();
        for (at, len) in [(0, 2 * PAGE), (0, PAGE), (0, 2 * PAGE), (4 * PAGE, PAGE)] {
            shared.add(at, len, at);
        }
        assert_eq!(shared.keepers(PAGE, PAGE).count(), 2);
        assert_eq!(shared.end(PAGE, PAGE), None);
        assert_eq!([0, 1, 2].map(|_| shared.end(0, 2 * PAGE)), [Some(true), Some(true), None]);
        assert_eq!((shared.end(0, PAGE), shared.end(4 * PAGE, PAGE)), (Some(false), Some(false)));
        assert_eq!(shared.keepers(0, 8 * PAGE).count(), 0);
    }

    #[test]
    fn a_mapping_can_go_in_parts() {
        let keeper = Rc::new(());
        let mut shared = Shared::new();
        shared.add(PAGE, 3 * PAGE, keeper.clone());
        assert!(!shared.release(0, PAGE) && !shared.release(3 * PAGE, 2 * PAGE));
        assert!(shared.release(2 * PAGE, PAGE) && shared.release(PAGE, 1));
        assert_eq!(Rc::strong_count(&keeper), 2);
        assert!(shared.release(3 * PAGE, PAGE));
        assert_eq!(Rc::strong_count(&keeper), 1);
    }
}
