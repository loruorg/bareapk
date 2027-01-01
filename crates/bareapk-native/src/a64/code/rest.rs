//! The change from translations in memory to the same ones in files. A session that has translated most of an app itself has
//! them as private memory, with the facts about each. In a file all of that belongs to every session.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::{Condvar, Mutex};

use super::super::cache::HEAD;
use super::{Arena, Code, State};

/// A place that only one thread writes to, each time that it begins or ends. Another one beside it in the same line of the cache
/// would slow both down.
#[derive(Default)]
#[repr(align(128))]
struct Alone(AtomicBool);

/// The mark of a thread that runs translated code or looks for it.
#[derive(Default)]
pub struct Mark {
    is_inside: Arc<Alone>,
    is_known: bool,
}

/// The threads that can run the code of a process.
#[derive(Default)]
pub struct Users {
    all: Mutex<Vec<Weak<Alone>>>,
    /// The translations move, and nobody may run one.
    is_moving: AtomicBool,
    turn: Mutex<()>,
    moved: Condvar,
}

impl Users {
    /// A thread begins to run code. It waits while the translations move. The result belongs to [`leave`](Self::leave).
    pub fn enter(&self, mark: &mut Mark) -> bool {
        if !mark.is_known {
            mark.is_known = true;
            let mut all = self.all.lock();
            all.retain(|one| one.strong_count() > 0);
            all.push(Arc::downgrade(&mark.is_inside));
        }
        // Either this thread sees that they move, or the one that moves them sees the mark.
        let was_inside = mark.is_inside.0.swap(true, Ordering::SeqCst);
        while self.is_moving.load(Ordering::SeqCst) {
            // Whoever has the mark keeps them from moving, so this takes no time then.
            mark.is_inside.0.store(was_inside, Ordering::SeqCst);
            self.moved.wait_while(&mut self.turn.lock(), |()| self.is_moving.load(Ordering::SeqCst));
            mark.is_inside.0.store(true, Ordering::SeqCst);
        }
        was_inside
    }

    pub fn leave(&self, mark: &Mark, was_inside: bool) {
        mark.is_inside.0.store(was_inside, Ordering::Release);
    }

    /// Calls `f` while nobody runs code. `None` when somebody does.
    fn alone<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        // Held to the end, so that only one thread at a time does this.
        let all = self.all.lock();
        self.is_moving.store(true, Ordering::SeqCst);
        // A thread that comes later marks itself first, and then it waits.
        let is_used = |one: &Weak<Alone>| one.upgrade().is_some_and(|one| one.0.load(Ordering::SeqCst));
        let is_free = !all.iter().any(is_used);
        let result = is_free.then(f);
        let turn = self.turn.lock();
        self.is_moving.store(false, Ordering::SeqCst);
        drop(turn);
        self.moved.notify_all();
        result
    }
}

impl Code {
    /// Forgets the translations in memory and takes those of the files, when no thread runs any of them and when they have
    /// at least so many bytes. What is in no file is translated again when somebody needs it. True when that has happened.
    pub fn move_to_files(&self, worth: usize) -> bool {
        let bytes = |state: &State| state.arenas.iter().map(|a| a.used - HEAD).sum::<usize>();
        if bytes(&self.state.lock()) < worth {
            return false;
        }
        let old = self.users.alone(|| {
            let mut state = self.state.lock();
            let mut entries = self.entries.write();
            let old = (
                std::mem::take(&mut state.regions),
                std::mem::take(&mut state.pages),
                std::mem::take(&mut state.links),
                std::mem::take(&mut *entries),
            );
            drop(entries);
            // The start of each has the code of the runtime and the addresses of the libraries.
            state.arenas.iter_mut().for_each(Arena::empty);
            drop(state);
            self.open_again();
            // Each thread has a table with addresses of code.
            self.generation.fetch_add(1, Ordering::AcqRel);
            old
        });
        // To free so many small things takes longer than the change.
        old.map(drop).is_some()
    }
}

impl Arena {
    /// Gives all pages back but the first.
    fn empty(&mut self) {
        let used = std::mem::replace(&mut self.used, HEAD);
        // SAFETY: the pages belong to this memory for code, and nobody runs or changes it. They come back with zeros.
        unsafe {
            let all = used.next_multiple_of(HEAD) - HEAD;
            libc::madvise(self.base.wrapping_add(HEAD).cast(), all, libc::MADV_DONTNEED);
        }
    }
}
