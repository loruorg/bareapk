//! arm64.

use std::arch::naked_asm;
use std::mem::offset_of;

use super::{Raw, Registers, land, run};
use crate::Env;
use crate::class::Method;
use crate::interp::frame::{COMPILED, Frame};

/// Calls `code` with the arguments in `registers` and the `count` ones at `stack`.
///
/// # Safety
/// `code` is machine code that takes these arguments.
#[unsafe(naked)]
pub(crate) unsafe extern "C" fn enter(
    env: &Env,
    method: &Method,
    registers: &Registers,
    stack: *const u64,
    count: usize,
    code: *const u8,
) -> Raw {
    naked_asm!(
        "stp x29, x30, [sp, #-16]!",
        "mov x29, sp",
        "mov x9, x2",
        "mov x16, x5",
        "cbz x4, 3f",
        "add x10, x4, #1",
        "and x10, x10, #-2",
        "sub sp, sp, x10, lsl #3",
        "2:",
        "sub x4, x4, #1",
        "ldr x10, [x3, x4, lsl #3]",
        "str x10, [sp, x4, lsl #3]",
        "cbnz x4, 2b",
        "3:",
        "ldp d0, d1, [x9, #48]",
        "ldp d2, d3, [x9, #64]",
        "ldp d4, d5, [x9, #80]",
        "ldp d6, d7, [x9, #96]",
        "ldp x2, x3, [x9]",
        "ldp x4, x5, [x9, #16]",
        "ldp x6, x7, [x9, #32]",
        "blr x16",
        "fmov x1, d0",
        "mov sp, x29",
        "ldp x29, x30, [sp], #16",
        "ret",
    )
}

/// Calls the code of a loop with the registers of its activation.
///
/// # Safety
/// `code` is the code of a loop of the method whose registers these are.
pub(crate) unsafe fn enter_loop(env: &Env, registers: *mut u32, code: *const u8) -> u64 {
    // SAFETY: passed on to the caller.
    unsafe {
        let code = std::mem::transmute::<*const u8, extern "C" fn(&Env, *mut u32) -> u64>(code);
        code(env, registers)
    }
}

/// Machine code calls this in the place of a method without machine code.
///
/// # Safety
/// Only machine code calls it, with the arguments of the method.
#[unsafe(naked)]
pub(crate) unsafe extern "C" fn leave() {
    naked_asm!(
        "stp x29, x30, [sp, #-16]!",
        "mov x29, sp",
        "sub sp, sp, #144",
        "stp x2, x3, [sp, #32]",
        "stp x4, x5, [sp, #48]",
        "stp x6, x7, [sp, #64]",
        "stp d0, d1, [sp, #80]",
        "stp d2, d3, [sp, #96]",
        "stp d4, d5, [sp, #112]",
        "stp d6, d7, [sp, #128]",
        "ldr x9, [x0, #{frame}]",
        "mov x10, #{compiled}",
        "str x9, [sp, #{prev}]",
        "str x10, [sp, #{method}]",
        "str x29, [sp, #{pc}]",
        "str x0, [sp, #24]",
        "mov x9, sp",
        "str x9, [x0, #{frame}]",
        "add x2, sp, #32",
        "add x3, x29, #16",
        "bl {run}",
        "fmov d0, x0",
        "ldr x9, [sp, #24]",
        "ldr x10, [sp, #{prev}]",
        "str x10, [x9, #{frame}]",
        "ldr w10, [x9, #{exception}]",
        "cbnz w10, 2f",
        "mov sp, x29",
        "ldp x29, x30, [sp], #16",
        "ret",
        "2:",
        "mov x0, x9",
        "mov x1, x29",
        "bl {land}",
        "mov sp, x29",
        "ldp x29, x30, [sp], #16",
        "ret",
        land = sym land,
        exception = const offset_of!(Env, exception),
        frame = const offset_of!(Env, frame),
        prev = const offset_of!(Frame, prev),
        method = const offset_of!(Frame, method),
        pc = const offset_of!(Frame, pc),
        compiled = const COMPILED,
        run = sym run,
    )
}

/// Machine code that goes on in [`leave`]. It has no address inside.
pub(crate) fn leave_stub() -> Vec<u8> {
    let load = |to: u32, from: u32, offset: usize| 0xf940_0000 | (offset as u32 / 8) << 10 | from << 5 | to;
    // ldr x16, [x0, table]; ldr x16, [x16, place]; br x16
    let table = load(16, 0, offset_of!(Env, helpers));
    let place = load(16, 16, crate::compiled::helper::LEAVE * 8);
    [table, place, 0xd61f_0200].iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The body of a naked function that calls `$f` with the same arguments and leaves a record for it.
macro_rules! record {
    ($f:path) => {
        std::arch::naked_asm!(
            "stp x29, x30, [sp, #-16]!",
            "mov x29, sp",
            "sub sp, sp, #32",
            "ldr x9, [x0, #{frame}]",
            "mov x10, #{compiled}",
            "str x9, [sp, #{prev}]",
            "str x10, [sp, #{method}]",
            "str x29, [sp, #{pc}]",
            "str x0, [sp, #24]",
            "mov x9, sp",
            "str x9, [x0, #{frame}]",
            "bl {f}",
            "ldr x9, [sp, #24]",
            "ldr x10, [sp, #{prev}]",
            "str x10, [x9, #{frame}]",
            "ldr w10, [x9, #{exception}]",
            "cbnz w10, 2f",
            "mov sp, x29",
            "ldp x29, x30, [sp], #16",
            "ret",
            "2:",
            "str x0, [sp, #24]",
            "mov x0, x9",
            "mov x1, x29",
            "bl {land}",
            "ldr x0, [sp, #24]",
            "mov sp, x29",
            "ldp x29, x30, [sp], #16",
            "ret",
            land = sym crate::compiled::bridge::land,
            exception = const std::mem::offset_of!(crate::Env, exception),
            frame = const std::mem::offset_of!(crate::Env, frame),
            prev = const std::mem::offset_of!(crate::interp::frame::Frame, prev),
            method = const std::mem::offset_of!(crate::interp::frame::Frame, method),
            pc = const std::mem::offset_of!(crate::interp::frame::Frame, pc),
            compiled = const crate::interp::frame::COMPILED,
            f = sym $f,
        )
    };
}
pub(crate) use record;
