//! The frame of a signal on arm64.

use bareapk_os::{Errno, Result};

use super::{Handler, Info, SA_RESTORER, UNBLOCKABLE};
use crate::cpu::Cpu;
use crate::thread::Thread;
use crate::user;

/// Offsets in the frame: `siginfo`, then `ucontext` with the registers.
const CONTEXT: u64 = 128;
const MASK: u64 = CONTEXT + 40;
const MACHINE: u64 = CONTEXT + 176;
const RESERVED: u64 = MACHINE + 288;
const FRAME: u64 = RESERVED + 4096;
/// Number of the record with the vector registers.
const FPSIMD: u32 = 0x4650_8001;

/// `mov x8, #139; svc #0`: unwinders know a signal frame by these two instructions.
const TRAMPOLINE: [u8; 8] = [0x68, 0x11, 0x80, 0xd2, 0x01, 0x00, 0x00, 0xd4];

pub fn push(thread: &mut Thread, info: &Info, handler: &Handler) -> Result<()> {
    let (top, on_alt) = super::stack_for(thread, handler);
    let c = &thread.cpu;
    // Below the frame of the kernel, a pair for the unwinder and the code that ends the handler.
    let record = (top & !15).checked_sub(32).ok_or(Errno::EFAULT)?;
    let frame = record.checked_sub(FRAME).ok_or(Errno::EFAULT)? & !15;
    let mut b = vec![0u8; FRAME as usize];
    let mut put = |at: u64, v: &[u8]| b[at as usize..at as usize + v.len()].copy_from_slice(v);
    put(0, &info.bytes());
    put(CONTEXT + 16, &thread.alt_stack.start.to_le_bytes());
    let state: u32 = if thread.alt_stack.size == 0 { 2 } else { on_alt as u32 };
    put(CONTEXT + 24, &state.to_le_bytes());
    put(CONTEXT + 32, &thread.alt_stack.size.to_le_bytes());
    put(MASK, &thread.saved_mask.unwrap_or(thread.sigmask).to_le_bytes());
    put(MACHINE, &info.address.to_le_bytes());
    for i in 0..31 {
        put(MACHINE + 8 + 8 * i, &c.x[i as usize].to_le_bytes());
    }
    put(MACHINE + 256, &c.sp.to_le_bytes());
    put(MACHINE + 264, &c.pc.to_le_bytes());
    put(MACHINE + 272, &(c.nzcv as u64).to_le_bytes());
    put(RESERVED, &FPSIMD.to_le_bytes());
    put(RESERVED + 4, &528u32.to_le_bytes());
    put(RESERVED + 8, &c.fpsr.to_le_bytes());
    put(RESERVED + 12, &c.fpcr.to_le_bytes());
    for i in 0..32 {
        put(RESERVED + 16 + 16 * i, &c.v[i as usize].to_le_bytes());
    }
    user::write_bytes(frame, &b)?;
    user::write_bytes(record, &[c.x[29], c.x[30]].map(u64::to_le_bytes).concat())?;
    user::write_bytes(record + 16, &TRAMPOLINE)?;
    let c = &mut thread.cpu;
    thread.saved_mask = None;
    c.x[0] = info.signal as u64;
    c.x[1] = frame;
    c.x[2] = frame + CONTEXT;
    c.x[29] = record;
    c.x[30] = if handler.flags & SA_RESTORER != 0 { handler.restorer } else { record + 16 };
    c.sp = frame;
    c.pc = handler.function;
    c.exclusive_size = 0;
    Ok(())
}

/// The registers come back from the frame.
pub fn pop(thread: &mut Thread) -> Result<()> {
    let frame = thread.cpu.sp;
    let b = user::read_bytes(frame, FRAME as usize)?;
    let word = |at: u64| u64::from_le_bytes(b[at as usize..at as usize + 8].try_into().unwrap_or([0; 8]));
    let attention = thread.cpu.attention;
    let mut c = Cpu { tpidr: thread.cpu.tpidr, tagging: thread.cpu.tagging, attention, ..Cpu::default() };
    for (i, x) in c.x[..31].iter_mut().enumerate() {
        *x = word(MACHINE + 8 + 8 * i as u64);
    }
    c.sp = word(MACHINE + 256);
    c.pc = word(MACHINE + 264);
    c.nzcv = word(MACHINE + 272) as u32 & 0xf000_0000;
    if word(RESERVED) as u32 == FPSIMD {
        let control = word(RESERVED + 8);
        c.fpsr = control as u32;
        c.fpcr = (control >> 32) as u32;
        for (i, v) in c.v.iter_mut().enumerate() {
            let at = RESERVED + 16 + 16 * i as u64;
            *v = word(at) as u128 | (word(at + 8) as u128) << 64;
        }
    }
    *thread.cpu = c;
    thread.sigmask = word(MASK) & !UNBLOCKABLE;
    Ok(())
}
