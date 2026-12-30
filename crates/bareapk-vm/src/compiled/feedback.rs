//! What machine code has seen while it ran, so that better code can follow.
//!
//! The first code of a method counts its calls and the rounds of its loops, if it has calls whose target depends on the
//! object. Each such call notes the classes of its objects. When the count is full for the first time, the notes are thrown
//! away, because a program does other things while it starts. When it is full again, the compiler decides if the method has
//! run long enough to be worth more work. If so, it makes better code out of the notes, and an activation that is in a loop
//! goes on in that code. Else the count starts again.

use std::sync::atomic::{AtomicU64, Ordering::*};

use super::Unit;
use crate::class::{Class, Kind, Method};
use crate::{Env, Vm};

/// Words of 64 bits in which a call notes classes, in their low halves. Bits of the number of the class choose the word.
pub const SEEN: u32 = 4;

/// The site of a call from old code to the better code of the same activation. Stack traces show only the latter.
pub const HANDED_OVER: u32 = super::INLINED - 1;

/// A call that notes the classes of its objects.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Probe {
    pub site: u32,
    /// Where its words are.
    pub cells: u32,
}

/// Methods with a position in each, the outermost first. It names a call in the same way in old and in better code.
pub type Path = Vec<(u32, u32)>;

/// A call, and the classes of its objects.
pub type Seen = (Path, Vec<&'static Class>);

/// The high half of the word with the count: how often it was full, until the compiler has the notes.
mod phase {
    /// The first count. Its notes do not matter.
    pub const START: u64 = 0;
    pub const DONE: u64 = 1 << 20;
}

/// The sign of the word: the method has other code, and calls that still come here go on there.
const PASSED_ON: u64 = 1 << 63;

impl Vm {
    fn cell(&self, at: u32) -> &AtomicU64 {
        // SAFETY: units have the offsets of words that stay as long as the runtime, and all access to them is atomic.
        unsafe { &*self.space().at(at).cast::<AtomicU64>() }
    }

    /// The class with a number that machine code or a file with code has written down.
    pub(super) fn class_at_number(&self, id: u32) -> &'static Class {
        // SAFETY: both only have numbers of classes, and classes live as long as the runtime.
        unsafe { &*self.space().at(id).cast::<Class>() }
    }

    fn probes(&self, unit: &Unit) -> &'static [Probe] {
        let count = unit.probes_count.load(Relaxed) as usize;
        if count == 0 {
            return &[];
        }
        // SAFETY: the table lies behind the code as long as the code is there.
        unsafe { std::slice::from_raw_parts(self.space().at(unit.probes.load(Relaxed)).cast(), count) }
    }

    /// Lets calls of old code go on in what the method has now, if the old code counts.
    pub(super) fn pass_on(&self, old: &Unit) {
        let counter = old.counter.load(Relaxed);
        if counter != 0 {
            self.cell(counter).fetch_or(PASSED_ON, Release);
        }
    }

    /// Lets code count from the start, because it is the code of its method again.
    pub(super) fn look_again(&self, unit: &Unit) {
        let counter = unit.counter.load(Relaxed);
        if counter != 0 {
            self.cell(counter).store(0, Release);
        }
    }

    /// The code of a method if it stays, so that a direct call is right.
    pub fn final_code(&self, method: &Method) -> Option<u32> {
        let unit = self.unit_at(method.unit.load(Acquire))?;
        method.machine_code().filter(|at| *at == unit.entry.load(Relaxed) && unit.counter.load(Relaxed) == 0)
    }

    /// The classes that each call of a unit has noted.
    pub fn seen(&self, unit: &Unit) -> Vec<Seen> {
        let base = self.space().base();
        let path = |mut site: u32| {
            let mut path = Vec::new();
            loop {
                let ((method, pc), caller) = unit.place(base, site);
                path.push((method.id, pc));
                match caller {
                    Some(outer) => site = outer,
                    None => break,
                }
            }
            path.reverse();
            path
        };
        let classes = |cells: u32| {
            let mut found: Vec<u32> =
                (0..SEEN).map(|n| self.cell(cells + n * 8).load(Relaxed) as u32).collect();
            found.sort_unstable();
            found.dedup();
            found.retain(|id| *id != 0);
            found.into_iter().map(|id| self.class_at_number(id)).collect()
        };
        self.probes(unit).iter().map(|p| (path(p.site), classes(p.cells))).collect()
    }

    /// The method that objects of a class have for a virtual method or a method of an interface, if it can run.
    pub fn implementation(&self, class: &'static Class, method: &'static Method) -> Option<&'static Method> {
        // Code that never runs can have a call on an object of any class.
        let found = class.is_subclass_of(method.class()).then(|| class.select(method))?;
        [Kind::Bytecode, Kind::Compiled, Kind::Native]
            .iter()
            .any(|k| *k as u8 == found.kind())
            .then_some(found)
    }
}

impl Env {
    /// The count of a unit is full. `loop_at` is the position of the loop that counted, or `u32::MAX`. The result is the
    /// address of better code for the rest of the activation from that loop on, or zero.
    pub(crate) fn count_is_full(&self, loop_at: u32) -> u64 {
        let vm = self.vm();
        if vm.has_too_much_code() {
            self.collect_new_garbage();
        }
        let Some((unit, _)) = self.calling_unit() else { return 0 };
        let count = vm.cell(unit.counter.load(Relaxed));
        let passed_on = count.load(Relaxed) & PASSED_ON;
        let phase = (count.load(Relaxed) & !PASSED_ON) >> 32;
        let Some(compiler) = vm.compiler.get() else { return 0 };
        let is_enough = phase != phase::START && compiler.is_enough(unit, phase as u32);
        let next = if is_enough { phase::DONE } else { (phase + 1).min(phase::DONE) };
        // Several threads can come here at once. One of them goes on.
        if (count.swap(next << 32 | passed_on, Relaxed) & !PASSED_ON) >> 32 != phase {
            return 0;
        }
        let method = vm.method_at(unit.method);
        let at = Some(loop_at).filter(|at| *at != u32::MAX);
        match phase {
            phase::START => {
                let cells = vm.probes(unit).iter().flat_map(|p| (0..SEEN).map(move |n| p.cells + n * 8));
                cells.for_each(|c| vm.cell(c).store(0, Relaxed));
            }
            phase::DONE => {
                let loops = vm.loops.lock().unwrap_or_else(|e| e.into_inner());
                let better = at.and_then(|at| loops.get(&(method.id, at)).copied().flatten());
                // Code that counts itself is not better.
                if let Some(better) = better.filter(|b| b.counter.load(Relaxed) == 0) {
                    return self.at(better.entry.load(Relaxed)) as u64;
                }
            }
            _ if is_enough => compiler.improve(self, method, unit, at),
            _ => {}
        }
        0
    }
}
