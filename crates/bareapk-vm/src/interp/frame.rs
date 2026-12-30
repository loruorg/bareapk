//! The activation of a method on the stack for bytecode. Its registers follow it.

use std::cell::Cell;
use std::sync::atomic::Ordering::Relaxed;

use crate::class::dexfile::Tables;
use crate::class::{Class, Method};
use crate::compiled::Site;
use crate::object::Ref;

/// `run` returns to Rust code when this activation ends.
pub(crate) const ENTRY: u32 = 1;
/// The activation waits for machine code that has copies of the arguments.
pub(crate) const CALLED: u32 = 2;
/// Machine code made the record of a native method. `pc` has the site, and `tables` the frame pointer of the machine code.
pub(crate) const MACHINE: u32 = 4;
/// What a record has in place of a method if a bridge from machine code made it. Such a record has only the first three
/// fields, and `pc` is the frame pointer of the bridge.
pub(crate) const COMPILED: usize = 1;

#[repr(C)]
pub(crate) struct Frame {
    /// The caller, also if Rust code is in between.
    pub prev: *mut Frame,
    pub method: *const Method,
    /// The instruction that runs. It is up to date while anything outside of the interpreter's loop runs.
    pub pc: Cell<*const u16>,
    pub tables: *const Tables,
    pub flags: Cell<u32>,
    /// The object of a synchronized native method.
    pub lock: Cell<Ref>,
}

/// Words in front of the registers.
pub(crate) const HEADER: usize = size_of::<Frame>() / 4;

/// A part of the host's stack that belongs to the interpreter's loop. All that lives there is in registers of bytecode
/// too, and what is not there is dead. So the collector leaves it out.
pub(crate) struct Region {
    pub low: usize,
    pub high: usize,
    pub outer: *const Region,
}

impl Frame {
    #[inline(always)]
    pub fn method(&self) -> &'static Method {
        debug_assert!(!self.is_anchor());
        // SAFETY: activations are made for methods of the runtime, which live as long as it.
        unsafe { &*self.method }
    }

    #[inline(always)]
    pub fn class(&self) -> &'static Class {
        self.method().class_static()
    }

    /// True for the record of a bridge from machine code.
    pub fn is_anchor(&self) -> bool {
        self.method as usize == COMPILED
    }

    /// The site in the machine code that called a native method, see [`MACHINE`].
    pub fn site(&self) -> Site {
        let word = self.pc.get() as usize as u64;
        Site { unit: (word >> 32) as u32, site: word as u32 }
    }

    /// The position of the instruction in the code, in units.
    pub fn pc_offset(&self) -> u32 {
        let (pc, start) = (self.pc.get(), self.method().insns.load(Relaxed));
        if pc.is_null() || start.is_null() { 0 } else { ((pc as usize - start as usize) / 2) as u32 }
    }

    #[inline(always)]
    pub fn regs(this: *mut Frame) -> *mut u32 {
        this.cast::<u32>().wrapping_add(HEADER)
    }
}
