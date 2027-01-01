//! Compares the memory of processes that share their addresses with a simple model of what Linux does.

use std::ops::Range;
use std::sync::Arc;

use super::Neighbor;
use crate::abi::*;
use crate::{Errno, Os, OsConfig, fault};

const RW: i32 = PROT_READ | PROT_WRITE;
const ANON: i32 = MAP_PRIVATE | MAP_ANONYMOUS;
const PAGE: usize = GUEST_PAGE;
/// The pages of a Mac.
const LARGE: usize = 16 << 10;

/// One thread plays all processes, so nobody has to ask it for its turn.
struct Silent;

impl Neighbor for Silent {
    fn look_up(&self) {}

    fn code_changed(&self, _range: Range<usize>) {}
}

fn turn(from: &Os, to: &Os) {
    from.task().end_turn();
    to.task().begin_turn();
}

fn write(at: usize, value: u8) {
    fault::copy_to(at, &[value; PAGE]).unwrap();
}

/// The value that a whole page has.
fn read(at: usize) -> Result<u8, Errno> {
    let mut page = [0; PAGE];
    fault::copy_from(at, &mut page)?;
    assert!(page.iter().all(|b| *b == page[0]), "a page at {at:#x} is torn");
    Ok(page[0])
}

/// What a process should find: the rights and the value of each page.
#[derive(Clone)]
struct Model {
    os: Arc<Os>,
    /// The host has pages of the same size, so each page has exactly the rights that the process knows.
    is_exact: bool,
    pages: Vec<Option<(i32, u8)>>,
}

impl Model {
    fn check(&self, at: usize, step: usize) {
        for (i, page) in self.pages.iter().enumerate() {
            let place = at + i * PAGE;
            assert_eq!(
                self.os.memory().area(place).map(|a| a.prot),
                page.map(|p| p.0),
                "step {step}, page {i}"
            );
            let Some((prot, value)) = page else { continue };
            if prot & PROT_READ != 0 {
                assert_eq!(read(place), Ok(*value), "step {step}, page {i}");
            }
            if prot & PROT_WRITE != 0 || self.is_exact {
                let can_write = fault::probe(place, PAGE, true).is_ok();
                assert_eq!(can_write, prot & PROT_WRITE != 0, "step {step}, page {i}");
            }
        }
    }
}

/// Many changes in many processes, each compared with what Linux does.
fn compare(page: usize) {
    const PAGES: usize = 24;
    const STEPS: usize = if cfg!(debug_assertions) { 6000 } else { 30000 };
    fault::install();
    let parent = Os::new(OsConfig::default()).unwrap();
    parent.take_turns(Arc::new(Silent));
    parent.task().begin_turn();
    // The edges go back, as the memory has to begin and end with a large page.
    // SAFETY: a new mapping changes nothing that exists, and nobody uses the edges.
    let at = unsafe {
        let start = parent.mmap(0, PAGES * PAGE + 2 * LARGE, RW, ANON, -1, 0).unwrap();
        let at = start.next_multiple_of(LARGE);
        let end = at + PAGES * PAGE;
        parent.munmap(end, start + PAGES * PAGE + 2 * LARGE - end).unwrap();
        if start < at {
            parent.munmap(start, at - start).unwrap();
        }
        at
    };
    let mut state = parent.memory.state.lock();
    assert!(cfg!(unix) || page == PAGE);
    #[cfg(unix)]
    state.host.use_pages_of(page);
    let is_exact = state.host.page_size() == PAGE;
    drop(state);
    let mut all = vec![Model { os: parent.clone(), is_exact, pages: vec![Some((RW, 0)); PAGES] }];
    let mut ends = vec![];
    let (mut now, mut seed) = (0, 0x2545_f491_4f6c_dd1du64);
    let mut random = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 33) as usize % n
    };
    for step in 0..STEPS {
        let from = random(PAGES);
        let to = (from + 1 + random(6)).min(PAGES);
        let (place, len) = (at + from * PAGE, (to - from) * PAGE);
        let others_have = |i: &usize| all.iter().enumerate().any(|(n, m)| n != now && m.pages[*i].is_some());
        let (is_kept, can_end) = ((from..to).all(|i| others_have(&i)), (0..PAGES).all(|i| others_have(&i)));
        let me = &mut all[now];
        let has_all = me.pages[from..to].iter().all(Option::is_some);
        // SAFETY: only functions that notice a fault use the memory, and a page that nobody has any more is never mapped again.
        unsafe {
            match random(20) {
                0..8 => {
                    let value = random(200) as u8;
                    for (i, page) in me.pages[from..to].iter_mut().enumerate() {
                        if let Some((RW, old)) = page {
                            write(place + i * PAGE, value);
                            *old = value;
                        }
                    }
                }
                8..11 if has_all => {
                    let prot = [RW, RW, PROT_READ, PROT_NONE][random(4)];
                    me.os.mprotect(place, len, prot).unwrap();
                    me.pages[from..to].iter_mut().flatten().for_each(|p| p.0 = prot);
                }
                11 if has_all => {
                    me.os.madvise(place, len, MADV_DONTNEED).unwrap();
                    me.pages[from..to].iter_mut().flatten().for_each(|p| p.1 = 0);
                }
                12 if is_kept => {
                    me.os.munmap(place, len).unwrap();
                    me.pages[from..to].fill(None);
                }
                13 if is_kept || has_all => {
                    let prot = [RW, PROT_NONE][random(2)];
                    me.os.mmap(place, len, prot, ANON | MAP_FIXED, -1, 0).unwrap();
                    me.pages[from..to].fill(Some((prot, 0)));
                }
                14 if all.len() < 5 => {
                    let (os, end) = all[now].os.copy().unwrap();
                    os.become_main_thread();
                    os.take_turns(Arc::new(Silent));
                    ends.push(end);
                    all.push(Model { os, ..all[now].clone() });
                    now = all.len() - 1;
                }
                15 if can_end => {
                    let gone = all.swap_remove(now);
                    if random(2) == 0 {
                        gone.os.give_up_memory();
                    }
                    gone.os.task().end_turn();
                    gone.os.release();
                    now = random(all.len());
                    all[now].os.task().begin_turn();
                }
                16.. => {
                    let next = random(all.len());
                    if next != now {
                        turn(&all[now].os, &all[next].os);
                        now = next;
                    }
                }
                _ => {}
            }
        }
        all[now].check(at, step);
    }
}

#[test]
fn copies_of_copies_keep_their_contents() {
    compare(PAGE);
}

/// Several pages of the guest lie in one of the host, each with rights and contents of its own.
#[cfg(unix)]
#[test]
fn large_pages_keep_the_contents_of_all_copies() {
    compare(LARGE);
}
