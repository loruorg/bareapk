//! From the bytes of an x86-64 instruction to its parts. What the instruction does is in `expand` and `vector`.

use crate::user::place;

/// The longest instruction that a processor takes.
pub const LONGEST: usize = 15;

/// A place in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mem {
    pub base: Option<u8>,
    /// A register and the logarithm of its factor.
    pub index: Option<(u8, u8)>,
    /// The distance, or the whole address when nothing else is there.
    pub disp: i64,
}

/// An operand in a register or in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rm {
    Reg(u8),
    Mem(Mem),
}

/// The start of a segment that is added to an address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Segment {
    #[default]
    None,
    Fs,
    Gs,
}

/// Which table has the instruction: the bytes before its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Map {
    /// Nothing.
    One,
    /// `0f`.
    Two,
    /// `0f 38`.
    Three38,
    /// `0f 3a`.
    Three3a,
}

/// The prefix that chooses among instructions with the same number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Prefix {
    #[default]
    None,
    P66,
    F3,
    F2,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inst {
    pub pc: u64,
    pub len: u8,
    pub map: Map,
    pub code: u8,
    /// Operands of 16 bits.
    pub small: bool,
    /// Operands of 64 bits.
    pub wide: bool,
    /// A `REX` prefix is there: 4 to 7 are the lowest bytes of registers, and not the second bytes of the first four.
    pub rex: bool,
    pub lock: bool,
    /// `F2` or `F3`.
    pub repeat: Prefix,
    pub segment: Segment,
    /// Addresses have 32 bits.
    pub short: bool,
    /// The first register, or a part of the number of the instruction.
    pub reg: u8,
    pub rm: Rm,
    /// A constant with its sign, or the target of a jump.
    pub imm: i64,
}

impl Inst {
    pub fn next(&self) -> u64 {
        self.pc.wrapping_add(self.len as u64)
    }

    /// The prefix as vector instructions see it.
    pub fn prefix(&self) -> Prefix {
        match self.repeat {
            Prefix::None if self.small => Prefix::P66,
            other => other,
        }
    }

    /// The logarithm of the bytes of operands that are not bytes.
    pub fn size(&self) -> u8 {
        match (self.wide, self.small) {
            (true, _) => 3,
            (false, true) => 1,
            _ => 2,
        }
    }

    /// The part of `reg` that is a number of the instruction.
    pub fn group(&self) -> u8 {
        self.reg & 7
    }
}

/// Reads the bytes in their order.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn next(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    /// A number of `count` bytes with its sign.
    fn number(&mut self, count: usize) -> Option<i64> {
        let mut all = [0; 8];
        for b in all.iter_mut().take(count) {
            *b = self.next()?;
        }
        let v = i64::from_le_bytes(all);
        let up = 64 - 8 * count as u32;
        Some(if count == 0 { 0 } else { v << up >> up })
    }
}

/// True for instructions with a byte that names the operands.
fn has_operands(map: Map, code: u8) -> bool {
    match map {
        Map::One => match code {
            0..0x40 => code & 7 < 4,
            0x63 | 0x69 | 0x6b | 0x80..=0x8f | 0xc0 | 0xc1 | 0xc6 | 0xc7 => true,
            0xd0..=0xd3 | 0xd8..=0xdf | 0xf6 | 0xf7 | 0xfe | 0xff => true,
            _ => false,
        },
        Map::Two => !matches!(
            code,
            0x05 | 0x06 | 0x08 | 0x09 | 0x0b | 0x30..=0x37 | 0x77 | 0x80..=0x8f | 0xa0..=0xa2 | 0xa8..=0xaa | 0xc8..=0xcf
        ),
        _ => true,
    }
}

/// How many bytes the constant has.
fn constant_size(map: Map, code: u8, group: u8, small: bool, wide: bool) -> usize {
    let usual = if small { 2 } else { 4 };
    match map {
        Map::One => match code {
            0..0x40 if code & 7 == 4 => 1,
            0..0x40 if code & 7 == 5 => usual,
            0x68 | 0x69 | 0x81 | 0xa9 | 0xc7 => usual,
            0x6a | 0x6b | 0x70..=0x7f | 0x80 | 0x83 | 0xa8 | 0xb0..=0xb7 => 1,
            0xc0 | 0xc1 | 0xc6 | 0xcd | 0xe0..=0xe3 | 0xeb => 1,
            0xa0..=0xa3 => 8,
            0xb8..=0xbf if wide => 8,
            0xb8..=0xbf => usual,
            0xc2 => 2,
            0xc8 => 3,
            0xe8 | 0xe9 => 4,
            0xf6 if group < 2 => 1,
            0xf7 if group < 2 => usual,
            _ => 0,
        },
        Map::Two => match code {
            0x80..=0x8f => 4,
            0x70..=0x73 | 0xa4 | 0xac | 0xba | 0xc2 | 0xc4..=0xc6 => 1,
            _ => 0,
        },
        Map::Three38 => 0,
        Map::Three3a => 1,
    }
}

/// True for jumps whose constant is a distance from the next instruction.
fn is_jump(map: Map, code: u8) -> bool {
    match map {
        Map::One => matches!(code, 0x70..=0x7f | 0xe0..=0xe3 | 0xe8 | 0xe9 | 0xeb),
        Map::Two => matches!(code, 0x80..=0x8f),
        _ => false,
    }
}

/// Reads the instruction at the start of `bytes`, whose address is `pc`. `None` when it needs more bytes.
pub fn decode(bytes: &[u8], pc: u64) -> Option<Inst> {
    let mut b = Bytes(bytes);
    let mut i = Inst {
        pc,
        len: 0,
        map: Map::One,
        code: 0,
        small: false,
        wide: false,
        rex: false,
        lock: false,
        repeat: Prefix::None,
        segment: Segment::None,
        short: false,
        reg: 0,
        rm: Rm::Reg(0),
        imm: 0,
    };
    let mut rex = 0;
    let mut code = loop {
        let c = b.next()?;
        // A `REX` counts only directly before the number of the instruction.
        if c & 0xf0 == 0x40 {
            rex = c;
            continue;
        }
        match c {
            0x66 => i.small = true,
            0xf0 => i.lock = true,
            0xf2 => i.repeat = Prefix::F2,
            0xf3 => i.repeat = Prefix::F3,
            0x64 => i.segment = Segment::Fs,
            0x65 => i.segment = Segment::Gs,
            0x67 => i.short = true,
            0x26 | 0x2e | 0x36 | 0x3e => {}
            _ => break c,
        }
        rex = 0;
    };
    (i.rex, i.wide) = (rex != 0, rex & 8 != 0);
    if code == 0x0f {
        code = b.next()?;
        i.map = Map::Two;
        if code == 0x38 || code == 0x3a {
            i.map = if code == 0x38 { Map::Three38 } else { Map::Three3a };
            code = b.next()?;
        }
    }
    i.code = code;
    let high = |bit: u32, at: u8| (rex >> bit & 1) << 3 | at;
    let mut relative = false;
    if has_operands(i.map, code) {
        let m = b.next()?;
        i.reg = high(2, m >> 3 & 7);
        let kind = m >> 6;
        if kind == 3 {
            i.rm = Rm::Reg(high(0, m & 7));
        } else {
            let mut mem = Mem { base: Some(high(0, m & 7)), index: None, disp: 0 };
            let mut size = [0, 1, 4][kind as usize];
            if m & 7 == 4 {
                let s = b.next()?;
                let index = high(1, s >> 3 & 7);
                mem.index = (index != 4).then_some((index, s >> 6));
                mem.base = Some(high(0, s & 7));
                if s & 7 == 5 && kind == 0 {
                    (mem.base, size) = (None, 4);
                }
            } else if m & 7 == 5 && kind == 0 {
                (mem.base, size, relative) = (None, 4, true);
            }
            mem.disp = b.number(size)?;
            i.rm = Rm::Mem(mem);
        }
    } else {
        // The lowest bits of many numbers name a register.
        i.rm = Rm::Reg(high(0, code & 7));
    }
    i.imm = b.number(constant_size(i.map, code, i.group(), i.small, i.wide))?;
    i.len = (bytes.len() - b.0.len()) as u8;
    if i.len as usize > LONGEST {
        return None;
    }
    let next = i.next();
    if is_jump(i.map, code) {
        i.imm = i.imm.wrapping_add(next as i64);
    }
    if let (true, Rm::Mem(m)) = (relative, &mut i.rm) {
        m.disp = m.disp.wrapping_add(next as i64);
    }
    Some(i)
}

/// Reads the instruction at `pc`.
///
/// # Safety
/// A fault here is one of the guest, which has jumped to nowhere. The caller guards against it.
pub unsafe fn read(pc: u64) -> Inst {
    let mut bytes = [0; LONGEST];
    // The next page can be absent when the instruction does not need it.
    let here = (0x1000 - (pc & 0xfff) as usize).min(LONGEST);
    // SAFETY: the bytes lie in one page, whose fault the caller expects.
    unsafe { std::ptr::copy_nonoverlapping(place(pc as usize) as *const u8, bytes.as_mut_ptr(), here) };
    if let Some(i) = decode(&bytes[..here], pc) {
        return i;
    }
    let more = LONGEST - here;
    // SAFETY: the instruction goes on in the next page.
    unsafe {
        let from = place((pc as usize).wrapping_add(here)) as *const u8;
        std::ptr::copy_nonoverlapping(from, bytes.as_mut_ptr().add(here), more);
    }
    // Only prefixes in a row are too long. The processor refuses them, like `ud2`.
    decode(&bytes, pc).unwrap_or(Inst { pc, len: 2, map: Map::Two, code: 0x0b, ..NOTHING })
}

/// `nop`.
const NOTHING: Inst = Inst {
    pc: 0,
    len: 1,
    map: Map::One,
    code: 0x90,
    small: false,
    wide: false,
    rex: false,
    lock: false,
    repeat: Prefix::None,
    segment: Segment::None,
    short: false,
    reg: 0,
    rm: Rm::Reg(0),
    imm: 0,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn one(bytes: &[u8]) -> Inst {
        decode(bytes, 0x1000).unwrap()
    }

    #[test]
    fn parts_are_found() {
        // `mov rax, [rbp + r13*4 - 8]`.
        let i = one(&[0x4a, 0x8b, 0x44, 0xad, 0xf8]);
        let mem = Mem { base: Some(5), index: Some((13, 2)), disp: -8 };
        assert_eq!((i.code, i.wide, i.reg, i.rm, i.len), (0x8b, true, 0, Rm::Mem(mem), 5));
        // `lea rcx, [rip + 16]`.
        let i = one(&[0x48, 0x8d, 0x0d, 16, 0, 0, 0]);
        assert_eq!(i.rm, Rm::Mem(Mem { base: None, index: None, disp: 0x1017 }));
        // `mov r12, 0x1122334455667788`.
        let i = one(&[0x49, 0xbc, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!((i.rm, i.imm, i.len), (Rm::Reg(12), 0x1122_3344_5566_7788, 10));
        // `jne -2` goes to itself.
        assert_eq!(one(&[0x75, 0xfe]).imm, 0x1000);
        // `mov rax, fs:[0x28]`.
        let i = one(&[0x64, 0x48, 0x8b, 0x04, 0x25, 0x28, 0, 0, 0]);
        assert_eq!((i.segment, i.rm), (Segment::Fs, Rm::Mem(Mem { base: None, index: None, disp: 0x28 })));
        // `pshufb xmm9, xmm2`.
        let i = one(&[0x66, 0x44, 0x0f, 0x38, 0x00, 0xca]);
        assert_eq!((i.map, i.prefix(), i.reg, i.rm), (Map::Three38, Prefix::P66, 9, Rm::Reg(2)));
        // `test cl, 1` has a constant, `not cl` has none.
        assert_eq!((one(&[0xf6, 0xc1, 1]).len, one(&[0xf6, 0xd1]).len), (3, 2));
        // `mov [rsp], ax` with a base that needs one more byte.
        let i = one(&[0x66, 0x89, 0x04, 0x24]);
        assert_eq!((i.size(), i.rm), (1, Rm::Mem(Mem { base: Some(4), index: None, disp: 0 })));
    }

    #[test]
    fn missing_bytes_are_noticed() {
        let all = [0x4a, 0x8b, 0x84, 0xad, 1, 2, 3, 4];
        assert!((0..8).all(|n| decode(&all[..n], 0).is_none()));
        assert_eq!(decode(&all, 0).unwrap().len, 8);
        assert_eq!(decode(&[0x66; 32], 0), None);
    }
}
