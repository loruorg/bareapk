//! References that live outside of stacks and objects.

use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex};

use crate::{Env, Ref};

const CHUNK: usize = 256;

#[derive(Default)]
struct Slots {
    /// Leaked boxes, because slots point into them. The table frees them.
    chunks: Vec<&'static [AtomicU32; CHUNK]>,
    free: Vec<u32>,
}

/// Slots that hold references. The collector keeps their objects, or clears the slots if the table is weak.
#[derive(Default)]
pub struct HandleTable(Mutex<Slots>);

/// The value of a free slot. No object has an odd offset.
const FREE: u32 = 1;

impl HandleTable {
    /// Keeps an object as long as the runtime lives.
    pub(crate) fn hold(&self, r: Ref) {
        self.take(r);
    }

    fn add(self: &Arc<Self>, r: Ref) -> Slot {
        let (cell, index) = self.take(r);
        Slot { cell, index, table: self.clone() }
    }

    fn take(&self, r: Ref) -> (&'static AtomicU32, u32) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let index = match s.free.pop() {
            Some(i) => i,
            None => {
                let first = (s.chunks.len() * CHUNK) as u32;
                s.chunks.push(Box::leak(Box::new([const { AtomicU32::new(FREE) }; CHUNK])));
                s.free.extend((first + 1..first + CHUNK as u32).rev());
                first
            }
        };
        let cell = &s.chunks[index as usize / CHUNK][index as usize % CHUNK];
        cell.store(r.offset(), Release);
        (cell, index)
    }

    /// Calls `f` with each reference and stores what it returns.
    pub(crate) fn update(&self, mut f: impl FnMut(Ref) -> Ref) {
        let s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for cell in s.chunks.iter().flat_map(|c| c.iter()) {
            let old = cell.load(Relaxed);
            if old != FREE && old != 0 {
                cell.store(f(Ref::from_offset(old)).offset(), Relaxed);
            }
        }
    }
}

impl Drop for HandleTable {
    fn drop(&mut self) {
        for c in self.0.get_mut().unwrap_or_else(|e| e.into_inner()).chunks.drain(..) {
            // SAFETY: the chunk came from a box, and each slot kept the table alive, so none is left.
            drop(unsafe { Box::from_raw(std::ptr::from_ref(c).cast_mut()) });
        }
    }
}

struct Slot {
    cell: *const AtomicU32,
    index: u32,
    table: Arc<HandleTable>,
}

// SAFETY: the cell is atomic, and the table that owns it lives as long as the slot.
unsafe impl Send for Slot {}
// SAFETY: as above.
unsafe impl Sync for Slot {}

impl Slot {
    fn get(&self) -> Ref {
        // SAFETY: chunks are never freed or moved while the table lives, and `table` keeps it alive.
        Ref::from_offset(unsafe { &*self.cell }.load(Acquire))
    }

    /// Stops a test that uses an object of another runtime. Its address means something else here.
    fn check(&self, own: &Arc<HandleTable>) {
        debug_assert!(Arc::ptr_eq(&self.table, own), "the object belongs to another runtime");
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // SAFETY: as in `get`.
        unsafe { &*self.cell }.store(FREE, Release);
        self.table.0.lock().unwrap_or_else(|e| e.into_inner()).free.push(self.index);
    }
}

/// A reference that Rust code can store anywhere and use on each thread. The object lives as long as the handle.
pub struct Global(Slot);

/// A reference that does not keep its object alive.
pub struct Weak(Slot);

impl Global {
    pub(crate) fn new(table: &Arc<HandleTable>, r: Ref) -> Global {
        Global(table.add(r))
    }

    /// The object. `env` proves that the calling thread may touch the heap.
    pub fn get(&self, env: &Env) -> Ref {
        self.0.check(&env.vm().globals);
        self.0.get()
    }
}

impl Weak {
    pub(crate) fn new(table: &Arc<HandleTable>, r: Ref) -> Weak {
        Weak(table.add(r))
    }

    /// The object, or None after it was collected.
    pub fn get(&self, env: &Env) -> Option<Ref> {
        self.0.check(&env.vm().weaks);
        let r = self.0.get().non_null()?;
        env.fresh.note(r);
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stays_goes_with_the_table() {
        let table = Arc::<HandleTable>::default();
        table.hold(Ref::from_offset(8));
        let mut held = Vec::new();
        table.update(|r| {
            held.push(r.offset());
            r
        });
        assert_eq!(held, [8]);
        assert_eq!(Arc::strong_count(&table), 1, "nobody else has the table");
    }
}
