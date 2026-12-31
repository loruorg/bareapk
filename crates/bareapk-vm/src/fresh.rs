//! New objects that Rust code works with.
//!
//! The collector finds references on the stacks, but Rust code can have the only one to a new object in a list or in a box,
//! where nobody looks. So each object that such code makes, or gets from a call, lives until the native method that runs is
//! over. The interpreter and machine code have records of their own, so nothing is noted while they run.

use std::cell::{Cell, UnsafeCell};

use crate::{Env, Ref};

/// A native method that made very many objects gives the memory of its list back.
const USUAL: usize = 1024;

/// The new objects of a thread.
pub(crate) struct Fresh {
    /// Rust code runs, and not the interpreter or machine code.
    is_on: Cell<bool>,
    list: UnsafeCell<Vec<Ref>>,
}

/// Ends with a part of the Rust code, and lets go what it has noted.
pub(crate) struct Scope<'a> {
    fresh: &'a Fresh,
    was_on: bool,
    len: usize,
}

impl Fresh {
    /// For a thread that begins with Rust code.
    pub fn new() -> Fresh {
        Fresh { is_on: Cell::new(true), list: UnsafeCell::default() }
    }

    /// Begins a part of the Rust code, or with false one of the interpreter or machine code.
    #[inline(always)]
    pub fn begin(&self, is_on: bool) -> Scope<'_> {
        Scope { fresh: self, was_on: self.is_on.replace(is_on), len: self.len() }
    }

    #[inline(always)]
    pub fn is_on(&self) -> bool {
        self.is_on.get()
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        // SAFETY: the list belongs to this thread, and no borrow of it leaves this file.
        unsafe { (*self.list.get()).len() }
    }

    /// Keeps an object if Rust code runs.
    #[inline(always)]
    pub fn note(&self, r: Ref) {
        if self.is_on.get() {
            self.push(r);
        }
    }

    #[inline(never)]
    fn push(&self, r: Ref) {
        if !r.is_null() {
            // SAFETY: as in `len`.
            unsafe { (*self.list.get()).push(r) };
        }
    }

    #[cold]
    #[inline(never)]
    fn cut(&self, len: usize) {
        // SAFETY: as in `len`.
        let list = unsafe { &mut *self.list.get() };
        list.truncate(len);
        if list.capacity() > USUAL && len < USUAL / 2 {
            list.shrink_to(USUAL);
        }
    }

    /// Lets all go, for a collection that does not count what threads have.
    pub fn clear(&self) {
        self.cut(0);
    }

    /// Calls `f` with each object.
    ///
    /// # Safety
    /// The thread that the list belongs to is stopped, or it is the calling one.
    pub unsafe fn each(&self, f: impl FnMut(Ref)) {
        // SAFETY: nobody changes the list meanwhile.
        unsafe { &*self.list.get() }.iter().copied().for_each(f);
    }
}

impl Drop for Scope<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.fresh.is_on.set(self.was_on);
        if self.fresh.len() > self.len {
            self.fresh.cut(self.len);
        }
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
