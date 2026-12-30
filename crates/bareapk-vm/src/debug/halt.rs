//! Threads that the debugger holds.
//!
//! Each thread counts how often the debugger wants it to stand still. The interpreter looks at it wherever it lets a
//! collection run. A thread that waits or runs native code counts as held already: it stops before it runs bytecode again.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Mutex, MutexGuard};

use super::Debug;
use super::invoke::Invoke;
use super::step::Step;
use crate::Env;
use crate::thread::{POLL_DEBUG, POLL_MOVED, Shared};

/// What the debugger has to do with a thread.
#[derive(Default)]
pub(crate) struct Held {
    /// How often it was stopped without going on.
    pub(super) count: AtomicU32,
    /// It told the debugger where it stands, so it can run methods for the debugger.
    pub(super) is_at_event: AtomicBool,
    pub(super) invoke: Mutex<Option<Invoke>>,
    pub(super) step: Mutex<Option<Step>>,
    /// The place of the exception that the debugger knows already.
    pub(super) thrown: AtomicU32,
    /// The number of the method that a trace has seen last, until its activation is there.
    pub(super) entered: AtomicU32,
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Debug {
    /// Lets waiting threads look if they may go on.
    pub(super) fn wake(&self) {
        // The lock makes sure that a thread either has not looked yet or waits already.
        drop(lock(&self.gate));
        self.changed.notify_all();
    }

    /// Waits as long as a thread is held and has nothing to do.
    fn wait(&self, held: &Held) -> Option<Invoke> {
        let mut gate = lock(&self.gate);
        loop {
            if held.count.load(SeqCst) == 0 {
                return None;
            }
            if let Some(work) = lock(&held.invoke).take() {
                return Some(work);
            }
            gate = self.changed.wait(gate).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Env {
    /// Calls `f` with all other threads, while they stand still.
    pub(super) fn with_all_stopped<R>(&self, f: impl FnOnce(&[&Env]) -> R) -> R {
        let vm = self.vm();
        let world = self.blocking(|| lock(&vm.threads.world));
        let stopped = vm.stop_world(Some(self), world);
        f(&stopped.others)
    }

    /// The interpreter calls this where a thread can stand still.
    #[cold]
    #[inline(never)]
    pub(crate) fn stop_in_code(&self) {
        self.stop_here();
        if self.poll.load(SeqCst) & (POLL_MOVED | POLL_DEBUG) != 0 {
            self.halt();
            self.poll.fetch_and(!POLL_MOVED, SeqCst);
            self.watch_call();
            self.follow_code();
        }
    }

    /// Stands still while the debugger holds this thread, and runs the methods that it wants meanwhile.
    pub(super) fn halt(&self) {
        let (debug, held) = (&self.vm().debug, &self.shared.held);
        while held.count.load(SeqCst) > 0 {
            match self.blocking(|| debug.wait(held)) {
                Some(work) => self.invoke_for_debugger(work),
                None => break,
            }
        }
        held.is_at_event.store(false, SeqCst);
        self.poll.fetch_and(!POLL_DEBUG, SeqCst);
        if held.count.load(SeqCst) > 0 {
            // Somebody has stopped it again in between.
            self.ask(POLL_DEBUG);
        }
        if lock(&held.step).as_ref().is_some_and(Step::goes_into) {
            // The interpreter looks at each call then.
            self.fuel.set(0);
        }
    }

    /// Stops all threads with Java code but this one.
    pub(super) fn hold_others(&self) {
        let vm = self.vm();
        vm.debug.all.fetch_add(1, SeqCst);
        self.with_all_stopped(|others| {
            others.iter().filter(|e| !vm.debug.is_own(e.tid())).for_each(|e| e.hold());
        });
    }

    /// The caller is this thread, or has stopped it.
    pub(super) fn hold(&self) {
        self.shared.held.count.fetch_add(1, SeqCst);
        self.ask(POLL_DEBUG);
    }

    /// Lets all threads go on that were stopped once.
    pub(super) fn release_all(&self) {
        let debug = &self.vm().debug;
        let _ = debug.all.try_update(SeqCst, SeqCst, |n| n.checked_sub(1));
        self.vm().threads.all().iter().filter(|t| !debug.is_own(t.id)).for_each(|t| release(t));
        debug.wake();
    }

    /// Lets all threads go on, however often they were stopped. For the end of a debugger.
    pub(super) fn release_for_good(&self) {
        let debug = &self.vm().debug;
        debug.all.store(0, SeqCst);
        self.vm().threads.all().iter().for_each(|t| t.held.count.store(0, SeqCst));
        debug.wake();
    }

    /// A thread that starts while all are stopped is stopped too.
    pub(crate) fn begin_held(&self) {
        let count = self.vm().debug.all.load(SeqCst);
        if count > 0 {
            self.shared.held.count.store(count, SeqCst);
            self.ask(POLL_DEBUG);
        }
    }
}

pub(super) fn release(thread: &Shared) {
    // A thread that nobody holds stays free.
    let _ = thread.held.count.try_update(SeqCst, SeqCst, |n| n.checked_sub(1));
}
