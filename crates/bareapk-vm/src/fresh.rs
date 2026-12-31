//! New objects that Rust code works with.
//!
//! The collector finds references on the stacks, but Rust code can have the only one to a new object in a list or in a box,
//! where nobody looks. So each object that such code makes, or gets from a call, lives until the native method that runs is
//! over. The interpreter and machine code have records of their own, so nothing is noted while they run.

use std::cell::{Cell, UnsafeCell};

use crate::{Env, Ref};

/// The interpreter or machine code runs, and not Rust code.
const OFF: usize = 1 << (usize::BITS - 1);
/// Room for the objects of most natives. One that made very many gives the rest back.
const USUAL: usize = 256;

/// The new objects of a thread.
pub(crate) struct Fresh {
    /// How many there are, and [`OFF`]. Both are in one word, because each call of a native method changes them.
    state: Cell<usize>,
    /// What lies behind that number is old.
    list: UnsafeCell<Vec<Ref>>,
}

/// Ends with a part of the Rust code, and lets go what it has noted.
pub(crate) struct Scope<'a> {
    fresh: &'a Fresh,
    before: usize,
}

impl Fresh {
    /// For a thread that begins with Rust code.
    pub fn new() -> Fresh {
        Fresh { state: Cell::new(0), list: UnsafeCell::default() }
    }

    /// Begins a part of the Rust code, or with false one of the interpreter or machine code.
    #[inline(always)]
    pub fn begin(&self, is_on: bool) -> Scope<'_> {
        let before = self.state.get();
        self.state.set(if is_on { before & !OFF } else { before | OFF });
        Scope { fresh: self, before }
    }

    #[inline(always)]
    pub fn is_on(&self) -> bool {
        self.state.get() & OFF == 0
    }

    /// Keeps an object if Rust code runs.
    #[inline(always)]
    pub fn note(&self, r: Ref) {
        if self.is_on() {
            self.push(r);
        }
    }

    #[inline(never)]
    fn push(&self, r: Ref) {
        if r.is_null() {
            return;
        }
        let count = self.state.get();
        // SAFETY: the list belongs to this thread, and no borrow of it leaves this file.
        let list = unsafe { &mut *self.list.get() };
        if count == list.len() || count < USUAL / 2 && list.len() > USUAL {
            list.truncate(count);
            list.resize((count + 1).next_multiple_of(USUAL).max(count * 2), Ref::NULL);
            list.shrink_to_fit();
        }
        list[count] = r;
        self.state.set(count + 1);
    }

    /// Lets all go, for a collection that does not count what threads have.
    pub fn clear(&self) {
        // The scopes around this one remember how many there were.
        // SAFETY: as in `push`.
        let list = unsafe { &mut *self.list.get() };
        list[..self.state.get() & !OFF].fill(Ref::NULL);
    }

    /// Calls `f` with each object, and with null for one that was let go.
    ///
    /// # Safety
    /// The thread that the list belongs to is stopped, or it is the calling one.
    pub unsafe fn each(&self, f: impl FnMut(Ref)) {
        // SAFETY: nobody changes the list meanwhile.
        let list = unsafe { &*self.list.get() };
        list[..self.state.get() & !OFF].iter().copied().for_each(f);
    }
}

impl Drop for Scope<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.fresh.state.set(self.before);
    }
}

impl Env {
    /// Runs one round of a loop that makes very many objects. New objects of Rust code live until the native method that
    /// made them is over, but those of `f` only until it returns, if nothing else refers to them.
    ///
    /// A `Ref` that `f` returns is safe in a local variable, and nowhere else.
    pub fn round<R>(&self, f: impl FnOnce() -> R) -> R {
        let _scope = self.fresh.begin(true);
        f()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_part_has_its_own_objects() {
        let object = |n: usize| Ref::from_offset(n as u32 * 8);
        let fresh = Fresh::new();
        let all = || {
            let mut out = Vec::new();
            // SAFETY: the list belongs to this thread.
            unsafe { fresh.each(|r| out.push(r)) };
            out
        };
        let outer: Vec<Ref> = (1..=3).map(object).collect();
        outer.iter().for_each(|r| fresh.note(*r));
        fresh.note(Ref::NULL);
        {
            let _java = fresh.begin(false);
            fresh.note(object(4));
            assert_eq!(all(), outer, "nothing is noted while other code runs");
            {
                let _native = fresh.begin(true);
                (10..5000).for_each(|n| fresh.note(object(n)));
                assert_eq!(all(), outer.iter().copied().chain((10..5000).map(object)).collect::<Vec<_>>());
            }
            assert!(!fresh.is_on());
        }
        assert_eq!(all(), outer);
        fresh.note(object(5));
        // SAFETY: as above.
        assert_eq!((all().last(), unsafe { (*fresh.list.get()).capacity() }), (Some(&object(5)), USUAL));
        {
            let _native = fresh.begin(true);
            fresh.note(object(6));
            fresh.clear();
            fresh.note(object(7));
        }
        assert_eq!(all(), [Ref::NULL; 4], "the scopes around do not bring them back");
    }
}
