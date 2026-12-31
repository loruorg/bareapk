//! Instructions of 32-bit Arm as typed values. Both instruction sets, A32 and T32, decode to these.

pub use crate::a64::inst::Shift;

/// The 16 operations with two operands, and one that only T32 has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alu {
    And,
    Eor,
    Sub,
    Rsb,
    Add,
    Adc,
    Sbc,
    Rsc,
    Tst,
    Teq,
    Cmp,
    Cmn,
    Orr,
    Mov,
    Bic,
    Mvn,
    Orn,
}

impl Alu {
    pub const ALL: [Alu; 16] = [
        Alu::And,
        Alu::Eor,
        Alu::Sub,
        Alu::Rsb,
        Alu::Add,
        Alu::Adc,
        Alu::Sbc,
        Alu::Rsc,
        Alu::Tst,
        Alu::Teq,
        Alu::Cmp,
        Alu::Cmn,
        Alu::Orr,
        Alu::Mov,
        Alu::Bic,
        Alu::Mvn,
    ];

    /// The carry comes from the shift of the second operand, and overflow stays.
    pub fn is_logical(self) -> bool {
        use Alu::*;
        matches!(self, And | Eor | Tst | Teq | Orr | Mov | Bic | Mvn | Orn)
    }

    pub fn reads_carry(self) -> bool {
        matches!(self, Alu::Adc | Alu::Sbc | Alu::Rsc)
    }

    pub fn is_compare(self) -> bool {
        matches!(self, Alu::Tst | Alu::Teq | Alu::Cmp | Alu::Cmn)
    }
}

/// The second operand of an operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operand {
    /// A constant, and the carry that its rotation makes.
    Imm(u32, Option<bool>),
    /// A shift by 0 to 32 bits. 0 is no shift.
    Reg { rm: u8, shift: Shift, amount: u8 },
    /// A rotation by one bit through the carry.
    Rrx(u8),
    /// A shift by the lowest byte of a register.
    ByReg { rm: u8, shift: Shift, rs: u8 },
}

/// What a load or store moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    Byte,
    Half,
    Word,
    SignedByte,
    SignedHalf,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Offset {
    Imm(i32),
    Reg { rm: u8, shift: Shift, amount: u8, minus: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Offset,
    Pre,
    Post,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unary {
    Clz,
    Rbit,
    Rev,
    Rev16,
    Revsh,
}

/// Products of half words.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Half {
    /// `rd = n * m`
    Mul,
    /// `rd = n * m + ra`
    Add,
    /// `ra:rd += n * m`
    AddLong,
    /// The upper 32 of 48 bits of a word and a half word.
    Wide,
    WideAdd,
}

/// Operations on the four bytes or two half words of a register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Parallel {
    Add16,
    /// Adds the upper half to the exchanged half, and subtracts the other.
    AddSub,
    SubAdd,
    Sub16,
    Add8,
    Sub8,
}

/// What happens to a result that does not fit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fit {
    /// It wraps, and the flags for `SEL` are set.
    Signed,
    Saturate,
    Halve,
    Unsigned,
    SaturateUnsigned,
    HalveUnsigned,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    Data {
        op: Alu,
        s: bool,
        rd: u8,
        rn: u8,
        b: Operand,
    },
    /// Puts a constant into a register.
    Const {
        rd: u8,
        v: u32,
    },
    /// Puts an address near the instruction into a register.
    Address {
        rd: u8,
        v: u32,
    },
    MoveTop {
        rd: u8,
        imm: u16,
    },
    /// `ra` is 15 when nothing is added.
    Mul {
        s: bool,
        sub: bool,
        rd: u8,
        rn: u8,
        rm: u8,
        ra: u8,
    },
    MulLong {
        s: bool,
        signed: bool,
        add: bool,
        lo: u8,
        hi: u8,
        rn: u8,
        rm: u8,
    },
    /// A product and two sums of 32 bits.
    MulAddAdd {
        lo: u8,
        hi: u8,
        rn: u8,
        rm: u8,
    },
    MulHalf {
        op: Half,
        rd: u8,
        ra: u8,
        rn: u8,
        rm: u8,
        n_top: bool,
        m_top: bool,
    },
    /// The upper half of a product. `ra` is 15 when nothing is added.
    MulHigh {
        rd: u8,
        ra: u8,
        rn: u8,
        rm: u8,
        sub: bool,
        round: bool,
    },
    /// Two products of half words, added or subtracted. `ra` is 15 when nothing is added, and with `long` the pair `ra:rd`
    /// is the sum.
    MulDual {
        rd: u8,
        ra: u8,
        rn: u8,
        rm: u8,
        cross: bool,
        sub: bool,
        long: bool,
    },
    Div {
        signed: bool,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    /// `rn` is 15 when nothing is added. `bits` is 8, 16, or 0 for two bytes to two half words.
    Extend {
        signed: bool,
        bits: u8,
        rd: u8,
        rn: u8,
        rm: u8,
        rotate: u8,
    },
    /// `rn` 15 inserts zeros.
    Insert {
        rd: u8,
        rn: u8,
        lsb: u8,
        width: u8,
    },
    Field {
        signed: bool,
        rd: u8,
        rn: u8,
        lsb: u8,
        width: u8,
    },
    Unary {
        op: Unary,
        rd: u8,
        rm: u8,
    },
    /// Joins two half words. `top` takes the upper half from `rn`.
    Pack {
        rd: u8,
        rn: u8,
        rm: u8,
        amount: u8,
        top: bool,
    },
    /// The operand is shifted to the left, or to the right by `amount`, first.
    Saturate {
        signed: bool,
        bits: u8,
        rd: u8,
        rn: u8,
        right: bool,
        amount: u8,
    },
    SaturateHalves {
        signed: bool,
        bits: u8,
        rd: u8,
        rn: u8,
    },
    AddSaturate {
        sub: bool,
        double: bool,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    Parallel {
        fit: Fit,
        op: Parallel,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    Select {
        rd: u8,
        rn: u8,
        rm: u8,
    },
    /// The sum of the differences of four bytes. `ra` is 15 when nothing is added.
    Differences {
        rd: u8,
        rn: u8,
        rm: u8,
        ra: u8,
    },

    Mem {
        load: bool,
        unit: Unit,
        rt: u8,
        rn: u8,
        offset: Offset,
        mode: Mode,
    },
    Dual {
        load: bool,
        rt: u8,
        rt2: u8,
        rn: u8,
        offset: Offset,
        mode: Mode,
    },
    /// Several registers. `up` and `before` give the order of the addresses.
    Many {
        load: bool,
        rn: u8,
        list: u16,
        up: bool,
        before: bool,
        back: bool,
    },
    /// `size` is the logarithm of the bytes. 3 is a pair of registers.
    LoadExclusive {
        size: u8,
        rt: u8,
        rt2: u8,
        rn: u8,
        imm: u16,
    },
    StoreExclusive {
        size: u8,
        rd: u8,
        rt: u8,
        rt2: u8,
        rn: u8,
        imm: u16,
    },
    Clrex,
    /// The old exchange of a register with memory.
    Swap {
        byte: bool,
        rt: u8,
        rt2: u8,
        rn: u8,
    },

    /// The lowest bit of an address is set for T32 code.
    Branch {
        to: u32,
        link: Option<u32>,
    },
    BranchReg {
        rm: u8,
        link: Option<u32>,
    },
    BranchZero {
        rn: u8,
        nonzero: bool,
        to: u32,
    },
    /// A jump by a distance from a table at `rn + rm`.
    Table {
        half: bool,
        rn: u8,
        rm: u8,
    },

    Service,
    Undefined,
    Breakpoint,
    Nop,
    Yield,
    Barrier,
    /// Code was written.
    BarrierCode,
    ReadThread {
        rt: u8,
    },
    ReadCounter {
        rt: u8,
        rt2: u8,
    },
    ReadFlags {
        rd: u8,
    },
    /// Bit 0: the flags for `SEL`. Bit 1: the condition flags and saturation.
    WriteFlags {
        b: Operand,
        parts: u8,
    },
    /// An instruction of the floating point or vector unit, with the bits that it has in A32.
    Vector(u32),
}

/// Sets of condition flags.
pub mod flag {
    pub const N: u8 = 8;
    pub const Z: u8 = 4;
    pub const C: u8 = 2;
    pub const V: u8 = 1;
    pub const ALL: u8 = 15;
}

/// The flags that a condition reads.
pub fn flags_of_condition(cond: u8) -> u8 {
    use flag::*;
    [Z, C, N, V, C | Z, N | V, N | Z | V, 0][(cond >> 1) as usize & 7]
}

impl Op {
    /// The flags that the operation reads, and those that it always writes.
    pub fn flags(&self) -> (u8, u8) {
        use flag::*;
        match *self {
            Op::Data { op, s, b, .. } => {
                let mut reads = if op.reads_carry() || matches!(b, Operand::Rrx(_)) { C } else { 0 };
                if !s {
                    return (reads, 0);
                }
                if !op.is_logical() {
                    return (reads, ALL);
                }
                let carry = match b {
                    Operand::Imm(_, c) => c.is_some(),
                    Operand::Reg { amount, .. } => amount != 0,
                    Operand::Rrx(_) => true,
                    // A shift by zero keeps the carry.
                    Operand::ByReg { .. } => {
                        reads |= C;
                        false
                    }
                };
                (reads, N | Z | if carry { C } else { 0 })
            }
            Op::Mul { s: true, .. } | Op::MulLong { s: true, .. } => (0, N | Z),
            Op::ReadFlags { .. } => (ALL, 0),
            Op::WriteFlags { parts, .. } => (0, if parts & 2 != 0 { ALL } else { 0 }),
            // `VMRS` to the flags.
            Op::Vector(w) if w & 0x0fff_ffff == 0x0ef1_fa10 => (0, ALL),
            _ => (0, 0),
        }
    }

    /// True when the code behind the instruction may not come next.
    pub fn ends_block(&self) -> bool {
        match *self {
            Op::Branch { .. }
            | Op::BranchReg { .. }
            | Op::BranchZero { .. }
            | Op::Table { .. }
            | Op::Service
            | Op::Undefined
            | Op::Breakpoint
            | Op::BarrierCode => true,
            Op::Data { op, rd: 15, .. } => !op.is_compare(),
            Op::Mem { load: true, rt: 15, .. } => true,
            Op::Many { load: true, list, .. } => list >> 15 != 0,
            _ => false,
        }
    }
}

/// An instruction in its place.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Line {
    /// The address. The lowest bit is set for T32.
    pub pc: u32,
    /// Bytes of the instruction.
    pub len: u8,
    /// 14 is "always".
    pub cond: u8,
    /// What an `IT` before the instruction has left, and what is left behind it.
    pub then: (u8, u8),
    pub op: Op,
}

/// The address of an instruction with the state of `IT` above its 32 bits. The program counter of the guest has this form.
pub fn key(pc: u32, then: u8) -> u64 {
    pc as u64 | (then as u64) << 32
}

impl Line {
    /// The address of the instruction behind this one.
    pub fn behind(&self) -> u32 {
        self.pc.wrapping_add(self.len as u32)
    }

    pub fn key(&self) -> u64 {
        key(self.pc, self.then.0)
    }

    pub fn next_key(&self) -> u64 {
        key(self.behind(), self.then.1)
    }

    /// The value that the instruction finds in `r15`.
    pub fn here(&self) -> u32 {
        if self.pc & 1 != 0 { (self.pc & !1).wrapping_add(4) } else { self.pc.wrapping_add(8) }
    }
}
