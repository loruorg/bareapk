//! The garbage collector: stops the world, marks what can be reached on several cores, and sweeps lines.

use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::changed::changed;
use super::heap::{BlockState, Heap};
use super::space::{CODE_END, CODE_RUN, HEAP_LIMIT, HEAP_START};
use super::sys;
use bareapk_dex::Live;

use crate::class::{Class, Method, flag};
use crate::interp::frame::{CALLED, ENTRY, Frame};
use crate::object::{ARRAY_LENGTH, Ref, STRING_COUNT, STRING_DATA, array_data, shift_of};
use crate::{Env, Vm};

/// Facts about the collections of a runtime.
#[derive(Clone, Copy, Debug, Default)]
pub struct GcStats {
    pub count: u64,
    /// Sum of all pauses.
    pub paused_us: u64,
    pub longest_us: u64,
    /// Bytes in use after the last collection.
    pub live: usize,
    /// When the last one started.
    pub(crate) last: Option<Instant>,
}

const CHUNK: usize = 512;

/// Work that threads of the collector hand to each other.
struct Pool {
    chunks: Mutex<Vec<Vec<u32>>>,
    idle: AtomicUsize,
    workers: usize,
}

struct Marker<'a> {
    vm: &'a Vm,
    heap: &'a Heap,
    stack: Vec<u32>,
    /// `Reference` objects whose referent was not marked when they were seen.
    found: Vec<u32>,
    /// Offsets of machine code on the stacks, if code is to be freed.
    code: Option<Vec<u32>>,
    clear_soft: bool,
    /// Small objects of the start image lie in front of this place. They live as long as the runtime.
    first: u32,
}

/// Size of an object in bytes, a multiple of 8.
pub(crate) fn object_size(vm: &Vm, o: u32) -> u32 {
    let class = vm.class_at(o);
    if class.flags & (flag::ARRAY | flag::STRING | flag::CLASS) == 0 {
        return class.object_size;
    }
    let bytes = if class.flags & flag::ARRAY != 0 {
        let shift = shift_of(class.letter);
        array_data(shift) + (vm.word(o + ARRAY_LENGTH) << shift)
    } else if class.flags & flag::STRING != 0 {
        let count = vm.word(o + STRING_COUNT);
        STRING_DATA + ((count >> 1) << (count & 1))
    } else {
        vm.class_of_mirror(o).mirror_size
    };
    bytes.next_multiple_of(8)
}

impl<'a> Marker<'a> {
    fn new(vm: &'a Vm, clear_soft: bool) -> Self {
        let heap = vm.heap();
        let first = heap.ahead_end;
        Marker { vm, heap, stack: Vec::new(), found: Vec::new(), code: None, clear_soft, first }
    }

    #[inline(always)]
    fn mark(&mut self, o: u32) {
        // Null is in front of all objects.
        if o >= self.first && self.heap.marks.set(o) {
            self.stack.push(o);
        }
    }

    /// True for an object that nobody has reached so far.
    fn is_dead(&self, o: u32) -> bool {
        o >= self.first && !self.heap.marks.get(o)
    }

    /// Marks what objects of the start image refer to. On a page that this process has not written to, those are other
    /// objects of the image.
    fn scan_image(&mut self) {
        let heap = self.heap;
        for large in heap.ahead_large() {
            self.mark(large[0]);
        }
        let len = (self.first - HEAP_START) as usize;
        let whole = || std::iter::once(0..len).collect();
        let parts = changed(heap.space.at(HEAP_START), len).unwrap_or_else(whole);
        for part in parts {
            let (from, to) = (HEAP_START + part.start as u32, HEAP_START + part.end as u32);
            heap.each_object_between(from, to, |o| self.scan(o));
        }
    }

    fn mark_range(&mut self, start: u32, count: u32) {
        for i in 0..count {
            self.mark(self.vm.word(start + i * 4));
        }
    }

    /// Marks what an object refers to.
    fn scan(&mut self, o: u32) {
        let class = self.vm.class_at(o);
        if o >= self.first && !self.heap.is_large(o) {
            self.heap.mark_lines(o, object_size(self.vm, o));
        }
        if class.flags & (flag::ARRAY | flag::STRING) != 0 {
            if class.flags & flag::ARRAY != 0 && class.letter == b'L' {
                self.mark_range(o + array_data(2), self.vm.word(o + ARRAY_LENGTH));
            }
            return;
        }
        let kind = class.flags & flag::REFERENCE;
        if kind != 0 {
            let at = self.vm.known().referent;
            let referent = self.vm.word(o + at);
            for (start, count) in class.ref_fields() {
                for i in 0..*count {
                    if start + i * 4 != at {
                        self.mark(self.vm.word(o + start + i * 4));
                    }
                }
            }
            if self.is_dead(referent) {
                if kind == flag::SOFT && !self.clear_soft { self.mark(referent) } else { self.found.push(o) }
            }
            return;
        }
        for (start, count) in class.ref_fields() {
            self.mark_range(o + start, *count);
        }
        if class.flags & flag::CLASS != 0 {
            let (start, count) = self.vm.class_of_mirror(o).static_refs;
            self.mark_range(o + start, count);
        }
    }

    fn drain(&mut self) {
        while let Some(o) = self.stack.pop() {
            self.scan(o);
        }
    }

    /// Marks with several threads until none has work left.
    fn drain_shared(&mut self, pool: &Pool) {
        loop {
            while let Some(o) = self.stack.pop() {
                self.scan(o);
                if self.stack.len() > CHUNK * 2 && pool.idle.load(Relaxed) > 0 {
                    let part = self.stack.drain(..CHUNK).collect();
                    pool.chunks.lock().unwrap_or_else(|e| e.into_inner()).push(part);
                }
            }
            pool.idle.fetch_add(1, SeqCst);
            loop {
                if let Some(part) = pool.chunks.lock().unwrap_or_else(|e| e.into_inner()).pop() {
                    pool.idle.fetch_sub(1, SeqCst);
                    self.stack = part;
                    break;
                }
                // A thread that still works can hand out chunks, so only the last one may stop the others.
                if pool.idle.load(SeqCst) == pool.workers {
                    return;
                }
                std::thread::yield_now();
            }
        }
    }

    fn drain_parallel(&mut self, workers: usize) {
        if workers < 2 {
            return self.drain();
        }
        let parts = self.stack.chunks(CHUNK).map(<[u32]>::to_vec).collect();
        self.stack.clear();
        let pool = Pool { chunks: Mutex::new(parts), idle: AtomicUsize::new(0), workers };
        let (vm, clear_soft) = (self.vm, self.clear_soft);
        std::thread::scope(|s| {
            let helpers: Vec<_> = (1..workers)
                .map(|_| {
                    s.spawn(|| {
                        let mut m = Marker::new(vm, clear_soft);
                        m.drain_shared(&pool);
                        m.found
                    })
                })
                .collect();
            self.drain_shared(&pool);
            for h in helpers {
                // A panic in a helper means damaged memory, and going on would hide it.
                self.found.extend(h.join().expect("a thread of the collector failed"));
            }
        });
    }

    fn mark_if_object(&mut self, word: u32) {
        if self.heap.is_object(word) {
            self.mark(word);
        }
    }

    /// Marks what the registers of an activation refer to. Registers that no code reads any more do not count. `called`
    /// tells that the activation waits for the method that it called.
    fn scan_frame(&mut self, f: &Frame, called: bool) {
        if f.is_anchor() {
            // Its values are on the host's stack, which is searched as a whole.
            return;
        }
        self.mark_if_object(f.lock.get().offset());
        let method = f.method();
        let is_native = method.insns().is_null();
        let count = if is_native { method.ins.into() } else { method.registers.load(Relaxed) };
        let called = called || f.flags.get() & CALLED != 0;
        let live = (!is_native).then(|| self.vm.live_registers(method, f.pc_offset(), called));
        let regs = Frame::regs(std::ptr::from_ref(f).cast_mut());
        for i in 0..usize::from(count) {
            if live.as_ref().is_none_or(|l| l.has(i)) {
                // SAFETY: the registers follow the frame.
                self.mark_if_object(unsafe { regs.add(i).read_volatile() });
            }
        }
    }

    /// Looks for references on the stacks of a stopped thread.
    fn scan_thread(&mut self, env: &Env) {
        self.mark(env.exception.get().offset());
        self.mark(env.peer.get().offset());
        env.each_rooted(|r| self.mark(r.offset()));
        let mut frame = env.frame.get();
        let mut called = false;
        // SAFETY: the thread is stopped, so its activations do not change.
        while let Some(f) = unsafe { frame.as_ref() } {
            self.scan_frame(f, called);
            // Host code between two activations can still need the arguments of the call, for example while it starts a
            // class. Without any, the younger one has its own copies.
            called = !f.is_anchor() && f.flags.get() & ENTRY == 0;
            frame = f.prev;
        }
        self.mark_if_object(env.held.get() as u32);
        let base = self.vm.space().base() as usize;
        for p in env.native_stack_used().into_iter().flat_map(|(low, high)| (low..high).step_by(8)) {
            // SAFETY: as above, for the stack of the host.
            let word = unsafe { (p as *const u64).read_volatile() };
            for half in [word as u32, (word >> 32) as u32] {
                if (HEAP_START..HEAP_LIMIT).contains(&half)
                    && let Some(o) = self.heap.find_object(half)
                {
                    self.mark(o);
                }
            }
            // The compiler can keep an address in place of a reference.
            let inside = (word as usize).wrapping_sub(base);
            if let Some(code) = &mut self.code
                && (CODE_RUN as usize..CODE_END as usize).contains(&inside)
            {
                code.push(inside as u32);
            }
            if (HEAP_START as usize..HEAP_LIMIT as usize).contains(&inside)
                && let Some(o) = self.heap.find_object(inside as u32)
            {
                self.mark(o);
            }
        }
    }

    /// Clears references of the wanted kinds whose object is dead, and puts them on the list for their queues.
    fn clear_dead(&mut self, kinds: &[u32]) {
        let known = self.vm.known();
        let mut found = std::mem::take(&mut self.found);
        found.retain(|r| {
            if !kinds.contains(&(self.vm.class_at(*r).flags & flag::REFERENCE)) {
                return true;
            }
            let referent = self.vm.word(*r + known.referent);
            if self.is_dead(referent) {
                self.vm.set_word(*r + known.referent, 0);
                self.enqueue(*r);
            }
            false
        });
        self.found.append(&mut found);
    }

    /// Objects with a finalizer live on until it has run.
    fn keep_finalizable(&mut self) {
        let known = self.vm.known();
        for r in std::mem::take(&mut self.found) {
            let referent = self.vm.word(r + known.referent);
            let is_finalizer = self.vm.class_at(r).flags & flag::REFERENCE == flag::FINALIZER;
            if is_finalizer && self.is_dead(referent) {
                self.vm.set_word(r + known.zombie, referent);
                self.vm.set_word(r + known.referent, 0);
                self.enqueue(r);
                self.mark(referent);
            } else if !is_finalizer {
                self.found.push(r);
            }
        }
    }

    /// Adds a reference to the ring that `ReferenceQueue.add` takes.
    fn enqueue(&self, r: u32) {
        let next = self.vm.known().pending_next;
        if self.vm.word(r + next) != 0 {
            return;
        }
        let head = self.vm.pending.load(Relaxed);
        if head == 0 {
            self.vm.set_word(r + next, r);
            self.vm.pending.store(r, Relaxed);
        } else {
            self.vm.set_word(r + next, self.vm.word(head + next));
            self.vm.set_word(head + next, r);
        }
    }
}

impl Vm {
    /// The registers that are read after the instruction at `pc`, remembered for the next collection.
    fn live_registers(&self, method: &'static Method, pc: u32, called: bool) -> Arc<Live> {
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
    pub(crate) fn collect(&self, env: &Env, clear_soft: bool, seen: Option<u64>) {
        let world = env.blocking(|| self.threads.world.lock().unwrap_or_else(|e| e.into_inner()));
        if seen.is_some_and(|s| s != self.gc_count()) {
            return;
        }
        let start = Instant::now();
        let mut live = 0;
        let stopped = self.stop_world(Some(env), world);
        sys::with_registers(&mut |sp| {
            env.set_saved_sp(sp);
            live = self.collect_stopped(env, &stopped.others, clear_soft);
        });
        drop(stopped);
        env.ask(crate::thread::POLL_CLEAR);
        let us = start.elapsed().as_micros() as u64;
        let mut stats = self.gc_stats.lock().unwrap_or_else(|e| e.into_inner());
        self.heap().adapt(start.elapsed(), start.duration_since(stats.last.unwrap_or(self.started)));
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

    fn collect_stopped(&self, env: &Env, others: &[&Env], clear_soft: bool) -> usize {
        let heap = self.heap();
        heap.begin_marking();
        let mut m = Marker::new(self, clear_soft);
        m.code = self.frees_code().then(Vec::new);
        // The classes of the image come first in the list, and their objects are in the image.
        for class in &self.classes()[self.ahead_classes.load(Relaxed)..] {
            m.mark(class.object().offset());
        }
        m.scan_image();
        self.globals.update(|r| {
            m.mark(r.offset());
            r
        });
        m.mark(self.pending.load(Relaxed));
        if let Some(maker) = &self.maker {
            maker.objects(self).into_iter().for_each(|o| m.mark(o));
        }
        if !self.maker.as_ref().is_some_and(|m| m.ignores_stack.load(Relaxed)) {
            m.scan_thread(env);
        }
        others.iter().for_each(|t| m.scan_thread(t));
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
        let alive = |r: Ref| heap.marks.get(r.offset()) || heap.state(r.offset()) == BlockState::Immortal;
        self.weaks.update(|r| if alive(r) { r } else { Ref::NULL });
        self.interned.sweep(alive);
        self.monitors.sweep(alive, |r| env.lock_word(r));
        env.bump.reset();
        others.iter().for_each(|t| t.bump.reset());
        heap.sweep()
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
