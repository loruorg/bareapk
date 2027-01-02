//! The activation of a method on the stack for bytecode. Its registers follow it.

use std::cell::Cell;

use crate::Env;
use crate::class::dexfile::Tables;
use crate::class::{Class, Method};
use crate::compiled::{PERIOD, Site};
use crate::mem::sys;
use crate::object::Ref;

/// `run` returns to Rust code when this activation ends.
pub(crate) const ENTRY: u32 = 1;
/// The activation waits for machine code that has copies of the arguments.
pub(crate) const CALLED: u32 = 2;
/// Machine code made the record of a native method. `pc` has the site, and `tables` the frame pointer of the machine code.
pub(crate) const MACHINE: u32 = 4;
/// A step of the debugger wants to know when the activation ends.
pub(crate) const WATCHED: u32 = 8;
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
const _: () = assert!(HEADER.is_multiple_of(2), "registers must start at a multiple of 8 bytes");

/// A part of the host's stack that belongs to the interpreter's loop. All that lives there is in registers of bytecode
/// too, and what is not there is dead. So the collector leaves it out.
pub(crate) struct Region {
    pub low: usize,
    pub high: usize,
    pub outer: *const Region,
    /// How many of these there are on the stack, with this one.
    pub depth: u32,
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
        let (pc, start) = (self.pc.get(), self.method().insns());
        if pc.is_null() || start.is_null() {
            return 0;
        }
        // SAFETY: the number of units lies in front of them, in DEX files and in copies of a debugger.
        let units = unsafe { start.cast::<u32>().sub(1).read_unaligned() } as usize;
        let distance = (pc as usize).wrapping_sub(start as usize) / 2;
        if distance < units {
            return distance as u32;
        }
        // The activation is older than the copy, and in the DEX file.
        self.method().code().map_or(0, |c| ((pc as usize).wrapping_sub(c.insns.as_ptr() as usize) / 2) as u32)
    }

    #[inline(always)]
    pub fn regs(this: *mut Frame) -> *mut u32 {
        this.cast::<u32>().wrapping_add(HEADER)
    }
}

/// True for a call whose arguments are a range of registers. The others name each register.
#[inline(always)]
fn is_range(inst: u16) -> bool {
    inst as u8 >= 0x74
}

/// How many words a call instruction passes. `inst` is its first unit.
#[inline(always)]
pub(super) fn given_args(inst: u16) -> usize {
    usize::from(if is_range(inst) { inst >> 8 } else { inst >> 12 })
}

/// Copies the arguments of a call out of the registers of the caller. `list` is the third unit of the instruction.
///
/// # Safety
/// The instruction passes `ins` words, its registers are in the frame at `regs`, and as many words are free at `args`.
#[inline(always)]
pub(super) unsafe fn copy_args(regs: *const u32, args: *mut u32, ins: usize, inst: u16, list: u16) {
    // SAFETY: the caller says so.
    unsafe {
        if is_range(inst) {
            return std::ptr::copy_nonoverlapping(regs.add(list.into()), args, ins);
        }
        let copy = |i: usize, r: u16| *args.add(i) = *regs.add((r & 0xf).into());
        if ins > 0 {
            copy(0, list);
            if ins > 1 {
                copy(1, list >> 4);
                if ins > 2 {
                    copy(2, list >> 8);
                    if ins > 3 {
                        copy(3, list >> 12);
                        if ins > 4 {
                            copy(4, inst >> 8);
                        }
                    }
                }
            }
        }
    }
}

/// Runs the activation `entry` until it returns or throws. The result is raw, and an exception stays pending.
pub(crate) fn run(env: &Env, entry: *mut Frame) -> u64 {
    let mut out = 0;
    // The registers of the callers can hold references. The loop's own part of the stack starts below their copies.
    sys::with_registers(&mut |high| {
        out = run_loop(env, entry, high);
        while let Some(frame) = env.next_call() {
            out = run_loop(env, frame, high);
        }
    });
    out
}

/// The number of calls and rounds that says that the loop begins again. No compiler has such a period.
const AGAIN: i32 = i32::MAX;

impl Env {
    /// True if the interpreter's loop should end here and begin again with the youngest activation, whose position is in it. It
    /// asks this now and then: a thread can stay in one call of the loop as long as the app runs.
    #[inline(always)]
    pub(super) fn begins_again(&self) -> bool {
        // With a debugger it is always time to look, and nobody would get any further.
        let begins = sys::CODE_GETS_BETTER && self.fuel.get() > 1;
        if begins {
            self.fuel.set(AGAIN);
        }
        begins
    }

    #[inline(always)]
    fn next_call(&self) -> Option<*mut Frame> {
        if !sys::CODE_GETS_BETTER || self.fuel.get() != AGAIN {
            return None;
        }
        self.fuel.set(PERIOD);
        Some(self.frame.get())
    }
}

#[inline(never)]
fn run_loop(env: &Env, entry: *mut Frame, high: usize) -> u64 {
    let depth = env.depth() + 1;
    let region = Region { low: sys::stack_pointer(), high, outer: env.region.get(), depth };
    env.region.set(&region);
    let out = super::interpret(env, entry);
    env.region.set(region.outer);
    out
}
