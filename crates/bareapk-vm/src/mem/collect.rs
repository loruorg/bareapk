//! The garbage collector: stops the world, marks what can be reached on several cores, and sweeps lines.
//!
//! Marks stay until the next full collection. So an object with a mark is old, and a young collection follows only what is
//! new: it starts at the stacks, the handles and the old objects that got a reference since the last collection. Most new
//! objects die soon, so this gives most of the memory back in a small part of the time.
//!
//! When old objects have grown, a thread looks at all of them while the app goes on, see [`Vm::collect_beside`]. With the app
//! stopped that only happens when there is no memory left.

use std::sync::atomic::Ordering::*;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

use super::heap::{Bits, BlockState};
use super::mark::Marker;
use super::space::BITS_LEN;
use super::sys;
use bareapk_dex::Live;
use bareapk_os::abi::CLOCK_THREAD_CPUTIME_ID;

use crate::class::{Class, Method, flag};
use crate::object::Ref;
use crate::{Env, Vm};

/// How much a collection looks at.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Extent {
    /// Only what is new since the last one.
    Young,
    /// All objects.
    Full,
    /// All objects, and those that only a `SoftReference` keeps go too.
    WithSoft,
}

/// Facts about the collections of a runtime.
#[derive(Clone, Copy, Debug, Default)]
pub struct GcStats {
    pub count: u64,
    /// Those that looked at all objects.
    pub full: u64,
    /// Sum of all pauses.
    pub paused_us: u64,
    pub longest_us: u64,
    /// Processor time that the collector needed in all pauses, and in the longest one. A busy computer makes a pause longer
    /// than this.
    pub work_us: u64,
    pub most_work_us: u64,
    /// Bytes in use after the last collection.
    pub live: usize,
    /// When the last one started.
    pub(crate) last: Option<Instant>,
}

impl Vm {
    /// The registers that are read after the instruction at `pc`, remembered for the next collection.
    pub(super) fn live_registers(&self, method: &'static Method, pc: u32, called: bool) -> Arc<Live> {
        let mut known = self.live.lock().unwrap_or_else(|e| e.into_inner());
        known
            .entry((method.id, pc, called))
            .or_insert_with(|| {
                let live = method.code().and_then(|c| c.live_at(pc, called).ok());
                // The code was checked before it ran, so there is an answer.
                Arc::new(live.expect("checked code can be decoded"))
            })
            .clone()
    }

    /// Collects garbage while the app stands still. `seen` is the number of collections that the caller knows of: if there was
    /// another one in the meantime, nothing happens.
    pub(crate) fn collect(&self, env: &Env, extent: Extent, seen: Option<u64>) {
        let _turn = self.take_turn(env);
        let extent = if self.heap().is_nearly_full() { extent.max(Extent::Full) } else { extent };
        let done = self.pause(env, seen, |others| {
            let live = self.collect_stopped(env, others, extent);
            self.note_live(live, extent != Extent::Young);
        });
        let Some((_, pause, between)) = done else { return };
        self.heap().adapt(pause, between);
        if extent == Extent::Young && self.heap().wants_full() {
            self.heap().activity.ask_for_full();
        }
        self.tell_queues(env);
    }

    /// Looks at all objects while the app goes on, and stops it only twice for a short time.
    ///
    /// The first stop collects new objects. So all others are old, and the marks of this collection go to a second table. An
    /// object that becomes alive again while this thread works is on a stack, or in an object that got a note for the new
    /// reference. The second stop looks there, and at what is new. What dies in between is found next time.
    pub(crate) fn collect_beside(&self, env: &Env, seen: Option<u64>) {
        let _turn = self.take_turn(env);
        let heap = self.heap();
        env.blocking(|| heap.forget(heap.next_found()));
        let begin = |others: &[&Env]| {
            let live = self.collect_stopped(env, others, Extent::Young);
            self.note_live(live, false);
            let mut m = Marker::beside(self);
            self.mark_roots(&mut m, self.ahead_classes.load(Relaxed), env, others);
            heap.is_marking.store(true, Relaxed);
            m
        };
        let Some((mut m, pause, between)) = self.pause(env, seen, begin) else { return };
        heap.adapt(pause, between);
        env.blocking(|| {
            /// Notes that take little of the time that the second stop has.
            const FEW: usize = 64;
            const ROUNDS: usize = 4;
            m.scan_image();
            m.drain();
            for _ in 0..ROUNDS {
                let count = m.scan_noted();
                m.drain();
                if count < FEW {
                    break;
                }
            }
        });
        let found = std::mem::take(&mut m.found);
        self.pause(env, None, |others| {
            heap.is_marking.store(false, Relaxed);
            heap.turn_found();
            let mut m = Marker::new(self, false);
            m.found = found;
            m.scan_noted();
            self.mark_roots(&mut m, self.ahead_classes.load(Relaxed), env, others);
            let live = self.finish(m, env, others, true);
            self.note_live(live, true);
        });
        self.tell_queues(env);
    }

    /// Waits until no other collection works.
    fn take_turn(&self, env: &Env) -> MutexGuard<'_, ()> {
        env.blocking(|| self.gc_turn.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Does something while all other threads stand still, and tells how long that took, and how long after the last time it
    /// began. None if `seen` is not the number of collections any more.
    fn pause<R>(
        &self,
        env: &Env,
        seen: Option<u64>,
        work: impl FnOnce(&[&Env]) -> R,
    ) -> Option<(R, Duration, Duration)> {
        let world = env.blocking(|| self.threads.world.lock().unwrap_or_else(|e| e.into_inner()));
        if seen.is_some_and(|s| s != self.gc_count()) {
            return None;
        }
        let (start, busy) = (Instant::now(), self.thread_time());
        let stopped = self.stop_world(Some(env), world);
        let (mut work, mut result) = (Some(work), None);
        sys::with_registers(&mut |sp| {
            env.set_saved_sp(sp);
            result = work.take().map(|work| work(&stopped.others));
        });
        drop(stopped);
        env.ask(crate::thread::POLL_CLEAR);
        let pause = start.elapsed();
        let us = pause.as_micros() as u64;
        let busy = (self.thread_time() - busy).max(0) as u64 / 1000;
        let mut stats = self.gc_stats.lock().unwrap_or_else(|e| e.into_inner());
        let between = start.duration_since(stats.last.unwrap_or(self.started));
        stats.last = Some(start);
        stats.paused_us += us;
        stats.longest_us = stats.longest_us.max(us);
        stats.work_us += busy;
        stats.most_work_us = stats.most_work_us.max(busy);
        result.map(|r| (r, pause, between))
    }

    /// Processor time of the calling thread in nanoseconds.
    fn thread_time(&self) -> i64 {
        // Each host has this clock.
        self.os().clock_gettime(CLOCK_THREAD_CPUTIME_ID).unwrap_or_default()
    }

    fn note_live(&self, live: usize, is_full: bool) {
        let mut stats = self.gc_stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.count += 1;
        stats.full += u64::from(is_full);
        stats.live = live;
    }

    /// Wakes the thread for references whose object is gone.
    fn tell_queues(&self, env: &Env) {
        if self.pending.load(Relaxed) != 0 {
            env.vm().start_daemons();
            self.tasks.wake();
        }
    }

    /// Marks what is alive without the help of an object of the heap. The classes of the image come first in the list, and
    /// their objects are in the image.
    fn mark_roots(&self, m: &mut Marker<'_>, first_class: usize, env: &Env, others: &[&Env]) {
        self.mark_shared_roots(m, first_class);
        m.from_threads = self.checks_collections.load(Relaxed).then(Vec::new);
        if !self.maker.as_ref().is_some_and(|m| m.ignores_stack.load(Relaxed)) {
            m.scan_thread(env);
        }
        others.iter().for_each(|t| m.scan_thread(t));
    }

    /// The same without what only the threads know.
    fn mark_shared_roots(&self, m: &mut Marker<'_>, first_class: usize) {
        for class in &self.classes()[first_class..] {
            m.mark(class.object().offset());
        }
        self.globals.update(|r| {
            m.mark(r.offset());
            r
        });
        m.mark(self.pending.load(Relaxed));
        if let Some(maker) = &self.maker {
            maker.objects(self).into_iter().for_each(|o| m.mark(o));
        }
    }

    fn collect_stopped(&self, env: &Env, others: &[&Env], extent: Extent) -> usize {
        let heap = self.heap();
        let mut m = Marker::new(self, extent == Extent::WithSoft);
        m.code = self.frees_code().then(Vec::new);
        let ahead = self.ahead_classes.load(Relaxed);
        let first_class = if extent == Extent::Young {
            m.scan_noted();
            self.old_classes.load(Relaxed).max(ahead)
        } else {
            heap.forget(heap.found());
            heap.used_parts().into_iter().for_each(|(from, to)| heap.cards.clear(from, to));
            m.scan_image();
            ahead
        };
        self.mark_roots(&mut m, first_class, env, others);
        if let Some(seen) = m.code.take() {
            self.free_code(&seen);
        }
        self.finish(m, env, others, extent != Extent::Young)
    }

    /// Everything after the roots: follows the references, clears those to dead objects, and frees the memory.
    fn finish(&self, mut m: Marker<'_>, env: &Env, others: &[&Env], full: bool) -> usize {
        let heap = self.heap();
        self.old_classes.store(self.classes().len(), Relaxed);
        // Starting threads takes longer than marking a small heap.
        let workers = if heap.used() < 8 << 20 { 1 } else { self.gc_workers };
        m.drain_parallel(workers);
        m.clear_dead(&[flag::SOFT, flag::WEAK]);
        m.keep_finalizable();
        m.drain_parallel(workers);
        m.clear_dead(&[flag::SOFT, flag::WEAK, flag::PHANTOM, flag::FINALIZER]);
        m.drain();
        if self.checks_collections.load(Relaxed) {
            self.check_marks(&m.from_threads.take().unwrap_or_default());
        }
        let alive = |r: Ref| heap.is_old(r.offset()) || heap.state(r.offset()) == BlockState::Immortal;
        self.weaks.update(|r| if alive(r) { r } else { Ref::NULL });
        self.interned.sweep(alive);
        self.monitors.sweep(alive, |r| env.lock_word(r));
        env.bump.reset();
        others.iter().for_each(|t| t.bump.reset());
        heap.sweep(full)
    }

    /// For tests: looks at all objects after each collection, and panics if one that code can reach has no mark.
    pub fn check_collections(&self) {
        self.checks_collections.store(true, Relaxed);
    }

    /// `from_threads` are the objects that the collection has found on the stacks. Nobody can look there a second time: a
    /// thread that comes back from the system writes the answer into its stack, also while the world stands still, and old
    /// or random bytes in it can look like a reference to a dead object.
    fn check_marks(&self, from_threads: &[u32]) {
        // Pages that nobody touches cost nothing.
        let mut table = vec![0u64; BITS_LEN as usize / 8];
        let marks = Bits::at(table.as_mut_ptr());
        let mut m = Marker::for_check(self, &marks);
        m.scan_image();
        self.mark_shared_roots(&mut m, self.ahead_classes.load(Relaxed));
        from_threads.iter().for_each(|o| m.mark(*o));
        m.drain();
        let mut lost = Vec::new();
        self.heap().each_object(|o| {
            let is_marked = self.heap().is_old(o) || self.heap().state(o) == BlockState::Immortal;
            if !is_marked && marks.get(o) {
                lost.push(o);
            }
        });
        if !lost.is_empty() {
            let all: Vec<String> =
                lost.iter().take(5).map(|o| self.describe_lost(*o, &marks, from_threads)).collect();
            panic!("a collection has lost {}: {}", lost.len(), all.join("; "));
        }
    }

    /// Who leads to an object that a collection has lost.
    fn describe_lost(&self, o: u32, marks: &Bits, from_threads: &[u32]) -> String {
        let mut table = vec![0u64; BITS_LEN as usize / 8];
        let own = Bits::at(table.as_mut_ptr());
        let mut m = Marker::for_check(self, &own);
        let mut ways = Vec::new();
        if from_threads.contains(&o) {
            ways.push("a thread".to_owned());
        }
        self.heap().each_object(|p| {
            if marks.get(p) && m.leads_to(o, |m| m.scan_one(p)) {
                let age = if self.heap().is_old(p) { "a marked" } else { "a lost" };
                ways.push(format!("{age} {} at {p:#x}", self.class_at(p).name()));
            }
        });
        format!("a {} at {o:#x}, from {}", self.class_at(o).name(), ways.join(" and "))
    }

    pub(crate) fn gc_count(&self) -> u64 {
        self.gc_stats.lock().unwrap_or_else(|e| e.into_inner()).count
    }

    /// Facts about the collections so far.
    pub fn gc_stats(&self) -> GcStats {
        *self.gc_stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The class of the object at an offset.
    #[inline(always)]
    pub(crate) fn class_at(&self, o: u32) -> &'static Class {
        // SAFETY: each object starts with the offset of its class.
        unsafe { &*self.space().at(self.word(o)).cast::<Class>() }
    }

    pub(crate) fn class_of_mirror(&self, o: u32) -> &'static Class {
        // SAFETY: the word in front of the static fields is the offset of the class.
        unsafe { &*self.space().at(self.word(o + self.static_base() - 4)).cast::<Class>() }
    }

    #[inline(always)]
    pub(crate) fn word(&self, offset: u32) -> u32 {
        // SAFETY: the callers pass places inside of objects.
        unsafe { std::sync::atomic::AtomicU32::from_ptr(self.space().at(offset).cast()) }.load(Relaxed)
    }

    pub(crate) fn set_word(&self, offset: u32, value: u32) {
        // SAFETY: as above.
        unsafe { std::sync::atomic::AtomicU32::from_ptr(self.space().at(offset).cast()) }
            .store(value, Relaxed);
    }
}
