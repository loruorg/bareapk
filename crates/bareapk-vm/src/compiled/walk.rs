//! The activations of a thread, the youngest first: those of the interpreter and of native methods from their records, and
//! those of machine code from their frame pointers.

use std::sync::atomic::Ordering::Relaxed;

use super::feedback::HANDED_OVER;
use super::{CallSite, Site, Unit};
use crate::Env;
use crate::class::Method;
use crate::interp::frame::{Frame, MACHINE};
use crate::mem::space::{CODE_END, CODE_RUN, CODE_START};

pub(crate) struct Activations<'a> {
    env: &'a Env,
    /// The next record.
    record: *const Frame,
    /// Where machine code is, if it is next, and its frame pointer.
    machine: Option<(&'static Unit, u32, usize)>,
    /// The record of the activation that came last, if the interpreter has its registers.
    last: Option<*const Frame>,
}

impl Activations<'_> {
    pub fn record(&self) -> Option<*const Frame> {
        self.last
    }
}

impl Env {
    /// The methods that are active on this thread with positions in their code, the youngest first.
    pub(crate) fn frames(&self) -> Activations<'_> {
        Activations { env: self, record: self.frame.get(), machine: None, last: None }
    }

    /// The machine code that called the function of the runtime that runs now, and where.
    pub(crate) fn calling_unit(&self) -> Option<(&'static Unit, u32)> {
        // SAFETY: the records of this thread are valid until their functions return.
        let record = unsafe { self.frame.get().as_ref() }.filter(|f| f.is_anchor())?;
        self.caller_of(record.pc.get() as usize).map(|(unit, site, _)| (unit, site))
    }

    /// The machine code that called the function with a frame pointer. None if Rust code did.
    fn caller_of(&self, pointer: usize) -> Option<(&'static Unit, u32, usize)> {
        // SAFETY: each function in the chain keeps its frame pointer, and the first is a bridge from machine code.
        let [caller, back] = unsafe { (pointer as *const [usize; 2]).read() };
        let offset = back.wrapping_sub(self.base as usize);
        if !(CODE_START as usize..CODE_END as usize).contains(&offset) {
            return None;
        }
        let (unit, call) = self.vm().unit_around(offset as u32)?;
        Some((unit, call.site, caller))
    }

    /// Lets a function return to the place where its caller handles exceptions, if the caller is machine code.
    ///
    /// # Safety
    /// `frame` is the frame pointer of a function that returns before anything else happens.
    pub(super) unsafe fn return_to_landing(&self, frame: *mut [usize; 2]) {
        // SAFETY: as the caller says.
        let back = unsafe { &mut (*frame)[1] };
        let offset = back.wrapping_sub(self.base as usize);
        if (CODE_START as usize..CODE_END as usize).contains(&offset)
            && let Some((unit, call)) = self.vm().unit_around(offset as u32)
            && call.landing != 0
        {
            *back = self.at(unit.entry.load(Relaxed) + call.landing) as usize;
        }
    }
}

impl Iterator for Activations<'_> {
    type Item = (&'static Method, u32);

    fn next(&mut self) -> Option<Self::Item> {
        let env = self.env;
        self.last = None;
        loop {
            if let Some((unit, site, pointer)) = self.machine {
                if site == HANDED_OVER {
                    // The activation goes on in better code, which has been here already.
                    self.machine = env.caller_of(pointer);
                    continue;
                }
                // Methods that are a part of others come first. The method itself comes last, and then its caller.
                let (place, caller) = unit.place(env.base, site);
                self.machine = match caller {
                    Some(site) => Some((unit, site, pointer)),
                    None => env.caller_of(pointer),
                };
                return Some(place);
            }
            // SAFETY: the records of this thread are valid until their functions return.
            let f = unsafe { self.record.as_ref()? };
            self.record = f.prev;
            if f.is_anchor() {
                self.machine = env.caller_of(f.pc.get() as usize);
                continue;
            }
            if f.flags.get() & MACHINE != 0 {
                // A native method that machine code called on its own. The record has the site and the frame pointer.
                let Site { unit, site } = f.site();
                self.machine = env.vm().unit_at(unit).map(|u| (u, site, f.tables as usize));
                return Some((f.method(), 0));
            }
            self.last = Some(f);
            return Some((f.method(), f.pc_offset()));
        }
    }
}

impl crate::Vm {
    /// The unit whose code has an address, by its offset, and the call that returns to there.
    fn unit_around(&self, back: u32) -> Option<(&'static Unit, CallSite)> {
        let unit = if back < CODE_RUN {
            self.ahead_before(back)?
        } else {
            let units = self.units.read().unwrap_or_else(|e| e.into_inner());
            self.unit_at(*units.range(..back).next_back()?.1)?
        };
        let distance = back - unit.entry.load(Relaxed);
        if distance > unit.size.load(Relaxed) {
            return None;
        }
        let sites = unit.calls(self.space().base());
        let n = sites.binary_search_by_key(&distance, |c| c.back).ok()?;
        Some((unit, sites[n]))
    }
}
