//! riscv64 with registers for floating point numbers.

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
        "addi sp, sp, -16",
        "sd ra, 8(sp)",
        "sd s0, 0(sp)",
        "mv s0, sp",
        "mv t0, a2",
        "mv t1, a5",
        "beqz a4, 3f",
        "slli t2, a4, 3",
        "add t3, a3, t2",
        "addi t2, t2, 15",
        "andi t2, t2, -16",
        "sub sp, sp, t2",
        "slli t2, a4, 3",
        "add t2, sp, t2",
        "2:",
        "addi t3, t3, -8",
        "addi t2, t2, -8",
        "ld t4, 0(t3)",
        "sd t4, 0(t2)",
        "bne t2, sp, 2b",
        "3:",
        "fld fa0, 48(t0)",
        "fld fa1, 56(t0)",
        "fld fa2, 64(t0)",
        "fld fa3, 72(t0)",
        "fld fa4, 80(t0)",
        "fld fa5, 88(t0)",
        "fld fa6, 96(t0)",
        "fld fa7, 104(t0)",
        "ld a2, 0(t0)",
        "ld a3, 8(t0)",
        "ld a4, 16(t0)",
        "ld a5, 24(t0)",
        "ld a6, 32(t0)",
        "ld a7, 40(t0)",
        "jalr t1",
        "mv sp, s0",
        "ld ra, 8(sp)",
        "ld s0, 0(sp)",
        "addi sp, sp, 16",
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
        "addi sp, sp, -160",
        "sd ra, 152(sp)",
        "sd s0, 144(sp)",
        "addi s0, sp, 144",
        "sd a2, 32(sp)",
        "sd a3, 40(sp)",
        "sd a4, 48(sp)",
        "sd a5, 56(sp)",
        "sd a6, 64(sp)",
        "sd a7, 72(sp)",
        "fsd fa0, 80(sp)",
        "fsd fa1, 88(sp)",
        "fsd fa2, 96(sp)",
        "fsd fa3, 104(sp)",
        "fsd fa4, 112(sp)",
        "fsd fa5, 120(sp)",
        "fsd fa6, 128(sp)",
        "fsd fa7, 136(sp)",
        "ld t0, {frame}(a0)",
        "li t1, {compiled}",
        "sd t0, {prev}(sp)",
        "sd t1, {method}(sp)",
        "sd s0, {pc}(sp)",
        "sd a0, 24(sp)",
        "sd sp, {frame}(a0)",
        "addi a2, sp, 32",
        "addi a3, s0, 16",
        "call {run}",
        "fmv.d.x fa0, a0",
        "ld t0, 24(sp)",
        "ld t1, {prev}(sp)",
        "sd t1, {frame}(t0)",
        "lw t1, {exception}(t0)",
        "beqz t1, 2f",
        "mv a0, t0",
        "mv a1, s0",
        "call {land}",
        "2:",
        "ld ra, 152(sp)",
        "ld s0, 144(sp)",
        "addi sp, sp, 160",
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
    let load = |to: u32, from: u32, offset: usize| (offset as u32) << 20 | from << 15 | 3 << 12 | to << 7 | 3;
    // ld t1, table(a0); ld t1, place(t1); jr t1
    let table = load(6, 10, offset_of!(Env, helpers));
    let place = load(6, 6, crate::compiled::helper::LEAVE * 8);
    [table, place, 6 << 15 | 0x67].iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The body of a naked function that calls `$f` with the same arguments and leaves a record for it.
macro_rules! record {
    ($f:path) => {
        std::arch::naked_asm!(
            "addi sp, sp, -48",
            "sd ra, 40(sp)",
            "sd s0, 32(sp)",
            "addi s0, sp, 32",
            "ld t0, {frame}(a0)",
            "li t1, {compiled}",
            "sd t0, {prev}(sp)",
            "sd t1, {method}(sp)",
            "sd s0, {pc}(sp)",
            "sd a0, 24(sp)",
            "sd sp, {frame}(a0)",
            "call {f}",
            "ld t0, 24(sp)",
            "ld t1, {prev}(sp)",
            "sd t1, {frame}(t0)",
            "lw t1, {exception}(t0)",
            "beqz t1, 2f",
            "sd a0, 24(sp)",
            "mv a0, t0",
            "mv a1, s0",
            "call {land}",
            "ld a0, 24(sp)",
            "2:",
            "ld ra, 40(sp)",
            "ld s0, 32(sp)",
            "addi sp, sp, 48",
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
