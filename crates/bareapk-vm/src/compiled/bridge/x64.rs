//! x86-64, on each system with the registers of System V.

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
pub(crate) unsafe extern "sysv64" fn enter(
    env: &Env,
    method: &Method,
    registers: &Registers,
    stack: *const u64,
    count: usize,
    code: *const u8,
) -> Raw {
    naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        "mov r10, rdx",
        "mov r11, r9",
        "test r8, r8",
        "jz 3f",
        "lea rax, [r8*8 + 15]",
        "and rax, -16",
        "sub rsp, rax",
        "2:",
        "mov rax, [rcx + r8*8 - 8]",
        "mov [rsp + r8*8 - 8], rax",
        "dec r8",
        "jnz 2b",
        "3:",
        "movsd xmm0, [r10 + 32]",
        "movsd xmm1, [r10 + 40]",
        "movsd xmm2, [r10 + 48]",
        "movsd xmm3, [r10 + 56]",
        "movsd xmm4, [r10 + 64]",
        "movsd xmm5, [r10 + 72]",
        "movsd xmm6, [r10 + 80]",
        "movsd xmm7, [r10 + 88]",
        "mov rdx, [r10]",
        "mov rcx, [r10 + 8]",
        "mov r8, [r10 + 16]",
        "mov r9, [r10 + 24]",
        "call r11",
        "leave",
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
        let code = std::mem::transmute::<*const u8, extern "sysv64" fn(&Env, *mut u32) -> u64>(code);
        code(env, registers)
    }
}

/// Machine code calls this in the place of a method without machine code.
///
/// # Safety
/// Only machine code calls it, with the arguments of the method.
#[unsafe(naked)]
pub(crate) unsafe extern "sysv64" fn leave() {
    naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        "sub rsp, 128",
        "mov [rsp + 32], rdx",
        "mov [rsp + 40], rcx",
        "mov [rsp + 48], r8",
        "mov [rsp + 56], r9",
        "movsd [rsp + 64], xmm0",
        "movsd [rsp + 72], xmm1",
        "movsd [rsp + 80], xmm2",
        "movsd [rsp + 88], xmm3",
        "movsd [rsp + 96], xmm4",
        "movsd [rsp + 104], xmm5",
        "movsd [rsp + 112], xmm6",
        "movsd [rsp + 120], xmm7",
        "mov rax, [rdi + {frame}]",
        "mov [rsp + {prev}], rax",
        "mov qword ptr [rsp + {method}], {compiled}",
        "mov [rsp + {pc}], rbp",
        "mov [rsp + 24], rdi",
        "mov [rdi + {frame}], rsp",
        "lea rdx, [rsp + 32]",
        "lea rcx, [rbp + 16]",
        "call {run}",
        "movq xmm0, rax",
        "mov rcx, [rsp + 24]",
        "mov rdx, [rsp + {prev}]",
        "mov [rcx + {frame}], rdx",
        "cmp dword ptr [rcx + {exception}], 0",
        "jne 2f",
        "leave",
        "ret",
        "2:",
        "mov rdi, rcx",
        "mov rsi, rbp",
        "call {land}",
        "leave",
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
    let table = offset_of!(Env, helpers) as u32;
    let place = crate::compiled::helper::LEAVE as u32 * 8;
    // mov r11, [rdi + table]; jmp [r11 + place]
    [&[0x4c, 0x8b, 0x9f][..], &table.to_le_bytes(), &[0x41, 0xff, 0xa3], &place.to_le_bytes()].concat()
}

/// The body of a naked function that calls `$f` with the same arguments and leaves a record for it.
macro_rules! record {
    ($f:path) => {
        std::arch::naked_asm!(
            "push rbp",
            "mov rbp, rsp",
            "sub rsp, 32",
            "mov rax, [rdi + {frame}]",
            "mov [rsp + {prev}], rax",
            "mov qword ptr [rsp + {method}], {compiled}",
            "mov [rsp + {pc}], rbp",
            "mov [rsp + 24], rdi",
            "mov [rdi + {frame}], rsp",
            "call {f}",
            "mov rcx, [rsp + 24]",
            "mov rdx, [rsp + {prev}]",
            "mov [rcx + {frame}], rdx",
            "cmp dword ptr [rcx + {exception}], 0",
            "jne 2f",
            "leave",
            "ret",
            "2:",
            "mov [rsp + 24], rax",
            "mov rdi, rcx",
            "mov rsi, rbp",
            "call {land}",
            "mov rax, [rsp + 24]",
            "leave",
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
