//! The decoded code of one thread.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use super::ops::Row;

/// Addresses are spread well enough by one multiplication.
#[derive(Default)]
struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0 ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
    }
}

const RECENT: usize = 4096;

/// Operations that a thread keeps, with 32 bytes each. Where code that runs often is translated, most rows run once or a few
/// times while an app starts, and it is better to decode one again than to keep all of them.
const MOST: usize =
    if cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) { 1 << 14 } else { 1 << 19 };

/// Rows by the address of their first instruction.
#[derive(Default)]
pub struct Rows {
    all: HashMap<u64, Box<Row>, BuildHasherDefault<AddressHasher>>,
    /// Rows by some bits of their address, which has all of its bits turned here. So an entry of zeros is an empty one, and
    /// the parts of the table that nobody uses take no memory.
    recent: Vec<(u64, *const Row)>,
    /// Operations of all rows.
    count: usize,
}

// SAFETY: the pointers lead to boxes that the same value owns.
unsafe impl Send for Rows {}

impl Rows {
    pub fn clear(&mut self) {
        self.recent = Vec::new();
        self.all.clear();
        self.count = 0;
    }

    /// The row at an address, which `make` decodes when it is not there.
    #[inline(always)]
    pub fn at(&mut self, pc: u64, make: impl FnOnce() -> Row) -> &Row {
        let slot = (pc >> 1) as usize % RECENT;
        if self.recent.get(slot).is_none_or(|r| r.0 != !pc) {
            self.find(slot, pc, make);
        }
        // SAFETY: the row is in a box that only `clear` frees, and that empties the table too.
        unsafe { &*self.recent[slot].1 }
    }

    #[cold]
    fn find(&mut self, slot: usize, pc: u64, make: impl FnOnce() -> Row) {
        if self.count > MOST {
            self.clear();
        }
        if self.recent.is_empty() {
            self.recent = vec![(0, std::ptr::null()); RECENT];
        }
        let count = &mut self.count;
        let row = self.all.entry(pc).or_insert_with(|| {
            let row = Box::new(make());
            *count += row.count();
            row
        });
        self.recent[slot] = (!pc, &**row);
    }
}
