//! Numbers that stand for objects.

use std::collections::HashMap;
use std::sync::Arc;

/// Objects of one kind. A number can be taken before its object exists.
pub struct Names<T> {
    all: HashMap<u32, Option<Arc<T>>>,
    next: u32,
}

impl<T> Default for Names<T> {
    fn default() -> Self {
        Self { all: HashMap::new(), next: 1 }
    }
}

impl<T> Names<T> {
    /// Takes a number that nobody uses.
    pub fn take(&mut self) -> u32 {
        while self.all.contains_key(&self.next) || self.next == 0 {
            self.next = self.next.wrapping_add(1);
        }
        let name = self.next;
        self.next = self.next.wrapping_add(1);
        self.all.insert(name, None);
        name
    }

    pub fn get(&self, name: u32) -> Option<Arc<T>> {
        self.all.get(&name).cloned().flatten()
    }

    /// Whether the number was taken.
    pub fn is_taken(&self, name: u32) -> bool {
        self.all.contains_key(&name)
    }

    /// Whether there is an object, not only a number.
    pub fn is_made(&self, name: u32) -> bool {
        self.all.get(&name).is_some_and(Option::is_some)
    }

    /// The object of a number. It is made when it does not exist yet.
    pub fn get_or_make(&mut self, name: u32, make: impl FnOnce() -> T) -> Arc<T> {
        self.all.entry(name).or_default().get_or_insert_with(|| Arc::new(make())).clone()
    }

    pub fn insert(&mut self, object: Arc<T>) -> u32 {
        let name = self.take();
        self.all.insert(name, Some(object));
        name
    }

    pub fn remove(&mut self, name: u32) -> Option<Arc<T>> {
        self.all.remove(&name).flatten()
    }

    pub fn name_of(&self, object: &Arc<T>) -> Option<u32> {
        self.all.iter().find(|(_, o)| o.as_ref().is_some_and(|o| Arc::ptr_eq(o, object))).map(|(n, _)| *n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_used_once() {
        let mut names = Names::<u8>::default();
        names.get_or_make(2, || 7);
        assert_eq!((names.take(), names.take()), (1, 3));
        assert!(names.is_taken(1) && !names.is_made(1) && names.is_made(2));
        assert_eq!(names.remove(2).as_deref(), Some(&7));
        assert!(names.get(2).is_none() && !names.is_taken(2));
    }
}
