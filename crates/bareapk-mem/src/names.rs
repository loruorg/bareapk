//! Which code asked for the memory that is in use.
//!
//! While this is on, one allocation in each [`STEP`] bytes notes who made it. The note counts for all bytes since the last
//! one, so the sums are right on average. Off, it costs one load for each call of the allocator.

use std::backtrace::Backtrace;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

/// Bytes between two notes of a thread.
const STEP: usize = 8 << 10;
const SLOTS: usize = 1 << 16;
/// Frames of a call chain that tell enough.
const DEPTH: usize = 6;

/// Code that has memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// Functions outside of the standard library, the one that asked first.
    pub functions: Vec<String>,
    pub bytes: u64,
    /// Notes behind the number of bytes. Few of them make it rough.
    pub notes: u64,
}

struct Note {
    bytes: usize,
    trace: Backtrace,
}

static ON: AtomicBool = AtomicBool::new(false);
static LIVE: Mutex<Option<HashMap<usize, Note>>> = Mutex::new(None);
/// How many notes there are for addresses with the same hash, so that most calls for freed memory take no lock.
static SEEN: [AtomicU16; SLOTS] = [const { AtomicU16::new(0) }; SLOTS];

thread_local! {
    /// This thread works on the notes, so its own allocations do not count.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static LEFT: Cell<usize> = const { Cell::new(STEP) };
}

/// Starts the notes. What was allocated before stays unknown.
pub fn trace_allocations() {
    ON.store(true, Relaxed);
}

#[inline(always)]
pub(crate) fn note(p: *mut u8, size: usize) {
    if ON.load(Relaxed) && !p.is_null() {
        add(p as usize, size);
    }
}

#[inline(always)]
pub(crate) fn forget(p: *mut u8) {
    if ON.load(Relaxed) {
        remove(p as usize);
    }
}

fn seen(p: usize) -> &'static AtomicU16 {
    &SEEN[(p >> 3).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 48]
}

/// Runs `f` unless this thread is in it already or about to end.
fn alone<R>(f: impl FnOnce() -> R) -> Option<R> {
    if BUSY.try_with(|b| b.replace(true)).unwrap_or(true) {
        return None;
    }
    let result = f();
    BUSY.with(|b| b.set(false));
    Some(result)
}

#[cold]
fn add(p: usize, size: usize) {
    let left = LEFT.try_with(|l| {
        let left = l.get();
        l.set(if size >= left { STEP } else { left - size });
        left
    });
    let Some(left) = left.ok().filter(|left| size >= *left) else { return };
    alone(|| {
        let note = Note { bytes: size.max(STEP - left + size), trace: Backtrace::force_capture() };
        seen(p).fetch_add(1, Relaxed);
        LIVE.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(p, note);
    });
}

#[cold]
fn remove(p: usize) {
    if seen(p).load(Relaxed) == 0 {
        return;
    }
    alone(|| {
        let gone = LIVE.lock().unwrap_or_else(PoisonError::into_inner).as_mut().and_then(|l| l.remove(&p));
        if gone.is_some() {
            seen(p).fetch_sub(1, Relaxed);
        }
    });
}

/// The memory that is in use now by the code that asked for it, the most first.
pub fn sites() -> Vec<Site> {
    alone(|| {
        let mut all: HashMap<Vec<String>, (u64, u64)> = HashMap::new();
        for note in LIVE.lock().unwrap_or_else(PoisonError::into_inner).iter().flat_map(|l| l.values()) {
            let sum = all.entry(functions(&note.trace.to_string())).or_default();
            sum.0 += note.bytes as u64;
            sum.1 += 1;
        }
        let mut out: Vec<_> =
            all.into_iter().map(|(functions, (bytes, notes))| Site { functions, bytes, notes }).collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.bytes));
        out
    })
    .unwrap_or_default()
}

/// The functions of a printed call chain that say who wanted memory.
fn functions(trace: &str) -> Vec<String> {
    const COMMON: [&str; 9] =
        ["std::", "core::", "alloc::", "hashbrown::", "bareapk_mem::", "__", "_R", "rust_", "FnOnce"];
    let mut out: Vec<String> = Vec::new();
    for line in trace.lines() {
        // Each frame has a line with a number and the name of the function, then one with the place.
        let Some((number, name)) = line.split_once(": ") else { continue };
        if number.trim().parse::<u32>().is_err() {
            continue;
        }
        let name = name.trim().trim_start_matches(['<', '&', '*']);
        if COMMON.iter().any(|c| name.starts_with(c)) || out.last().is_some_and(|l| l == name) {
            continue;
        }
        out.push(name.to_owned());
        if out.len() == DEPTH {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_chain_becomes_names() {
        let text = "   0: bareapk_mem::names::add\n             at ./a.rs:1:2\n   1: <alloc::vec::Vec<T> as Clone>::clone\n   \
                    2: bareapk_gfx::text::font::Font::open\n             at ./b.rs:3:4\n   3: bareapk_gfx::text::font::Font::open\n   \
                    4: <bareapk_vm::Vm>::start\n";
        assert_eq!(functions(text), ["bareapk_gfx::text::font::Font::open", "bareapk_vm::Vm>::start"]);
    }
}
