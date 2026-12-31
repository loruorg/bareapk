//! A list of things that belong to others.

use std::sync::{Arc, Weak};

/// Everything that somebody still has, and some that are gone.
pub struct Alive<T: ?Sized> {
    all: Vec<Weak<T>>,
    /// The number of names from which on it is time to look for those that are gone.
    most: usize,
}

impl<T: ?Sized> Default for Alive<T> {
    fn default() -> Self {
        Self { all: Vec::new(), most: 0 }
    }
}

impl<T: ?Sized> Alive<T> {
    pub fn add(&mut self, new: &Arc<T>) {
        if self.all.len() >= self.most {
            self.all.retain(|t| t.strong_count() > 0);
            self.most = (self.all.len() * 2).max(64);
        }
        self.all.push(Arc::downgrade(new));
    }

    pub fn all(&self) -> Vec<Arc<T>> {
        self.all.iter().filter_map(Weak::upgrade).collect()
    }

    /// The same, and the list is empty after it.
    pub fn take(&mut self) -> Vec<Arc<T>> {
        std::mem::take(self).all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn those_that_are_gone_leave_the_list() {
        let mut list = Alive::default();
        let kept = Arc::new(0);
        list.add(&kept);
        (1..1000).for_each(|n| list.add(&Arc::new(n)));
        assert!(list.all.len() <= 64);
        assert_eq!((list.all().len(), list.take().len(), list.all().len()), (1, 1, 0));
    }
}
