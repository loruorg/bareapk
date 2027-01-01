//! Rights that the host cannot give.
//!
//! Some computers have pages of 16 KB. A guest gives each 4 KB rights of their own, and the host can only give all of them to
//! the whole page. So code of the guest reaches more than it has asked for. System calls look here first, because apps try them
//! for this: a browser makes its most important data read-only, and ends when a call can still write there.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::RwLock;

use super::Table;
use crate::abi::{GUEST_PAGE, PROT_READ, PROT_WRITE};
use crate::errno::{Errno, Result};

const BOTH: i32 = PROT_READ | PROT_WRITE;

/// Pages of the guest with fewer rights than their page of the host, and the rights that they have.
static PAGES: RwLock<BTreeMap<usize, i32>> = RwLock::new(BTreeMap::new());
/// There are some. Most computers never have any.
static ANY: AtomicBool = AtomicBool::new(false);

/// Looks at a range again after its areas have changed. `page` is the size of a page of the host.
pub(super) fn note(table: &Table, page: usize, start: usize, end: usize) {
    if page <= GUEST_PAGE {
        return;
    }
    let (from, to) = (start & !(page - 1), end.next_multiple_of(page));
    let mut found = BTreeMap::new();
    // Only a page in which an area begins or ends has different rights in it.
    let edges = table.overlapping(from, to).flat_map(|a| [a.start, a.end]);
    for at in edges.filter(|edge| !edge.is_multiple_of(page)).map(|edge| edge & !(page - 1)) {
        if !(from..to).contains(&at) || found.contains_key(&at) {
            continue;
        }
        let all = table.union(at, at + page).unwrap_or(0);
        for own in (at..at + page).step_by(GUEST_PAGE) {
            let prot = table.overlapping(own, own + 1).next().map_or(0, |a| a.prot);
            if prot & BOTH != all & BOTH {
                found.insert(own, prot);
            }
        }
    }
    if found.is_empty() && !ANY.load(Ordering::Relaxed) {
        return;
    }
    let mut pages = PAGES.write();
    pages.retain(|at, _| !(from..to).contains(at));
    pages.extend(found);
    ANY.store(!pages.is_empty(), Ordering::Relaxed);
}

/// `EFAULT` when the guest has forbidden a part of a range that the host allows.
pub(crate) fn check(at: usize, len: usize, right: i32) -> Result<()> {
    if len == 0 || !ANY.load(Ordering::Relaxed) {
        return Ok(());
    }
    let first = at & !(GUEST_PAGE - 1);
    let is_closed = PAGES.read().range(first..at.saturating_add(len)).any(|(_, prot)| prot & right == 0);
    if is_closed { Err(Errno::EFAULT) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::super::Area;
    use super::*;

    const PAGE: usize = 4 * GUEST_PAGE;

    fn table(areas: &[(usize, usize, i32)]) -> Table {
        let mut table = Table::default();
        for &(start, end, prot) in areas {
            table.add(Area {
                start,
                end,
                prot,
                shared: false,
                name: "".into(),
                file: false,
                foreign: false,
                offset: 0,
                ino: 0,
            });
        }
        table
    }

    /// No other test has memory at these addresses.
    #[test]
    fn a_call_fails_where_only_the_guest_says_no() {
        let base = 0x7abc_0000_0000;
        let at = |n: usize| base + n * GUEST_PAGE;
        let good = |from: usize, len: usize, right: i32| check(from, len, right).is_ok();
        // Two pages to write, one to read, one without rights, and a whole page of the host behind them.
        let t = table(&[
            (at(0), at(2), BOTH),
            (at(2), at(3), PROT_READ),
            (at(3), at(4), 0),
            (at(4), at(8), PROT_READ),
        ]);
        note(&t, PAGE, at(0), at(8));
        assert!(good(at(0), 2 * GUEST_PAGE, PROT_WRITE) && good(at(0), 3 * GUEST_PAGE, PROT_READ));
        assert!(!good(at(2) - 1, 2, PROT_WRITE) && good(at(2) - 1, 1, PROT_WRITE));
        assert!(!good(at(2), 1, PROT_WRITE) && !good(at(3), 1, PROT_READ) && good(at(3), 0, PROT_READ));
        // The host knows the rights of this one itself.
        assert!(good(at(4), 4 * GUEST_PAGE, PROT_WRITE));
        // A part is gone, and then all of it.
        note(&table(&[(at(0), at(1), BOTH)]), PAGE, at(1), at(8));
        assert!(good(at(0), GUEST_PAGE, PROT_WRITE) && !good(at(1), 1, PROT_READ));
        note(&table(&[]), PAGE, at(0), at(1));
        assert!(good(at(0), 8 * GUEST_PAGE, PROT_WRITE));
        // A host with the same pages has nothing here.
        note(&t, GUEST_PAGE, at(0), at(8));
        assert!(good(at(2), 1, PROT_WRITE));
    }
}
