//! The frame of a signal on x86-64.

use bareapk_os::{Errno, Result};

use super::{Handler, Info, UNBLOCKABLE};
use crate::abi::x86;
use crate::cpu::Cpu;
use crate::thread::Thread;
use crate::user;

/// Offsets in the frame: the address for the return, `ucontext`, and `siginfo` behind it. The state of the vector units lies
/// above all of them.
const CONTEXT: u64 = 8;
const STACK: u64 = CONTEXT + 16;
const MACHINE: u64 = CONTEXT + 40;
const MASK: u64 = MACHINE + 256;
const INFO: u64 = MASK + 8;
const FRAME: u64 = INFO + 128;
/// Offsets in the part with the registers.
const PC: u64 = MACHINE + 128;
const FLAGS: u64 = MACHINE + 136;
const SEGMENTS: u64 = MACHINE + 144;
const FAULT: u64 = MACHINE + 176;
const VECTORS: u64 = MACHINE + 184;
/// The registers in the order of the kernel, by their numbers in instructions.
const ORDER: [usize; 16] = [8, 9, 10, 11, 12, 13, 14, 15, 7, 6, 5, 3, 2, 0, 1, 4];
/// Bits of the flag register that a program can change: carry, parity, adjust, zero, sign, trap, direction, overflow.
const CHANGEABLE: u64 = 0xdd5;

/// Words that tell a program that the state has more than the first 512 bytes, and the one behind the state.
const MORE: u32 = 0x4650_5853;
const END: u32 = 0x4650_5845;
const DESCRIPTION: usize = 464;

pub fn push(thread: &mut Thread, info: &Info, handler: &Handler) -> Result<()> {
    let (top, on_alt) = super::stack_for(thread, handler);
    let state = thread.extended().map(|s| s.to_vec()).unwrap_or_default();
    let vectors = top.checked_sub(state.len() as u64 + 64 + 4).ok_or(Errno::EFAULT)? & !63;
    // A function begins with a stack pointer 8 bytes below a multiple of 16.
    let frame = (vectors.checked_sub(FRAME).ok_or(Errno::EFAULT)? & !15) - 8;
    let c = &thread.cpu;
    let mut b = vec![0u8; FRAME as usize];
    let mut put = |at: u64, v: &[u8]| b[at as usize..at as usize + v.len()].copy_from_slice(v);
    put(0, &handler.restorer.to_le_bytes());
    // The state of the vector units is there, and the segment of the stack is right.
    put(CONTEXT, &7u64.to_le_bytes());
    put(STACK, &thread.alt_stack.start.to_le_bytes());
    let on: u32 = if thread.alt_stack.size == 0 { 2 } else { on_alt as u32 };
    put(STACK + 8, &on.to_le_bytes());
    put(STACK + 16, &thread.alt_stack.size.to_le_bytes());
    for (i, r) in ORDER.iter().enumerate() {
        put(MACHINE + 8 * i as u64, &c.x[*r].to_le_bytes());
    }
    put(PC, &c.pc.to_le_bytes());
    put(FLAGS, &(c.host_flags as u64).to_le_bytes());
    // The code and the stack segment of every program with 64 bits.
    put(SEGMENTS, &(0x33u64 | 0x2b << 48).to_le_bytes());
    put(FAULT, &info.address.to_le_bytes());
    if !state.is_empty() {
        put(VECTORS, &vectors.to_le_bytes());
    }
    put(MASK, &thread.saved_mask.unwrap_or(thread.sigmask).to_le_bytes());
    put(INFO, &info.bytes());
    if !state.is_empty() {
        user::write_bytes(vectors, &state)?;
        let parts: u64 = user::read(vectors + 512)?;
        let len = state.len() as u32;
        user::write(vectors + DESCRIPTION as u64, [MORE, len + 4, parts as u32, (parts >> 32) as u32, len])?;
        user::write(vectors + len as u64, END)?;
    }
    user::write_bytes(frame, &b)?;
    let c = &mut thread.cpu;
    thread.saved_mask = None;
    c.x[x86::RDI] = info.signal as u64;
    c.x[x86::RSI] = frame + INFO;
    c.x[x86::RDX] = frame + CONTEXT;
    c.x[x86::RAX] = 0;
    c.x[x86::RSP] = frame;
    c.pc = handler.function;
    c.host_flags = 0;
    Ok(())
}

/// The registers come back from the frame. The C library has taken the address for the return from the stack already.
pub fn pop(thread: &mut Thread) -> Result<()> {
    let frame = thread.cpu.x[x86::RSP] - 8;
    let b = user::read_bytes(frame, FRAME as usize)?;
    let word = |at: u64| u64::from_le_bytes(b[at as usize..at as usize + 8].try_into().unwrap_or([0; 8]));
    let attention = thread.cpu.attention;
    let mut c = Cpu { tpidr: thread.cpu.tpidr, attention, v: thread.cpu.v, ..Cpu::default() };
    for (i, r) in ORDER.iter().enumerate() {
        c.x[*r] = word(MACHINE + 8 * i as u64);
    }
    c.pc = word(PC);
    c.host_flags = (word(FLAGS) & CHANGEABLE | 0x202) as u32;
    *thread.cpu = c;
    let vectors = word(VECTORS);
    if let Some(state) = thread.extended()
        && vectors != 0
    {
        let old: [u8; 512] = user::read(vectors)?;
        let whole =
            u32::from_le_bytes(old[DESCRIPTION..DESCRIPTION + 4].try_into().unwrap_or([0; 4])) == MORE;
        let new = user::read_bytes(vectors, if whole { state.len() } else { 512 })?;
        // The list of parts must have none that this processor lacks, and the rest of the head is zero.
        let before: [u8; 8] = state[512..520].try_into().unwrap_or([0; 8]);
        state[..new.len()].copy_from_slice(&new);
        if !whole {
            state[512..520].copy_from_slice(&(u64::from_le_bytes(before) | 3).to_le_bytes());
        }
        crate::x86::clean_state(state);
    }
    thread.sigmask = word(MASK) & !UNBLOCKABLE;
    Ok(())
}
