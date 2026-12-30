//! Objects of the host that guest code names by an address.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

/// Objects with a count of the names that guest code has for each. A name is the place of the object in the host, so it is
/// never the same for two of them, but it is only looked up and never followed.
pub struct Objects<T>(Mutex<HashMap<u64, (Arc<T>, usize)>>);

impl<T> Default for Objects<T> {
    fn default() -> Objects<T> {
        Objects(Mutex::default())
    }
}

impl<T> Objects<T> {
    /// Gives guest code a name for the object. It must give each back with [`release`](Self::release).
    pub fn lend(&self, object: Arc<T>) -> u64 {
        let name = Arc::as_ptr(&object).cast::<()>() as u64;
        self.0.lock().entry(name).or_insert_with(|| (object, 0)).1 += 1;
        name
    }

    /// The name of an object that guest code does not have to give back. It is valid until [`remove`](Self::remove).
    pub fn name(&self, object: &Arc<T>) -> u64 {
        let name = Arc::as_ptr(object).cast::<()>() as u64;
        self.0.lock().entry(name).or_insert_with(|| (object.clone(), 1));
        name
    }

    pub fn get(&self, name: u64) -> Option<Arc<T>> {
        self.0.lock().get(&name).map(|e| e.0.clone())
    }

    /// Takes one more name for an object that has one. False when there is no such object.
    pub fn acquire(&self, name: u64) -> bool {
        self.0.lock().get_mut(&name).map(|e| e.1 += 1).is_some()
    }

    /// Gives a name back. The object goes away when nobody else has it.
    pub fn release(&self, name: u64) -> bool {
        let mut all = self.0.lock();
        let Some(e) = all.get_mut(&name) else { return false };
        e.1 -= 1;
        let last = if e.1 == 0 { all.remove(&name) } else { None };
        // The end of the object can take long or use this table.
        drop(all);
        drop(last);
        true
    }

    /// Ends all names of an object.
    pub fn remove(&self, name: u64) -> Option<Arc<T>> {
        self.0.lock().remove(&name).map(|e| e.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_counted() {
        let all = Objects::default();
        let one = Arc::new(5);
        let name = all.lend(one.clone());
        assert_eq!(all.lend(one.clone()), name);
        assert!(all.acquire(name) && all.release(name) && all.release(name));
        assert_eq!(all.get(name).as_deref(), Some(&5));
        assert!(all.release(name));
        assert!(all.get(name).is_none() && !all.release(name) && !all.acquire(name));
        assert_eq!(Arc::strong_count(&one), 1);
        assert_eq!(all.name(&one), all.name(&one));
        assert!(all.remove(name).is_some() && all.get(name).is_none());
    }
}
