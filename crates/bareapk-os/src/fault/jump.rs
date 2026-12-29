//! The way back from a fault: registers are saved before a call and put back when it does not return.

use std::arch::naked_asm;

use super::{Context, Fault};

/// The registers that a call keeps, at the time of `enter`.
#[repr(C, align(16))]
pub struct Point {
    registers: [u64; 32],
    pub fault: Option<Fault>,
}

impl Point {
    pub fn new() -> Point {
        Point { registers: [0; 32], fault: None }
    }
}

/// Changes a context so that the thread goes on behind the `enter` that has filled `point`.
///
/// # Safety
/// The frame of that `enter` must still be on the stack of the thread.
pub unsafe fn resume_at(context: &mut Context<'_>, point: *mut Point) {
    context.set_argument(point as u64);
    context.set_pc(leave as *const () as u64);
}

/// Calls `f(data)`.
///
/// # Safety
/// `f` must be safe to call with `data`.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn enter(f: extern "C" fn(*mut u8), data: *mut u8, point: *mut Point) {
    naked_asm!(
        "stp x19, x20, [x2, #0]",
        "stp x21, x22, [x2, #16]",
        "stp x23, x24, [x2, #32]",
        "stp x25, x26, [x2, #48]",
        "stp x27, x28, [x2, #64]",
        "stp x29, x30, [x2, #80]",
        "stp d8, d9, [x2, #96]",
        "stp d10, d11, [x2, #112]",
        "stp d12, d13, [x2, #128]",
        "stp d14, d15, [x2, #144]",
        "mov x3, sp",
        "mrs x4, fpcr",
        "stp x3, x4, [x2, #160]",
        "stp x29, x30, [sp, #-16]!",
        "mov x29, sp",
        "mov x3, x0",
        "mov x0, x1",
        "blr x3",
        "ldp x29, x30, [sp], #16",
        "ret",
    )
}

/// Returns from the `enter` that has filled the point in the first argument register.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn leave() {
    naked_asm!(
        "ldp x19, x20, [x0, #0]",
        "ldp x21, x22, [x0, #16]",
        "ldp x23, x24, [x0, #32]",
        "ldp x25, x26, [x0, #48]",
        "ldp x27, x28, [x0, #64]",
        "ldp x29, x30, [x0, #80]",
        "ldp d8, d9, [x0, #96]",
        "ldp d10, d11, [x0, #112]",
        "ldp d12, d13, [x0, #128]",
        "ldp d14, d15, [x0, #144]",
        "ldp x3, x4, [x0, #160]",
        "mov sp, x3",
        "msr fpcr, x4",
        "ret",
    )
}

/// Calls `f(data)`.
///
/// # Safety
/// `f` must be safe to call with `data`.
#[cfg(all(target_arch = "x86_64", unix))]
#[unsafe(naked)]
pub unsafe extern "C" fn enter(f: extern "C" fn(*mut u8), data: *mut u8, point: *mut Point) {
    naked_asm!(
        "mov [rdx], rbx",
        "mov [rdx + 8], rbp",
        "mov [rdx + 16], r12",
        "mov [rdx + 24], r13",
        "mov [rdx + 32], r14",
        "mov [rdx + 40], r15",
        "mov [rdx + 48], rsp",
        "stmxcsr [rdx + 56]",
        "sub rsp, 8",
        "mov rax, rdi",
        "mov rdi, rsi",
        "call rax",
        "add rsp, 8",
        "ret",
    )
}

/// Returns from the `enter` that has filled the point in the first argument register.
#[cfg(all(target_arch = "x86_64", unix))]
#[unsafe(naked)]
unsafe extern "C" fn leave() {
    naked_asm!(
        "mov rbx, [rdi]",
        "mov rbp, [rdi + 8]",
        "mov r12, [rdi + 16]",
        "mov r13, [rdi + 24]",
        "mov r14, [rdi + 32]",
        "mov r15, [rdi + 40]",
        "mov rsp, [rdi + 48]",
        "ldmxcsr [rdi + 56]",
        "cld",
        "ret",
    )
}

/// Calls `f(data)`.
///
/// # Safety
/// `f` must be safe to call with `data`.
#[cfg(all(target_arch = "x86_64", windows))]
#[unsafe(naked)]
pub unsafe extern "C" fn enter(f: extern "C" fn(*mut u8), data: *mut u8, point: *mut Point) {
    naked_asm!(
        "mov [r8], rbx",
        "mov [r8 + 8], rbp",
        "mov [r8 + 16], r12",
        "mov [r8 + 24], r13",
        "mov [r8 + 32], r14",
        "mov [r8 + 40], r15",
        "mov [r8 + 48], rsp",
        "stmxcsr [r8 + 56]",
        "mov [r8 + 64], rsi",
        "mov [r8 + 72], rdi",
        "movaps [r8 + 80], xmm6",
        "movaps [r8 + 96], xmm7",
        "movaps [r8 + 112], xmm8",
        "movaps [r8 + 128], xmm9",
        "movaps [r8 + 144], xmm10",
        "movaps [r8 + 160], xmm11",
        "movaps [r8 + 176], xmm12",
        "movaps [r8 + 192], xmm13",
        "movaps [r8 + 208], xmm14",
        "movaps [r8 + 224], xmm15",
        "sub rsp, 40",
        "mov rax, rcx",
        "mov rcx, rdx",
        "call rax",
        "add rsp, 40",
        "ret",
    )
}

/// Returns from the `enter` that has filled the point in the first argument register.
#[cfg(all(target_arch = "x86_64", windows))]
#[unsafe(naked)]
unsafe extern "C" fn leave() {
    naked_asm!(
        "mov rbx, [rcx]",
        "mov rbp, [rcx + 8]",
        "mov r12, [rcx + 16]",
        "mov r13, [rcx + 24]",
        "mov r14, [rcx + 32]",
        "mov r15, [rcx + 40]",
        "mov rsp, [rcx + 48]",
        "ldmxcsr [rcx + 56]",
        "mov rsi, [rcx + 64]",
        "mov rdi, [rcx + 72]",
        "movaps xmm6, [rcx + 80]",
        "movaps xmm7, [rcx + 96]",
        "movaps xmm8, [rcx + 112]",
        "movaps xmm9, [rcx + 128]",
        "movaps xmm10, [rcx + 144]",
        "movaps xmm11, [rcx + 160]",
        "movaps xmm12, [rcx + 176]",
        "movaps xmm13, [rcx + 192]",
        "movaps xmm14, [rcx + 208]",
        "movaps xmm15, [rcx + 224]",
        "cld",
        "ret",
    )
}
