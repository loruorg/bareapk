//! The way into copied code on arm64 and out of it.

use std::arch::{asm, naked_asm};
use std::cell::Cell;
use std::mem::offset_of;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_os::fault::Context;

use super::super::code::{Options, Translation};
use super::super::cpu::{Cpu, FPSR_MASK};
use super::super::notes::Reader;
use super::super::region::Region;
use super::asm::{self, STACK, frame, jump, slot, store};
use super::emit::borrowed_of;
use crate::abi::Abi;

/// The entry for an address in the table of a thread.
pub fn index(guest: Abi, pc: u64) -> usize {
    asm::index(guest != Abi::Arm64, pc)
}

/// Kinds of translations of the same code.
pub const KINDS: usize = 1;

pub fn kind(_: &Cpu) -> usize {
    0
}

/// What a fault in a region needs to know.
pub struct Recovery {
    /// See [`notes`](super::super::notes). The second number of a place has the borrowed registers.
    pub notes: Box<[u8]>,
}

/// Things at the start of each piece of code memory.
pub struct Runtime {
    leave: u64,
    able: Able,
}

/// What not every host can do.
#[derive(Clone, Copy)]
pub struct Able {
    /// `DC ZVA` clears as many bytes on this host as the guest expects.
    pub clears: bool,
    /// There is an instruction that turns the carry around.
    pub turns_carry: bool,
}

impl Runtime {
    /// Copied code needs nothing in front of it.
    pub fn way_in(&self) -> u64 {
        0
    }

    /// The bytes belong to the address `base`.
    pub fn new(base: u64, _: Options) -> (Runtime, Vec<u8>) {
        // The way out lies far away in the program, so the code jumps to it through a step nearby.
        let step = [
            store(17, 31, frame::REASON),
            // Loads the address behind the jump.
            0x5800_0040 | 17,
            0xd61f_0220,
        ];
        let mut bytes: Vec<u8> = step.iter().flat_map(|w| w.to_le_bytes()).collect();
        bytes.extend((leave_code as *const () as u64).to_le_bytes());
        let size: u64;
        // SAFETY: programs may read this register, which tells how much `DC ZVA` clears.
        unsafe { asm!("mrs {}, dczid_el0", out(reg) size) };
        let runtime = Runtime {
            leave: base,
            able: Able { clears: size == 4, turns_carry: std::arch::is_aarch64_feature_detected!("flagm") },
        };
        (runtime, bytes)
    }
}

pub fn able() -> bool {
    true
}

/// Makes code memory writable for this thread, and not executable for it, as macOS wants it.
fn open<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(target_vendor = "apple")]
    // SAFETY: the thread runs no code in this memory before the second call.
    unsafe {
        libc::pthread_jit_write_protect_np(0);
        let r = f();
        libc::pthread_jit_write_protect_np(1);
        r
    }
    #[cfg(not(target_vendor = "apple"))]
    f()
}

/// Lets all processors see new instructions.
fn publish(at: *const u8, len: usize) {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn sys_icache_invalidate(start: *const std::ffi::c_void, len: usize);
        }
        // SAFETY: the range is code memory.
        unsafe { sys_icache_invalidate(at.cast(), len) };
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: the range is code memory of this process.
        unsafe { FlushInstructionCache(GetCurrentProcess(), at.cast(), len) };
    }
    #[cfg(not(any(target_vendor = "apple", windows)))]
    // SAFETY: programs may use these instructions on memory that they can read.
    unsafe {
        let kinds: u64;
        asm!("mrs {}, ctr_el0", out(reg) kinds);
        let (data, code) = (4usize << (kinds >> 16 & 15), 4usize << (kinds & 15));
        let (start, end) = (at as usize, at as usize + len);
        for line in (start & !(data - 1)..end).step_by(data) {
            asm!("dc cvau, {}", in(reg) line);
        }
        asm!("dsb ish");
        for line in (start & !(code - 1)..end).step_by(code) {
            asm!("ic ivau, {}", in(reg) line);
        }
        asm!("dsb ish", "isb");
    }
}

/// Writes new code. Nobody runs it yet.
pub fn write(to: *mut u8, code: &[u8]) {
    // SAFETY: the caller has checked the room in its code memory.
    open(|| unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), to, code.len()) });
    publish(to, code.len());
}

pub fn translate(
    region: &mut Region,
    base: u64,
    runtime: &Runtime,
    _library: Option<(u64, usize)>,
) -> Translation {
    super::emit::translate(region, base, runtime.leave, runtime.able)
}

/// Changes where a jump goes. Other threads may run it: they see the old or the new one.
pub fn connect(site: u64, to: u64) {
    let distance = to.wrapping_sub(site) as i64;
    // Another piece of code memory may be too far away. Then the jump stays as it is.
    if (-(1 << 27)..1 << 27).contains(&distance) {
        let p = site as usize as *mut u32;
        // SAFETY: the site is a jump in code memory, which lives as long as the translations.
        open(|| unsafe { AtomicU32::from_ptr(p) }.store(jump(distance as i32), Ordering::Release));
        publish(p.cast(), 4);
    }
}

/// Lets a jump go to the code behind it, which asks the runtime.
pub fn disconnect(site: u64) {
    connect(site, site + 4);
}

pub fn enter(cpu: &mut Cpu, entry: u64, _way_in: u64) -> u32 {
    // SAFETY: `entry` is the start of a block, and the state lives through the call. A fault ends in `recover`.
    let why = unsafe { enter_code(cpu, entry) };
    cpu.fpsr &= FPSR_MASK;
    why
}

/// Copied code calls no functions, so there is nothing to do.
pub fn fault_in_helper(_: &mut Cpu) {}

/// After an exception in translated code that no access to memory has made: a processor can still have the bytes that were there
/// before the code. True when the thread goes on where it was. The second time at the same place, the exception is real.
pub fn sees_new_code(pc: usize) -> bool {
    thread_local! {
        static LAST: Cell<usize> = const { Cell::new(0) };
    }
    if LAST.replace(pc) == pc {
        LAST.set(0);
        return false;
    }
    #[cfg(test)]
    super::super::broken::arrive(pc);
    publish(pc as *const u8, 4);
    true
}

/// Puts the registers of the guest back into the state after a fault at `at` in the code of the region that begins at `entry`.
pub fn recover(context: &mut Context<'_>, notes: &[u8], entry: u64, at: u32, cpu: &mut Cpu) -> bool {
    let Some(place) = Reader(notes).find(entry, at) else { return false };
    let borrowed = borrowed_of(place.set);
    cpu.pc = place.pc;
    let frame = context.register(31);
    // SAFETY: the stack pointer of the host points at the frame while copied code runs.
    let field = |offset: u32| unsafe { ((frame + offset as u64) as usize as *const u64).read() };
    for r in 0..31u8 {
        cpu.x[r as usize] = match slot(r) {
            Some(slot) => field(slot),
            None => match borrowed.iter().position(|b| *b == r) {
                Some(k) => field(frame::SAVED + 8 * k as u32),
                None => context.register(r as usize),
            },
        };
    }
    cpu.sp = context.register(STACK as usize);
    cpu.tpidr = field(frame::THREAD);
    cpu.nzcv = context.flags() as u32 & 0xf000_0000;
    let vectors = context.vectors();
    if !vectors.is_null() {
        for (r, v) in cpu.v.iter_mut().enumerate() {
            // SAFETY: the context has 32 registers of 16 bytes.
            *v = unsafe { vectors.add(r).read_unaligned() };
        }
    }
    cpu.fpsr = context.vector_status() & FPSR_MASK;
    true
}

/// Saves the registers of the host, and jumps into copied code.
#[unsafe(naked)]
unsafe extern "C" fn enter_code(cpu: *mut Cpu, entry: u64) -> u32 {
    naked_asm!(
        "sub sp, sp, {size}",
        "stp x19, x20, [sp, {general}]",
        "stp x21, x22, [sp, {general} + 16]",
        "stp x23, x24, [sp, {general} + 32]",
        "stp x25, x26, [sp, {general} + 48]",
        "stp x27, x28, [sp, {general} + 64]",
        "stp x29, x30, [sp, {general} + 80]",
        "stp d8, d9, [sp, {vector}]",
        "stp d10, d11, [sp, {vector} + 16]",
        "stp d12, d13, [sp, {vector} + 32]",
        "stp d14, d15, [sp, {vector} + 48]",
        "mov x17, x1",
        "str x0, [sp, {f_cpu}]",
        "ldr x2, [x0, {targets}]",
        "add x3, x0, {attention}",
        "stp x2, x3, [sp, {f_targets}]",
        "ldr x2, [x0, {tpidr}]",
        "str x2, [sp, {f_thread}]",
        "ldp x2, x3, [x0, {x} + 128]",
        "stp x2, x3, [sp, {f_slots}]",
        "ldr x2, [x0, {x} + 144]",
        "ldr x3, [x0, {x} + 224]",
        "stp x2, x3, [sp, {f_slots} + 16]",
        // Changes of the control register are slow.
        "mrs x2, fpcr",
        "str x2, [sp, {f_control}]",
        "ldr w3, [x0, {fpcr}]",
        "cmp x2, x3",
        "b.eq 2f",
        "msr fpcr, x3",
        "2:",
        "ldr w2, [x0, {fpsr}]",
        "msr fpsr, x2",
        "ldr w2, [x0, {nzcv}]",
        "msr nzcv, x2",
        "ldp q0, q1, [x0, {v}]",
        "ldp q2, q3, [x0, {v} + 32]",
        "ldp q4, q5, [x0, {v} + 64]",
        "ldp q6, q7, [x0, {v} + 96]",
        "ldp q8, q9, [x0, {v} + 128]",
        "ldp q10, q11, [x0, {v} + 160]",
        "ldp q12, q13, [x0, {v} + 192]",
        "ldp q14, q15, [x0, {v} + 224]",
        "ldp q16, q17, [x0, {v} + 256]",
        "ldp q18, q19, [x0, {v} + 288]",
        "ldp q20, q21, [x0, {v} + 320]",
        "ldp q22, q23, [x0, {v} + 352]",
        "ldp q24, q25, [x0, {v} + 384]",
        "ldp q26, q27, [x0, {v} + 416]",
        "ldp q28, q29, [x0, {v} + 448]",
        "ldp q30, q31, [x0, {v} + 480]",
        "ldp x2, x3, [x0, {x} + 16]",
        "ldp x4, x5, [x0, {x} + 32]",
        "ldp x6, x7, [x0, {x} + 48]",
        "ldp x8, x9, [x0, {x} + 64]",
        "ldp x10, x11, [x0, {x} + 80]",
        "ldp x12, x13, [x0, {x} + 96]",
        "ldp x14, x15, [x0, {x} + 112]",
        "ldp x19, x20, [x0, {x} + 152]",
        "ldp x21, x22, [x0, {x} + 168]",
        "ldp x23, x24, [x0, {x} + 184]",
        "ldp x25, x26, [x0, {x} + 200]",
        "ldr x27, [x0, {x} + 216]",
        "ldr x28, [x0, {stack}]",
        "ldp x29, x30, [x0, {x} + 232]",
        "ldp x0, x1, [x0, {x}]",
        "br x17",
        size = const frame::SIZE,
        general = const frame::GENERAL,
        vector = const frame::VECTOR,
        f_cpu = const frame::CPU,
        f_targets = const frame::TARGETS,
        f_thread = const frame::THREAD,
        f_slots = const frame::SLOTS,
        f_control = const frame::CONTROL,
        targets = const offset_of!(Cpu, targets),
        attention = const offset_of!(Cpu, attention),
        tpidr = const offset_of!(Cpu, tpidr),
        fpcr = const offset_of!(Cpu, fpcr),
        fpsr = const offset_of!(Cpu, fpsr),
        nzcv = const offset_of!(Cpu, nzcv),
        x = const offset_of!(Cpu, x),
        v = const offset_of!(Cpu, v),
        stack = const offset_of!(Cpu, sp),
    )
}

/// The end of `enter_code`. The guest's address is in `x16`, and the reason in the frame.
#[unsafe(naked)]
unsafe extern "C" fn leave_code() {
    naked_asm!(
        "ldr x17, [sp, {f_cpu}]",
        "str x16, [x17, {pc}]",
        "stp x0, x1, [x17, {x}]",
        "stp x2, x3, [x17, {x} + 16]",
        "stp x4, x5, [x17, {x} + 32]",
        "stp x6, x7, [x17, {x} + 48]",
        "stp x8, x9, [x17, {x} + 64]",
        "stp x10, x11, [x17, {x} + 80]",
        "stp x12, x13, [x17, {x} + 96]",
        "stp x14, x15, [x17, {x} + 112]",
        "stp x19, x20, [x17, {x} + 152]",
        "stp x21, x22, [x17, {x} + 168]",
        "stp x23, x24, [x17, {x} + 184]",
        "stp x25, x26, [x17, {x} + 200]",
        "str x27, [x17, {x} + 216]",
        "str x28, [x17, {stack}]",
        "stp x29, x30, [x17, {x} + 232]",
        "ldp x0, x1, [sp, {f_slots}]",
        "stp x0, x1, [x17, {x} + 128]",
        "ldp x0, x1, [sp, {f_slots} + 16]",
        "str x0, [x17, {x} + 144]",
        "str x1, [x17, {x} + 224]",
        "ldr x0, [sp, {f_thread}]",
        "str x0, [x17, {tpidr}]",
        "mrs x0, nzcv",
        "str w0, [x17, {nzcv}]",
        "mrs x0, fpsr",
        "str w0, [x17, {fpsr}]",
        "stp q0, q1, [x17, {v}]",
        "stp q2, q3, [x17, {v} + 32]",
        "stp q4, q5, [x17, {v} + 64]",
        "stp q6, q7, [x17, {v} + 96]",
        "stp q8, q9, [x17, {v} + 128]",
        "stp q10, q11, [x17, {v} + 160]",
        "stp q12, q13, [x17, {v} + 192]",
        "stp q14, q15, [x17, {v} + 224]",
        "stp q16, q17, [x17, {v} + 256]",
        "stp q18, q19, [x17, {v} + 288]",
        "stp q20, q21, [x17, {v} + 320]",
        "stp q22, q23, [x17, {v} + 352]",
        "stp q24, q25, [x17, {v} + 384]",
        "stp q26, q27, [x17, {v} + 416]",
        "stp q28, q29, [x17, {v} + 448]",
        "stp q30, q31, [x17, {v} + 480]",
        "ldr x0, [sp, {f_control}]",
        "ldr w1, [x17, {fpcr}]",
        "cmp x0, x1",
        "b.eq 2f",
        "msr fpcr, x0",
        "2:",
        "ldr w0, [sp, {f_reason}]",
        "ldp x19, x20, [sp, {general}]",
        "ldp x21, x22, [sp, {general} + 16]",
        "ldp x23, x24, [sp, {general} + 32]",
        "ldp x25, x26, [sp, {general} + 48]",
        "ldp x27, x28, [sp, {general} + 64]",
        "ldp x29, x30, [sp, {general} + 80]",
        "ldp d8, d9, [sp, {vector}]",
        "ldp d10, d11, [sp, {vector} + 16]",
        "ldp d12, d13, [sp, {vector} + 32]",
        "ldp d14, d15, [sp, {vector} + 48]",
        "add sp, sp, {size}",
        "ret",
        size = const frame::SIZE,
        general = const frame::GENERAL,
        vector = const frame::VECTOR,
        f_cpu = const frame::CPU,
        f_thread = const frame::THREAD,
        f_slots = const frame::SLOTS,
        f_control = const frame::CONTROL,
        f_reason = const frame::REASON,
        pc = const offset_of!(Cpu, pc),
        tpidr = const offset_of!(Cpu, tpidr),
        fpcr = const offset_of!(Cpu, fpcr),
        fpsr = const offset_of!(Cpu, fpsr),
        nzcv = const offset_of!(Cpu, nzcv),
        x = const offset_of!(Cpu, x),
        v = const offset_of!(Cpu, v),
        stack = const offset_of!(Cpu, sp),
    )
}
