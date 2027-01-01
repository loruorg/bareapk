//! Follows references from the stacks, the classes and the handles to all objects that are alive.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::*};

use super::changed::changed;
use super::check::Place;
use super::heap::{Bits, Found, Heap};
use super::space::{CARD_SHIFT, CODE_END, CODE_RUN, HEAP_LIMIT, HEAP_START};
use crate::class::flag;
use crate::interp::frame::{CALLED, ENTRY, Frame, MACHINE};
use crate::object::{ARRAY_LENGTH, STRING_COUNT, STRING_DATA, array_data, shift_of};
use crate::{Env, Vm};

const CHUNK: usize = 512;

/// Work that threads of the collector hand to each other.
struct Pool {
    chunks: Mutex<Vec<Vec<u32>>>,
    idle: AtomicUsize,
    workers: usize,
}

/// What a marker does besides following references.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    /// Notes used lines, and collects `Reference` objects with a dead referent.
    Collect,
    /// The same beside the running app, for objects that are old. New ones have no marks before the app stops again, so an
    /// object that leads to one gets a note.
    Beside,
    /// Only counts what can be reached, after the references to dead objects are gone.
    Check,
}

pub(super) struct Marker<'a> {
    vm: &'a Vm,
    heap: &'a Heap,
    marks: &'a Bits,
    into: &'a Found,
    purpose: Purpose,
    /// A new object was seen.
    saw_new: bool,
    stack: Vec<u32>,
    /// `Reference` objects whose referent was not marked when they were seen.
    pub found: Vec<u32>,
    /// Offsets of machine code on the stacks, if code is to be freed.
    pub code: Option<Vec<u32>>,
    clear_soft: bool,
    /// Leaves out the stacks of the host.
    skips_hosts: bool,
    /// Where the other threads stood when their stacks were read, for a check.
    pub places: Vec<Place>,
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
    pub fn new(vm: &'a Vm, clear_soft: bool) -> Self {
        let heap = vm.heap();
        let first = heap.ahead_end;
        let into = heap.found();
        Marker {
            vm,
            heap,
            marks: &into.marks,
            into,
            purpose: Purpose::Collect,
            saw_new: false,
            stack: Vec::new(),
            found: Vec::new(),
            code: None,
            clear_soft,
            skips_hosts: false,
            places: Vec::new(),
            first,
        }
    }

    /// One that puts its marks into another table and changes nothing else.
    pub fn for_check(vm: &'a Vm, marks: &'a Bits, skips_hosts: bool) -> Self {
        Marker { marks, purpose: Purpose::Check, skips_hosts, ..Marker::new(vm, false) }
    }

    /// One that works beside the app and fills the other table.
    pub fn beside(vm: &'a Vm) -> Self {
        let into = vm.heap().next_found();
        Marker { marks: &into.marks, into, purpose: Purpose::Beside, ..Marker::new(vm, false) }
    }

    /// The same marker for a helper thread.
    fn helper(&self) -> Marker<'a> {
        Marker {
            marks: self.marks,
            into: self.into,
            purpose: self.purpose,
            ..Marker::new(self.vm, self.clear_soft)
        }
    }

    #[inline(always)]
    pub fn mark(&mut self, o: u32) {
        // Null is in front of all objects.
        if o < self.first {
            return;
        }
        if self.purpose == Purpose::Beside && !self.heap.is_old(o) {
            self.saw_new = true;
            return;
        }
        if self.marks.set(o) {
            self.stack.push(o);
        }
    }

    /// True for an object that nobody has reached so far.
    fn is_dead(&self, o: u32) -> bool {
        o >= self.first && !self.marks.get(o)
    }

    /// Marks what objects of the start image refer to. On a page that this process has not written to, those are other
    /// objects of the image.
    pub fn scan_image(&mut self) {
        let heap = self.heap;
        for large in heap.ahead_large() {
            self.mark(large[0]);
        }
        let (start, len) = (heap.space.at(HEAP_START) as usize, (self.first - HEAP_START) as usize);
        // Pages of a packed piece look as if nobody had written to them. This comes before the question to the system, because
        // a piece can come back at any time, but nothing is packed during a collection.
        let packed = self.vm.packed().into_iter().filter(|(at, _)| (start..start + len).contains(at));
        let mut parts: Vec<_> = packed.collect();
        match changed(start as *const u8, len) {
            Some(pages) => parts.extend(pages.into_iter().map(|page| (start + page.start, page.len()))),
            None => parts = vec![(start, len)],
        }
        for (at, size) in bareapk_mem::joined(parts) {
            let from = HEAP_START + (at - start) as u32;
            heap.each_object_between(from, (from + size as u32).min(self.first), |o| self.scan(o));
        }
    }

    /// Marks what old objects refer to that got a reference since the last collection. Old are those of the image, and those
    /// that have a mark from before. Gives the number of notes.
    pub fn scan_noted(&mut self) -> usize {
        let heap = self.heap;
        let mut count = 0;
        for (from, to) in heap.used_parts() {
            heap.cards.take(from, to, |at| {
                count += 1;
                heap.each_object_between(at, at + (1 << CARD_SHIFT), |o| {
                    if o < self.first || self.marks.get(o) {
                        self.scan(o);
                    }
                });
            });
        }
        count
    }

    fn mark_range(&mut self, start: u32, count: u32) {
        for i in 0..count {
            self.mark(self.vm.word(start + i * 4));
        }
    }

    /// Marks what an object refers to.
    fn scan(&mut self, o: u32) {
        self.saw_new = false;
        self.scan_parts(o);
        if self.saw_new {
            self.heap.cards.note(o);
        }
    }

    fn scan_parts(&mut self, o: u32) {
        let class = self.vm.class_at(o);
        if self.purpose != Purpose::Check && o >= self.first && !self.heap.is_large(o) {
            self.into.mark_lines(o, object_size(self.vm, o));
        }
        if class.flags & (flag::ARRAY | flag::STRING) != 0 {
            if class.flags & flag::ARRAY != 0 && class.letter == b'L' {
                self.mark_range(o + array_data(2), self.vm.word(o + ARRAY_LENGTH));
            }
            return;
        }
        let kind = class.flags & flag::REFERENCE;
        if kind != 0 && self.purpose != Purpose::Check {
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

    pub fn drain(&mut self) {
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

    pub fn drain_parallel(&mut self, workers: usize) {
        /// To start the threads takes about as long as these objects.
        const FEW: usize = 8192;
        for _ in 0..FEW {
            let Some(o) = self.stack.pop() else { return };
            self.scan(o);
        }
        if workers < 2 {
            return self.drain();
        }
        let parts = self.stack.chunks(CHUNK).map(<[u32]>::to_vec).collect();
        self.stack.clear();
        let pool = Pool { chunks: Mutex::new(parts), idle: AtomicUsize::new(0), workers };
        let example = self.helper();
        std::thread::scope(|s| {
            let helpers: Vec<_> = (1..workers)
                .map(|_| {
                    s.spawn(|| {
                        let mut m = example.helper();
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
        let live = (!is_native && !self.vm.debug.is_on())
            .then(|| self.vm.live_registers(method, f.pc_offset(), called));
        let regs = Frame::regs(std::ptr::from_ref(f).cast_mut());
        for i in 0..usize::from(count) {
            if live.as_ref().is_none_or(|l| l.has(i)) {
                // SAFETY: the registers follow the frame.
                self.mark_if_object(unsafe { regs.add(i).read_volatile() });
            }
        }
    }

    /// Looks for references on the stacks of a stopped thread.
    pub fn scan_thread(&mut self, env: &Env) {
        self.scan_records(env);
        if !self.skips_hosts {
            self.scan_host_stack(env);
        }
    }

    /// The part of [`scan_thread`](Self::scan_thread) that knows what is a reference.
    pub fn scan_records(&mut self, env: &Env) {
        self.mark(env.exception.get().offset());
        self.mark(env.peer.get().offset());
        env.each_rooted(|r| self.mark(r.offset()));
        let mut frame = env.frame.get();
        let mut called = false;
        // SAFETY: the thread is stopped, so its activations do not change.
        while let Some(f) = unsafe { frame.as_ref() } {
            self.scan_frame(f, called);
            // Host code between two activations can still need the arguments of the call, for example while it starts a
            // class. Without any, the younger one has its own copies. A native method that machine code calls says nothing
            // about host code, and an activation that waits for machine code has its own mark.
            called = !f.is_anchor() && f.flags.get() & (ENTRY | MACHINE) == 0;
            frame = f.prev;
        }
        self.mark_if_object(env.held.get() as u32);
    }

    /// The other part, which takes each word that looks like one. It has to lie in the object: an old pointer into the free rest of
    /// a block would keep the last object in front of it, for as long as the word is on the stack.
    pub fn scan_host_stack(&mut self, env: &Env) {
        let base = self.vm.space().base() as usize;
        for p in env.native_stack_used().into_iter().flat_map(|(low, high)| (low..high).step_by(8)) {
            // SAFETY: as above, for the stack of the host.
            let word = unsafe { (p as *const u64).read_volatile() };
            for half in [word as u32, (word >> 32) as u32] {
                if (HEAP_START..HEAP_LIMIT).contains(&half)
                    && let Some(o) = self.heap.find_by_half(half)
                    && half - o < object_size(self.vm, o)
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
            if (HEAP_START as usize..HEAP_LIMIT as usize).contains(&inside) {
                let at = inside as u32;
                // A loop can have the end of an array alone, and count up to it. Another object can begin there.
                let holds = |o: &u32| at - o <= object_size(self.vm, *o);
                for o in
                    [at, at - 1].into_iter().filter_map(|place| self.heap.find_object(place)).filter(holds)
                {
                    self.mark(o);
                }
            }
        }
    }

    /// Clears references of the wanted kinds whose object is dead, and puts them on the list for their queues.
    pub fn clear_dead(&mut self, kinds: &[u32]) {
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
    pub fn keep_finalizable(&mut self) {
        let known = self.vm.known();
        for r in std::mem::take(&mut self.found) {
            let referent = self.vm.word(r + known.referent);
            let is_finalizer = self.vm.class_at(r).flags & flag::REFERENCE == flag::FINALIZER;
            if is_finalizer && self.is_dead(referent) {
                self.vm.set_word(r + known.zombie, referent);
                self.vm.set_word(r + known.referent, 0);
                self.vm.finalizers.note_dead();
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
