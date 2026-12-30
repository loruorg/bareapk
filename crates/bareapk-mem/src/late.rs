//! Large tables of which only a few pages are used.
//!
//! Most systems give memory at the first touch. Windows wants to know before which pages a process can use, and all processes
//! together may only have as many as there is memory. So there the pages come from the handler for memory faults.

use std::sync::{PoisonError, RwLock};

use crate::pages;

/// Pages come in groups of this size, because each fault costs some microseconds.
const UNIT: usize = 64 << 10;

/// Start and length of each table whose pages come late.
static ALL: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());

/// Makes reserved pages usable at their first touch. They contain zeros. On Windows, the handler for memory faults has to ask
/// [`on_fault`](crate::on_fault), and calls of the system must not use the pages before the program did. False when the system refuses.
///
/// # Safety
/// `p..p + len` are whole pages of one reservation of the caller. It calls [`forget_late`] before it gives them back.
#[must_use]
pub unsafe fn commit_late(p: *mut u8, len: usize) -> bool {
    if !pages::COMMIT_ON_USE {
        // SAFETY: the caller owns the range.
        return unsafe { pages::commit(p, len) };
    }
    ALL.write().unwrap_or_else(PoisonError::into_inner).push((p as usize, len));
    true
}

/// Ends [`commit_late`] for all tables in a range.
pub fn forget_late(p: *mut u8, len: usize) {
    if pages::COMMIT_ON_USE {
        let range = p as usize..p as usize + len;
        ALL.write().unwrap_or_else(PoisonError::into_inner).retain(|(start, _)| !range.contains(start));
    }
}

/// Whether the address belongs to a table whose pages come late.
pub fn is_late(address: usize) -> bool {
    let all = ALL.read().unwrap_or_else(PoisonError::into_inner);
    all.iter().any(|(start, len)| (*start..start + len).contains(&address))
}

/// For the handler of memory faults: gives an address its page. False when it does not belong to such a table, else the
/// instruction can run again.
pub(crate) fn commit_at(address: usize) -> bool {
    // Nobody touches a table while this thread has the lock for writing, so it is never held by the thread with the fault.
    let all = ALL.read().unwrap_or_else(PoisonError::into_inner);
    let table = all.iter().find(|(start, len)| (*start..start + len).contains(&address));
    table.is_some_and(|&(start, len)| {
        let first = (address / UNIT * UNIT).max(start);
        let end = (address / UNIT * UNIT + UNIT).min(start + len);
        // SAFETY: the pages belong to the table. This keeps the contents of those that are usable already.
        unsafe { pages::commit(first as *mut u8, end - first) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_come_with_their_first_use() {
        const LEN: usize = 1 << 20;
        let p = pages::reserve(LEN).unwrap();
        // SAFETY: the test owns the reservation. The bytes that it uses are usable.
        unsafe {
            assert!(commit_late(p.add(UNIT), LEN - 2 * UNIT));
            let at = p.add(5 * UNIT + 100);
            // On other systems no fault comes, and nobody asks.
            assert_eq!(commit_at(at as usize), pages::COMMIT_ON_USE);
            at.write(7);
            assert_eq!((at.read(), at.add(1).read()), (7, 0));
            assert!(!commit_at(p as usize) && !commit_at(p.add(LEN - 1) as usize));
        }
        forget_late(p, LEN);
        assert!(!commit_at(p as usize + 5 * UNIT));
    }
}
