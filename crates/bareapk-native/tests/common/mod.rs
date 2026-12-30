//! Random instructions and processor states for the tests that compare engines.
#![allow(dead_code)]

use bareapk_native::a64::cpu::Cpu;
use bareapk_native::a64::decode::decode;
use bareapk_native::a64::inst::*;

/// A small generator with a seed, so that a failure can be repeated.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 16) % n
    }

    pub fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len() as u64) as usize]
    }

    /// Integers near the borders of all sizes are more likely.
    pub fn integer(&mut self) -> u64 {
        match self.below(6) {
            0 => self.next(),
            1 => self.below(64),
            2 => self.below(64).wrapping_neg(),
            3 => (1u64 << self.below(64)).wrapping_sub(self.below(3)),
            4 => self.next() as i32 as i64 as u64,
            _ => self.next() >> self.below(64),
        }
    }

    pub fn single(&mut self) -> u32 {
        const SPECIAL: [u32; 20] = [
            0,
            0x8000_0000,
            0x3f80_0000,
            0xbf80_0000,
            0x7f80_0000,
            0xff80_0000,
            0x7fc0_0000,
            0xffc0_1234,
            0x7f80_0001,
            0xffa0_0000,
            1,
            0x8000_0001,
            0x007f_ffff,
            0x0080_0000,
            0x7f7f_ffff,
            0x4f00_0000,
            0x4b00_0001,
            0x3f00_0000,
            0x4b7f_ffff,
            0x5f00_0000,
        ];
        match self.below(4) {
            0 => self.pick(&SPECIAL),
            1 => self.next() as u32,
            2 => ((self.below(2000) as f32 - 1000.0) / 8.0).to_bits(),
            _ => 0x3000_0000 + (self.next() as u32 & 0x9fff_ffff),
        }
    }

    pub fn double(&mut self) -> u64 {
        const SPECIAL: [u64; 16] = [
            0,
            1 << 63,
            0x3ff0_0000_0000_0000,
            0xbff0_0000_0000_0000,
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
            0x7ff8_0000_0000_0000,
            0xfff8_0000_0000_4321,
            0x7ff0_0000_0000_0001,
            0xfff4_0000_0000_0000,
            1,
            0x000f_ffff_ffff_ffff,
            0x0010_0000_0000_0000,
            0x7fef_ffff_ffff_ffff,
            0x43e0_0000_0000_0000,
            0x4330_0000_0000_0001,
        ];
        match self.below(4) {
            0 => self.pick(&SPECIAL),
            1 => self.next(),
            2 => ((self.below(20000) as f64 - 10000.0) / 16.0).to_bits(),
            // Near the ends of the range of singles.
            _ => ((1023 - 150 + self.below(300)) << 52) | self.next() >> 12 | self.next() & 1 << 63,
        }
    }

    pub fn vector(&mut self) -> u128 {
        let pair = |a: u64, b: u64| a as u128 | (b as u128) << 64;
        match self.below(4) {
            0 => pair(self.next(), self.next()),
            1 => pair(self.double(), self.double()),
            2 => {
                let mut v = 0;
                for i in 0..4 {
                    v |= (self.single() as u128) << (32 * i);
                }
                v
            }
            _ => {
                let mut v = 0u128;
                for i in 0..16 {
                    let b = self.next() as u8;
                    v |= (self.pick(&[0, 1, 0x7f, 0x80, 0xff, 3, 9, b]) as u128) << (8 * i);
                }
                v
            }
        }
    }

    pub fn state(&mut self) -> Cpu {
        let mut c = Cpu::default();
        for x in &mut c.x[..31] {
            *x = self.integer();
        }
        for v in &mut c.v {
            *v = self.vector();
        }
        c.nzcv = (self.next() as u32) & 0xf000_0000;
        if self.below(3) == 0 {
            // Default NaN, flush to zero, rounding mode.
            c.fpcr = (self.next() as u32) & 0x03c0_0000;
        }
        if self.below(2) == 0 {
            c.fpsr = 0x10;
        }
        c
    }

    /// Bits that have a chance to be an instruction of the group.
    pub fn instruction(&mut self, group: Group) -> u32 {
        let r = self.next() as u32;
        match group {
            Group::Integer => match self.below(2) {
                0 => r & 0xe3ff_ffff | 0x1000_0000,
                _ => r & 0xf1ff_ffff | 0x0a00_0000,
            },
            Group::Memory => r & 0xf5ff_ffff | 0x0800_0000,
            Group::Float => r & 0xa0ff_ffff | 0x1e00_0000 | (r >> 3 & 1) << 24,
            // AES and SHA have few free bits, so chance would rarely find them.
            Group::Vector if self.below(20) == 0 => {
                let two = [
                    0x4e28_4800,
                    0x4e28_5800,
                    0x4e28_6800,
                    0x4e28_7800,
                    0x5e28_0800,
                    0x5e28_1800,
                    0x5e28_2800,
                ];
                let three = [0, 1, 2, 3, 4, 5, 6].map(|op| 0x5e00_0000 | op << 12);
                if r & 0x400 != 0 { self.pick(&two) | r & 0x3ff } else { self.pick(&three) | r & 0x1f_03ff }
            }
            Group::Vector => {
                // Bit 28 with bit 30 gives the scalar forms.
                let scalar = if r & 0x8 != 0 { 0x5000_0000 } else { 0 };
                r & 0x61ff_ffff | 0x0e00_0000 | scalar
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Integer,
    Memory,
    Float,
    Vector,
}

/// The registers that an access to memory uses for its address: base, index and the scale of the index.
pub fn address_registers(i: &Inst) -> Option<(u8, Option<(u8, Extend)>)> {
    Some(match *i {
        Inst::LoadImm { rn, .. }
        | Inst::Pair { rn, .. }
        | Inst::FLoadImm { rn, .. }
        | Inst::FPair { rn, .. }
        | Inst::LoadExclusive { rn, .. }
        | Inst::StoreExclusive { rn, .. }
        | Inst::LoadAcquire { rn, .. }
        | Inst::StoreRelease { rn, .. }
        | Inst::Atomic { rn, .. }
        | Inst::Cas { rn, .. }
        | Inst::Casp { rn, .. }
        | Inst::VLoadMulti { rn, post: None | Some(31), .. }
        | Inst::VLoadLane { rn, post: None | Some(31), .. } => (rn, None),
        Inst::LoadReg { rn, rm, ext, .. } | Inst::FLoadReg { rn, rm, ext, .. } => (rn, Some((rm, ext))),
        Inst::VLoadMulti { rn, post: Some(rm), .. } | Inst::VLoadLane { rn, post: Some(rm), .. } => {
            (rn, Some((rm, Extend::Sxtx)))
        }
        Inst::Cache { op: Cache::Zva, rt } => (rt, None),
        _ => return None,
    })
}

/// True when the result of an instruction is not fixed by the architecture, or when it uses what a test cannot set up.
pub fn unfit(raw: u32, i: &Inst) -> bool {
    let writes_back = |rt: u8, rn: u8, index: Index| index != Index::Offset && rt == rn;
    match *i {
        Inst::Undefined
        | Inst::Adr { .. }
        | Inst::LoadLit { .. }
        | Inst::FLoadLit { .. }
        | Inst::Mrs { .. } => true,
        Inst::Msr { .. } | Inst::Barrier(_) | Inst::Nop | Inst::Yield | Inst::Clrex => true,
        Inst::LoadImm { rt, rn, index, .. } => writes_back(rt, rn, index) || rn == 31,
        Inst::Pair { rt, rt2, rn, index, load, .. } => {
            writes_back(rt, rn, index) || writes_back(rt2, rn, index) || (load && rt == rt2) || rn == 31
        }
        Inst::FPair { rt, rt2, rn, load, .. } => (load && rt == rt2) || rn == 31,
        // A store needs the load before it, so the pair has its own test.
        Inst::LoadExclusive { .. } | Inst::StoreExclusive { .. } => true,
        Inst::AddImm { rd: 31, flags: false, .. } | Inst::AddExt { rd: 31, flags: false, .. } => true,
        Inst::AddImm { rn: 31, .. } | Inst::AddExt { rn: 31, .. } => true,
        Inst::LogicImm { rd: 31, op, .. } => op != Logic::Ands,
        // Unused fields must be 31, and some processors refuse everything else.
        Inst::LoadAcquire { .. } | Inst::StoreRelease { .. }
            if raw >> 24 & 63 == 8 && (raw >> 10 & 31 != 31 || raw >> 16 & 31 != 31) =>
        {
            true
        }
        Inst::Cas { .. } | Inst::Casp { .. } if raw >> 10 & 31 != 31 => true,
        Inst::Casp { rs, rt, .. } => rs >= 30 || rt >= 30 || address_registers(i).is_some_and(|a| a.0 == 31),
        Inst::Data3 { op: Data3::Smulh | Data3::Umulh, ra, .. } => ra != 31,
        _ => match address_registers(i) {
            Some((rn, index)) => rn == 31 || index.is_some_and(|(rm, _)| rm == rn),
            None => i.ends_block() || raw == 0,
        },
    }
}

/// A random instruction of the group that every engine must agree on.
pub fn good_instruction(r: &mut Random, group: Group) -> (u32, Inst) {
    loop {
        let mut raw = r.instruction(group);
        // Fields without a use are 31 in all instructions of this group, which chance rarely gives.
        match raw & 0x3fa0_0000 {
            0x0880_0000 => raw |= 31 << 16 | 31 << 10,
            0x08a0_0000 | 0x0820_0000 => raw |= 31 << 10,
            _ => {}
        }
        let i = decode(raw);
        if !unfit(raw, &i) {
            return (raw, i);
        }
    }
}

/// The same for the processor of this computer, where register 18 can belong to the system.
pub fn plain_instruction(r: &mut Random, group: Group) -> (u32, Inst) {
    loop {
        let (raw, i) = good_instruction(r, group);
        if !uses_18(raw, &i) {
            return (raw, i);
        }
    }
}

fn uses_18(raw: u32, i: &Inst) -> bool {
    let field = |at: u32| raw >> at & 31 == 18;
    let third = matches!(
        i,
        Inst::Data3 { .. } | Inst::Pair { .. } | Inst::LoadExclusive { .. } | Inst::StoreExclusive { .. }
    );
    let pairs = matches!(i, Inst::Casp { .. }) && (raw & 31 == 17 || raw >> 16 & 31 == 17);
    field(0) || field(5) || field(16) || (third && field(10)) || pairs
}

/// Points the address registers of an instruction into a buffer of 4096 bytes.
pub fn aim(r: &mut Random, c: &mut Cpu, i: &Inst, buffer: u64) {
    let Some((rn, index)) = address_registers(i) else { return };
    let offset = match *i {
        Inst::LoadImm { imm, index: Index::Offset | Index::Pre, .. }
        | Inst::FLoadImm { imm, index: Index::Offset | Index::Pre, .. } => imm as i64,
        _ => 0,
    };
    c.x[rn as usize] = buffer.wrapping_add(2048).wrapping_add(16 * r.below(8)).wrapping_sub(offset as u64);
    if let Some((rm, _)) = index
        && rm < 31
    {
        c.x[rm as usize] = r.below(32);
    }
}

pub fn difference(a: &Cpu, b: &Cpu) -> Option<String> {
    let mut out = String::new();
    for i in 0..31 {
        if a.x[i] != b.x[i] {
            out += &format!("  x{i}: {:x} but {:x}\n", a.x[i], b.x[i]);
        }
    }
    for i in 0..32 {
        if a.v[i] != b.v[i] {
            out += &format!("  v{i}: {:032x} but {:032x}\n", a.v[i], b.v[i]);
        }
    }
    for (name, x, y) in
        [("sp", a.sp, b.sp), ("nzcv", a.nzcv as u64, b.nzcv as u64), ("fpsr", a.fpsr as u64, b.fpsr as u64)]
    {
        if x != y {
            out += &format!("  {name}: {x:x} but {y:x}\n");
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Prints the registers that an instruction reads, for a failure report.
pub fn describe(c: &Cpu, raw: u32) -> String {
    let r = |s: u32| (raw >> s & 31) as usize;
    let mut out = format!("  fpcr {:x} fpsr {:x} nzcv {:x}\n", c.fpcr, c.fpsr, c.nzcv);
    for (n, s) in [("rd", 0), ("rn", 5), ("ra", 10), ("rm", 16)] {
        out += &format!("  {n} = {}: x {:016x} v {:032x}\n", r(s), c.x[r(s)], c.v[r(s)]);
    }
    out
}

/// The variant of an instruction and its operation, such as `V3 Smax`.
pub fn kind_of(i: &Inst) -> String {
    let name = format!("{i:?}");
    let mut words = name.split([' ', ',', '{', '}', '(', ')', ':']).filter(|w| !w.is_empty());
    let first = words.next().unwrap_or("").to_owned();
    match (words.next(), words.next()) {
        (Some("op"), Some(op)) => {
            // Operations with something inside of them, as `Fp(Mla)`.
            let more = words.next().filter(|w| w.starts_with(char::is_uppercase)).unwrap_or("");
            format!("{first} {op} {more}").trim_end().to_owned()
        }
        _ => first,
    }
}

/// Kinds that a test of the group must meet. A decoder that refuses one of them would hide it otherwise.
pub fn expected(group: Group) -> impl Iterator<Item = &'static str> {
    include_str!("kinds.txt").lines().nth(group as usize).unwrap_or("").split(',')
}
