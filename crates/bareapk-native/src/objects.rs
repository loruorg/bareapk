//! Objects of the host that guest code names by an address.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

/// Objects with a count of the names that guest code has for each. A name looks like an address and is never null, but it is
/// only looked up and never followed. It fits into 32 bits, for guests that have no more.
pub struct Objects<T>(Mutex<Table<T>>);

struct Table<T> {
    all: HashMap<u64, (Arc<T>, usize)>,
    /// The name of each object, by its place in the host.
    names: HashMap<usize, u64>,
    last: u32,
}

impl<T> Default for Objects<T> {
    fn default() -> Objects<T> {
        Objects(Mutex::new(Table { all: HashMap::new(), names: HashMap::new(), last: 0 }))
    }
}

fn place<T>(object: &Arc<T>) -> usize {
    Arc::as_ptr(object).cast::<()>().addr()
}

impl<T> Table<T> {
    fn entry(&mut self, object: &Arc<T>, count: usize) -> u64 {
        if let Some(name) = self.names.get(&place(object)) {
            return *name;
        }
        // Names are not used again soon, so an old one hardly ever leads to another object.
        let name = loop {
            self.last = self.last.wrapping_add(16);
            if self.last != 0 && !self.all.contains_key(&self.last.into()) {
                break self.last.into();
            }
        };
        self.names.insert(place(object), name);
        self.all.insert(name, (object.clone(), count));
        name
    }

    fn take(&mut self, name: u64) -> Option<Arc<T>> {
        let (object, _) = self.all.remove(&name)?;
        self.names.remove(&place(&object));
        Some(object)
    }
}

impl<T> Objects<T> {
    /// Gives guest code a name for the object. It must give each back with [`release`](Self::release).
    pub fn lend(&self, object: Arc<T>) -> u64 {
        let mut table = self.0.lock();
        let name = table.entry(&object, 0);
        if let Some(e) = table.all.get_mut(&name) {
            e.1 += 1;
        }
        name
    }

    /// The name of an object that guest code does not have to give back. It is valid until [`remove`](Self::remove).
    pub fn name(&self, object: &Arc<T>) -> u64 {
        self.0.lock().entry(object, 1)
    }

    pub fn get(&self, name: u64) -> Option<Arc<T>> {
        self.0.lock().all.get(&name).map(|e| e.0.clone())
    }

    /// All objects with their names.
    pub fn all(&self) -> Vec<(u64, Arc<T>)> {
        self.0.lock().all.iter().map(|(name, (object, _))| (*name, object.clone())).collect()
    }

    /// Takes one more name for an object that has one. False when there is no such object.
    pub fn acquire(&self, name: u64) -> bool {
        self.0.lock().all.get_mut(&name).map(|e| e.1 += 1).is_some()
    }

    /// Gives a name back. The object goes away when nobody else has it.
    pub fn release(&self, name: u64) -> bool {
        let mut table = self.0.lock();
        let Some(e) = table.all.get_mut(&name) else { return false };
        e.1 -= 1;
        let last = if e.1 == 0 { table.take(name) } else { None };
        // The end of the object can take long or use this table.
        drop(table);
        drop(last);
        true
    }

    /// Ends all names of an object.
    pub fn remove(&self, name: u64) -> Option<Arc<T>> {
        self.0.lock().take(name)
    }

    /// Ends all names, and gives the objects back.
    pub fn take_all(&self) -> Vec<Arc<T>> {
        let mut table = self.0.lock();
        table.names.clear();
        table.all.drain().map(|(_, (object, _))| object).collect()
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
        assert!(name != 0 && u32::try_from(name).is_ok());
        assert!(all.acquire(name) && all.release(name) && all.release(name));
        assert_eq!(all.get(name).as_deref(), Some(&5));
        assert!(all.release(name));
        assert!(all.get(name).is_none() && !all.release(name) && !all.acquire(name));
        assert_eq!(Arc::strong_count(&one), 1);
        assert_eq!(all.name(&one), all.name(&one));
        assert_ne!(all.name(&one), all.lend(Arc::new(6)));
        assert!(all.remove(all.name(&one)).is_some());
        assert_eq!(Arc::strong_count(&one), 1);
        let name = all.lend(one.clone());
        assert_eq!((all.take_all().len(), all.get(name), all.take_all().len()), (2, None, 0));
    }
}
