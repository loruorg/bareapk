//! The frame of a signal on 32-bit Arm.

use bareapk_os::{Errno, Result};

use super::{Handler, Info, SA_RESTORER, SA_SIGINFO, UNBLOCKABLE};
use crate::a32::expand::reg;
use crate::a32::op::key;
use crate::cpu::Cpu;
use crate::thread::Thread;
use crate::user;

/// Offsets in `ucontext`: the other stack, the registers, the mask, and a part for the state of other units.
const STACK: usize = 8;
const MACHINE: usize = 20;
const MASK: usize = 104;
const UNITS: usize = 232;
/// `ucontext`, and four words for the code that ends the handler.
const CONTEXT: usize = 744;
const FRAME: usize = CONTEXT + 16;
/// Offsets in the part with the registers.
const REGISTERS: usize = MACHINE + 12;
const FLAGS: usize = MACHINE + 76;
const FAULT: usize = MACHINE + 80;
/// The number and the size of the record with the vector registers.
const VFP: [u32; 2] = [0x5646_5001, 288];
const T32: u32 = 1 << 5;

/// The word with the condition flags, those of `SEL`, saturation and the instruction set.
fn status(c: &Cpu) -> u32 {
    let ge = (0..4).fold(0, |m, i| m | (c.x[reg::GE as usize] as u32 >> (8 * i) & 1) << i);
    let large = (c.x[reg::Q as usize] != 0) as u32;
    // What an `IT` has left lies in two parts.
    let then = (c.pc >> 32) as u32 & 0xff;
    let then = (then & 3) << 25 | (then >> 2) << 10;
    c.nzcv & 0xf000_0000 | large << 27 | then | ge << 16 | 0x10 | if c.pc & 1 != 0 { T32 } else { 0 }
}

pub fn push(thread: &mut Thread, info: &Info, handler: &Handler) -> Result<()> {
    let (top, on_alt) = super::stack_for(thread, handler);
    let full = handler.flags & SA_SIGINFO != 0;
    let head = if full { 128 } else { 0 };
    let frame = top.checked_sub((head + FRAME) as u64).ok_or(Errno::EFAULT)? & !7;
    let c = &thread.cpu;
    let mut b = vec![0u8; head + FRAME];
    let mut put = |at: usize, v: u32| b[head + at..head + at + 4].copy_from_slice(&v.to_le_bytes());
    put(STACK, thread.alt_stack.start as u32);
    put(STACK + 4, if thread.alt_stack.size == 0 { 2 } else { on_alt as u32 });
    put(STACK + 8, thread.alt_stack.size as u32);
    let mask = thread.saved_mask.unwrap_or(thread.sigmask);
    put(MACHINE + 8, mask as u32);
    for (i, x) in c.x[..15].iter().enumerate() {
        put(REGISTERS + 4 * i, *x as u32);
    }
    put(REGISTERS + 60, c.pc as u32 & !1);
    put(FLAGS, status(c));
    put(FAULT, info.address as u32);
    put(MASK, mask as u32);
    put(MASK + 4, (mask >> 32) as u32);
    put(UNITS, VFP[0]);
    put(UNITS + 4, VFP[1]);
    for (i, v) in c.v[..16].iter().enumerate() {
        (0..4).for_each(|k| put(UNITS + 8 + 16 * i + 4 * k, (v >> (32 * k)) as u32));
    }
    put(UNITS + 264, c.fpcr | c.fpsr | c.x[reg::FP_FLAGS as usize] as u32);
    // `mov r7, #173; svc #0`, or 119 for a frame without the details.
    put(CONTEXT, 0xe3a0_7000 | if full { 173 } else { 119 });
    put(CONTEXT + 4, 0xef00_0000);
    if full {
        let words = [info.signal as u32, 0, info.code as u32, info.address as u32];
        for (i, w) in words.iter().enumerate() {
            b[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        // The user behind the process, and a value, for signals that a program has sent.
        b[16..20].copy_from_slice(&((info.address >> 32) as u32).to_le_bytes());
        b[20..24].copy_from_slice(&(info.value as u32).to_le_bytes());
    }
    user::write_bytes(frame, &b)?;
    let c = &mut thread.cpu;
    thread.saved_mask = None;
    let frame = frame as u32 as u64;
    c.x[0] = info.signal as u64;
    if full {
        (c.x[1], c.x[2]) = (frame, frame + head as u64);
    }
    c.x[13] = frame;
    c.x[14] =
        if handler.flags & SA_RESTORER != 0 { handler.restorer } else { frame + (head + CONTEXT) as u64 };
    c.pc = handler.function;
    c.exclusive_size = 0;
    Ok(())
}

/// The registers come back from the frame.
pub fn pop(thread: &mut Thread, full: bool) -> Result<()> {
    let head = if full { 128 } else { 0 };
    let b = user::read_bytes(thread.cpu.x[13] + head, FRAME)?;
    let word = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let c = &mut thread.cpu;
    for (i, x) in c.x[..15].iter_mut().enumerate() {
        *x = word(REGISTERS + 4 * i) as u64;
    }
    let flags = word(FLAGS);
    let then = flags >> 25 & 3 | (flags >> 10 & 0x3f) << 2;
    let pc = word(REGISTERS + 60);
    c.pc = if flags & T32 != 0 { key(pc | 1, then as u8) } else { key(pc & !3, 0) };
    c.nzcv = flags & 0xf000_0000;
    c.x[reg::Q as usize] = (flags >> 27 & 1) as u64;
    let ge = (0..4).fold(0u32, |m, i| m | ((flags >> (16 + i) & 1) * 0xff) << (8 * i));
    c.x[reg::GE as usize] = ge as u64;
    if [word(UNITS), word(UNITS + 4)] == VFP {
        for (i, v) in c.v[..16].iter_mut().enumerate() {
            *v = (0..4).fold(0, |v, k| v | (word(UNITS + 8 + 16 * i + 4 * k) as u128) << (32 * k));
        }
        let control = word(UNITS + 264);
        (c.fpcr, c.fpsr) = (control & crate::cpu::FPCR_MASK, control & crate::cpu::FPSR_MASK);
        c.x[reg::FP_FLAGS as usize] = (control & 0xf000_0000) as u64;
    }
    c.exclusive_size = 0;
    thread.sigmask = (word(MASK) as u64 | (word(MASK + 4) as u64) << 32) & !UNBLOCKABLE;
    Ok(())
}
