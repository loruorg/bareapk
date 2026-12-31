//! Random programs of both instruction sets of 32-bit Arm. The interpreter and the translator must leave the same state as
//! single instructions, which `arm32` in the test `programs` compares with a real processor.
//!
//! `SEED` and `PROGRAMS` choose other programs and their number.

use std::sync::Arc;

use bareapk_native::Abi;
use bareapk_native::a64::cpu::{Cpu, Stop};
use bareapk_native::a64::engine::{Engine, How, Shared};
use bareapk_os::abi::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_READ, PROT_WRITE};
use bareapk_os::{Os, OsConfig, window};

/// Registers for data. The others have the buffer, its middle, the counter, an index and the stack.
const DATA: [u32; 9] = [0, 1, 2, 3, 4, 5, 6, 7, 14];
const BUFFER: u32 = 8;
const COUNTER: u32 = 9;
const INDEX: u32 = 10;
const MIDDLE: u32 = 11;
const STACK_MIDDLE: u32 = 12;
const SP: u32 = 13;
/// Registers of arm64 with more of the state: the flags for `SEL`, saturation, the flags of the floating point unit.
const GE: usize = 24;
const Q: usize = 25;
const FP_FLAGS: usize = 30;
const SIZE: usize = 1 << 14;
const CODE: usize = 1 << 16;
const ALWAYS: u32 = 14;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u32) -> u32 {
        (self.next() >> 33) as u32 % n
    }

    fn data(&mut self) -> u32 {
        DATA[self.below(9) as usize]
    }

    fn low(&mut self) -> u32 {
        self.below(8)
    }

    /// Mostly small numbers and those at the ends, where flags change.
    fn value(&mut self) -> u32 {
        let v = self.next() as u32;
        [v, v & 0xff, v % 3, u32::MAX - v % 3, 0x7fff_fffe + v % 4, v & 0xffff][self.below(6) as usize]
    }

    fn condition(&mut self) -> u32 {
        if self.below(3) == 0 { self.below(14) } else { ALWAYS }
    }
}

/// D0 to D15 and S0 to S31 with all their bits, and only those that share the first two vector registers.
const ALL: u32 = 0x004f_f0af;
const FEW: u32 = 0x0043_30a3;

/// The part of an instruction that both sets share behind the condition: VFP.
fn floats(r: &mut Random, registers: u32) -> u32 {
    let wide = r.below(2);
    let regs = r.next() as u32 & registers & !(if wide != 0 { 0x0040_00a0 } else { 0 });
    match r.below(12) {
        // `vmla` to `vdiv`. Fused operations are not here, because it is not fixed which NaN of several they give.
        0..6 => {
            let code = r.below(5);
            let op = if code == 4 { 0 } else { r.below(2) };
            0x0e00_0a00 | (code >> 2) << 23 | (code & 3) << 20 | op << 6 | wide << 8 | regs
        }
        // Copy, absolute value, negation, root.
        6 => 0x0eb0_0a40 | r.below(2) << 16 | r.below(2) << 7 | wide << 8 | regs & !0x000f_0080,
        // Comparisons, and their flags in the status register.
        7 => 0x0eb4_0a40 | r.below(2) << 16 | wide << 8 | regs & !0x000f_0080 & !(r.below(2) * 0x2f),
        8 => 0x0ef1_fa10,
        // Between general registers and numbers.
        9 => 0x0e00_0a10 | r.below(2) << 20 | r.below(16) << 16 | r.data() << 12 | r.below(2) << 7,
        10 => 0x0eb8_0a40 | [0, 5, 4][r.below(3) as usize] << 16 | 1 << 7 | wide << 8 | regs & !0x000f_0080,
        // `vldr` and `vstr`.
        _ => {
            0x0d00_0a00
                | r.below(2) << 23
                | r.below(2) << 20
                | BUFFER << 16
                | wide << 8
                | (regs & 0x0040_f000)
                | (r.below(8) * 2)
        }
    }
}

/// Mostly numbers in few registers, in parts of each other, so that the results of one are the operands of the next.
fn numbers(r: &mut Random) -> u32 {
    let regs = r.next() as u32 & FEW;
    let wide = r.below(2);
    let v = match r.below(16) {
        0..10 => floats(r, FEW),
        // Several from and to memory.
        10 => {
            let count = 1 + r.below(6);
            0x0c80_0a00 | r.below(2) << 20 | BUFFER << 16 | wide << 8 | regs & 0x0040_3000 | count << wide
        }
        // Two general registers, and one that becomes a part of a number.
        11 => 0x0c40_0a10 | r.below(2) << 20 | wide << 8 | r.data() << 16 | r.data() << 12 | regs & 0x23,
        12 => 0x0e00_0b10 | r.below(2) << 21 | r.data() << 12 | regs & 0x0003_0000,
        // Numbers of 16 bits with a point, and numbers with a fraction.
        13 => 0x0eb2_0a40 | r.below(2) << 16 | r.below(2) << 7 | regs & 0x0040_3023,
        14 => {
            0x0eba_0ac0 | r.below(2) << 18 | r.below(2) << 16 | wide << 8 | regs & 0x0040_3000 | r.below(16)
        }
        _ => return if r.below(2) == 0 { vectors(r) & !0x000c_c00c } else { arm(r) },
    };
    r.condition() << 28 | v
}

/// An operation of NEON in the form of A32, with random registers.
fn vectors(r: &mut Random) -> u32 {
    let v = r.next() as u32;
    let regs = v & 0x004e_e0ee;
    match r.below(5) {
        // Three registers of the same size, without the fused operations.
        0 | 1 if v & 0x0100_0f10 == 0xc10 => 0xf200_0150 | regs,
        0 | 1 => 0xf200_0000 | v & 0x0130_0f50 | regs & !0x40 | v & 0x40,
        // Shifts by a constant, and constants.
        2 => 0xf280_0010 | v & 0x013f_0fc0 | regs & 0x0040_e02e,
        // Two registers.
        3 => 0xf3b0_0000 | v & 0x000c_0fc0 | v & 0x0003_0000 | regs & 0x0040_e02e,
        // Three registers of different sizes, and with one lane.
        _ => 0xf280_0000 | v & 0x0130_0f40 | regs,
    }
}

/// One instruction of A32 without a jump.
fn arm(r: &mut Random) -> u32 {
    let cond = r.condition() << 28;
    let (d, n, m, s) = (r.data(), r.data(), r.data(), r.data());
    let up = r.below(2) << 23;
    // Offset, before or behind the access.
    let mode = [1 << 24, 1 << 24 | 1 << 21, 0][r.below(3) as usize];
    match r.below(16) {
        0..5 => {
            let op = r.below(16);
            let set = if (8..12).contains(&op) { 1 } else { r.below(2) };
            let second = match r.below(4) {
                0 => 1 << 25 | r.below(4096),
                1 => s << 8 | r.below(4) << 5 | 1 << 4 | m,
                _ => r.below(32) << 7 | r.below(4) << 5 | m,
            };
            cond | op << 21 | set << 20 | n << 16 | d << 12 | second
        }
        5 => {
            let op = [0, 1, 4, 5, 6, 7, 2, 3][r.below(8) as usize];
            let set = if op == 2 || op == 3 { 0 } else { r.below(2) };
            cond | op << 21 | set << 20 | n << 16 | d << 12 | s << 8 | 0x90 | m
        }
        6 | 7 => {
            cond | 2 << 25
                | mode
                | up
                | r.below(2) << 22
                | r.below(2) << 20
                | BUFFER << 16
                | d << 12
                | r.below(32)
        }
        8 => {
            let kind = [0xb0, 0xd0, 0xf0][r.below(3) as usize];
            let load = r.below(2);
            let t = if load == 0 && kind != 0xb0 { d & 6 } else { d };
            cond | mode
                | up
                | 1 << 22
                | load << 20
                | BUFFER << 16
                | t << 12
                | r.below(2) << 8
                | kind
                | (r.below(8) * 2)
        }
        9 => {
            let list = DATA.iter().filter(|_| r.below(2) != 0).fold(1 << d, |all, r| all | 1 << r);
            cond | 4 << 25 | r.below(2) << 24 | up | r.below(2) << 21 | r.below(2) << 20 | BUFFER << 16 | list
        }
        // Constants of 16 bits, and fields.
        10 => cond | 0x0300_0000 | r.below(2) << 22 | r.below(16) << 16 | d << 12 | r.below(4096),
        11 => {
            let (lsb, width) = (r.below(32), r.below(32));
            let width = width.min(31 - lsb);
            match r.below(3) {
                0 => cond | 0x07a0_0050 | width << 16 | d << 12 | lsb << 7 | m,
                1 => cond | 0x07e0_0050 | width << 16 | d << 12 | lsb << 7 | m,
                _ => {
                    cond | 0x07c0_0010
                        | (lsb + width) << 16
                        | d << 12
                        | lsb << 7
                        | if r.below(4) == 0 { 15 } else { m }
                }
            }
        }
        // Extensions, parts, saturation, division, bits in another order.
        12 => {
            let base = [0x06a0_0070, 0x06b0_0070, 0x06e0_0070, 0x06f0_0070, 0x0680_0070, 0x06c0_0070]
                [r.below(6) as usize];
            cond | base | (if r.below(2) == 0 { 15 } else { n }) << 16 | d << 12 | r.below(4) << 10 | m
        }
        13 => {
            let base = [
                0x0710_f010,
                0x0730_f010,
                0x016f_0f10,
                0x06bf_0f30,
                0x06bf_0fb0,
                0x06ff_0f30,
                0x06ff_0fb0,
                0x0650_0f90,
                0x0650_0ff0,
                0x0610_0f10,
                0x0680_0fb0,
                0x0660_0f90,
                0x06a0_0010,
                0x06e0_0010,
            ][r.below(14) as usize];
            match base >> 20 {
                0x71 | 0x73 => cond | base | d << 16 | s << 8 | m,
                0x6a | 0x6e => {
                    cond | base | r.below(32) << 16 | d << 12 | r.below(32) << 7 | r.below(2) << 6 | m
                }
                0x65 | 0x61 | 0x68 | 0x66 => cond | base | n << 16 | d << 12 | m,
                _ => cond | base | d << 12 | m,
            }
        }
        14 => cond | floats(r, ALL),
        _ => vectors(r),
    }
}

fn long(raw: u32) -> Vec<u16> {
    vec![(raw >> 16) as u16, raw as u16]
}

/// One instruction of T32 without a jump.
fn thumb(r: &mut Random) -> Vec<u16> {
    let (d, n, m) = (r.data(), r.data(), r.data());
    let (a, b, c) = (r.low(), r.low(), r.low());
    let short = |v: u32| vec![v as u16];
    match r.below(20) {
        0 => short(r.below(3) << 11 | r.below(32) << 6 | b << 3 | a),
        1 | 2 => short(0x1800 | r.below(4) << 9 | c << 6 | b << 3 | a),
        3 | 4 => short(0x2000 | r.below(4) << 11 | a << 8 | r.below(256)),
        5 | 6 => short(0x4000 | r.below(16) << 6 | b << 3 | a),
        // `add`, `cmp` and `mov` with all registers.
        7 => short(0x4400 | r.below(3) << 8 | (d & 8) << 4 | m << 3 | d & 7),
        8 => {
            short([0xb200, 0xb240, 0xb280, 0xb2c0, 0xba00, 0xba40, 0xbac0][r.below(7) as usize] | b << 3 | a)
        }
        // `push` and `pop` without the program counter.
        9 => short(0xb400 | r.below(256) | 1 << a),
        10 => short(0xbc00 | r.below(256) | 1 << a),
        11 | 12 => {
            let op = [0, 1, 2, 3, 4, 8, 10, 11, 13, 14][r.below(10) as usize];
            let set = r.below(2) << 20;
            let imm = r.below(4096);
            long(
                0xf000_0000
                    | (imm >> 11) << 26
                    | op << 21
                    | set
                    | n << 16
                    | (imm >> 8 & 7) << 12
                    | d << 8
                    | imm & 0xff,
            )
        }
        13 => {
            let op = [0, 1, 2, 3, 4, 8, 10, 11, 13, 14][r.below(10) as usize];
            let set = r.below(2) << 20;
            long(0xea00_0000 | op << 21 | set | n << 16 | r.below(8) << 12 | d << 8 | r.below(16) << 4 | m)
        }
        14 | 15 => {
            let kind = [0xf880, 0xf890, 0xf8a0, 0xf8b0, 0xf8c0, 0xf8d0, 0xf990, 0xf9b0][r.below(8) as usize];
            long(kind << 16 | BUFFER << 16 | d << 12 | r.below(64))
        }
        16 => {
            let kind = [0xf840, 0xf850, 0xf820, 0xf830][r.below(4) as usize];
            // With an index, or with a change of the base.
            let how =
                if r.below(2) == 0 { INDEX | r.below(4) << 4 } else { 0x900 | r.below(4) << 9 | r.below(32) };
            let how = if how & 0xd00 == 0x800 { how | 0x100 } else { how };
            long(kind << 16 | BUFFER << 16 | d << 12 | how)
        }
        17 => match r.below(4) {
            0 => long(0xfb00_0000 | n << 16 | r.data() << 12 | d << 8 | r.below(2) << 4 | m),
            1 => long(0xfb90_f0f0 | r.below(2) << 21 | n << 16 | d << 8 | m),
            2 => long(0xfa80_f040 | r.below(2) << 20 | n << 16 | d << 8 | m),
            _ => long(0xfaa0_f080 | n << 16 | d << 8 | m),
        },
        18 => long(ALWAYS << 28 | floats(r, ALL)),
        _ => {
            let v = vectors(r);
            long(0xef00_0000 | (v >> 24 & 1) << 28 | v & 0x00ff_ffff)
        }
    }
}

/// A place in a program: its half words, and whether it jumps over some of the next ones.
enum Part {
    Code(Vec<u16>),
    /// A jump with a condition, or one that looks at a register, over so many parts.
    Jump {
        cond: u32,
        register: Option<u32>,
        over: usize,
    },
}

/// What a program consists of.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Arm,
    Thumb,
    /// A32 with many floating point numbers.
    Numbers,
}

/// A program: one turn of a loop. Returns the half words, and where each part begins.
fn program(r: &mut Random, kind: Kind, good: &mut dyn FnMut(&[u16]) -> bool) -> (Vec<u16>, Vec<usize>) {
    let is_thumb = kind == Kind::Thumb;
    let count = 4 + r.below(28) as usize;
    let mut parts = vec![];
    while parts.len() < count {
        if r.below(6) == 0 && parts.len() + 1 < count {
            let register = (is_thumb && r.below(2) == 0).then(|| r.low());
            let over = 1 + r.below(4) as usize;
            let over = over.min(count - parts.len() - 1);
            parts.push(Part::Jump { cond: r.condition(), register, over });
            continue;
        }
        let mut one = |r: &mut Random| loop {
            let c = if is_thumb {
                thumb(r)
            } else {
                let one = if kind == Kind::Numbers { numbers(r) } else { arm(r) };
                one.to_le_bytes().as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect()
            };
            if good(&c) {
                return c;
            }
        };
        if is_thumb && r.below(5) == 0 {
            // The conditions of up to four instructions, which are one part.
            let inside = 1 + r.below(4);
            let last = 8 >> (inside - 1);
            let mask = (r.below(16) & !(2 * last - 1) | last) & 15;
            let mut all = vec![(0xbf00 | r.below(14) << 4 | mask) as u16];
            (0..inside).for_each(|_| all.extend(one(r)));
            parts.push(Part::Code(all));
        } else if !is_thumb && r.below(5) == 0 {
            // Two with the same condition. Those with `1111` in its place have none.
            let cond = (r.below(14) << 12) as u16;
            let mut two = [one(r), one(r)].concat();
            two.chunks_mut(2).filter(|w| w[1] >> 12 != 15).for_each(|w| w[1] = w[1] & 0xfff | cond);
            parts.push(Part::Code(two));
        } else {
            parts.push(Part::Code(one(r)));
        }
    }
    let size = |p: &Part| match p {
        Part::Code(c) => c.len(),
        Part::Jump { .. } => 2 - is_thumb as usize,
    };
    // `mov r8, r11` and `mov sp, r12`: each turn begins with the same places.
    let mut out: Vec<u16> = if is_thumb {
        vec![(0x4680 | MIDDLE << 3) as u16, (0x4685 | STACK_MIDDLE << 3) as u16]
    } else {
        [0xe1a0_0000 | BUFFER << 12 | MIDDLE, 0xe1a0_0000 | SP << 12 | STACK_MIDDLE]
            .iter()
            .flat_map(|w| [*w as u16, (*w >> 16) as u16])
            .collect()
    };
    let mut starts = vec![];
    for (k, p) in parts.iter().enumerate() {
        starts.push(out.len());
        match p {
            Part::Code(c) => out.extend(c),
            Part::Jump { cond, register, over } => {
                let skipped: usize = parts[k + 1..=k + over].iter().map(size).sum();
                if !is_thumb {
                    let distance = (skipped as u32 / 2).wrapping_sub(1) & 0x00ff_ffff;
                    let raw = cond << 28 | 0x0a00_0000 | distance;
                    out.extend([raw as u16, (raw >> 16) as u16]);
                } else {
                    // The program counter is two instructions ahead.
                    let distance = skipped as u32 - 1;
                    out.push(match register {
                        Some(n) => 0xb100 | r.below(2) << 11 | (distance & 31) << 3 | n,
                        None if *cond == ALWAYS => 0xe000 | distance,
                        None => 0xd000 | cond << 8 | distance,
                    } as u16);
                }
            }
        }
    }
    starts.push(out.len());
    // `subs r9, r9, #1`, `bne` to the start, `svc #0`.
    let back = out.len() as u32;
    if is_thumb {
        let raw = 0xf1b0_0001 | COUNTER << 16 | COUNTER << 8;
        out.extend(long(raw));
        out.push((0xd100 | (back + 4).wrapping_neg() & 0xff) as u16);
        out.push(0xdf00);
    } else {
        let words = [
            0xe250_0001 | COUNTER << 16 | COUNTER << 12,
            0x1a00_0000 | (back / 2 + 3).wrapping_neg() & 0x00ff_ffff,
            0xef00_0000,
        ];
        out.extend(words.iter().flat_map(|w: &u32| [*w as u16, (*w >> 16) as u16]));
    }
    (out, starts)
}

/// Memory of a session whose guests have 32 bits.
struct Memory {
    os: Arc<Os>,
    at: usize,
    used: usize,
}

impl Memory {
    fn new() -> Memory {
        let mut config = OsConfig::default();
        config.uname.machine = "armv8l".into();
        let os = Os::new(config).unwrap();
        assert!(os.is_small());
        // SAFETY: a new mapping changes nothing that exists.
        let at =
            unsafe { os.mmap(0, CODE + SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) };
        bareapk_os::fault::install();
        Memory { os, at: at.unwrap(), used: 0 }
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: the mapping lives as long as this value, and nothing else has a reference to its end.
        unsafe { std::slice::from_raw_parts_mut((self.at + CODE) as *mut u8, SIZE) }
    }

    /// Puts code into the memory. Returns the address that the guest has for it, or `None` when the room is over.
    fn put(&mut self, code: &[u16]) -> Option<u32> {
        let bytes = 2 * code.len();
        if self.used + bytes > CODE {
            return None;
        }
        let at = self.at + self.used;
        // SAFETY: the bytes lie in the part for code of the mapping.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr().cast(), at as *mut u8, bytes) };
        self.used += bytes.next_multiple_of(4);
        Some(at as u32)
    }

    /// Code at the start again. The engines must hear that everything before is gone.
    fn restart(&mut self, engines: [&Shared; 2]) {
        self.used = 0;
        for e in engines {
            e.invalidate(self.at as u64..(self.at + CODE) as u64);
        }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: nobody runs code there any more.
        let _ = unsafe { self.os.munmap(self.at, CODE + SIZE) };
    }
}

fn state(r: &mut Random, memory: &Memory) -> Cpu {
    let mut c = Cpu::default();
    c.x[..15].iter_mut().for_each(|x| *x = r.value() as u64);
    let middle = (memory.at + CODE) as u32 as u64 + 5120;
    (c.x[MIDDLE as usize], c.x[STACK_MIDDLE as usize]) = (middle, middle + 7168);
    c.x[INDEX as usize] = 4 * r.below(16) as u64;
    c.x[COUNTER as usize] = 1 + r.below(4) as u64;
    c.nzcv = (r.next() as u32) & 0xf000_0000;
    c.x[GE] = 0xff00_ff00;
    // Plain numbers, so that calculations have results.
    for v in &mut c.v[..16] {
        *v = (0..4).fold(0, |v, k| {
            let f = (r.below(2001) as f32 - 1000.0) / 8.0;
            let bits = if r.below(3) == 0 { r.next() as u32 } else { f.to_bits() };
            v | (bits as u128) << (32 * k)
        });
    }
    c
}

fn difference(a: &Cpu, b: &Cpu) -> Option<String> {
    let mut out = String::new();
    for i in (0..15).chain([GE, FP_FLAGS]) {
        if a.x[i] != b.x[i] {
            out += &format!("  r{i}: {:x} {:x}\n", a.x[i], b.x[i]);
        }
    }
    for i in 0..16 {
        if a.v[i] != b.v[i] {
            out += &format!("  q{i}: {:032x} {:032x}\n", a.v[i], b.v[i]);
        }
    }
    if a.nzcv != b.nzcv {
        out += &format!("  flags: {:x} {:x}\n", a.nzcv >> 28, b.nzcv >> 28);
    }
    if (a.x[Q] != 0) != (b.x[Q] != 0) {
        out += &format!("  saturated: {} {}\n", a.x[Q] != 0, b.x[Q] != 0);
    }
    if a.pc != b.pc {
        out += &format!("  pc: {:x} {:x}\n", a.pc, b.pc);
    }
    (!out.is_empty()).then_some(out)
}

/// Runs to the call of the kernel at the end. False when the program is not one that both can run.
fn finish(engine: &mut Engine, shared: &Shared, cpu: &mut Cpu) -> bool {
    matches!(engine.run(cpu, shared, 100_000, &|_| true), Ok(Stop::Service))
}

fn random_programs(kind: Kind, seed: u64, how: How) {
    let number = |name: &str| std::env::var(name).ok().and_then(|s| s.parse().ok());
    let mut r = Random(number("SEED").unwrap_or(seed));
    let count = number("PROGRAMS").unwrap_or(4000);
    let slow = Shared::new(0..0, Abi::Arm32, how);
    slow.interpret_only();
    let fast = Shared::new(0..0, Abi::Arm32, how);
    fast.translate_all();
    if !fast.translates() {
        eprintln!("SKIPPED: this processor cannot run translated code");
        return;
    }
    let (mut a_engine, mut b_engine) = (Engine::default(), Engine::default());
    let mut memory = Memory::new();
    let is_thumb = kind == Kind::Thumb;
    let set = is_thumb as u64;
    let end: &[u16] = if is_thumb { &[0xdf00] } else { &[0, 0xef00] };
    let mut skipped = 0;
    for n in 0..count {
        let first = state(&mut r, &memory);
        // Instructions that do not exist are no part of a program.
        let mut good = |code: &[u16]| {
            let all = [code, end].concat();
            let at = memory.put(&all).or_else(|| {
                memory.restart([&slow, &fast]);
                memory.put(&all)
            });
            let mut c = first.clone();
            c.pc = at.unwrap() as u64 | set;
            c.x[BUFFER as usize] = c.x[MIDDLE as usize];
            c.x[SP as usize] = c.x[STACK_MIDDLE as usize];
            finish(&mut a_engine, &slow, &mut c)
        };
        let (code, starts) = program(&mut r, kind, &mut good);
        let mut run = |code: &[u16]| {
            let at = memory.put(code).or_else(|| {
                memory.restart([&slow, &fast]);
                memory.put(code)
            });
            let mut a = first.clone();
            a.pc = at.unwrap() as u64 | set;
            let (mut b, mut c) = (a.clone(), a.clone());
            let mut fill = Random(n | 1);
            let content: Vec<u8> = (0..SIZE / 8).flat_map(|_| fill.next().to_le_bytes()).collect();
            memory.buffer().copy_from_slice(&content);
            if !finish(&mut a_engine, &slow, &mut a) {
                return None;
            }
            let result = memory.buffer().to_vec();
            // One instruction after the other. The other ways join instructions, and must not change what they do.
            memory.buffer().copy_from_slice(&content);
            assert!(matches!(a_engine.run_steps(&mut c, &slow, 1_000_000), Ok(Stop::Service)));
            let mut text =
                difference(&c, &a).map(|t| format!("one by one, but interpreted:\n{t}")).unwrap_or_default();
            if memory.buffer()[..] != result[..] {
                text += "  memory differs, one by one and interpreted\n";
            }
            memory.buffer().copy_from_slice(&content);
            let done = finish(&mut b_engine, &fast, &mut b);
            text += &difference(&a, &b).unwrap_or_default();
            if !done {
                text += "  the translation does not come to the end\n";
            }
            if let Some(i) = memory.buffer().iter().zip(&result).position(|(x, y)| x != y) {
                text += &format!("  memory differs at {i:#x}\n");
            }
            Some(text)
        };
        let Some(text) = run(&code) else {
            skipped += 1;
            continue;
        };
        if !text.is_empty() {
            // Parts that change nothing in the result go away, and `nop` takes their place.
            let nop: &[u16] = if is_thumb { &[0xbf00] } else { &[0, 0xe1a0] };
            let (mut code, mut text) = (code, text);
            for w in starts.windows(2) {
                let mut other = code.clone();
                for (h, n) in other[w[0]..w[1]].iter_mut().zip(nop.iter().cycle()) {
                    *h = *n;
                }
                if let Some(t) = run(&other).filter(|t| !t.is_empty()) {
                    (code, text) = (other, t);
                }
            }
            let mut out = format!("program {n} differs, interpreted but translated:\n{text}");
            for w in starts.windows(2).filter(|w| !code[w[0]..w[1]].starts_with(nop)) {
                let words: Vec<String> = code[w[0]..w[1]].iter().map(|h| format!("{h:04x}")).collect();
                out += &format!("  {}\n", words.join(" "));
            }
            let registers: Vec<String> = first.x[..15].iter().map(|x| format!("{x:x}")).collect();
            panic!(
                "{out}from {} with flags {:x} and\n{:032x?}",
                registers.join(" "),
                first.nzcv >> 28,
                &first.v[..16]
            );
        }
    }
    assert!(skipped * 10 < count, "{skipped} of {count} programs do not run");
    assert_ne!(window::base(), 0);
}

#[test]
fn arm_programs() {
    random_programs(Kind::Arm, 0x1357_9bdf_0246_8ace, How::Best);
}

#[test]
fn thumb_programs() {
    random_programs(Kind::Thumb, 0x2468_ace1_3579_bdf1, How::Best);
}

#[test]
fn programs_with_numbers() {
    random_programs(Kind::Numbers, 0x3c4b_5a69_780f_1e2d, How::Best);
}

#[test]
fn programs_on_older_processors() {
    random_programs(Kind::Arm, 0x0f1e_2d3c_4b5a_6978, How::Old);
    random_programs(Kind::Thumb, 0x8796_a5b4_c3d2_e1f0, How::Old);
    random_programs(Kind::Numbers, 0x4b5a_6978_0f1e_2d3c, How::Old);
}

/// A piece of translated code has a limited number of instructions. The next piece needs the flags of a comparison also when
/// the last instruction of the piece before has a condition.
#[test]
fn flags_pass_from_piece_to_piece() {
    const MOST: usize = 600;
    let mut memory = Memory::new();
    // `add r3, r3, #1` many times, `cmp r0, r1`, `ldrne r2, [r8]`, `movne r5, #1`, `svc #0`.
    let mut words = vec![0xe283_3001u32; MOST];
    words.extend([0xe150_0001, 0x1598_2000, 0x13a0_5001, 0xef00_0000]);
    let code: Vec<u16> = words.iter().flat_map(|w| [*w as u16, (*w >> 16) as u16]).collect();
    let end = memory.put(&code).unwrap() + 4 * MOST as u32;
    let buffer = (memory.at + CODE) as u32;
    let shared = Shared::new(0..0, Abi::Arm32, How::Best);
    shared.translate_all();
    let mut engine = Engine::default();
    for before in 0..=MOST as u32 {
        // A piece also ends where another one begins, so the ones from before must go.
        shared.invalidate(memory.at as u64..(memory.at + CODE) as u64);
        // The carry alone, which is what `ne` accepts.
        let mut c = Cpu::default();
        (c.pc, c.nzcv) = ((end - 4 * before) as u64, 1 << 29);
        (c.x[0], c.x[1], c.x[BUFFER as usize]) = (7, 7, buffer as u64);
        assert_eq!(engine.run(&mut c, &shared, 10_000, &|_| true), Ok(Stop::Service));
        assert_eq!((c.x[3], c.x[5]), (before as u64, 0), "{before} instructions before the comparison");
    }
}

/// An operation with a NaN can fault in translated code. Then it runs again alone, and its condition must still be the same.
#[test]
fn a_condition_outlives_a_fault() {
    let mut memory = Memory::new();
    // On the registers `q2` and `q5`, or on parts of them: `vacgt.f32`, `vcgt.f32`, `vmax.f32`, `vadd.f32`, `vsqrt.f32` and
    // `vcvt.s32.f32`.
    let operations: [[u16; 2]; 6] = [
        [0xff24, 0xae5a],
        [0xff24, 0xae4a],
        [0xef04, 0xaf4a],
        [0xee34, 0xaa0a],
        [0xeeb1, 0xaaca],
        [0xeebd, 0xaaca],
    ];
    const QUIET: u128 = 0x7fc0_0000;
    const LOUD: u128 = 0x7fa0_0000;
    let mut wrong = String::new();
    for how in [How::Best, How::Old] {
        let (slow, fast) = (Shared::new(0..0, Abi::Arm32, how), Shared::new(0..0, Abi::Arm32, how));
        slow.interpret_only();
        fast.translate_all();
        let (mut a_engine, mut b_engine) = (Engine::default(), Engine::default());
        for operation in operations {
            for condition in 0..14u16 {
                // `cmp r0, r1`, `it`, the operation, `adds r2, r2, #0`, `svc #0`. So nobody reads the flags behind the operation.
                let code = [0x4288, 0xbf08 | condition << 4, operation[0], operation[1], 0x1c12, 0xdf00];
                let at = memory.put(&code).unwrap();
                for (a, b) in [(1, 2), (2, 1), (1, 1), (0x8000_0000, 1)] {
                    for v in [QUIET, LOUD, 0xc000_0000] {
                        let mut c = Cpu::default();
                        (c.pc, c.x[0], c.x[1]) = (at as u64 | 1, a, b);
                        c.v[2] = 0x3f80_0000_bf80_0000_4000_0000_4040_0000;
                        c.v[5] = v | v << 64;
                        let mut d = c.clone();
                        assert!(finish(&mut a_engine, &slow, &mut c) && finish(&mut b_engine, &fast, &mut d));
                        if let Some(text) = difference(&c, &d) {
                            wrong += &format!("{operation:x?}, condition {condition}, {a} and {b}:\n{text}");
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "interpreted but translated:\n{wrong}");
}

/// The result of a calculation can go to the place of its second operand. When it faults, both operands must still be there.
#[test]
fn operands_outlive_a_fault() {
    let mut memory = Memory::new();
    // `vsub.f32 q5, q2, q5`, the same with `d10` and `d4`, `vsub.f32 s20, s8, s20`, `vdiv.f32 s20, s8, s20` and
    // `vsub.f64 d10, d4, d10`.
    let operations = [0xf224_ad4au32, 0xf224_ad0a, 0xee34_aa4a, 0xee84_aa0a, 0xee34_ab4a];
    const INFINITE: u128 = 0x7f80_0000;
    const LOUD: u128 = 0x7fa0_0000;
    const WIDE_INFINITE: u128 = 0x7ff0_0000_0000_0000;
    for how in [How::Best, How::Old] {
        let (slow, fast) = (Shared::new(0..0, Abi::Arm32, how), Shared::new(0..0, Abi::Arm32, how));
        slow.interpret_only();
        fast.translate_all();
        let (mut a_engine, mut b_engine) = (Engine::default(), Engine::default());
        for operation in operations {
            // `subs r9, r9, #1`, `bne` to the start, `svc #0`: in a loop, the numbers stay in registers of the host.
            let words = [operation, 0xe259_9001, 0x1aff_fffc, 0xef00_0000];
            let code: Vec<u16> = words.iter().flat_map(|w| [*w as u16, (*w >> 16) as u16]).collect();
            let at = memory.put(&code).unwrap();
            for v in [INFINITE, LOUD, WIDE_INFINITE] {
                let mut c = Cpu::default();
                (c.pc, c.x[COUNTER as usize]) = (at as u64, 3);
                // Infinite less infinite is no number. The other lanes have plain results.
                c.v[2] = v | 0x4040_0000_4000_0000 << 64;
                c.v[5] = v | 0x3f80_0000_40a0_0000 << 64;
                let mut d = c.clone();
                assert!(finish(&mut a_engine, &slow, &mut c) && finish(&mut b_engine, &fast, &mut d));
                assert_eq!(
                    difference(&c, &d),
                    None,
                    "{operation:x}, {v:x}, {how:?}: interpreted but translated"
                );
            }
        }
    }
}
