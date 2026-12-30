//! Instructions of the A64 set as typed values. The interpreter and the translators work on these, so the bits of an
//! instruction are taken apart in one place only.

pub use super::ops::*;

/// Second operand shifts of data processing instructions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shift {
    Lsl,
    Lsr,
    Asr,
    Ror,
}

/// How a register is widened before it is used in an address or a sum.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Extend {
    Uxtb,
    Uxth,
    Uxtw,
    Uxtx,
    Sxtb,
    Sxth,
    Sxtw,
    Sxtx,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Logic {
    And,
    Orr,
    Eor,
    Ands,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MoveWide {
    Movn,
    Movz,
    Movk,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bitfield {
    Sbfm,
    Bfm,
    Ubfm,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Select {
    Csel,
    Csinc,
    Csinv,
    Csneg,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Data1 {
    Rbit,
    Rev16,
    Rev32,
    Rev64,
    Clz,
    Cls,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Data2 {
    Udiv,
    Sdiv,
    Lslv,
    Lsrv,
    Asrv,
    Rorv,
    /// `size` is the log2 of the bytes taken in.
    Crc32 {
        size: u8,
        castagnoli: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Data3 {
    Madd,
    Msub,
    Smaddl,
    Smsubl,
    Smulh,
    Umaddl,
    Umsubl,
    Umulh,
}

/// What a load or store of a general register does with the value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Store,
    /// Zeros above.
    Load,
    /// The sign above, up to 64 bits.
    LoadS64,
    /// The sign above, up to 32 bits.
    LoadS32,
}

/// How the base register of a load or store changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Index {
    Offset,
    Pre,
    Post,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Atomic {
    Add,
    Clr,
    Eor,
    Set,
    Smax,
    Smin,
    Umax,
    Umin,
    Swp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fp1 {
    Mov,
    Abs,
    Neg,
    Sqrt,
    /// Conversion to another size: 0 single, 1 double, 3 half.
    Cvt(u8),
    /// To an integer as a floating point number.
    Rint(Round),
    /// As `Rint` with the mode of FPCR; `exact` raises "inexact".
    RintCurrent {
        exact: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Round {
    /// To nearest, ties to even.
    Nearest,
    /// To plus infinity.
    Up,
    /// To minus infinity.
    Down,
    /// To zero.
    Zero,
    /// To nearest, ties away from zero.
    Away,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fp2 {
    Mul,
    Div,
    Add,
    Sub,
    Max,
    Min,
    MaxNm,
    MinNm,
    Nmul,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fp3 {
    Madd,
    Msub,
    Nmadd,
    Nmsub,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Barrier {
    Dmb,
    /// Loads before it and everything after it.
    DmbLoad,
    /// Only stores.
    DmbStore,
    Dsb,
    Isb,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cache {
    /// Zeroes a block of 64 bytes.
    Zva,
    /// Data cache maintenance, which has no effect.
    Data,
    /// The instructions of a line have changed.
    Instructions,
}

/// Loads with acquire, stores with release.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Order {
    pub acquire: bool,
    pub release: bool,
}

/// One instruction. `sf` is true for the 64-bit form. Register 31 is the zero register or the stack pointer, as the variant
/// says. Sizes are the log2 of the bytes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Inst {
    /// `rd` and `rn` may be SP; with `flags`, `rd` is the zero register.
    AddImm {
        sf: bool,
        sub: bool,
        flags: bool,
        rd: u8,
        rn: u8,
        imm: u32,
    },
    AddReg {
        sf: bool,
        sub: bool,
        flags: bool,
        rd: u8,
        rn: u8,
        rm: u8,
        shift: Shift,
        amount: u8,
    },
    /// `rd` and `rn` as in `AddImm`.
    AddExt {
        sf: bool,
        sub: bool,
        flags: bool,
        rd: u8,
        rn: u8,
        rm: u8,
        ext: Extend,
        amount: u8,
    },
    AddCarry {
        sf: bool,
        sub: bool,
        flags: bool,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    /// `rd` may be SP except for `Ands`.
    LogicImm {
        sf: bool,
        op: Logic,
        rd: u8,
        rn: u8,
        imm: u64,
    },
    LogicReg {
        sf: bool,
        op: Logic,
        invert: bool,
        rd: u8,
        rn: u8,
        rm: u8,
        shift: Shift,
        amount: u8,
    },
    MoveWide {
        sf: bool,
        op: MoveWide,
        rd: u8,
        imm: u16,
        shift: u8,
    },
    /// The address `offset` from this instruction, or from its page of 4 KB.
    Adr {
        page: bool,
        rd: u8,
        offset: i64,
    },
    Bitfield {
        sf: bool,
        op: Bitfield,
        rd: u8,
        rn: u8,
        immr: u8,
        imms: u8,
    },
    Extract {
        sf: bool,
        rd: u8,
        rn: u8,
        rm: u8,
        lsb: u8,
    },
    Select {
        sf: bool,
        op: Select,
        rd: u8,
        rn: u8,
        rm: u8,
        cond: u8,
    },
    /// `rm` is a register, or a constant with `imm`.
    CondCompare {
        sf: bool,
        sub: bool,
        imm: bool,
        rn: u8,
        rm: u8,
        nzcv: u8,
        cond: u8,
    },
    Data1 {
        sf: bool,
        op: Data1,
        rd: u8,
        rn: u8,
    },
    Data2 {
        sf: bool,
        op: Data2,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    Data3 {
        sf: bool,
        op: Data3,
        rd: u8,
        rn: u8,
        rm: u8,
        ra: u8,
    },

    B {
        offset: i32,
    },
    Bl {
        offset: i32,
    },
    BCond {
        cond: u8,
        offset: i32,
    },
    Cbz {
        sf: bool,
        nonzero: bool,
        rt: u8,
        offset: i32,
    },
    Tbz {
        nonzero: bool,
        rt: u8,
        bit: u8,
        offset: i32,
    },
    Br {
        rn: u8,
    },
    Blr {
        rn: u8,
    },
    Ret {
        rn: u8,
    },
    Svc {
        imm: u16,
    },
    Brk {
        imm: u16,
    },
    /// A call of a host function. No program has this instruction, because Linux gives it to nobody.
    Hlt {
        imm: u16,
    },
    Nop,
    /// The thread spins.
    Yield,
    Clrex,
    /// Turns the carry around.
    Cfinv,
    Barrier(Barrier),
    Mrs {
        rt: u8,
        reg: u16,
    },
    Msr {
        rt: u8,
        reg: u16,
    },
    Cache {
        op: Cache,
        rt: u8,
    },

    /// `rn` is SP for 31, `rt` is the zero register.
    LoadImm {
        size: u8,
        op: Access,
        rt: u8,
        rn: u8,
        imm: i32,
        index: Index,
    },
    LoadReg {
        size: u8,
        op: Access,
        rt: u8,
        rn: u8,
        rm: u8,
        ext: Extend,
        amount: u8,
    },
    LoadLit {
        size: u8,
        signed: bool,
        rt: u8,
        offset: i32,
    },
    /// `signed` is `LDPSW`.
    Pair {
        size: u8,
        load: bool,
        signed: bool,
        rt: u8,
        rt2: u8,
        rn: u8,
        imm: i16,
        index: Index,
    },
    /// `size` up to 4, which is 16 bytes.
    FLoadImm {
        size: u8,
        load: bool,
        rt: u8,
        rn: u8,
        imm: i32,
        index: Index,
    },
    FLoadReg {
        size: u8,
        load: bool,
        rt: u8,
        rn: u8,
        rm: u8,
        ext: Extend,
        amount: u8,
    },
    FLoadLit {
        size: u8,
        rt: u8,
        offset: i32,
    },
    FPair {
        size: u8,
        load: bool,
        rt: u8,
        rt2: u8,
        rn: u8,
        imm: i16,
        index: Index,
    },
    /// `LDXR` and `LDXP`.
    LoadExclusive {
        size: u8,
        pair: bool,
        acquire: bool,
        rt: u8,
        rt2: u8,
        rn: u8,
    },
    StoreExclusive {
        size: u8,
        pair: bool,
        release: bool,
        rs: u8,
        rt: u8,
        rt2: u8,
        rn: u8,
    },
    /// `LDAR`, `LDAPR`.
    LoadAcquire {
        size: u8,
        rt: u8,
        rn: u8,
    },
    StoreRelease {
        size: u8,
        rt: u8,
        rn: u8,
    },
    Atomic {
        op: Atomic,
        size: u8,
        order: Order,
        rs: u8,
        rt: u8,
        rn: u8,
    },
    Cas {
        size: u8,
        order: Order,
        rs: u8,
        rt: u8,
        rn: u8,
    },
    /// Pairs of registers beginning at `rs` and `rt`.
    Casp {
        size: u8,
        order: Order,
        rs: u8,
        rt: u8,
        rn: u8,
    },
    /// `LD1` to `LD4` and `ST1` to `ST4` of whole registers. `regs` registers in all, `elements` interleaved.
    VLoadMulti {
        load: bool,
        q: bool,
        size: u8,
        regs: u8,
        elements: u8,
        rt: u8,
        rn: u8,
        post: Option<u8>,
    },
    /// One lane of each register. With `replicate`, all lanes get the value.
    VLoadLane {
        load: bool,
        replicate: bool,
        q: bool,
        size: u8,
        elements: u8,
        lane: u8,
        rt: u8,
        rn: u8,
        post: Option<u8>,
    },

    /// `ty`: 0 single, 1 double, 3 half.
    FpCompare {
        ty: u8,
        rn: u8,
        rm: u8,
        zero: bool,
        signaling: bool,
    },
    FpCondCompare {
        ty: u8,
        rn: u8,
        rm: u8,
        nzcv: u8,
        cond: u8,
        signaling: bool,
    },
    FpSelect {
        ty: u8,
        rd: u8,
        rn: u8,
        rm: u8,
        cond: u8,
    },
    Fp1 {
        op: Fp1,
        ty: u8,
        rd: u8,
        rn: u8,
    },
    Fp2 {
        op: Fp2,
        ty: u8,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    Fp3 {
        op: Fp3,
        ty: u8,
        rd: u8,
        rn: u8,
        rm: u8,
        ra: u8,
    },
    /// The bits of the constant.
    FpImm {
        ty: u8,
        rd: u8,
        bits: u64,
    },
    /// `fraction` bits behind the point, 0 for plain integers.
    FpToInt {
        sf: bool,
        ty: u8,
        round: Round,
        unsigned: bool,
        rd: u8,
        rn: u8,
        fraction: u8,
    },
    IntToFp {
        sf: bool,
        ty: u8,
        unsigned: bool,
        rd: u8,
        rn: u8,
        fraction: u8,
    },
    /// Moves bits. `size` 1, 2 or 3; `top` is the upper half of the vector register.
    FmovToInt {
        size: u8,
        top: bool,
        rd: u8,
        rn: u8,
    },
    FmovFromInt {
        size: u8,
        top: bool,
        rd: u8,
        rn: u8,
    },

    /// `scalar` works on the lowest lane only and clears the rest.
    V3 {
        op: V3,
        q: bool,
        scalar: bool,
        size: u8,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    V3Fp {
        op: V3Fp,
        q: bool,
        scalar: bool,
        double: bool,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    /// With `q` it takes the upper halves, or writes the upper half. `size` is that of the narrow lanes.
    V3Wide {
        op: V3Wide,
        q: bool,
        scalar: bool,
        size: u8,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    V2 {
        op: V2,
        q: bool,
        scalar: bool,
        size: u8,
        rd: u8,
        rn: u8,
    },
    V2Fp {
        op: V2Fp,
        q: bool,
        scalar: bool,
        double: bool,
        rd: u8,
        rn: u8,
    },
    Across {
        op: Across,
        q: bool,
        size: u8,
        rd: u8,
        rn: u8,
    },
    /// `ADDP` of two lanes into a scalar.
    AddPair {
        rd: u8,
        rn: u8,
    },
    /// The same for floating point: `Addp`, `Maxp`, `Minp`, `MaxNmp` or `MinNmp`.
    FpPair {
        op: V3Fp,
        double: bool,
        rd: u8,
        rn: u8,
    },
    VIndexed {
        op: VIndexed,
        q: bool,
        scalar: bool,
        size: u8,
        rd: u8,
        rn: u8,
        rm: u8,
        lane: u8,
    },
    /// `size` is that of the lanes of the source, or of the result when that is narrower.
    VShift {
        op: VShift,
        q: bool,
        scalar: bool,
        size: u8,
        rd: u8,
        rn: u8,
        amount: u8,
    },
    VImm {
        op: VImmediate,
        q: bool,
        rd: u8,
        imm: u64,
    },
    Dup {
        q: bool,
        scalar: bool,
        size: u8,
        rd: u8,
        rn: u8,
        lane: u8,
    },
    DupGeneral {
        q: bool,
        size: u8,
        rd: u8,
        rn: u8,
    },
    Ins {
        size: u8,
        rd: u8,
        rn: u8,
        to: u8,
        from: u8,
    },
    InsGeneral {
        size: u8,
        rd: u8,
        rn: u8,
        lane: u8,
    },
    /// `UMOV` and `SMOV`.
    MovLane {
        sf: bool,
        signed: bool,
        size: u8,
        rd: u8,
        rn: u8,
        lane: u8,
    },
    Permute {
        op: Permute,
        q: bool,
        size: u8,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    Ext {
        q: bool,
        rd: u8,
        rn: u8,
        rm: u8,
        at: u8,
    },
    Table {
        q: bool,
        keep: bool,
        regs: u8,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    Dot {
        unsigned: bool,
        q: bool,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    Crypto {
        op: Crypto,
        rd: u8,
        rn: u8,
        rm: u8,
    },

    /// Not an instruction, or one that `HWCAP` does not promise.
    /// An operation of another processor, by its number in the region. Only the front ends for those make it.
    Rare(u16),
    Undefined,
}

/// System registers that programs may read, as bits 5 to 20 of the instruction.
pub mod sysreg {
    pub const TPIDR_EL0: u16 = 0xde82;
    pub const TPIDRRO_EL0: u16 = 0xde83;
    pub const NZCV: u16 = 0xda10;
    pub const FPCR: u16 = 0xda20;
    pub const FPSR: u16 = 0xda21;
    pub const CTR_EL0: u16 = 0xd801;
    pub const DCZID_EL0: u16 = 0xd807;
    pub const CNTFRQ_EL0: u16 = 0xdf00;
    pub const CNTVCT_EL0: u16 = 0xdf02;
}

impl Inst {
    /// True when the next instruction does not follow in every case.
    pub fn ends_block(&self) -> bool {
        matches!(
            self,
            Inst::B { .. }
                | Inst::Bl { .. }
                | Inst::BCond { .. }
                | Inst::Cbz { .. }
                | Inst::Tbz { .. }
                | Inst::Br { .. }
                | Inst::Blr { .. }
                | Inst::Ret { .. }
                | Inst::Svc { .. }
                | Inst::Brk { .. }
                | Inst::Hlt { .. }
                | Inst::Undefined
        ) || matches!(self, Inst::Cache { op: Cache::Instructions, .. } | Inst::Barrier(Barrier::Isb))
    }
}
