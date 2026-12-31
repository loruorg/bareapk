//! Machine code of x86-64: the instructions that the translator uses.

use super::super::cache::{Near, Places};

/// General registers by their numbers in instructions.
pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
pub const RBX: u8 = 3;
pub const RSP: u8 = 4;
pub const RBP: u8 = 5;
pub const RSI: u8 = 6;
pub const RDI: u8 = 7;

/// A register or a place in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rm {
    Reg(u8),
    /// Base, index with the log2 of its scale, and distance.
    Mem(u8, Option<(u8, u8)>, i32),
    /// An address near the code.
    Near(u64),
}

/// Conditions by their numbers in instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Cc {
    O = 0,
    No = 1,
    B = 2,
    Ae = 3,
    E = 4,
    Ne = 5,
    Be = 6,
    A = 7,
    S = 8,
    Ns = 9,
    P = 10,
    Np = 11,
    L = 12,
    Ge = 13,
    Le = 14,
    G = 15,
}

impl Cc {
    pub fn not(self) -> Cc {
        const ALL: [Cc; 16] = [
            Cc::O,
            Cc::No,
            Cc::B,
            Cc::Ae,
            Cc::E,
            Cc::Ne,
            Cc::Be,
            Cc::A,
            Cc::S,
            Cc::Ns,
            Cc::P,
            Cc::Np,
            Cc::L,
            Cc::Ge,
            Cc::Le,
            Cc::G,
        ];
        ALL[self as usize ^ 1]
    }
}

/// The eight operations with two operands that share one form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Alu {
    Add = 0,
    Or = 1,
    Adc = 2,
    Sbb = 3,
    And = 4,
    Sub = 5,
    Xor = 6,
    Cmp = 7,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Sh {
    Ror = 1,
    Shl = 4,
    Shr = 5,
    Sar = 7,
}

/// A place in the code that jumps can go to before it is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label(u32);

/// The prefix that vector instructions put into their encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Pp {
    None = 0,
    P66 = 1,
    F3 = 2,
    F2 = 3,
}

pub struct Asm {
    pub code: Vec<u8>,
    /// Address where the first byte will lie.
    pub base: u64,
    /// The start of the code memory, where the constants lie.
    head: u64,
    /// The address of the library that the code belongs to, and the place near the code that has it.
    pub library: Option<(u64, u64)>,
    pub places: Places,
    /// The processor has no AVX: vector instructions have two operands, and what newer ones do in one step takes more.
    pub old: bool,
    labels: Vec<Option<u32>>,
    fixes: Vec<(u32, Label)>,
}

/// A vector register for the longer forms on older processors. No register of the guest gets it there.
pub const SPARE: u8 = 15;

impl Asm {
    pub fn new(base: u64, head: u64, old: bool) -> Asm {
        let code = Vec::with_capacity(4096);
        Asm { code, base, head, library: None, places: Places::default(), old, labels: vec![], fixes: vec![] }
    }

    pub fn here(&self) -> u64 {
        self.base + self.code.len() as u64
    }

    fn byte(&mut self, b: u8) {
        self.code.push(b);
    }

    fn dword(&mut self, v: u32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    pub fn label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() as u32 - 1)
    }

    pub fn bind(&mut self, l: Label) {
        debug_assert!(self.labels[l.0 as usize].is_none());
        self.labels[l.0 as usize] = Some(self.code.len() as u32);
    }

    /// Fills in all jumps to labels.
    pub fn finish(&mut self) {
        for (at, l) in std::mem::take(&mut self.fixes) {
            let to = self.labels[l.0 as usize].expect("every label that is used is bound") as i32;
            let at = at as usize;
            self.code[at..at + 4].copy_from_slice(&(to - (at as i32 + 4)).to_le_bytes());
        }
    }

    /// The distance to something at the start of the code memory, when `after` bytes of the instruction follow.
    fn distance(&mut self, to: u64, after: u32) {
        let next = self.here() + 4 + after as u64;
        let distance = to.wrapping_sub(next) as i64;
        debug_assert!(i32::try_from(distance).is_ok());
        let near = Near { at: self.code.len() as u32, to: (to - self.head) as u16, after: after as u16 };
        self.places.near.push(near);
        self.dword(distance as u32);
    }

    /// ModRM, SIB and distance. `after` is the number of bytes of constants that follow.
    fn modrm(&mut self, reg: u8, rm: Rm, after: u32) {
        let r = (reg & 7) << 3;
        match rm {
            Rm::Reg(b) => self.byte(0xc0 | r | (b & 7)),
            Rm::Near(to) => {
                self.byte(r | 5);
                self.distance(to, after);
            }
            Rm::Mem(base, index, d) => {
                let sib = index.is_some() || base & 7 == 4;
                let (mode, wide) = if d == 0 && base & 7 != 5 {
                    (0, false)
                } else if i8::try_from(d).is_ok() {
                    (0x40, false)
                } else {
                    (0x80, true)
                };
                self.byte(mode | r | if sib { 4 } else { base & 7 });
                if sib {
                    let (i, scale) = index.map_or((4, 0), |(i, s)| (i & 7, s));
                    self.byte(scale << 6 | i << 3 | (base & 7));
                }
                if wide {
                    self.dword(d as u32);
                } else if mode == 0x40 {
                    self.byte(d as u8);
                }
            }
        }
    }

    /// The upper bits of base and index.
    fn high(rm: Rm) -> (u8, u8) {
        match rm {
            Rm::Reg(b) => (b >> 3, 0),
            Rm::Mem(b, i, _) => (b >> 3, i.map_or(0, |(i, _)| i >> 3)),
            Rm::Near(_) => (0, 0),
        }
    }

    /// An instruction with a register and a register or memory. `op` has up to three bytes.
    fn op(&mut self, prefix: u8, w: bool, op: &[u8], reg: u8, rm: Rm, after: u32, bytes: bool) {
        if prefix != 0 {
            self.byte(prefix);
        }
        let (b, x) = Self::high(rm);
        let rex = (w as u8) << 3 | (reg >> 3) << 2 | x << 1 | b;
        // The low bytes of RSP, RBP, RSI and RDI need the prefix, or other registers are meant.
        let needs = bytes && (reg >= 4 || matches!(rm, Rm::Reg(4..)));
        if rex != 0 || needs {
            self.byte(0x40 | rex);
        }
        self.code.extend_from_slice(op);
        self.modrm(reg, rm, after);
    }

    // Moves.

    pub fn mov(&mut self, w: bool, to: u8, from: Rm) {
        if from != Rm::Reg(to) || !w {
            self.op(0, w, &[0x8b], to, from, 0, false);
        }
    }

    pub fn store(&mut self, size: u8, to: Rm, from: u8) {
        match size {
            0 => self.op(0, false, &[0x88], from, to, 0, true),
            1 => self.op(0x66, false, &[0x89], from, to, 0, false),
            _ => self.op(0, size == 3, &[0x89], from, to, 0, false),
        }
    }

    /// Stores a constant. For 8 bytes it is extended with its sign.
    pub fn store_imm(&mut self, size: u8, to: Rm, v: i32) {
        match size {
            0 => {
                self.op(0, false, &[0xc6], 0, to, 1, false);
                self.byte(v as u8);
            }
            1 => {
                self.op(0x66, false, &[0xc7], 0, to, 2, false);
                self.code.extend_from_slice(&(v as i16).to_le_bytes());
            }
            _ => {
                self.op(0, size == 3, &[0xc7], 0, to, 4, false);
                self.dword(v as u32);
            }
        }
    }

    /// A move of a constant of 8 bytes that is written later. Returns where it lies in the code.
    pub fn mov_whole(&mut self, to: u8) -> usize {
        self.byte(0x48 | to >> 3);
        self.byte(0xb8 | to & 7);
        self.code.extend_from_slice(&[0; 8]);
        self.code.len() - 8
    }

    /// Loads an address of the guest. One near the library of the code counts from its start.
    pub fn mov_guest(&mut self, to: u8, v: u64) {
        let from = self.library.and_then(|(at, slot)| {
            let distance = i32::try_from(v.wrapping_sub(at) as i64).ok()?;
            Some((slot, distance))
        });
        let Some((slot, distance)) = from else {
            self.places.is_bound = true;
            return self.mov_imm(to, v);
        };
        self.mov(true, to, Rm::Near(slot));
        if distance != 0 {
            self.lea(true, to, Rm::Mem(to, None, distance));
        }
    }

    pub fn mov_imm(&mut self, to: u8, v: u64) {
        if v == 0 {
            // `mov` and not `xor`, because the flags must stay.
            self.byte_rex(to);
            self.byte(0xb8 | (to & 7));
            self.dword(0);
        } else if let Ok(v) = u32::try_from(v) {
            self.byte_rex(to);
            self.byte(0xb8 | (to & 7));
            self.dword(v);
        } else if let Ok(v) = i32::try_from(v as i64) {
            self.op(0, true, &[0xc7], 0, Rm::Reg(to), 4, false);
            self.dword(v as u32);
        } else {
            self.byte(0x48 | to >> 3);
            self.byte(0xb8 | (to & 7));
            self.code.extend_from_slice(&v.to_le_bytes());
        }
    }

    fn byte_rex(&mut self, r: u8) {
        if r > 7 {
            self.byte(0x41);
        }
    }

    /// Loads 1 or 2 bytes, or 4 with a sign, into a whole register.
    pub fn movzx(&mut self, size: u8, to: u8, from: Rm) {
        let op = if size == 0 { 0xb6 } else { 0xb7 };
        self.op(0, false, &[0x0f, op], to, from, 0, size == 0);
    }

    pub fn movsx(&mut self, w: bool, size: u8, to: u8, from: Rm) {
        match size {
            0 => self.op(0, w, &[0x0f, 0xbe], to, from, 0, true),
            1 => self.op(0, w, &[0x0f, 0xbf], to, from, 0, false),
            _ => self.op(0, w, &[0x63], to, from, 0, false),
        }
    }

    pub fn lea(&mut self, w: bool, to: u8, from: Rm) {
        self.op(0, w, &[0x8d], to, from, 0, false);
    }

    // Arithmetic.

    pub fn alu(&mut self, w: bool, op: Alu, to: u8, from: Rm) {
        self.op(0, w, &[(op as u8) << 3 | 3], to, from, 0, false);
    }

    pub fn alu_imm(&mut self, w: bool, op: Alu, to: Rm, v: i32) {
        if let Ok(b) = i8::try_from(v) {
            self.op(0, w, &[0x83], op as u8, to, 1, false);
            self.byte(b as u8);
        } else {
            self.op(0, w, &[0x81], op as u8, to, 4, false);
            self.dword(v as u32);
        }
    }

    pub fn test(&mut self, w: bool, a: Rm, b: u8) {
        self.op(0, w, &[0x85], b, a, 0, false);
    }

    pub fn test_imm(&mut self, w: bool, a: Rm, v: i32) {
        self.op(0, w, &[0xf7], 0, a, 4, false);
        self.dword(v as u32);
    }

    /// Bit test: the bit goes to the carry.
    pub fn bt_imm(&mut self, w: bool, a: Rm, bit: u8) {
        self.op(0, w, &[0x0f, 0xba], 4, a, 1, false);
        self.byte(bit);
    }

    pub fn shift_imm(&mut self, w: bool, op: Sh, to: Rm, by: u8) {
        if by != 0 {
            self.op(0, w, &[0xc1], op as u8, to, 1, false);
            self.byte(by);
        }
    }

    /// Shifts by CL.
    pub fn shift_cl(&mut self, w: bool, op: Sh, to: Rm) {
        self.op(0, w, &[0xd3], op as u8, to, 0, false);
    }

    /// `to = hi:to >> by`.
    pub fn shrd(&mut self, w: bool, to: Rm, hi: u8, by: u8) {
        self.op(0, w, &[0x0f, 0xac], hi, to, 1, false);
        self.byte(by);
    }

    pub fn not(&mut self, w: bool, to: Rm) {
        self.op(0, w, &[0xf7], 2, to, 0, false);
    }

    pub fn neg(&mut self, w: bool, to: Rm) {
        self.op(0, w, &[0xf7], 3, to, 0, false);
    }

    /// RDX:RAX = RAX times the operand.
    pub fn mul(&mut self, w: bool, signed: bool, by: Rm) {
        self.op(0, w, &[0xf7], if signed { 5 } else { 4 }, by, 0, false);
    }

    /// RAX = RDX:RAX divided by the operand.
    pub fn div(&mut self, w: bool, signed: bool, by: Rm) {
        self.op(0, w, &[0xf7], if signed { 7 } else { 6 }, by, 0, false);
    }

    /// Fills RDX with the sign of RAX.
    pub fn cqo(&mut self, w: bool) {
        if w {
            self.byte(0x48);
        }
        self.byte(0x99);
    }

    pub fn imul(&mut self, w: bool, to: u8, by: Rm) {
        self.op(0, w, &[0x0f, 0xaf], to, by, 0, false);
    }

    pub fn bswap(&mut self, w: bool, r: u8) {
        let rex = 0x40 | (w as u8) << 3 | r >> 3;
        if rex != 0x40 {
            self.byte(rex);
        }
        self.byte(0x0f);
        self.byte(0xc8 | (r & 7));
    }

    pub fn lzcnt(&mut self, w: bool, to: u8, from: Rm) {
        if self.old {
            // The number of the highest bit, or for zero one that becomes the size below.
            let most = if w { 63 } else { 31 };
            self.mov_imm(RCX, 2 * most as u64 + 1);
            self.op(0, w, &[0x0f, 0xbd], to, from, 0, false);
            self.cmov(w, Cc::E, to, Rm::Reg(RCX));
            return self.alu_imm(w, Alu::Xor, Rm::Reg(to), most);
        }
        self.op(0xf3, w, &[0x0f, 0xbd], to, from, 0, false);
    }

    /// CRC-32C of a value with 1 << size bytes.
    pub fn crc32c(&mut self, size: u8, to: u8, from: Rm) {
        match size {
            0 => self.op(0xf2, false, &[0x0f, 0x38, 0xf0], to, from, 0, true),
            1 => {
                self.byte(0x66);
                self.op(0xf2, false, &[0x0f, 0x38, 0xf1], to, from, 0, false);
            }
            _ => self.op(0xf2, size == 3, &[0x0f, 0x38, 0xf1], to, from, 0, false),
        }
    }

    pub fn setcc(&mut self, cc: Cc, to: u8) {
        self.op(0, false, &[0x0f, 0x90 | cc as u8], 0, Rm::Reg(to), 0, true);
    }

    pub fn cmov(&mut self, w: bool, cc: Cc, to: u8, from: Rm) {
        self.op(0, w, &[0x0f, 0x40 | cc as u8], to, from, 0, false);
    }

    /// Shifts without touching the flags, except on older processors: `pp` 66 left, F2 right, F3 right with the sign.
    pub fn shiftx(&mut self, w: bool, op: Sh, to: u8, from: Rm, by: u8) {
        if self.old {
            if by != RCX {
                self.mov(true, RCX, Rm::Reg(by));
            }
            self.mov(w, to, from);
            return self.shift_cl(w, op, Rm::Reg(to));
        }
        let pp = match op {
            Sh::Shl => Pp::P66,
            Sh::Shr => Pp::F2,
            _ => Pp::F3,
        };
        self.vex(pp, 2, w, false, 0xf7, to, by, from, 0);
    }

    /// Rotates right by a constant without touching the flags, except on older processors.
    pub fn rorx(&mut self, w: bool, to: u8, from: Rm, by: u8) {
        if self.old {
            self.mov(w, to, from);
            return self.shift_imm(w, Sh::Ror, Rm::Reg(to), by);
        }
        self.vex(Pp::F2, 3, w, false, 0xf0, to, 0, from, 1);
        self.byte(by);
    }

    /// `to = from & !mask`, with the flags of the result.
    pub fn andn(&mut self, w: bool, to: u8, mask: u8, from: Rm) {
        self.vex(Pp::None, 2, w, false, 0xf2, to, mask, from, 0);
    }

    /// Collects the bits of `from` that `mask` has, or puts the lowest bits of `from` to the places in `mask`. Neither touches
    /// the flags.
    pub fn bits(&mut self, collect: bool, to: u8, from: u8, mask: u8) {
        self.vex(if collect { Pp::F3 } else { Pp::F2 }, 2, false, false, 0xf5, to, from, Rm::Reg(mask), 0);
    }

    /// Copies AH into the whole of RAX. With a prefix the number of AH would mean another register.
    pub fn ah_to_rax(&mut self) {
        self.code.extend_from_slice(&[0x0f, 0xb6, 0xc4]);
    }

    /// The flags in AH, and back.
    pub fn lahf(&mut self) {
        self.byte(0x9f);
    }

    pub fn sahf(&mut self) {
        self.byte(0x9e);
    }

    /// Inverts the carry.
    pub fn cmc(&mut self) {
        self.byte(0xf5);
    }

    /// `add al, v`.
    pub fn add_al(&mut self, v: u8) {
        self.byte(0x04);
        self.byte(v);
    }

    // Atomic operations.

    pub fn lock(&mut self) {
        self.byte(0xf0);
    }

    pub fn xchg(&mut self, size: u8, at: Rm, r: u8) {
        match size {
            0 => self.op(0, false, &[0x86], r, at, 0, true),
            1 => self.op(0x66, false, &[0x87], r, at, 0, false),
            _ => self.op(0, size == 3, &[0x87], r, at, 0, false),
        }
    }

    /// Compares with RAX. `lock` comes before it.
    pub fn cmpxchg(&mut self, size: u8, at: Rm, new: u8) {
        self.locked(size, 0xb0, at, new);
    }

    pub fn xadd(&mut self, size: u8, at: Rm, r: u8) {
        self.locked(size, 0xc0, at, r);
    }

    fn locked(&mut self, size: u8, op: u8, at: Rm, r: u8) {
        self.byte(0xf0);
        match size {
            0 => self.op(0, false, &[0x0f, op], r, at, 0, true),
            1 => self.op(0x66, false, &[0x0f, op | 1], r, at, 0, false),
            _ => self.op(0, size == 3, &[0x0f, op | 1], r, at, 0, false),
        }
    }

    // Jumps.

    pub fn jmp(&mut self, l: Label) {
        self.byte(0xe9);
        self.fixes.push((self.code.len() as u32, l));
        self.dword(0);
    }

    pub fn call(&mut self, l: Label) {
        self.byte(0xe8);
        self.fixes.push((self.code.len() as u32, l));
        self.dword(0);
    }

    pub fn ret(&mut self) {
        self.byte(0xc3);
    }

    pub fn pop(&mut self, r: u8) {
        if r >= 8 {
            self.byte(0x41);
        }
        self.byte(0x58 | r & 7);
    }

    /// Jumps to something at the start of the code memory when a condition is true.
    pub fn jcc_near(&mut self, cc: Cc, to: u64) {
        self.byte(0x0f);
        self.byte(0x80 | cc as u8);
        self.distance(to, 0);
    }

    pub fn push(&mut self, r: u8) {
        self.op_register(0x50, r);
    }

    /// An instruction whose number has the register.
    fn op_register(&mut self, op: u8, r: u8) {
        if r >= 8 {
            self.byte(0x41);
        }
        self.byte(op | r & 7);
    }

    pub fn jcc(&mut self, cc: Cc, l: Label) {
        self.byte(0x0f);
        self.byte(0x80 | cc as u8);
        self.fixes.push((self.code.len() as u32, l));
        self.dword(0);
    }

    /// A jump whose distance can be changed later in one step: it does not cross a multiple of 8. Returns the address of the
    /// distance.
    pub fn jmp_patchable(&mut self, to: u64) -> u64 {
        while (self.here() + 1) % 8 > 4 {
            self.byte(0x90);
        }
        self.jmp_to(to);
        self.here() - 4
    }

    pub fn jmp_to(&mut self, to: u64) {
        self.byte(0xe9);
        let next = self.here() + 4;
        self.dword(to.wrapping_sub(next) as u32);
    }

    /// Jumps to something at the start of the code memory.
    pub fn jmp_near(&mut self, to: u64) {
        self.byte(0xe9);
        self.distance(to, 0);
    }

    pub fn jmp_rm(&mut self, to: Rm) {
        self.op(0, false, &[0xff], 4, to, 0, false);
    }

    pub fn call_rm(&mut self, to: Rm) {
        self.op(0, false, &[0xff], 2, to, 0, false);
    }

    pub fn pause(&mut self) {
        self.byte(0xf3);
        self.byte(0x90);
    }

    /// Loads or stores the control register of the vector unit.
    pub fn mxcsr(&mut self, store: bool, at: Rm) {
        self.op(0, false, &[0x0f, 0xae], if store { 3 } else { 2 }, at, 0, false);
    }

    // Vector instructions, all in the form with three operands.

    /// `map` 1 is 0F, 2 is 0F38, 3 is 0F3A. `after` is the number of bytes of constants that follow.
    #[allow(clippy::too_many_arguments)]
    pub fn vex(
        &mut self,
        pp: Pp,
        map: u8,
        w: bool,
        long: bool,
        op: u8,
        reg: u8,
        second: u8,
        rm: Rm,
        after: u32,
    ) {
        if self.old {
            return self.two_operands(pp, map, w, op, reg, second, rm, after);
        }
        let (b, x) = Self::high(rm);
        let (r, last) = (reg >> 3, (!second & 15) << 3 | (long as u8) << 2 | pp as u8);
        if map == 1 && !w && b == 0 && x == 0 {
            self.byte(0xc5);
            self.byte((r ^ 1) << 7 | last);
        } else {
            self.byte(0xc4);
            self.byte((r ^ 1) << 7 | (x ^ 1) << 6 | (b ^ 1) << 5 | map);
            self.byte((w as u8) << 7 | last);
        }
        self.byte(op);
        self.modrm(reg, rm, after);
    }

    /// The older form of a vector instruction, where the result takes the place of the first operand.
    #[allow(clippy::too_many_arguments)]
    fn two_operands(&mut self, pp: Pp, map: u8, w: bool, op: u8, reg: u8, second: u8, rm: Rm, after: u32) {
        let prefix = [0, 0x66, 0xf3, 0xf2][pp as usize];
        let put = |a: &mut Asm, reg: u8, rm: Rm| match map {
            1 => a.op(prefix, w, &[0x0f, op], reg, rm, after, false),
            2 => a.op(prefix, w, &[0x0f, 0x38, op], reg, rm, after, false),
            _ => a.op(prefix, w, &[0x0f, 0x3a, op], reg, rm, after, false),
        };
        let packed = matches!(pp, Pp::None | Pp::P66);
        let has_one_operand = match map {
            1 => match op {
                0x10 | 0x11 | 0x28 | 0x29 | 0x2c..=0x2f | 0x50 | 0x5b | 0x6e..=0x70 | 0x7e | 0x7f => true,
                0xd6 | 0xd7 | 0xe6 => true,
                0x51..=0x53 | 0x5a => packed,
                0x12 | 0x16 => !packed,
                _ => false,
            },
            2 => matches!(op, 0x17 | 0x1c..=0x1e | 0x20..=0x25 | 0x2a | 0x30..=0x35 | 0xdb),
            _ => matches!(op, 0x08 | 0x09 | 0x14..=0x17 | 0x60..=0x63 | 0xdf),
        };
        // The other operand is a general register, and has nothing to do with the vector register of the same number.
        let is_general = matches!((map, op), (1, 0x2a | 0xc4) | (3, 0x20 | 0x22));
        match (map, op, rm) {
            // Shifts by a constant: the first register is a part of the number.
            (1, 0x71..=0x73, Rm::Reg(from)) => {
                self.vmov(second, from);
                put(self, reg, Rm::Reg(second));
            }
            (2, 0x58 | 0x59 | 0x78 | 0x79, _) => self.repeat(op, reg, rm),
            _ if has_one_operand || reg == second => put(self, reg, rm),
            // A calculation can fault, and then its operands must still be there. A constant behind the instruction comes from
            // the caller, so nothing can follow. Those are comparisons, which work on temporary registers.
            (_, _, Rm::Reg(from)) if from == reg && !is_general && after == 0 => {
                self.vmov(SPARE, second);
                put(self, SPARE, rm);
                self.vmov(reg, SPARE);
            }
            (_, _, Rm::Reg(from)) if from == reg && !is_general => {
                self.vmov(SPARE, reg);
                self.vmov(reg, second);
                put(self, reg, Rm::Reg(SPARE));
            }
            _ => {
                self.vmov(reg, second);
                put(self, reg, rm);
            }
        }
    }

    /// Copies the lowest lane, or a number in memory, into all lanes.
    fn repeat(&mut self, op: u8, to: u8, from: Rm) {
        match (op, from) {
            (0x78, Rm::Reg(r)) => self.vmov(to, r),
            (0x78, _) => self.vi3a(0x20, to, to, from, 0),
            (0x79, Rm::Reg(r)) => self.vmov(to, r),
            (0x79, _) => {
                self.vex(Pp::P66, 1, false, false, 0xc4, to, to, from, 1);
                self.byte(0);
            }
            (0x58, _) => self.vload_low(2, to, from),
            _ => self.vload_low(3, to, from),
        }
        match op {
            0x78 => {
                self.vzero(SPARE);
                self.vi38(0x00, to, to, Rm::Reg(SPARE));
            }
            0x79 => {
                self.vpshuf(Pp::F2, to, Rm::Reg(to), 0);
                self.vpshuf(Pp::P66, to, Rm::Reg(to), 0);
            }
            0x58 => self.vpshuf(Pp::P66, to, Rm::Reg(to), 0),
            _ => self.vpshuf(Pp::P66, to, Rm::Reg(to), 0x44),
        }
    }

    /// The lowest lane from a register or memory.
    fn vload_low(&mut self, size: u8, to: u8, from: Rm) {
        match from {
            Rm::Reg(r) => self.vmov(to, r),
            _ => self.vload(size, to, from),
        }
    }

    /// `to = op(a, b)` with a 66 prefix and 128 bits, map 0F: most integer operations.
    pub fn vi(&mut self, op: u8, to: u8, a: u8, b: Rm) {
        self.vex(Pp::P66, 1, false, false, op, to, a, b, 0);
    }

    /// The same in the map 0F38.
    pub fn vi38(&mut self, op: u8, to: u8, a: u8, b: Rm) {
        self.vex(Pp::P66, 2, false, false, op, to, a, b, 0);
    }

    /// The same in the map 0F3A, with a constant.
    pub fn vi3a(&mut self, op: u8, to: u8, a: u8, b: Rm, imm: u8) {
        self.vex(Pp::P66, 3, false, false, op, to, a, b, 1);
        self.byte(imm);
    }

    /// Shifts of lanes by a constant. `ext` selects the kind.
    pub fn vshift_imm(&mut self, op: u8, ext: u8, to: u8, from: u8, by: u8) {
        self.vex(Pp::P66, 1, false, false, op, ext, to, Rm::Reg(from), 1);
        self.byte(by);
    }

    /// Shuffles with a constant: `pp` 66 for `vpshufd`, F2 for the low words, F3 for the high ones.
    pub fn vpshuf(&mut self, pp: Pp, to: u8, from: Rm, imm: u8) {
        self.vex(pp, 1, false, false, 0x70, to, 0, from, 1);
        self.byte(imm);
    }

    /// Floating point with one size for all lanes, or `scalar`.
    pub fn vfp(&mut self, op: u8, double: bool, scalar: bool, to: u8, a: u8, b: Rm) {
        self.vex(fp_prefix(double, scalar), 1, false, false, op, to, a, b, 0);
    }

    pub fn vfp_imm(&mut self, op: u8, double: bool, scalar: bool, to: u8, a: u8, b: Rm, imm: u8) {
        // The older comparisons note a NaN as an error, and then the interpreter runs the instruction again.
        let imm = match imm {
            17 if self.old => 1,
            18 if self.old => 2,
            21 | 29 if self.old => 5,
            _ => imm,
        };
        self.vex(fp_prefix(double, scalar), 1, false, false, op, to, a, b, 1);
        self.byte(imm);
    }

    pub fn vmov(&mut self, to: u8, from: u8) {
        if to != from {
            self.vex(Pp::None, 1, false, false, 0x28, to, 0, Rm::Reg(from), 0);
        }
    }

    /// Loads 4, 8 or 16 bytes and clears the rest.
    pub fn vload(&mut self, size: u8, to: u8, from: Rm) {
        match size {
            2 => self.vex(Pp::F3, 1, false, false, 0x10, to, 0, from, 0),
            3 => self.vex(Pp::F2, 1, false, false, 0x10, to, 0, from, 0),
            _ => self.vex(Pp::None, 1, false, false, 0x10, to, 0, from, 0),
        }
    }

    pub fn vstore(&mut self, size: u8, to: Rm, from: u8) {
        match size {
            2 => self.vex(Pp::F3, 1, false, false, 0x11, from, 0, to, 0),
            3 => self.vex(Pp::F2, 1, false, false, 0x11, from, 0, to, 0),
            _ => self.vex(Pp::None, 1, false, false, 0x11, from, 0, to, 0),
        }
    }

    /// Keeps the low 8 bytes and clears the rest.
    pub fn vlow64(&mut self, to: u8, from: u8) {
        self.vex(Pp::F3, 1, false, false, 0x7e, to, 0, Rm::Reg(from), 0);
    }

    /// Keeps the low 4 bytes and clears the rest.
    pub fn vlow32(&mut self, to: u8, from: u8) {
        self.vi3a(0x21, to, from, Rm::Reg(from), 0x0e);
    }

    /// From a general register or memory of 4 or 8 bytes.
    pub fn vmov_from(&mut self, w: bool, to: u8, from: Rm) {
        self.vex(Pp::P66, 1, w, false, 0x6e, to, 0, from, 0);
    }

    /// To a general register or memory.
    pub fn vmov_to(&mut self, w: bool, to: Rm, from: u8) {
        self.vex(Pp::P66, 1, w, false, 0x7e, from, 0, to, 0);
    }

    pub fn vzero(&mut self, r: u8) {
        self.vi(0xef, r, r, Rm::Reg(r));
    }

    /// All bits one.
    pub fn vones(&mut self, r: u8) {
        self.vi(0x76, r, r, Rm::Reg(r));
    }
}

fn fp_prefix(double: bool, scalar: bool) -> Pp {
    match (double, scalar) {
        (false, false) => Pp::None,
        (true, false) => Pp::P66,
        (false, true) => Pp::F3,
        (true, true) => Pp::F2,
    }
}
