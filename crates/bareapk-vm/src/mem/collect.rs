//! The garbage collector: stops the world, marks what can be reached on several cores, and lets the world go on while it
//! sweeps lines.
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

use super::access::InHeap;
use super::check::Place;
use super::heap::{BlockState, Rubbish};
use super::mark::Marker;
use super::sys;
use bareapk_dex::Live;
use bareapk_os::abi::CLOCK_THREAD_CPUTIME_ID;

use crate::class::{Class, Method, flag};
use crate::interp::call::pretty;
use crate::object::Ref;
use crate::{Env, Vm};

/// So much native memory more than an app needs is worth no complete collection.
pub(super) const NATIVE_ROOM: usize = 16 << 20;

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

/// Calls `f` with the lowest address of the stack where the app can have references. What the collector calls lies below it, and
/// has old values of other calls between its own, which would keep dead objects.
fn from_here<R>(f: impl FnOnce(usize) -> R) -> R {
    let (mut f, mut out) = (Some(f), None);
    sys::with_registers(&mut |sp| out = f.take().map(|f| f(sp)));
    out.expect("`with_registers` calls its argument")
}

impl Vm {
    /// The registers that are read after the instruction at `pc`, remembered for the next collection.
    pub(super) fn live_registers(&self, method: &'static Method, pc: u32, called: bool) -> Arc<Live> {
        let mut known = self.live.lock().unwrap_or_else(|e| e.into_inner());
        known
            .entry((method.id, pc, called))
            .or_insert_with(|| {
                // The code was checked before it ran, so there is an answer.
                let live = method.code().expect("bytecode").live_at(pc, called);
                Arc::new(
                    live.unwrap_or_else(|e| {
                        panic!("{} waits at {pc}, called: {called}: {e}", pretty(method))
                    }),
                )
            })
            .clone()
    }

    /// Collects garbage while the app stands still. `seen` is the number of collections that the caller knows of: if there was
    /// another one in the meantime, nothing happens.
    pub(crate) fn collect(&self, env: &Env, extent: Extent, seen: Option<u64>) {
        from_here(|sp| {
            let _turn = self.take_turn(env);
            let is_done = self.collect_in_turn(env, sp, extent, seen);
            if is_done && extent == Extent::Young && self.wants_full() {
                self.ask_for_full(env, sp);
            }
        });
        self.tell_queues(env);
    }

    /// For a thread that got no memory. It asks `alloc` again when it is alone with the heap: a collection of another thread
    /// can have helped, or was the wrong one. None if even a complete collection does not give enough.
    pub(crate) fn make_room(&self, env: &Env, alloc: impl Fn() -> Option<u32>) -> Option<u32> {
        self.recent.forget();
        from_here(|sp| {
            let after = |extents: &[Extent]| {
                let turn = self.take_turn(env);
                let found = alloc().or_else(|| {
                    extents.iter().find_map(|extent| {
                        self.collect_in_turn(env, sp, *extent, None);
                        alloc()
                    })
                });
                drop(turn);
                self.tell_queues(env);
                found
            };
            // Without the turn, because finalizers can need memory too.
            let finalized = || self.finalizers.finish(env).then(|| after(&[Extent::Full])).flatten();
            after(&[Extent::Full]).or_else(finalized).or_else(|| after(&[Extent::WithSoft]))
        })
    }

    /// False if there was another one than the caller knows of.
    fn collect_in_turn(&self, env: &Env, sp: usize, extent: Extent, seen: Option<u64>) -> bool {
        let done = self.pause(env, sp, seen, |others| self.collect_stopped(env, others, extent));
        let Some((rubbish, pause, between)) = done else { return false };
        self.sweep(rubbish);
        self.heap().adapt(pause, between);
        true
    }

    /// Another thread looks at all objects while this one goes on. It gets the turn long before the next collection. But on a busy
    /// computer the system can let it wait, and old objects that died would fill the heap. Then whoever makes the garbage does it.
    fn ask_for_full(&self, env: &Env, sp: usize) {
        if self.heap().has_asked.swap(true, Relaxed) {
            self.collect_beside_in_turn(env, sp, None);
        } else {
            self.heap().activity.ask_for_full();
        }
    }

    /// Looks at all objects while the app goes on, and stops it only twice for a short time.
    ///
    /// The first stop collects new objects. So all others are old, and the marks of this collection go to a second table. An
    /// object that becomes alive again while this thread works is on a stack, or in an object that got a note for the new
    /// reference. The second stop looks there, and at what is new. What dies in between is found next time.
    #[inline(never)]
    pub(crate) fn collect_beside(&self, env: &Env, seen: Option<u64>) {
        from_here(|sp| {
            let _turn = self.take_turn(env);
            self.collect_beside_in_turn(env, sp, seen);
        });
        self.tell_queues(env);
    }

    /// Whether a look at all objects is worth its time now.
    pub(super) fn wants_full(&self) -> bool {
        self.heap().wants_full() || self.native_bytes() > self.native_limit()
    }

    fn collect_beside_in_turn(&self, env: &Env, sp: usize, seen: Option<u64>) {
        let heap = self.heap();
        heap.has_asked.store(false, Relaxed);
        env.blocking(|| heap.forget(heap.next_found()));
        let begin = |others: &[&Env]| {
            let rubbish = self.collect_stopped(env, others, Extent::Young);
            let mut m = Marker::beside(self);
            self.mark_roots(&mut m, self.ahead_classes.load(Relaxed), env, others);
            heap.is_marking.store(true, Relaxed);
            (m, rubbish)
        };
        let Some(((mut m, rubbish), pause, between)) = self.pause(env, sp, seen, begin) else { return };
        self.sweep(rubbish);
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
        let done = self.pause(env, sp, None, |others| {
            heap.is_marking.store(false, Relaxed);
            heap.turn_found();
            let mut m = Marker::new(self, false);
            m.found = found;
            m.scan_noted();
            self.mark_roots(&mut m, self.ahead_classes.load(Relaxed), env, others);
            self.finish(m, env, others, true)
        });
        if let Some((rubbish, ..)) = done {
            self.sweep(rubbish);
        }
    }

    /// Memory outside of the heap that ends with an object, or with the finalizer that waits for it.
    pub(super) fn native_bytes(&self) -> usize {
        self.heap().registered.load(Relaxed) + self.native_objects() * crate::peers::BYTES
    }

    /// How many Rust values belong to Java objects now.
    pub fn native_objects(&self) -> usize {
        self.peers.count()
    }

    /// The same for each type, the largest number first.
    pub fn native_kinds(&self) -> Vec<(&'static str, usize)> {
        self.peers.kinds()
    }

    /// With more native memory than this, it is time for a complete collection. The objects that it belongs to are small, so the
    /// heap alone does not show it, and a collection of new objects never frees one that was alive at the last collection.
    pub(super) fn native_limit(&self) -> usize {
        let now = self.native_bytes();
        let least = self.heap().least_native.fetch_min(now, Relaxed).min(now);
        least + least / 2 + NATIVE_ROOM
    }

    /// After this no thread collects anything. For a maker that changes objects in a way that only the sessions understand which
    /// read its file.
    pub(crate) fn collect_no_more(&self, env: &Env) {
        let _turn = self.take_turn(env);
        self.heap().is_over.store(true, Relaxed);
    }

    /// Waits until no other collection works.
    fn take_turn(&self, env: &Env) -> MutexGuard<'_, ()> {
        env.blocking(|| self.gc_turn.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Does something while all other threads stand still, and tells how long that took, and how long after the last time it
    /// began. None if `seen` is not the number of collections any more, or if there shall be no more. `sp` is the end of the stack
    /// of this thread that counts.
    fn pause<R>(
        &self,
        env: &Env,
        sp: usize,
        seen: Option<u64>,
        work: impl FnOnce(&[&Env]) -> R,
    ) -> Option<(R, Duration, Duration)> {
        let world = env.blocking(|| self.threads.world.lock().unwrap_or_else(|e| e.into_inner()));
        if self.heap().is_over.load(Relaxed) || seen.is_some_and(|s| s != self.gc_count()) {
            return None;
        }
        let (start, busy) = (Instant::now(), self.thread_time());
        // The thread that makes the sound waits too.
        let hurry = self.os().hurry();
        let stopped = self.stop_world(Some(env), world);
        env.set_saved_sp(sp);
        let result = work(&stopped.others);
        // The clock stops before the others go on. On a busy computer this thread can be put aside behind that for long, and that is
        // no pause of the app. A long pause makes the next step of the heap small, see `Heap::adapt`.
        let pause = start.elapsed();
        let us = pause.as_micros() as u64;
        let busy = (self.thread_time() - busy).max(0) as u64 / 1000;
        drop(stopped);
        drop(hurry);
        env.ask(crate::thread::POLL_CLEAR);
        let mut stats = self.gc_stats.lock().unwrap_or_else(|e| e.into_inner());
        let between = start.duration_since(stats.last.unwrap_or(self.started));
        stats.last = Some(start);
        stats.paused_us += us;
        stats.longest_us = stats.longest_us.max(us);
        stats.work_us += busy;
        stats.most_work_us = stats.most_work_us.max(busy);
        Some((result, pause, between))
    }

    /// Processor time of the calling thread in nanoseconds.
    fn thread_time(&self) -> i64 {
        // Each host has this clock.
        self.os().clock_gettime(CLOCK_THREAD_CPUTIME_ID).unwrap_or_default()
    }

    /// Frees the memory of what a collection has left. The caller has the turn, so the next one waits. It counts as a thread
    /// that runs, so whoever stops the world to look at all objects sees none that is half gone.
    fn sweep(&self, rubbish: Rubbish) {
        let is_full = rubbish.full;
        let live = self.heap().sweep(rubbish);
        if is_full {
            // Finalizers run after this, and then it gets less.
            self.heap().least_native.store(self.native_bytes(), Relaxed);
        }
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
    pub(super) fn mark_roots(&self, m: &mut Marker<'_>, first_class: usize, env: &Env, others: &[&Env]) {
        if self.checks_collections.load(Relaxed) {
            m.places = others.iter().map(|t| Place::of(t)).collect();
        }
        for class in &self.classes()[first_class..] {
            m.mark(class.object().offset());
        }
        self.globals.update(|r| {
            m.mark(r.offset());
            r
        });
        if self.maker.is_none() {
            self.recent.keep(Instant::now(), |object| m.mark(object));
        }
        m.mark(self.pending.load(Relaxed));
        if let Some(maker) = &self.maker {
            maker.objects(self).into_iter().for_each(|o| m.mark(o));
        }
        if self.maker.as_ref().is_some_and(|m| m.ignores_stack.load(Relaxed)) {
            env.fresh.clear();
        } else {
            m.scan_thread(env);
        }
        others.iter().for_each(|t| m.scan_thread(t));
    }

    fn collect_stopped(&self, env: &Env, others: &[&Env], extent: Extent) -> Rubbish {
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

    /// Everything after the roots: follows the references, and clears those to dead objects.
    fn finish(&self, mut m: Marker<'_>, env: &Env, others: &[&Env], full: bool) -> Rubbish {
        let heap = self.heap();
        self.old_classes.store(self.classes().len(), Relaxed);
        if self.maker.is_none() {
            self.peers.hold(std::mem::take(&mut m.handles));
        }
        // Dead references go to their queues in the order in which they were found, and an image must be the same each time.
        let workers = if self.maker.is_some() { 1 } else { self.gc_workers };
        m.drain_parallel(workers);
        m.clear_dead(&[flag::SOFT, flag::WEAK]);
        m.keep_finalizable();
        m.drain_parallel(workers);
        m.clear_dead(&[flag::SOFT, flag::WEAK, flag::PHANTOM, flag::FINALIZER]);
        m.drain();
        if self.checks_collections.load(Relaxed) {
            self.check_marks(env, others, &m.places);
        }
        let alive = |r: Ref| heap.is_old(r.offset()) || heap.state(r.offset()) == BlockState::Immortal;
        self.weaks.update(|r| if alive(r) { r } else { Ref::NULL });
        self.interned.sweep(alive);
        self.monitors.sweep(alive, |r| env.lock_word(r));
        env.bump.reset();
        others.iter().for_each(|t| t.bump.reset());
        heap.close(full)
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
        unsafe { u32::load(self.space().at(offset), Relaxed) }
    }

    pub(crate) fn set_word(&self, offset: u32, value: u32) {
        // SAFETY: as above.
        unsafe { u32::store(self.space().at(offset), value, Relaxed) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attached, Options, Registry, natives, plain_os};

    fn start() -> Option<Attached> {
        let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
            eprintln!("skipped: BAREAPK_IMAGE is not set");
            return None;
        };
        let mut registry = Registry::new();
        natives::register(&mut registry);
        let os = plain_os(&image, vec![]).unwrap();
        Some(Vm::start(Options::new(&image, os), registry).unwrap_or_else(|e| panic!("{e}")))
    }

    /// The system can let the thread for complete collections wait for long.
    #[test]
    fn who_makes_garbage_does_a_late_collection() {
        let Some(env) = start() else { return };
        let vm = env.vm().clone();
        let before = vm.gc_stats().full;
        let mut kept = Vec::new();
        for megabytes in 1..=60 {
            let Ok(array) = env.new_array::<i8>(1 << 20) else { panic!("no memory for an array") };
            kept.push(env.global(array));
            // Somebody has asked for it, and that thread has not begun.
            vm.heap().has_asked.store(true, Relaxed);
            vm.collect(&env, Extent::Young, None);
            assert!(!vm.wants_full(), "nobody has looked at {megabytes} MB");
        }
        assert!(vm.gc_stats().full > before);
    }

    #[test]
    fn a_maker_can_end_all_collections() {
        let Some(env) = start() else { return };
        let vm = env.vm().clone();
        env.collect_garbage();
        vm.collect_no_more(&env);
        let before = vm.gc_count();
        env.collect_garbage();
        env.collect_new_garbage();
        assert_eq!(vm.gc_count(), before);
    }

    /// On a busy computer a collection takes longer than the sound that waits for the loudspeaker.
    #[test]
    fn a_thread_goes_on_while_another_one_collects() {
        let Some(env) = start() else { return };
        let vm = env.vm().clone();
        env.round(|| assert!(env.new_array::<i8>(100_000).is_ok()));
        // The turn comes first, so nobody else collects. Then the heap wants a collection.
        let turn = vm.take_turn(&env);
        assert!(vm.heap().since() > 4096);
        while !vm.heap().wants_collection() {
            vm.heap().note_native(4096);
        }
        let other = vm.clone();
        let thread = std::thread::spawn(move || {
            let env = other.attach("sound", true).unwrap();
            for _ in 0..200 {
                env.round(|| assert!(env.new_array::<i8>(1000).is_ok()));
            }
        });
        let end = Instant::now() + Duration::from_secs(20);
        env.blocking(|| {
            while !thread.is_finished() {
                assert!(Instant::now() < end, "it waits for the other thread");
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        drop(turn);
        thread.join().unwrap();
    }
}
