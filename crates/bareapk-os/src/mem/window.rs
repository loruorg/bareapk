//! The 4 GB of the address space in which a guest with 32-bit addresses lives.
//!
//! The window starts at a multiple of its size, so the lower half of an address of this program is the address that the guest
//! sees. When the session has a Java runtime, its range for objects is the window, and then guest code can use arrays where
//! they lie. The runtime needs the lower and the upper end, and guests get the part between them.
//!
//! The window belongs to the program and not to a session. Sessions without a runtime share it, and only one runtime at a time
//! can have its ends.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use parking_lot::Mutex;

use crate::errno::{Errno, Result};

const SIZE: usize = 1 << 32;
/// Closed memory before and behind the window. A small distance from an address in it stays in the three.
const GUARD: usize = 1 << 16;
/// The part for guests, as distances from the start. A runtime that has the range can need more of its lower end.
const FIRST: usize = 0x4000_0000;
const LAST: usize = 0xe000_0000;
/// On Windows, memory that two mappings share can only lie in a part for it, from here on.
pub(super) const VIEWS: std::ops::Range<usize> = 0xd000_0000..LAST;
/// The last page and those before it belong to the kernel of the guest, also when there is a runtime.
const KERNEL: usize = SIZE - (1 << 16);

static BASE: AtomicU64 = AtomicU64::new(0);
/// Where the part for guests starts now.
static START: AtomicUsize = AtomicUsize::new(FIRST);
/// A Java runtime has the parts at both ends.
static RUNTIME: AtomicBool = AtomicBool::new(false);
/// Parts that are in use: start and end, as distances from the start of the window.
static USED: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

/// The start of the window, or 0 when there is none.
#[inline(always)]
pub fn base() -> u64 {
    BASE.load(Ordering::Relaxed)
}

/// Reserves a window if there is none.
pub fn open() -> Result<u64> {
    let _one = USED.lock();
    if base() == 0 {
        BASE.store(super::host::reserve(SIZE, GUARD, VIEWS)? as u64, Ordering::Release);
    }
    Ok(base())
}

/// Gives a Java runtime the parts of the window below and above the one for guests, which starts at the distance `first` or
/// later from now on. Returns the start of the window. `EBUSY` when another runtime has the ends, or when a guest without a
/// runtime lives there.
pub fn take_ends(first: usize) -> Result<u64> {
    let base = open()?;
    let used = USED.lock();
    if used.keys().next().is_some_and(|start| *start < first) || RUNTIME.swap(true, Ordering::AcqRel) {
        return Err(Errno::EBUSY);
    }
    START.store(first.clamp(FIRST, LAST), Ordering::Relaxed);
    Ok(base)
}

/// If a Java runtime has both parts.
pub fn has_runtime() -> bool {
    RUNTIME.load(Ordering::Acquire)
}

/// Ends the use of both parts. They are closed again, and their contents are gone.
///
/// # Safety
/// Nobody uses them any more.
pub unsafe fn give_ends() {
    let base = base() as usize;
    for (from, to) in [(0, START.swap(FIRST, Ordering::Relaxed)), (LAST, KERNEL)] {
        // SAFETY: the range lies in the window, and the caller promises that it is in no use.
        unsafe { super::host::close(base + from, to - from) };
    }
    RUNTIME.store(false, Ordering::Release);
}

/// True for an address of this program that lies in the window.
pub fn contains(at: usize) -> bool {
    let b = base();
    b != 0 && at as u64 >> 32 == b >> 32
}

/// True if all of a range lies in the part for guests, or in the pages that the kernel of a guest has.
pub(super) fn is_for_guests(at: usize, end: usize) -> bool {
    let base = base() as usize;
    let (from, to) = (at.wrapping_sub(base), end.wrapping_sub(base));
    let lies_in = |first: usize, last: usize| first <= from && from <= to && to <= last;
    base != 0 && (lies_in(START.load(Ordering::Relaxed), LAST) || lies_in(KERNEL, SIZE))
}

/// Finds a free part for guests, as high as possible, and notes it as used. `len` and `page` are multiples of a page.
pub(super) fn take(len: usize, page: usize, shared: bool) -> Result<usize> {
    let mut used = USED.lock();
    let first = START.load(Ordering::Relaxed);
    let (first, mut end) = match (cfg!(windows), shared) {
        (true, true) => (VIEWS.start.max(first), VIEWS.end),
        (true, false) => (first, VIEWS.start),
        _ => (first, LAST),
    };
    // From the highest used part to the lowest, with the gap above each.
    for (&start, &stop) in used.iter().rev() {
        if stop <= end && end - stop >= len {
            break;
        }
        end = end.min(start);
    }
    let at = end.checked_sub(len).map(|s| s & !(page - 1)).filter(|s| *s >= first).ok_or(Errno::ENOMEM)?;
    used.insert(at, at + len);
    Ok(base() as usize + at)
}

/// Notes a part as used, whoever had it.
pub(super) fn claim(at: usize, len: usize) {
    let mut used = USED.lock();
    let start = at - base() as usize;
    cut(&mut used, start, start + len);
    used.insert(start, start + len);
}

pub(super) fn give(at: usize, len: usize) {
    let start = at - base() as usize;
    cut(&mut USED.lock(), start, start + len);
}

/// Takes a range out of the used parts.
fn cut(used: &mut BTreeMap<usize, usize>, start: usize, end: usize) {
    let hit: Vec<(usize, usize)> =
        used.range(..end).rev().take_while(|p| *p.1 > start).map(|(s, e)| (*s, *e)).collect();
    for (s, e) in hit {
        used.remove(&s);
        if s < start {
            used.insert(s, start);
        }
        if e > end {
            used.insert(end, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_parts_are_cut_and_joined() {
        let mut used = BTreeMap::from([(0x1000, 0x3000), (0x5000, 0x9000)]);
        cut(&mut used, 0x2000, 0x6000);
        assert_eq!(used, BTreeMap::from([(0x1000, 0x2000), (0x6000, 0x9000)]));
        cut(&mut used, 0x7000, 0x8000);
        assert_eq!(used, BTreeMap::from([(0x1000, 0x2000), (0x6000, 0x7000), (0x8000, 0x9000)]));
        cut(&mut used, 0, 0x10000);
        assert!(used.is_empty());
    }
}
