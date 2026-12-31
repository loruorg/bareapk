//! What a child changes in the memory that it shares with its parent.
//!
//! A shell makes children that start no program: `(...)`, `$(...)` and the parts of a pipe that are functions. Such a child uses
//! the heap and the variables of the shell as its own. So a program that has only one thread keeps the contents of its memory at
//! `fork`, and gets them back when the child has ended or starts a program.

use bareapk_os::abi::{GUEST_PAGE, MAP_ANONYMOUS, MAP_FIXED, MAP_PRIVATE, PROT_NONE, PROT_READ, PROT_WRITE};
use bareapk_os::{Area, fault};

use crate::process::Process;

/// A process with more memory of its own keeps only its stack.
const MOST: usize = 256 << 20;

/// The memory of a process as it was at a `fork`.
pub(super) struct Kept {
    areas: Vec<Area>,
    /// The pages with contents in the order of their addresses, and their bytes one after the other. The others had zeros.
    pages: Vec<usize>,
    bytes: Vec<u8>,
}

/// Memory that the child can change, and that others do not see.
fn is_own(a: &Area) -> bool {
    a.prot & (PROT_READ | PROT_WRITE) == PROT_READ | PROT_WRITE && !a.shared && !a.foreign
}

/// Addresses that nobody can use yet. Allocators have much of that, and take it in parts.
fn is_reserved(a: &Area) -> bool {
    a.prot == PROT_NONE && !a.shared && !a.foreign && !a.file
}

fn is_empty(page: &[u8]) -> bool {
    page.iter().all(|b| *b == 0)
}

impl Kept {
    /// `None` when there is too much of it.
    pub fn new(process: &Process) -> Option<Kept> {
        let areas = process.os().memory().areas();
        let own = || areas.iter().filter(|a| is_own(a));
        if own().map(|a| a.end - a.start).sum::<usize>() > MOST {
            return None;
        }
        let (mut pages, mut bytes) = (vec![], vec![]);
        let mut page = [0; GUEST_PAGE];
        for at in own().flat_map(|a| (a.start..a.end).step_by(GUEST_PAGE)) {
            // A file can be shorter than its mapping. The child cannot change such a page either.
            if fault::copy_from(at, &mut page).is_ok() && !is_empty(&page) {
                pages.push(at);
                bytes.extend_from_slice(&page);
            }
        }
        Some(Kept { areas, pages, bytes })
    }

    /// True when some of the range was there at the `fork`. The child must leave it where it is.
    pub fn has(&self, start: usize, end: usize) -> bool {
        self.areas.iter().any(|a| a.start < end && start < a.end)
    }

    /// True when new memory can take the place of what is in the range, because that can come back. An allocator does this with
    /// blocks that are free.
    pub fn gives_way(&self, start: usize, end: usize) -> bool {
        let mut there = self.areas.iter().filter(|a| a.start < end && start < a.end);
        there.all(|a| is_own(a) || is_reserved(a))
    }

    /// Puts everything back. Nobody runs in the child any more.
    pub fn restore(self, process: &Process) {
        let memory = process.os().memory();
        for a in memory.areas().iter().filter(|a| !a.foreign) {
            // The parts between the areas that were there.
            let mut at = a.start;
            for old in self.areas.iter().filter(|old| old.start < a.end && a.start < old.end) {
                self.remove(process, at, old.start);
                at = old.end;
            }
            self.remove(process, at, a.end);
        }
        let now = memory.areas();
        for old in self.areas.iter().filter(|a| !a.foreign) {
            let is_changed = |a: &Area| {
                a.start < old.end && old.start < a.end && (a.prot, &a.name) != (old.prot, &old.name)
            };
            if now.iter().any(is_changed) {
                let (at, len) = (old.start, old.end - old.start);
                let had_code = process.code_in(at as u64, len as u64);
                // SAFETY: the mapping belongs to the guest, and it gets the rights that it had. What is only reserved is empty
                // again, and the child runs no more.
                unsafe {
                    if is_reserved(old) {
                        let how = MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED;
                        let _ = process.os().mmap(at, len, PROT_NONE, how, -1, 0);
                    } else {
                        let _ = process.os().mprotect(at, len, old.prot);
                    }
                }
                memory.set_name(at, len, &old.name);
                process.mapped(at as u64, len as u64, had_code);
            }
        }
        let mut kept = self.pages.iter().zip(self.bytes.chunks(GUEST_PAGE)).peekable();
        let (mut page, empty) = ([0; GUEST_PAGE], [0; GUEST_PAGE]);
        for at in self.areas.iter().filter(|a| is_own(a)).flat_map(|a| (a.start..a.end).step_by(GUEST_PAGE)) {
            let old = kept.next_if(|(place, _)| **place == at).map_or(&empty[..], |(_, bytes)| bytes);
            // Only what the child has changed is written, so that the other pages take no memory.
            if fault::copy_from(at, &mut page).is_ok() && page != *old {
                let _ = fault::copy_to(at, old);
            }
        }
    }

    /// Takes a mapping of the child away.
    fn remove(&self, process: &Process, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let (at, len) = (start as u64, (end - start) as u64);
        let had_code = process.code_in(at, len);
        // SAFETY: the child has made the mapping, and it runs no more.
        let _ = unsafe { process.os().munmap(start, end - start) };
        process.mapped(at, len, had_code);
    }
}
