//! Sizes of small objects. Four steps for each power of two, so at most a fifth of an object is lost.

use super::PAGE;

/// Larger objects get whole pages.
pub const MOST: usize = 2 * PAGE;
/// Every size up to this one, in steps of 8, has an entry in [`FINE`].
const FINE_MOST: usize = 1024;

const fn count() -> usize {
    let (mut size, mut n) = (0, 0);
    while size < MOST {
        size = next(size);
        n += 1;
    }
    n
}

const fn next(size: usize) -> usize {
    match size {
        0..64 => size + 8,
        64..128 => size + 16,
        _ => size + (1 << (size.ilog2() - 2)),
    }
}

pub const COUNT: usize = count();

#[derive(Clone, Copy)]
pub struct Class {
    pub size: u32,
    /// Pages of one slab.
    pub pages: u32,
    pub objects: u16,
    /// Objects that a thread may keep.
    pub keep: u16,
    /// `2^32 / size`, rounded up.
    inverse: u32,
}

impl Class {
    const fn new(size: usize) -> Class {
        let mut pages = 1;
        // A slab has at least four objects and loses at most an eighth.
        while pages * PAGE / size < 4 || pages * PAGE % size * 8 > pages * PAGE {
            pages += 1;
        }
        let keep = match 1024 / size {
            0 => 1,
            n if n > 32 => 32,
            n => n,
        };
        Class {
            size: size as u32,
            pages: pages as u32,
            objects: (pages * PAGE / size) as u16,
            keep: keep as u16,
            inverse: (1u64 << 32).div_ceil(size as u64) as u32,
        }
    }

    /// The number of the object that starts at this offset of a slab.
    pub fn index(&self, offset: usize) -> usize {
        ((offset as u64 * u64::from(self.inverse)) >> 32) as usize
    }
}

pub static CLASSES: [Class; COUNT] = {
    let mut all = [Class::new(8); COUNT];
    let (mut size, mut i) = (0, 0);
    while i < COUNT {
        size = next(size);
        all[i] = Class::new(size);
        i += 1;
    }
    all
};

static FINE: [u8; FINE_MOST / 8 + 1] = {
    let mut all = [0; FINE_MOST / 8 + 1];
    let (mut class, mut i) = (0, 0);
    while i < all.len() {
        while (CLASSES[class].size as usize) < i * 8 {
            class += 1;
        }
        all[i] = class as u8;
        i += 1;
    }
    all
};

/// The class for a size and an alignment, or None for objects that get whole pages.
#[inline]
pub fn class_of(size: usize, align: usize) -> Option<usize> {
    if size > MOST || align > PAGE {
        return None;
    }
    let mut class = if size <= FINE_MOST {
        usize::from(FINE[size.div_ceil(8)])
    } else {
        // The power of two below, and the quarter of it.
        let low = (size - 1).ilog2();
        let quarter = (size - 1) >> (low - 2) & 3;
        usize::from(FINE[FINE_MOST / 8]) + 1 + (low - FINE_MOST.ilog2()) as usize * 4 + quarter
    };
    // A slab starts at a page, so an object has every alignment that divides its size.
    while !(CLASSES[class].size as usize).is_multiple_of(align) {
        class += 1;
        if class == COUNT {
            return None;
        }
    }
    Some(class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_size_has_the_smallest_class() {
        for size in 0..=MOST {
            let class = class_of(size, 1).unwrap();
            assert!(CLASSES[class].size as usize >= size, "{size}");
            assert!(class == 0 || (CLASSES[class - 1].size as usize) < size, "{size}");
        }
        assert_eq!(class_of(MOST + 1, 1), None);
    }

    #[test]
    fn alignments_hold() {
        for size in (0..=MOST).step_by(7) {
            for shift in 0..=PAGE.ilog2() {
                if let Some(class) = class_of(size, 1 << shift) {
                    assert_eq!(CLASSES[class].size as usize % (1 << shift), 0);
                    assert!(CLASSES[class].size as usize >= size);
                }
            }
        }
    }

    #[test]
    fn offsets_become_numbers() {
        for c in &CLASSES {
            for i in 0..usize::from(c.objects) {
                assert_eq!(c.index(i * c.size as usize), i, "size {}", c.size);
            }
        }
    }
}
