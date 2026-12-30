//! Instructions that choose: where a switch goes on, and how numbers compare.

/// Offset of the branch of a `packed-switch`, or 3 for the next instruction.
///
/// # Safety
/// `pc` is a checked `packed-switch`.
#[inline(always)]
pub(super) unsafe fn packed_switch(pc: *const u16, value: i32) -> isize {
    // SAFETY: the code was checked, so the payload is complete.
    unsafe {
        let data = pc.offset(pc.add(1).cast::<i32>().read_unaligned() as isize);
        let (size, first) = (u32::from(*data.add(1)), data.add(2).cast::<i32>().read_unaligned());
        let i = value.wrapping_sub(first) as u32;
        if i < size { data.add(4).cast::<i32>().add(i as usize).read_unaligned() as isize } else { 3 }
    }
}

/// The same for a `sparse-switch`, whose keys are sorted.
///
/// # Safety
/// `pc` is a checked `sparse-switch`.
#[inline(always)]
pub(super) unsafe fn sparse_switch(pc: *const u16, value: i32) -> isize {
    // SAFETY: as above.
    unsafe {
        let data = pc.offset(pc.add(1).cast::<i32>().read_unaligned() as isize);
        let size = usize::from(*data.add(1));
        let keys = data.add(2).cast::<i32>();
        let (mut low, mut high) = (0, size);
        while low < high {
            let middle = (low + high) / 2;
            let key = keys.add(middle).read_unaligned();
            if key == value {
                return keys.add(size + middle).read_unaligned() as isize;
            }
            if key < value { low = middle + 1 } else { high = middle }
        }
        3
    }
}

#[inline(always)]
pub(super) fn compare<T: PartialOrd>(a: T, b: T, unordered: i32) -> u32 {
    let r = if a > b {
        1
    } else if a == b {
        0
    } else if a < b {
        -1
    } else {
        unordered
    };
    r as u32
}
