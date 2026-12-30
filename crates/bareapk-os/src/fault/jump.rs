//! The way back from a fault: registers are saved before a call and put back when it does not return.

use std::arch::naked_asm;

use super::{Context, Fault};

/// The registers that a call keeps, at the time of `enter`.
#[repr(C)]
#[cfg_attr(target_arch = "x86_64", repr(align(16)))]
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

/// Calls `f(data)`.
///
/// # Safety
/// `f` must be safe to call with `data`.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
pub unsafe extern "C" fn enter(f: extern "C" fn(*mut u8), data: *mut u8, point: *mut Point) {
    naked_asm!(
        "sd ra, 0(a2)",
        "sd sp, 8(a2)",
        "sd s0, 16(a2)",
        "sd s1, 24(a2)",
        "sd s2, 32(a2)",
        "sd s3, 40(a2)",
        "sd s4, 48(a2)",
        "sd s5, 56(a2)",
        "sd s6, 64(a2)",
        "sd s7, 72(a2)",
        "sd s8, 80(a2)",
        "sd s9, 88(a2)",
        "sd s10, 96(a2)",
        "sd s11, 104(a2)",
        "fsd fs0, 112(a2)",
        "fsd fs1, 120(a2)",
        "fsd fs2, 128(a2)",
        "fsd fs3, 136(a2)",
        "fsd fs4, 144(a2)",
        "fsd fs5, 152(a2)",
        "fsd fs6, 160(a2)",
        "fsd fs7, 168(a2)",
        "fsd fs8, 176(a2)",
        "fsd fs9, 184(a2)",
        "fsd fs10, 192(a2)",
        "fsd fs11, 200(a2)",
        "frcsr t0",
        "sd t0, 208(a2)",
        "addi sp, sp, -16",
        "sd ra, 8(sp)",
        "mv t0, a0",
        "mv a0, a1",
        "jalr t0",
        "ld ra, 8(sp)",
        "addi sp, sp, 16",
        "ret",
    )
}

/// Returns from the `enter` that has filled the point in the first argument register.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn leave() {
    naked_asm!(
        "ld ra, 0(a0)",
        "ld sp, 8(a0)",
        "ld s0, 16(a0)",
        "ld s1, 24(a0)",
        "ld s2, 32(a0)",
        "ld s3, 40(a0)",
        "ld s4, 48(a0)",
        "ld s5, 56(a0)",
        "ld s6, 64(a0)",
        "ld s7, 72(a0)",
        "ld s8, 80(a0)",
        "ld s9, 88(a0)",
        "ld s10, 96(a0)",
        "ld s11, 104(a0)",
        "fld fs0, 112(a0)",
        "fld fs1, 120(a0)",
        "fld fs2, 128(a0)",
        "fld fs3, 136(a0)",
        "fld fs4, 144(a0)",
        "fld fs5, 152(a0)",
        "fld fs6, 160(a0)",
        "fld fs7, 168(a0)",
        "fld fs8, 176(a0)",
        "fld fs9, 184(a0)",
        "fld fs10, 192(a0)",
        "fld fs11, 200(a0)",
        "ld t0, 208(a0)",
        "fscsr t0",
        "ret",
    )
}

/// Calls `f(data)`.
///
/// # Safety
/// `f` must be safe to call with `data`.
#[cfg(target_arch = "loongarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn enter(f: extern "C" fn(*mut u8), data: *mut u8, point: *mut Point) {
    naked_asm!(
        "st.d $ra, $a2, 0",
        "st.d $sp, $a2, 8",
        "st.d $fp, $a2, 16",
        "st.d $s0, $a2, 24",
        "st.d $s1, $a2, 32",
        "st.d $s2, $a2, 40",
        "st.d $s3, $a2, 48",
        "st.d $s4, $a2, 56",
        "st.d $s5, $a2, 64",
        "st.d $s6, $a2, 72",
        "st.d $s7, $a2, 80",
        "st.d $s8, $a2, 88",
        "fst.d $fs0, $a2, 96",
        "fst.d $fs1, $a2, 104",
        "fst.d $fs2, $a2, 112",
        "fst.d $fs3, $a2, 120",
        "fst.d $fs4, $a2, 128",
        "fst.d $fs5, $a2, 136",
        "fst.d $fs6, $a2, 144",
        "fst.d $fs7, $a2, 152",
        "movfcsr2gr $t0, $fcsr0",
        "st.d $t0, $a2, 160",
        "addi.d $sp, $sp, -16",
        "st.d $ra, $sp, 8",
        "move $t0, $a0",
        "move $a0, $a1",
        "jirl $ra, $t0, 0",
        "ld.d $ra, $sp, 8",
        "addi.d $sp, $sp, 16",
        "jr $ra",
    )
}

/// Returns from the `enter` that has filled the point in the first argument register.
#[cfg(target_arch = "loongarch64")]
#[unsafe(naked)]
unsafe extern "C" fn leave() {
    naked_asm!(
        "ld.d $ra, $a0, 0",
        "ld.d $sp, $a0, 8",
        "ld.d $fp, $a0, 16",
        "ld.d $s0, $a0, 24",
        "ld.d $s1, $a0, 32",
        "ld.d $s2, $a0, 40",
        "ld.d $s3, $a0, 48",
        "ld.d $s4, $a0, 56",
        "ld.d $s5, $a0, 64",
        "ld.d $s6, $a0, 72",
        "ld.d $s7, $a0, 80",
        "ld.d $s8, $a0, 88",
        "fld.d $fs0, $a0, 96",
        "fld.d $fs1, $a0, 104",
        "fld.d $fs2, $a0, 112",
        "fld.d $fs3, $a0, 120",
        "fld.d $fs4, $a0, 128",
        "fld.d $fs5, $a0, 136",
        "fld.d $fs6, $a0, 144",
        "fld.d $fs7, $a0, 152",
        "ld.d $t0, $a0, 160",
        "movgr2fcsr $fcsr0, $t0",
        "jr $ra",
    )
}
