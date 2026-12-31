//! Work on texts: the instructions that repeat, and the comparisons of SSE4.2.

use super::decode::Inst;
use super::expand::{RAX, RCX, reg};
use super::flags::{C, O, S, Z};
use super::memory::{load, mask, store};
use super::rare::{compare as compare_numbers, repeats};
use super::state::set_flags;
use crate::cpu::Cpu;
use crate::user::place;

const RSI: usize = 6;
const RDI: usize = 7;
/// Bytes that are copied before the registers say so.
const PART: u64 = 4096;

/// Runs one of the instructions. The registers are right after each part, so a fault in the middle can go on there.
pub fn run(c: &mut Cpu, i: &Inst) {
    let size = if i.code & 1 == 0 { 0 } else { i.size() };
    let step = 1u64 << size;
    let step = if c.x[reg::DIRECTION as usize] != 0 { step.wrapping_neg() } else { step };
    let same = repeats(i);
    let work = i.code & 0xfe;
    let segment = if i.segment == super::decode::Segment::Fs { c.tpidr } else { 0 };
    while same.is_none() || c.x[RCX as usize] != 0 {
        let (from, to) = (c.x[RSI].wrapping_add(segment), c.x[RDI]);
        if let (Some(_), 0xa4 | 0xaa) = (same, work)
            && step >> 63 == 0
            && let Some(count) = many(c, work, from, to, size)
        {
            if work == 0xa4 {
                c.x[RSI] = c.x[RSI].wrapping_add(count << size);
            }
            c.x[RDI] = to.wrapping_add(count << size);
            c.x[RCX as usize] -= count;
            continue;
        }
        let rax = c.x[RAX as usize] & mask(size);
        // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
        let compared = unsafe {
            match work {
                0xa4 => {
                    store(to, size, load(from, size));
                    None
                }
                0xaa => {
                    store(to, size, rax);
                    None
                }
                0xac => {
                    let v = load(from, size);
                    super::memory::write(c, super::memory::Place::Reg(RAX), size, v);
                    None
                }
                0xa6 => Some((load(from, size), load(to, size))),
                _ => Some((rax, load(to, size))),
            }
        };
        if matches!(work, 0xa4 | 0xa6 | 0xac) {
            c.x[RSI] = c.x[RSI].wrapping_add(step);
        }
        if work != 0xac {
            c.x[RDI] = to.wrapping_add(step);
        }
        if let Some((a, b)) = compared {
            set_flags(c, compare_numbers(size, a, b));
        }
        let Some(same) = same else { return };
        c.x[RCX as usize] -= 1;
        if compared.is_some_and(|(a, b)| (a == b) != same) {
            return;
        }
    }
}

/// Copies or fills some elements at once. `None` when that must happen one by one: then the copy reads what it has written.
fn many(c: &Cpu, work: u8, from: u64, to: u64, size: u8) -> Option<u64> {
    let count = c.x[RCX as usize].min(PART >> size);
    let bytes = (count << size) as usize;
    // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
    unsafe {
        if work == 0xa4 {
            if to.wrapping_sub(from) < bytes as u64 {
                return None;
            }
            let (from, to) = (place(from as usize) as u64, place(to as usize) as u64);
            std::ptr::copy(from as usize as *const u8, to as usize as *mut u8, bytes);
        } else if size == 0 {
            std::ptr::write_bytes(place(to as usize) as *mut u8, c.x[RAX as usize] as u8, bytes);
        } else {
            return None;
        }
    }
    Some(count)
}

/// `pcmpestri`, `pcmpestrm`, `pcmpistri` and `pcmpistrm`: looks for the characters of `a` in `b`.
pub fn compare(c: &mut Cpu, i: &Inst, a: u128, b: u128) {
    let how = i.imm as u8;
    let size = how & 1;
    let count = 16usize >> size;
    let part = |v: u128, k: usize| -> i32 {
        match how & 3 {
            0 => (v >> (8 * k)) as u8 as i32,
            1 => (v >> (16 * k)) as u16 as i32,
            2 => (v >> (8 * k)) as i8 as i32,
            _ => (v >> (16 * k)) as i16 as i32,
        }
    };
    // Bit 1 of the number: the lengths end at the first zero, and are not in registers.
    let length = |v: u128, r: u8| -> usize {
        if i.code & 2 != 0 {
            return (0..count).position(|k| part(v, k) == 0).unwrap_or(count);
        }
        let v = c.x[r as usize];
        let v = if i.wide { v as i64 } else { v as i32 as i64 };
        v.unsigned_abs().min(count as u64) as usize
    };
    let (la, lb) = (length(a, RAX), length(b, super::expand::RDX));
    let found = |j: usize| match how >> 2 & 3 {
        // One of the characters.
        0 => j < lb && (0..la).any(|k| part(a, k) == part(b, j)),
        // Between the two of a pair.
        1 => j < lb && (0..la / 2).any(|k| (part(a, 2 * k)..=part(a, 2 * k + 1)).contains(&part(b, j))),
        // The same character. Behind both ends they are the same too.
        2 => {
            if j < la && j < lb {
                part(a, j) == part(b, j)
            } else {
                j >= la && j >= lb
            }
        }
        // The whole text begins here, as far as one can see.
        _ => (0..la.min(count - j)).all(|k| j + k < lb && part(a, k) == part(b, j + k)),
    };
    let mut bits = (0..count).filter(|j| found(*j)).fold(0u32, |m, j| m | 1 << j);
    bits ^= match how >> 4 & 3 {
        1 => (1 << count) - 1,
        // Only up to the end of the second text.
        3 => ((1u64 << lb) - 1) as u32,
        _ => 0,
    };
    let bit = |is_set: bool, f: u8| if is_set { f } else { 0 };
    let new = bit(bits != 0, C) | bit(lb < count, Z) | bit(la < count, S) | bit(bits & 1 != 0, O);
    if i.code & 1 != 0 {
        let highest = how & 0x40 != 0;
        c.x[RCX as usize] = match (bits, highest) {
            (0, _) => count as u64,
            (_, true) => 31 - bits.leading_zeros() as u64,
            _ => bits.trailing_zeros() as u64,
        };
    } else if how & 0x40 == 0 {
        c.v[0] = bits as u128;
    } else {
        let one = if size == 0 { 0xff } else { 0xffff };
        let wide = 8 << size;
        c.v[0] = (0..count).filter(|k| bits >> k & 1 != 0).fold(0, |v, k| v | one << (wide * k));
    }
    set_flags(c, new);
}

/// Keeps the name of the prefix that all of this is about in one place.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::x86::decode::{Prefix, decode};

    #[test]
    fn texts_are_compared() {
        // `pcmpistri xmm0, xmm1, 0`: the first of these characters.
        let i = decode(&[0x66, 0x0f, 0x3a, 0x63, 0xc1, 0], 0).unwrap();
        assert_eq!(i.prefix(), Prefix::P66);
        let text = |s: &[u8]| {
            let mut all = [0; 16];
            all[..s.len()].copy_from_slice(s);
            u128::from_le_bytes(all)
        };
        let mut c = Cpu::default();
        compare(&mut c, &i, text(b":/"), text(b"http://a"));
        assert_eq!(c.x[1], 4);
        // The other way to look: a text in a text.
        let i = decode(&[0x66, 0x0f, 0x3a, 0x63, 0xc1, 0x0c], 0).unwrap();
        compare(&mut c, &i, text(b"//a"), text(b"http://a"));
        assert_eq!(c.x[1], 5);
        compare(&mut c, &i, text(b"xyz"), text(b"http://a"));
        assert_eq!(c.x[1], 16);
    }

    #[test]
    fn copies_repeat() {
        // `rep movsb`, with a part of the text over itself.
        let i = decode(&[0xf3, 0xa4], 0).unwrap();
        let mut b = *b"abcdefgh........";
        let at = b.as_mut_ptr() as u64;
        let mut c = Cpu::default();
        (c.x[RSI], c.x[RDI], c.x[1]) = (at, at + 2, 6);
        run(&mut c, &i);
        assert_eq!((&b[..9], c.x[1], c.x[RSI]), (&b"abababab."[..], 0, at + 6));
    }
}
