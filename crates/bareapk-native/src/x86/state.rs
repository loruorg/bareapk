//! The state of an x86-64 guest that does not run directly. Outside of the engine, the flags are in `host_flags` as the
//! processor has them, for signals and system calls. Inside, they are where [`expand`](super::expand) says.

use super::expand::reg::{CONTROL, DIRECTION, MM, PARITY};
use super::flags::{C, O, P, PLACES, S, Z, is_even};
use crate::cpu::{self, Cpu};

/// Bits of the flag register that are always set, and the one for the direction of work on texts.
const FIXED: u32 = 0x202;
const DOWN: u32 = 1 << 10;

/// Flags as a set of bits, from the state inside of the engine.
pub fn flags(c: &Cpu) -> u8 {
    let bit = |is_set: bool, f: u8| if is_set { f } else { 0 };
    // The carry of arm64 is the opposite.
    bit(c.nzcv & cpu::C == 0, C)
        | bit(is_even(c.x[PARITY as usize]), P)
        | bit(c.nzcv & cpu::Z != 0, Z)
        | bit(c.nzcv & cpu::N != 0, S)
        | bit(c.nzcv & cpu::V != 0, O)
}

pub fn set_flags(c: &mut Cpu, f: u8) {
    let bit = |is_set: bool, f: u32| if is_set { f } else { 0 };
    c.nzcv =
        bit(f & C == 0, cpu::C) | bit(f & Z != 0, cpu::Z) | bit(f & S != 0, cpu::N) | bit(f & O != 0, cpu::V);
    c.x[PARITY as usize] = (f & P == 0) as u64;
}

/// The flag register, and the opposite.
pub fn register(c: &Cpu) -> u32 {
    let f = flags(c);
    let set = PLACES.iter().filter(|(flag, _)| f & flag != 0).fold(FIXED, |r, (_, at)| r | 1 << at);
    set | if c.x[DIRECTION as usize] != 0 { DOWN } else { 0 }
}

pub fn set_register(c: &mut Cpu, v: u32) {
    set_flags(c, PLACES.iter().filter(|(_, at)| v >> at & 1 != 0).fold(0, |f, (flag, _)| f | flag));
    c.x[DIRECTION as usize] = (v & DOWN != 0) as u64;
}

/// Before guest code runs.
pub fn enter(c: &mut Cpu) {
    set_register(c, c.host_flags);
    c.fpcr |= cpu::FPCR_AH;
}

/// When it has stopped.
pub fn leave(c: &mut Cpu) {
    c.host_flags = register(c);
}

/// Pairs of bits in the control word of the vector unit and in the status of arm64: invalid operation, a number that is too
/// small to be normal, division by zero, too large, too small, not exact.
const NOTES: [(u32, u32); 6] = [
    (0, cpu::FPSR_IOC),
    (1, cpu::FPSR_IDC),
    (2, cpu::FPSR_DZC),
    (3, cpu::FPSR_OFC),
    (4, cpu::FPSR_UFC),
    (5, cpu::FPSR_IXC),
];
/// No error stops the program.
const MASKS: u32 = 0x1f80;
/// Bits for the way in which numbers are rounded, and those that make small numbers zero.
const ROUND: u32 = 13;
const FLUSH: u32 = 1 << 15 | 1 << 6;

/// "Up" and "down" have each other's numbers.
const fn turned(way: u32) -> u32 {
    way >> 1 & 1 | (way & 1) << 1
}

/// The control word of the vector unit.
pub fn control(c: &Cpu) -> u32 {
    let notes = NOTES.iter().filter(|(_, f)| c.fpsr & f != 0).fold(0, |v, (at, _)| v | 1 << at);
    let flush = if c.fpcr & cpu::FPCR_FZ != 0 { FLUSH } else { 0 };
    MASKS | notes | turned(c.fpcr >> 22 & 3) << ROUND | flush
}

pub fn set_control(c: &mut Cpu, v: u32) {
    c.fpsr = NOTES.iter().filter(|(at, _)| v >> at & 1 != 0).fold(0, |s, (_, f)| s | f);
    c.fpcr = cpu::FPCR_AH | turned(v >> ROUND & 3) << 22 | if v & FLUSH != 0 { cpu::FPCR_FZ } else { 0 };
}

/// The control word of the older unit after a reset. The register for it has the difference from that.
pub const OLD_CONTROL: u16 = 0x37f;

pub fn old_control(c: &Cpu) -> u16 {
    c.x[CONTROL as usize] as u16 ^ OLD_CONTROL
}

pub fn set_old_control(c: &mut Cpu, v: u16) {
    let r = &mut c.x[CONTROL as usize];
    *r = *r & !0xffff | (v ^ OLD_CONTROL) as u64;
}

/// Errors of calculations in the older unit. They are in the same register, above the control word.
pub fn old_status(c: &Cpu) -> u16 {
    (c.x[CONTROL as usize] >> 16) as u16
}

pub fn set_old_status(c: &mut Cpu, v: u16) {
    let r = &mut c.x[CONTROL as usize];
    *r = *r & 0xffff | (v as u64 & ERRORS) << 16;
}

/// The bits for errors in the status of the older unit.
const ERRORS: u64 = 0x7f;

/// Bytes of the state in memory without and with the head that `XSAVE` adds.
const LEGACY: usize = 512;
const WHOLE: usize = LEGACY + 64;
/// Offsets of the control word, of the word that tells which of its bits exist, of the older registers and of the vector
/// registers. Each register has 16 bytes.
const WORD: usize = 24;
const OLDER: usize = 32;
const REGISTERS: usize = 160;
/// Both older parts of the state are there.
const PARTS: u64 = 3;

/// The state of the vector unit as `XSAVE` stores it.
pub fn read_extended(c: &Cpu) -> Vec<u8> {
    let mut all = vec![0; WHOLE];
    all[..2].copy_from_slice(&old_control(c).to_le_bytes());
    all[2..4].copy_from_slice(&old_status(c).to_le_bytes());
    all[WORD..WORD + 4].copy_from_slice(&control(c).to_le_bytes());
    all[WORD + 4..WORD + 8].copy_from_slice(&0xffffu32.to_le_bytes());
    for (to, v) in all[OLDER..REGISTERS].as_chunks_mut::<16>().0.iter_mut().zip(&c.v[MM as usize..]) {
        // The exponent that a vector has as a number with a point.
        *to = if *v == 0 { [0; 16] } else { (*v as u64 as u128 | 0xffff << 64).to_le_bytes() };
    }
    for (to, v) in all[REGISTERS..].as_chunks_mut::<16>().0.iter_mut().zip(&c.v[..16]) {
        *to = v.to_le_bytes();
    }
    all[LEGACY..LEGACY + 8].copy_from_slice(&PARTS.to_le_bytes());
    all
}

/// Takes the state over. A part that is not there gets its first value.
pub fn write_extended(c: &mut Cpu, all: &[u8]) {
    let Some(parts) = all.get(LEGACY..LEGACY + 8) else { return };
    let (has_older, has_vectors) = (parts[0] & 1 != 0, parts[0] & 2 != 0);
    let old = if has_older { [all[0], all[1], all[2], all[3]] } else { [0x7f, 3, 0, 0] };
    set_old_control(c, u16::from_le_bytes([old[0], old[1]]));
    set_old_status(c, u16::from_le_bytes([old[2], old[3]]));
    set_control(c, u32::from_le_bytes([all[WORD], all[WORD + 1], all[WORD + 2], all[WORD + 3]]));
    for (v, from) in c.v[MM as usize..].iter_mut().zip(all[OLDER..REGISTERS].as_chunks::<16>().0) {
        *v = if has_older { u128::from_le_bytes(*from) as u64 as u128 } else { 0 };
    }
    for (v, from) in c.v[..16].iter_mut().zip(all[REGISTERS..].as_chunks::<16>().0) {
        *v = if has_vectors { u128::from_le_bytes(*from) } else { 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_go_there_and_back() {
        let mut c = Cpu::default();
        for v in [0x202, 0x203, 0x246, 0xad7 & !0x10 | 0x202, 0x602] {
            set_register(&mut c, v);
            assert_eq!(register(&c), v, "{v:#x}");
        }
        for v in [0x1f80, 0x3fa1, 0x9fc0 | 0x8000, 0x5f80] {
            set_control(&mut c, v);
            assert_eq!(control(&c), v, "{v:#x}");
        }
        (c.v[3], c.v[MM as usize], c.v[MM as usize + 7]) = (77, 88, u64::MAX as u128);
        let all = read_extended(&c);
        let mut d = Cpu::default();
        write_extended(&mut d, &all);
        assert_eq!((d.v, control(&d), old_control(&d)), (c.v, 0x5f80, OLD_CONTROL));
    }
}
