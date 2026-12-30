//! A limit for the machine code of a process.
//!
//! When there is more, the next collection frees all code in which no thread stands. It has stopped the threads and looks at
//! their stacks anyway. The methods run in code of the platform's file or in the interpreter again, and those that are still
//! hot soon get new code. So nobody has to count how often code runs.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard};

use super::{Link, LinkTarget, MachineCode, Unit};
use crate::Vm;
use crate::class::Kind;
use crate::hash::Map;
use crate::mem::space::{CODE_RUN, LEAVE};

/// More than an app needs that computes a lot, and little for one that does not stop to make code.
const LIMIT: usize = 12 << 20;

/// The places of direct calls, by the code that they reach.
pub(super) type Links = Map<u32, Vec<u32>>;

pub(crate) struct Evictions {
    limit: AtomicUsize,
    is_due: AtomicBool,
    /// Changes when code goes away. Code that was made before can have calls of it.
    epoch: AtomicU32,
    /// Whoever adds or removes code has the lock.
    links: Mutex<Links>,
}

impl Default for Evictions {
    fn default() -> Evictions {
        let links = Mutex::default();
        Evictions { limit: LIMIT.into(), is_due: false.into(), epoch: 0.into(), links }
    }
}

impl Unit {
    /// Bytes of the code and the tables behind it.
    fn total(&self) -> usize {
        let table = self.probes_count.load(Relaxed) as usize * size_of::<super::Probe>();
        (self.probes.load(Relaxed) - self.entry.load(Relaxed)) as usize + table
    }
}

impl Vm {
    /// Sets how many bytes of machine code the process has at most, after the next collection.
    pub fn limit_code(&self, bytes: usize) {
        self.evictions.limit.store(bytes, Relaxed);
    }

    /// A number for the code that exists now, for [`MachineCode::epoch`](super::MachineCode::epoch).
    pub fn code_epoch(&self) -> u32 {
        self.evictions.epoch.load(Acquire)
    }

    /// True once after the code has passed the limit. The caller starts a collection.
    pub(crate) fn has_too_much_code(&self) -> bool {
        self.evictions.is_due.load(Relaxed) && self.evictions.is_due.swap(false, Relaxed)
    }

    /// The direct calls, for one who adds code. While the caller has them, no code goes away. An error if some has gone away
    /// since the calls of the new code were chosen.
    pub(super) fn links_for(&self, code: &MachineCode) -> std::io::Result<MutexGuard<'_, Links>> {
        let links = self.evictions.links.lock().unwrap_or_else(|e| e.into_inner());
        let is_chosen = |l: &Link| matches!(l.target, LinkTarget::Code(to) if to >= CODE_RUN);
        if code.epoch != self.code_epoch() && code.links.iter().any(is_chosen) {
            return Err(std::io::Error::other("code that it calls has gone away"));
        }
        Ok(links)
    }

    /// Notes if there is too much code.
    pub(super) fn check_code_limit(&self) {
        if self.frees_code() {
            self.evictions.is_due.store(true, Relaxed);
        }
    }

    /// True if the next collection should free code.
    pub(crate) fn frees_code(&self) -> bool {
        self.code_memory.used() > self.evictions.limit.load(Relaxed)
    }

    /// Frees the code in which none of the offsets `seen` lies. All other threads must be stopped, and `seen` must have what is
    /// on their stacks.
    pub(crate) fn free_code(&self, seen: &[u32]) {
        let mut links = self.evictions.links.lock().unwrap_or_else(|e| e.into_inner());
        let mut units = self.units.write().unwrap_or_else(|e| e.into_inner());
        let busy: HashSet<u32> =
            seen.iter().filter_map(|at| units.range(..=*at).next_back().map(|(entry, _)| *entry)).collect();
        self.evictions.epoch.fetch_add(1, Release);
        units.retain(|entry, number| {
            let Some(unit) = self.unit_at(*number).filter(|_| !busy.contains(entry)) else { return true };
            let method = self.method_at(unit.method);
            if method.unit.load(Relaxed) == *number {
                match self.unit_at(unit.before) {
                    Some(old) => {
                        self.enter(method, old);
                        self.look_again(old);
                    }
                    None => {
                        method.compiled.store(LEAVE, Release);
                        method.kind.store(Kind::Bytecode as u8, Release);
                        method.unit.store(0, Release);
                    }
                }
                method.forget_heat();
            }
            // SAFETY: no thread stands in the code, methods and loops do not name it any more after this function, and the calls
            // of it get another target below. All threads that could run it wait.
            unsafe { self.code_memory.remove(*entry, unit.total()) };
            false
        });
        let is_alive = |at: u32| {
            let unit = units.range(..=at).next_back().and_then(|(_, number)| self.unit_at(*number));
            unit.is_some_and(|u| at - u.entry.load(Relaxed) < u.size.load(Relaxed))
        };
        self.loops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, unit| unit.is_some_and(|u| units.contains_key(&u.entry.load(Relaxed))));
        links.retain(|target, places| {
            places.retain(|at| is_alive(*at));
            if units.contains_key(target) {
                return !places.is_empty();
            }
            // The arguments of a call have the method too, so the interpreter can take all of them.
            places.iter().for_each(|at| self.code_memory.change_call(*at, LEAVE));
            false
        });
    }
}
