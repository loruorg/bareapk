//! Looks for many keys in a sorted list. The platform sorts the attributes of a view, so each search begins where the last one
//! ended, and a key that is not there costs one or two looks.

/// Something with the key that its list is sorted by.
pub(super) trait Keyed {
    fn key(&self) -> u32;
}

pub(super) struct Walk<'a, T> {
    list: &'a [T],
    /// All entries before this one have smaller keys than the last search.
    at: usize,
}

impl<'a, T: Keyed> Walk<'a, T> {
    pub fn new(list: &'a [T]) -> Self {
        Walk { list, at: 0 }
    }

    pub fn find(&mut self, key: u32) -> Option<&'a T> {
        // An app can give the attributes in any order.
        if self.at > 0 && self.list[self.at - 1].key() >= key {
            self.at = 0;
        }
        let rest = &self.list[self.at..];
        let mut end = 1;
        while end <= rest.len() && rest[end - 1].key() < key {
            end *= 2;
        }
        // Everything before the last half is smaller.
        let (low, high) = (end / 2, end.min(rest.len()));
        self.at += low + rest[low..high].partition_point(|entry| entry.key() < key);
        self.list.get(self.at).filter(|entry| entry.key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Keyed for u32 {
        fn key(&self) -> u32 {
            *self
        }
    }

    #[test]
    fn finds_what_a_search_finds() {
        for length in 0..40u32 {
            let list: Vec<u32> = (0..length).map(|n| n * 3 + 1).collect();
            for step in 1..9 {
                let mut walk = Walk::new(&list);
                let up = (0..130).step_by(step);
                // Up, and then in an order that jumps back.
                for key in up.chain((0..130).map(|n| n * 37 % 131)) {
                    let expected = list.binary_search(&key).ok().map(|n| &list[n]);
                    assert_eq!(walk.find(key), expected, "key {key} in {length} entries");
                }
            }
        }
    }
}
