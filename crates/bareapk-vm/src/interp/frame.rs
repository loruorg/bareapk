//! The activation of a method on the stack for bytecode. Its registers follow it.

use std::cell::Cell;
use std::sync::atomic::Ordering::Relaxed;

use crate::class::dexfile::Tables;
use crate::class::{Class, Method};
use crate::compiled::CompiledCode;
use crate::object::Ref;

/// `run` returns to Rust code when this activation ends.
pub(crate) const ENTRY: u32 = 1;
/// The activation waits for machine code that has copies of the arguments.
pub(crate) const CALLED: u32 = 2;
/// Added to the address of [`CompiledCode`] that a frame of machine code has in place of its method. Such a frame has only
/// the first three fields, and `pc` is the number of a site.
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
        debug_assert!(self.compiled().is_none());
        // SAFETY: activations are made for methods of the runtime, which live as long as it.
        unsafe { &*self.method }
    }

    #[inline(always)]
    pub fn class(&self) -> &'static Class {
        self.method().class_static()
    }

    /// The machine code that runs this activation, and the number of the site in it.
    pub fn compiled(&self) -> Option<(&'static CompiledCode, u32)> {
        let code = self.method as usize;
        // SAFETY: the bit says what the pointer leads to, and code lives as long as the runtime.
        (code & COMPILED != 0)
            .then(|| (unsafe { &*((code - COMPILED) as *const CompiledCode) }, self.pc.get() as usize as u32))
    }

    /// The method that runs and the position in it, in units. It is another one than `method` if machine code has the
    /// code of several methods in one.
    pub fn place(&self) -> (&'static Method, u32) {
        match self.compiled() {
            None => (self.method(), self.pc_offset()),
            Some((code, site)) => code.place(site).0,
        }
    }

    /// The position of the instruction in the code, in units.
    fn pc_offset(&self) -> u32 {
        let (pc, start) = (self.pc.get(), self.method().insns.load(Relaxed));
        if pc.is_null() || start.is_null() { 0 } else { ((pc as usize - start as usize) / 2) as u32 }
    }

    #[inline(always)]
    pub fn regs(this: *mut Frame) -> *mut u32 {
        this.cast::<u32>().wrapping_add(HEADER)
    }
}
