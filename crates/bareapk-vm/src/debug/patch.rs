//! Methods with a breakpoint, and methods in which a thread goes step by step.
//!
//! Such a method gets a copy of its code units. At the places of interest the copy has an instruction that no DEX file can
//! have, and the interpreter asks the debugger there. Afterwards it does what the DEX file has at that place. All other code
//! runs as without a debugger.
//!
//! The copy stays until the runtime ends, because activations can be in it. An activation that is older than the copy goes on
//! in the DEX file until the next look at [`POLL_MOVED`](crate::thread::POLL_MOVED).

use std::collections::BTreeMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU16, Ordering::*};
use std::sync::{Mutex, MutexGuard};

use bareapk_dex::{Insn, Payload};

use super::halt::lock;
use super::wire::{Fault, Result};
use crate::Env;
use crate::class::{Method, at};
use crate::hash::Map;
use crate::interp::frame::{Frame, MACHINE};
use crate::thread::POLL_MOVED;

/// The instruction in place of others. DEX files have none with this number.
pub(crate) const BREAK: u8 = 0xf0;
/// Units in front of a copy, as a DEX file has them: the length lies in the last two.
const HEAD: usize = 8;

/// The copies by the numbers of the methods.
#[derive(Default)]
pub(crate) struct Patches(Mutex<Map<u32, Patch>>);

struct Patch {
    /// Offsets of the first unit in the DEX file and in the copy.
    original: u32,
    copy: u32,
    units: u32,
    /// Where instructions start.
    starts: Vec<u32>,
    /// How many requests want to know each place.
    breaks: BTreeMap<u32, u32>,
    /// How many threads go through the method step by step.
    steps: u32,
}

impl Patch {
    fn is_wanted(&self, pc: u32) -> bool {
        self.steps > 0 || self.breaks.contains_key(&pc)
    }

    /// Writes one unit of the copy again.
    fn renew(&self, method: &Method, pc: u32) {
        let unit = |start: u32| at::address::<u16, _>(method, start + pc * 2);
        // SAFETY: `pc` is an instruction of the method, and both ranges have all units of it.
        let original = unsafe { unit(self.original).read() };
        let now = if self.is_wanted(pc) { original & 0xff00 | u16::from(BREAK) } else { original };
        // SAFETY: the same for the copy, which only this function writes. Other threads read whole units.
        unsafe { AtomicU16::from_ptr(unit(self.copy).cast_mut()) }.store(now, Release);
    }
}

/// The places of the instructions, without the tables of `switch` and the data of arrays.
fn starts(code: &[u16]) -> Vec<u32> {
    let (mut all, mut pc) = (Vec::new(), 0);
    while pc < code.len() {
        let units = match code[pc] {
            0x0100 | 0x0200 | 0x0300 => Payload::decode(code, pc).map(|p| p.units()),
            _ => Insn::decode(code, pc).map(|i| {
                all.push(pc as u32);
                i.units()
            }),
        };
        // The code was checked before it ran, so this does not happen.
        let Ok(units) = units else { break };
        pc += units;
    }
    all
}

impl Env {
    /// The copies. Who has them can stop all threads, so nobody waits for them in managed code.
    fn patches(&self) -> MutexGuard<'_, Map<u32, Patch>> {
        let vm = self.vm();
        self.blocking(|| lock(&vm.debug.patches.0))
    }

    /// Changes what the debugger wants to know about a method.
    fn patch(&self, method: &'static Method, change: impl FnOnce(&mut Patch) -> Result<()>) -> Result<()> {
        // A second time would take the copy away from the method.
        if method.insns().is_null() {
            self.prepare(method).map_err(|t| {
                self.catch(t);
                Fault::InvalidMethodId
            })?;
        }
        let code = method.code().filter(|_| !method.insns().is_null()).ok_or(Fault::InvalidLocation)?;
        let mut all = self.patches();
        let patch = match all.entry(method.id) {
            Entry::Occupied(there) => there.into_mut(),
            Entry::Vacant(place) => place.insert(self.copy_code(method, code.insns)?),
        };
        let was: Vec<bool> = patch.starts.iter().map(|pc| patch.is_wanted(*pc)).collect();
        change(patch)?;
        let changed = patch.starts.iter().zip(was).filter(|(pc, was)| patch.is_wanted(**pc) != *was);
        changed.for_each(|(pc, _)| patch.renew(method, *pc));
        Ok(())
    }

    /// Makes a copy of the code, lets the method use it, and moves the activations that wait for others.
    fn copy_code(&self, method: &'static Method, code: &'static [u16]) -> Result<Patch> {
        let space = self.vm().space();
        let place = space.add_zeros((HEAD + code.len()) * 2).map_err(|_| Fault::OutOfMemory)?.cast::<u16>();
        // SAFETY: the memory is new and has room for the head and all units.
        let copy = unsafe {
            place.add(HEAD - 2).cast::<u32>().write(code.len() as u32);
            std::ptr::copy_nonoverlapping(code.as_ptr(), place.add(HEAD), code.len());
            at::offset_of(place.add(HEAD))
        };
        let original = at::offset_of(code.as_ptr());
        let patch = Patch {
            original,
            copy,
            units: code.len() as u32,
            starts: starts(code),
            breaks: BTreeMap::new(),
            steps: 0,
        };
        self.with_all_stopped(|threads| {
            for env in threads.iter().copied().chain([self]) {
                each_frame(env, |f| {
                    if std::ptr::eq(f.method(), method) {
                        move_frame(f, &patch);
                    }
                });
                env.ask(POLL_MOVED);
            }
            method.insns.store(copy, Release);
        });
        Ok(patch)
    }

    /// The interpreter has a place in an activation in a register of its own, and the code of the method can have moved since
    /// then. This puts the right place into the record.
    pub(crate) fn follow_code(&self) {
        // SAFETY: the interpreter calls this for the youngest activation, which is its own.
        let youngest = unsafe { self.frame.get().as_ref() };
        let Some(f) = youngest.filter(|f| !f.is_anchor() && !f.method().insns().is_null()) else { return };
        let all = self.patches();
        if let Some(patch) = all.get(&f.method().id) {
            move_frame(f, patch);
        }
    }

    pub(super) fn add_break(&self, method: &'static Method, pc: u32) -> Result<()> {
        self.patch(method, |p| {
            p.starts.binary_search(&pc).map_err(|_| Fault::InvalidLocation)?;
            *p.breaks.entry(pc).or_default() += 1;
            Ok(())
        })
    }

    pub(super) fn remove_break(&self, method: &'static Method, pc: u32) -> Result<()> {
        self.patch(method, |p| {
            if let Some(count) = p.breaks.get_mut(&pc) {
                *count -= 1;
                if *count == 0 {
                    p.breaks.remove(&pc);
                }
            }
            Ok(())
        })
    }

    /// Lets the interpreter ask at each instruction of a method.
    pub(super) fn trace(&self, method: &'static Method, on: bool) -> Result<()> {
        self.patch(method, |p| {
            p.steps = if on { p.steps + 1 } else { p.steps.saturating_sub(1) };
            Ok(())
        })
    }

    /// The unit that the DEX file has where the copy has another instruction.
    pub(super) fn original_unit(&self, method: &'static Method, pc: u32) -> u16 {
        let all = self.patches();
        // Only copies have such instructions, so there is one.
        let start = all.get(&method.id).map_or(method.insns.load(Relaxed), |p| p.original);
        // SAFETY: the interpreter is at this place of the method.
        unsafe { at::address::<u16, _>(method, start + pc * 2).read() }
    }
}

/// Lets an activation that is in the DEX file go on at the same place of the copy.
fn move_frame(f: &Frame, patch: &Patch) {
    let start = at::address::<u16, _>(f.method(), patch.original);
    let distance = (f.pc.get() as usize).wrapping_sub(start as usize) / 2;
    if distance < patch.units as usize {
        f.pc.set(at::address::<u16, _>(f.method(), patch.copy).wrapping_add(distance));
    }
}

/// Calls `f` with the records of the methods that the interpreter runs on a stopped thread, the youngest first.
pub(super) fn each_frame(env: &Env, mut f: impl FnMut(&Frame)) {
    let mut frame = env.frame.get();
    // SAFETY: the thread is stopped, so its records do not change.
    while let Some(now) = unsafe { frame.as_ref() } {
        if !now.is_anchor() && now.flags.get() & MACHINE == 0 && !now.method().insns().is_null() {
            f(now);
        }
        frame = now.prev;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_between_instructions_stays() {
        // const/4 v0, 1; packed-switch v0, +4; return-void; the table with one row
        let code = [0x1012, 0x002b, 4, 0, 0x000e, 0x0100, 1, 7, 0, 3, 0];
        assert_eq!(starts(&code), [0, 1, 4]);
    }
}
