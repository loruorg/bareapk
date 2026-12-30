//! The garbage collector: stops the world, marks what can be reached on several cores, and sweeps lines.
//!
//! Marks stay until the next full collection. So an object with a mark is old, and a young collection follows only what is
//! new: it starts at the stacks, the handles and the old objects that got a reference since the last collection. Most new
//! objects die soon, so this gives most of the memory back in a small part of the time.

use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Instant;

use super::heap::{Bits, BlockState};
use super::mark::Marker;
use super::space::BITS_LEN;
use super::sys;
use bareapk_dex::Live;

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

    /// Collects garbage. `seen` is the number of collections that the caller knows of: if there was another one in the
    /// meantime, nothing happens.
    pub(crate) fn collect(&self, env: &Env, extent: Extent, seen: Option<u64>) {
        let world = env.blocking(|| self.threads.world.lock().unwrap_or_else(|e| e.into_inner()));
        if seen.is_some_and(|s| s != self.gc_count()) {
            return;
        }
        let extent = if self.heap().wants_full() { extent.max(Extent::Full) } else { extent };
        let start = Instant::now();
        let mut live = 0;
        let stopped = self.stop_world(Some(env), world);
        sys::with_registers(&mut |sp| {
            env.set_saved_sp(sp);
            live = self.collect_stopped(env, &stopped.others, extent);
        });
        drop(stopped);
        env.ask(crate::thread::POLL_CLEAR);
        let us = start.elapsed().as_micros() as u64;
        let mut stats = self.gc_stats.lock().unwrap_or_else(|e| e.into_inner());
        self.heap().adapt(start.elapsed(), start.duration_since(stats.last.unwrap_or(self.started)));
        stats.full += u64::from(extent != Extent::Young);
        stats.last = Some(start);
        stats.count += 1;
        stats.paused_us += us;
        stats.longest_us = stats.longest_us.max(us);
        stats.live = live;
        drop(stats);
        if self.pending.load(Relaxed) != 0 {
            env.vm().start_daemons();
            self.tasks.wake();
        }
    }

    /// Marks what is alive without the help of an object of the heap. The classes of the image come first in the list, and
    /// their objects are in the image.
    fn mark_roots(&self, m: &mut Marker<'_>, first_class: usize, env: &Env, others: &[&Env]) {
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
        m.scan_thread(env);
        others.iter().for_each(|t| m.scan_thread(t));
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
            heap.forget_marks();
            m.scan_image();
            ahead
        };
        self.mark_roots(&mut m, first_class, env, others);
        self.old_classes.store(self.classes().len(), Relaxed);
        if let Some(seen) = m.code.take() {
            self.free_code(&seen);
        }
        // Starting threads takes longer than marking a small heap.
        let workers = if heap.used() < 8 << 20 { 1 } else { self.gc_workers };
        m.drain_parallel(workers);
        m.clear_dead(&[flag::SOFT, flag::WEAK]);
        m.keep_finalizable();
        m.drain_parallel(workers);
        m.clear_dead(&[flag::SOFT, flag::WEAK, flag::PHANTOM, flag::FINALIZER]);
        m.drain();
        if self.checks_collections.load(Relaxed) {
            self.check_marks(env, others);
        }
        let alive = |r: Ref| heap.marks.get(r.offset()) || heap.state(r.offset()) == BlockState::Immortal;
        self.weaks.update(|r| if alive(r) { r } else { Ref::NULL });
        self.interned.sweep(alive);
        self.monitors.sweep(alive, |r| env.lock_word(r));
        env.bump.reset();
        others.iter().for_each(|t| t.bump.reset());
        heap.sweep(extent != Extent::Young)
    }

    /// For tests: looks at all objects after each collection, and panics if one that code can reach has no mark.
    pub fn check_collections(&self) {
        self.checks_collections.store(true, Relaxed);
    }

    fn check_marks(&self, env: &Env, others: &[&Env]) {
        // Pages that nobody touches cost nothing.
        let mut table = vec![0u64; BITS_LEN as usize / 8];
        let marks = Bits::at(table.as_mut_ptr());
        let mut m = Marker::for_check(self, &marks);
        m.scan_image();
        self.mark_roots(&mut m, self.ahead_classes.load(Relaxed), env, others);
        m.drain();
        self.heap().each_object(|o| {
            let is_marked = self.heap().marks.get(o) || self.heap().state(o) == BlockState::Immortal;
            assert!(
                is_marked || !marks.get(o),
                "a collection has lost a {} at {o:#x}",
                self.class_at(o).name()
            );
        });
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
