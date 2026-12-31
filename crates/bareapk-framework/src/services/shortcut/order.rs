//! The order of the shortcuts of an activity.

use super::Shortcut;

/// `ShortcutInfo.RANK_NOT_SET`.
const NO_RANK: i32 = i32::MAX;

/// What decides the place of a shortcut among the others of its activity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub rank: i32,
    /// Its number in the call of the app that has set the rank, until all have their order again.
    set: Option<usize>,
}

impl Place {
    pub fn new(rank: i32, at: usize) -> Self {
        Self { rank, set: Some(at) }
    }

    /// A place that no call has just changed.
    pub fn kept(rank: i32) -> Self {
        Self { rank, set: None }
    }

    pub fn is_rank(rank: i32) -> bool {
        rank != NO_RANK
    }

    /// With the same rank, a new one comes before the old ones.
    fn key(&self) -> (i32, bool, Option<usize>) {
        (self.rank, self.set.is_none(), self.set)
    }
}

/// Gives the shortcuts of each activity ranks without gaps and sorts them. Those of the manifest come first and keep theirs.
pub(super) fn settle(items: &mut [Shortcut]) {
    items.sort_by(|a, b| {
        let key = |i: &Shortcut| (!i.is_fixed, i.place.key());
        a.activity.cmp(&b.activity).then_with(|| key(a).cmp(&key(b))).then_with(|| a.id.cmp(&b.id))
    });
    let mut last: Option<(&str, i32)> = None;
    for item in items.iter_mut().filter(|i| !i.is_fixed) {
        let rank = last.filter(|(activity, _)| *activity == item.activity).map_or(0, |(_, rank)| rank + 1);
        item.place = Place::kept(rank);
        last = Some((item.activity.as_str(), rank));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_place_comes_before_an_old_one() {
        let mut places =
            [Place::kept(1), Place::new(1, 1), Place::new(NO_RANK, 0), Place::new(1, 0), Place::kept(0)];
        places.sort_by_key(Place::key);
        let expected =
            [Place::kept(0), Place::new(1, 0), Place::new(1, 1), Place::kept(1), Place::new(NO_RANK, 0)];
        assert_eq!(places, expected);
    }
}
