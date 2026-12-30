//! Code of an app's file that waits for classes.
//!
//! The code of a method names classes of the app by their places. A session links or connects them one after the other, when
//! the app first uses them, and sometimes it cannot use the class at such a place. So a method runs its code only when all
//! classes that the code names are there.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};

use super::Unit;
use super::ahead::Part;
use crate::Vm;
use crate::class::{Kind, Method};
use crate::hash::Map;

#[derive(Default)]
pub(crate) struct Kept {
    /// Nobody waits, which is so in all sessions without such a file.
    is_used: AtomicBool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// How many classes a unit still waits for, by its number.
    missing: Map<u32, u32>,
    /// The units that wait for a class.
    waits: Map<u32, Vec<u32>>,
    /// Units that could run, by their methods. Nobody has called these yet, so their bytecode was not checked.
    ready: Map<u32, u32>,
}

impl Vm {
    /// Lets the methods of the app's file use their code as soon as the classes that it names are there. `is_there` tells
    /// which ones are.
    pub(super) fn wait_for_classes(
        &self,
        units: impl Iterator<Item = &'static Unit>,
        is_there: impl Fn(u32) -> bool,
    ) {
        let mut state = self.kept.state.lock().unwrap_or_else(|e| e.into_inner());
        self.kept.is_used.store(true, Release);
        for unit in units.filter(|u| u.size.load(Relaxed) != 0) {
            let number = unit.number(self);
            let missing: Vec<u32> = self.names_of(unit).iter().copied().filter(|id| !is_there(*id)).collect();
            if missing.is_empty() {
                self.use_kept(&mut state, unit);
                continue;
            }
            state.missing.insert(number, missing.len() as u32);
            missing.into_iter().for_each(|id| state.waits.entry(id).or_default().push(number));
        }
    }

    /// A class of the app is linked or connected, by its number. The caller does this before anybody else can use the class.
    pub(crate) fn note_class(&self, id: u32) {
        if !self.kept.is_used.load(Acquire) {
            return;
        }
        let mut state = self.kept.state.lock().unwrap_or_else(|e| e.into_inner());
        for number in state.waits.remove(&id).unwrap_or_default() {
            let left = state.missing.get_mut(&number).map(|n| {
                *n -= 1;
                *n
            });
            if left == Some(0) {
                state.missing.remove(&number);
                self.unit_at(number).into_iter().for_each(|unit| self.use_kept(&mut state, unit));
            }
        }
    }

    /// The bytecode of a method was checked, so it can run now.
    pub(crate) fn note_prepared(&self, method: &'static Method) {
        if !self.kept.is_used.load(Acquire) {
            return;
        }
        let mut state = self.kept.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(unit) = state.ready.remove(&method.id).and_then(|number| self.unit_at(number)) {
            self.use_kept(&mut state, unit);
        }
    }

    fn use_kept(&self, state: &mut State, unit: &Unit) {
        let method = self.method_at(unit.method);
        let kind = method.kind();
        if kind == Kind::Slow as u8 {
            state.ready.insert(method.id, unit.number(self));
        } else if kind == Kind::Bytecode as u8 {
            self.enter(method, unit);
        } else if let Some(old) = self.unit_at(method.unit.load(Acquire))
            && Part::Platform.has(old.entry.load(Relaxed))
        {
            // The code was made for this app, so it is better than that for all.
            self.enter(method, unit);
            self.pass_on(old);
        }
    }

    fn names_of(&self, unit: &Unit) -> &'static [u32] {
        let count = unit.names_count.load(Relaxed) as usize;
        if count == 0 {
            return &[];
        }
        // SAFETY: the table is a part of the file with the unit, which stays mapped.
        unsafe { std::slice::from_raw_parts(self.space().at(unit.names.load(Relaxed)).cast(), count) }
    }
}
