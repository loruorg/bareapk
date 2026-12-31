//! The few instructions that translations add.

use super::super::code::TARGETS;

/// The first free register.
pub const T0: u8 = 16;
/// The second one.
pub const T1: u8 = 17;
/// Has the stack pointer of the guest.
pub const STACK: u8 = 28;
/// The stack pointer in the place of a base register, else zero.
pub const SP: u8 = 31;

/// Offsets in the frame that the host's stack pointer points at.
pub mod frame {
    /// The address of the state of the guest.
    pub const CPU: u32 = 0;
    pub const TARGETS: u32 = 8;
    /// The address of the flag that asks for attention.
    pub const ATTENTION: u32 = 16;
    /// The guest's thread register.
    pub const THREAD: u32 = 24;
    /// The guest's `x16`, `x17`, `x18` and `x28`.
    pub const SLOTS: u32 = 32;
    /// Two registers that an instruction has borrowed.
    pub const SAVED: u32 = 64;
    pub const REASON: u32 = 80;
    pub const CONTROL: u32 = 88;
    pub const GENERAL: u32 = 96;
    pub const VECTOR: u32 = 192;
    pub const SIZE: u32 = 256;
}

/// The place in the frame of a guest register that has none in the host.
pub const fn slot(r: u8) -> Option<u32> {
    match r {
        16 => Some(frame::SLOTS),
        17 => Some(frame::SLOTS + 8),
        18 => Some(frame::SLOTS + 16),
        28 => Some(frame::SLOTS + 24),
        _ => None,
    }
}

const fn three(op: u32, rd: u8, rn: u8, rm: u8) -> u32 {
    op | (rm as u32) << 16 | (rn as u32) << 5 | rd as u32
}

/// Loads 8 bytes. The offset is a multiple of 8.
pub const fn load(rt: u8, rn: u8, offset: u32) -> u32 {
    three(0xf940_0000 | (offset / 8) << 10, rt, rn, 0)
}

/// Loads 4 bytes.
pub const fn load_word(rt: u8, rn: u8, offset: u32) -> u32 {
    three(0xb940_0000 | (offset / 4) << 10, rt, rn, 0)
}

pub const fn store(rt: u8, rn: u8, offset: u32) -> u32 {
    three(0xf900_0000 | (offset / 8) << 10, rt, rn, 0)
}

pub const fn copy(rd: u8, rm: u8) -> u32 {
    three(0xaa00_0000, rd, 31, rm)
}

pub const fn subtract(rd: u8, rn: u8, rm: u8) -> u32 {
    three(0xcb00_0000, rd, rn, rm)
}

/// Which entry of a table with [`TARGETS`] of them belongs to an address. The addresses of arm64 code are multiples of 4. Those of
/// others are not, so all of their lowest bits count.
pub const fn index(is_expanded: bool, pc: u64) -> usize {
    (if is_expanded { pc } else { pc >> 2 }) as usize % TARGETS
}

/// Puts the [`index`] for the address in `rn` into the address of a table, whose entries have 16 bytes.
pub const fn insert_index(is_expanded: bool, rd: u8, rn: u8) -> u32 {
    // The lowest 12 bits go to bit 4, or the lowest 14 to bit 2, where the first two are zero.
    let (from, count) = if is_expanded { (60, 12) } else { (62, 14) };
    three(0xb340_0000 | from << 16 | (count - 1) << 10, rd, rn, 0)
}

pub const fn jump_register(rn: u8) -> u32 {
    0xd61f_0000 | (rn as u32) << 5
}

/// Jumps over this many bytes.
pub const fn jump(distance: i32) -> u32 {
    0x1400_0000 | (distance >> 2) as u32 & 0x3ff_ffff
}

/// Jumps when a register of 64 or 32 bits is not zero. The distance comes later.
pub const fn jump_if_set(wide: bool, rt: u8) -> u32 {
    0x3500_0000 | (wide as u32) << 31 | rt as u32
}

/// The shortest way to a constant.
pub fn constant(rd: u8, v: u64, out: &mut Vec<u32>) {
    let part = |i: u32| (v >> (16 * i)) as u32 & 0xffff;
    let zeros = (0..4).filter(|i| part(*i) == 0).count();
    let ones = (0..4).filter(|i| part(*i) == 0xffff).count();
    let (first, skip, flip) = if ones > zeros { (0x9280_0000, 0xffff, 0xffff) } else { (0xd280_0000, 0, 0) };
    let mut started = false;
    for i in 0..4 {
        if part(i) == skip && !(i == 3 && !started) {
            continue;
        }
        let (op, bits) = if started { (0xf280_0000, part(i)) } else { (first, part(i) ^ flip) };
        out.push(op | i << 21 | bits << 5 | rd as u32);
        started = true;
    }
}
