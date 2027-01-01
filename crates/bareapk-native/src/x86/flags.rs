//! The status flags that x86-64 instructions read and write.

use super::decode::{Inst, Map, Prefix};

/// Carry, parity, zero, sign, overflow. Nothing reads the sixth one, which was for decimal numbers.
pub const C: u8 = 1;
pub const P: u8 = 2;
pub const Z: u8 = 4;
pub const S: u8 = 8;
pub const O: u8 = 16;
pub const ALL: u8 = C | P | Z | S | O;

/// Places of the flags in the flag register.
pub const PLACES: [(u8, u32); 5] = [(C, 0), (P, 2), (Z, 6), (S, 7), (O, 11)];

/// The flag register behind a comparison of two numbers.
pub fn compare(a: u64, b: u64) -> u32 {
    let r = a.wrapping_sub(b);
    let bits = [
        (a < b, 0),
        ((r as u8).count_ones().is_multiple_of(2), 2),
        ((a ^ b ^ r) & 16 != 0, 4),
        (r == 0, 6),
        (r >> 63 != 0, 7),
        ((a ^ b) & (a ^ r) & 1 << 63 != 0, 11),
    ];
    // Interrupts are on, and one bit is always set.
    bits.iter().fold(0x202, |all, (is_set, at)| all | (*is_set as u32) << at)
}

/// The flags that a condition reads. It has four bits, of which the lowest turns it around.
pub fn of_condition(cc: u8) -> u8 {
    [O, C, Z, C | Z, S, P, S | O, Z | S | O][(cc >> 1 & 7) as usize]
}

/// How far a shift by a constant goes.
pub fn distance(i: &Inst) -> u8 {
    let count = if matches!((i.map, i.code), (Map::One, 0xd0 | 0xd1)) { 1 } else { i.imm as u8 };
    count & if i.wide { 63 } else { 31 }
}

/// The flags that an instruction reads, and those that have another value behind it in every case. Values that the processor
/// does not define count as written.
pub fn of(i: &Inst) -> (u8, u8) {
    let sum = |op: u8| (if op == 2 || op == 3 { C } else { 0 }, ALL);
    // Turns change two flags, and those through the carry read it.
    let turn = |group: u8| match group {
        0 | 1 => (0, C | O),
        2 | 3 => (C, C | O),
        _ => (0, ALL),
    };
    match (i.map, i.code) {
        (Map::One, c @ 0..0x40) if c & 7 < 6 => sum(c >> 3),
        (Map::One, 0x80 | 0x81 | 0x83) => sum(i.group()),
        (Map::One, 0x70..=0x7f) | (Map::Two, 0x40..=0x4f | 0x80..=0x9f) => (of_condition(i.code), 0),
        (Map::One, 0x84 | 0x85 | 0xa8 | 0xa9 | 0x69 | 0x6b | 0x9d) => (0, ALL),
        (Map::One, 0x9c) => (ALL, 0),
        (Map::One, 0x9e) => (0, ALL & !O),
        (Map::One, 0x9f) => (ALL & !O, 0),
        // With a count of zero, nothing is compared.
        (Map::One, 0xa6 | 0xa7 | 0xae | 0xaf) => (0, if i.repeat == Prefix::None { ALL } else { 0 }),
        (Map::One, 0xc0 | 0xc1 | 0xd0 | 0xd1) => match distance(i) {
            0 => (0, 0),
            _ => turn(i.group()),
        },
        // The count can be zero, and then the flags stay.
        (Map::One, 0xd2 | 0xd3) => (turn(i.group()).0, 0),
        (Map::One, 0xe0 | 0xe1) => (Z, 0),
        (Map::One, 0xf5) => (C, C),
        (Map::One, 0xf6 | 0xf7) => (0, if i.group() == 2 { 0 } else { ALL }),
        (Map::One, 0xf8 | 0xf9) => (0, C),
        (Map::One, 0xfe | 0xff) => (0, if i.group() < 2 { ALL & !C } else { 0 }),
        (Map::Two, 0xa3 | 0xab | 0xb3 | 0xbb | 0xba) => (0, C),
        (Map::Two, 0xa4 | 0xac) => (0, if distance(i) == 0 { 0 } else { ALL }),
        (Map::Two, 0x2e | 0x2f | 0xaf | 0xb0 | 0xb1 | 0xb8 | 0xbc | 0xbd | 0xc0 | 0xc1) => (0, ALL),
        (Map::Two, 0xc7) => (0, if i.group() == 1 { Z } else { 0 }),
        (Map::Three38, 0x17) => (0, ALL),
        (Map::Three3a, 0x60..=0x63) => (0, ALL),
        _ => (0, 0),
    }
}

/// True when the lowest byte has an even number of ones.
pub fn is_even(v: u64) -> bool {
    (v as u8).count_ones().is_multiple_of(2)
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    /// The processor itself says which flags are right.
    #[test]
    fn a_comparison_has_the_flags_of_the_processor() {
        let all = [
            0,
            1,
            16,
            4711,
            i64::MAX as u64,
            1 << 63,
            -4096i64 as u64,
            -4095i64 as u64,
            -4094i64 as u64,
            u64::MAX,
        ];
        for (a, b) in all.iter().flat_map(|a| all.iter().map(move |b| (*a, *b))) {
            let flags: u64;
            // SAFETY: the instructions change only this register and the flags, and take back what they push.
            unsafe {
                std::arch::asm!("cmp {}, {}", "pushfq", "pop {}", in(reg) a, in(reg) b, lateout(reg) flags)
            };
            assert_eq!(compare(a, b), flags as u32 & 0xad5 | 0x202, "{a:#x} {b:#x}");
        }
    }
}
