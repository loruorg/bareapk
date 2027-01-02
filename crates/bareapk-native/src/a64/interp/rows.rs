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
    /// Rows by some bits of their address, see [`place`]. An entry of zeros is an empty one, so the parts of the table that
    /// nobody uses take no memory.
    recent: Vec<(u64, *const Row)>,
    /// Operations of all rows.
    count: usize,
}

// SAFETY: the pointers lead to boxes that the same value owns.
unsafe impl Send for Rows {}

/// The place of an address in [`Rows::recent`], and its name there, which is never zero. The name leaves out bit 1, because the
/// place has it. An app can jump to every address, so none of them may look like an empty entry.
#[inline(always)]
fn place(pc: u64) -> (usize, u64) {
    ((pc >> 1) as usize % RECENT, pc | 2)
}

impl Rows {
    pub fn clear(&mut self) {
        *self = Rows::default();
    }

    /// The row at an address, which `make` decodes when it is not there.
    #[inline(always)]
    pub fn at(&mut self, pc: u64, make: impl FnOnce() -> Row) -> &Row {
        let (slot, name) = place(pc);
        if self.recent.get(slot).is_none_or(|r| r.0 != name) {
            self.find(pc, make);
        }
        // SAFETY: the entry has the name of this address, so it is not empty. Its row is in a box that only `clear` frees, and
        // that empties the table too.
        unsafe { &*self.recent[slot].1 }
    }

    #[cold]
    fn find(&mut self, pc: u64, make: impl FnOnce() -> Row) {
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
        let (slot, name) = place(pc);
        self.recent[slot] = (name, &**row);
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode_row;
    use super::*;

    #[test]
    fn no_address_looks_like_an_empty_entry() {
        #[repr(align(4096))]
        struct Code([u32; 1024]);
        // `ret`
        let code = Code([0xd65f_03c0; 1024]);
        let start = code.0.as_ptr() as u64;
        let mut rows = Rows::default();
        rows.at(start, || decode_row(start, [0; 2]));
        for pc in [u64::MAX, u64::MAX - 1, u64::MAX - 2, 0, 1, 2, 3] {
            let mut is_made = false;
            rows.at(pc, || {
                is_made = true;
                decode_row(start, [0; 2])
            });
            assert!(is_made, "{pc:#x}");
            rows.at(pc, || unreachable!("{pc:#x} is there"));
        }
    }
}
