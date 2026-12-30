//! Which registers an instruction reads and writes. The translators choose places for registers with it.

use super::inst::*;

/// Registers as bit sets. In the general ones, bit 31 is the stack pointer. The zero register is in no set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uses {
    pub reads: u32,
    pub writes: u32,
    pub v_reads: u32,
    pub v_writes: u32,
    pub reads_flags: bool,
    pub writes_flags: bool,
    /// It can stop in the middle, and then somebody tests a condition again.
    pub needs_flags: bool,
}

/// A register where 31 means zero.
const fn z(r: u8) -> u32 {
    if r == 31 { 0 } else { 1 << r }
}

/// A register where 31 means the stack pointer.
const fn s(r: u8) -> u32 {
    1 << r
}

const fn v(r: u8) -> u32 {
    1 << (r & 31)
}

/// `count` registers from `r` on, after 31 comes 0.
fn run(r: u8, count: u8) -> u32 {
    (0..count).fold(0, |m, i| m | v(r + i))
}

/// Instructions whose vector result keeps a part of the old value.
fn keeps_old(i: &Inst) -> bool {
    match *i {
        Inst::V3 { op, .. } => matches!(
            op,
            V3::Bsl
                | V3::Bit
                | V3::Bif
                | V3::Mla
                | V3::Mls
                | V3::Saba
                | V3::Uaba
                | V3::Sqrdmlah
                | V3::Sqrdmlsh
        ),
        Inst::V3Fp { op, .. } => matches!(op, V3Fp::Mla | V3Fp::Mls),
        Inst::V3Wide { op, q, .. } => match op {
            V3Wide::Sabal
            | V3Wide::Uabal
            | V3Wide::Smlal
            | V3Wide::Umlal
            | V3Wide::Smlsl
            | V3Wide::Umlsl
            | V3Wide::Sqdmlal
            | V3Wide::Sqdmlsl => true,
            V3Wide::Addhn | V3Wide::Raddhn | V3Wide::Subhn | V3Wide::Rsubhn => q,
            _ => false,
        },
        Inst::V2 { op, q, .. } => match op {
            V2::Suqadd | V2::Usqadd | V2::Sadalp | V2::Uadalp => true,
            V2::Xtn | V2::Sqxtun | V2::Sqxtn | V2::Uqxtn => q,
            _ => false,
        },
        Inst::V2Fp { op: V2Fp::Cvtn | V2Fp::Cvtxn, q, .. } => q,
        Inst::VIndexed { op, .. } => match op {
            VIndexed::Same(V3::Mla | V3::Mls | V3::Sqrdmlah | V3::Sqrdmlsh) => true,
            VIndexed::Fp(V3Fp::Mla | V3Fp::Mls) | VIndexed::Dot { .. } => true,
            VIndexed::Wide(w) => !matches!(w, V3Wide::Smull | V3Wide::Umull | V3Wide::Sqdmull),
            _ => false,
        },
        Inst::VShift { op, q, .. } => match op {
            VShift::Ssra | VShift::Usra | VShift::Srsra | VShift::Ursra | VShift::Sri | VShift::Sli => true,
            VShift::Shrn
            | VShift::Rshrn
            | VShift::Sqshrn
            | VShift::Uqshrn
            | VShift::Sqrshrn
            | VShift::Uqrshrn
            | VShift::Sqshrun
            | VShift::Sqrshrun => q,
            _ => false,
        },
        Inst::VImm { op, .. } => op != VImmediate::Mov,
        Inst::Ins { .. } | Inst::InsGeneral { .. } | Inst::Dot { .. } => true,
        Inst::FmovFromInt { top, .. } => top,
        Inst::Table { keep, .. } => keep,
        Inst::Crypto { op, .. } => !matches!(op, Crypto::Aesmc | Crypto::Aesimc | Crypto::Sha1h),
        _ => false,
    }
}

impl Uses {
    pub fn of(i: &Inst) -> Uses {
        let mut u = Uses::default();
        let conditional = |cond: u8| cond < 14;
        match *i {
            Inst::AddImm { flags, rd, rn, .. } => {
                u.reads = s(rn);
                u.writes = if flags { z(rd) } else { s(rd) };
                u.writes_flags = flags;
            }
            Inst::AddReg { flags, rd, rn, rm, .. } => {
                (u.reads, u.writes, u.writes_flags) = (z(rn) | z(rm), z(rd), flags);
            }
            Inst::AddExt { flags, rd, rn, rm, .. } => {
                u.reads = s(rn) | z(rm);
                u.writes = if flags { z(rd) } else { s(rd) };
                u.writes_flags = flags;
            }
            Inst::AddCarry { flags, rd, rn, rm, .. } => {
                (u.reads, u.writes, u.writes_flags) = (z(rn) | z(rm), z(rd), flags);
                u.reads_flags = true;
            }
            Inst::LogicImm { op, rd, rn, .. } => {
                u.reads = z(rn);
                u.writes = if op == Logic::Ands { z(rd) } else { s(rd) };
                u.writes_flags = op == Logic::Ands;
            }
            Inst::LogicReg { op, rd, rn, rm, .. } => {
                (u.reads, u.writes, u.writes_flags) = (z(rn) | z(rm), z(rd), op == Logic::Ands);
            }
            Inst::MoveWide { op, rd, .. } => {
                u.writes = z(rd);
                u.reads = if op == MoveWide::Movk { z(rd) } else { 0 };
            }
            Inst::Adr { rd, .. } => u.writes = z(rd),
            Inst::Bitfield { op, rd, rn, .. } => {
                u.reads = z(rn) | if op == Bitfield::Bfm { z(rd) } else { 0 };
                u.writes = z(rd);
            }
            Inst::Extract { rd, rn, rm, .. } => (u.reads, u.writes) = (z(rn) | z(rm), z(rd)),
            Inst::Select { rd, rn, rm, cond, .. } => {
                (u.reads, u.writes, u.reads_flags) = (z(rn) | z(rm), z(rd), conditional(cond));
            }
            Inst::CondCompare { imm, rn, rm, cond, .. } => {
                u.reads = z(rn) | if imm { 0 } else { z(rm) };
                (u.reads_flags, u.writes_flags) = (conditional(cond), true);
            }
            Inst::Data1 { rd, rn, .. } => (u.reads, u.writes) = (z(rn), z(rd)),
            Inst::Data2 { rd, rn, rm, .. } => (u.reads, u.writes) = (z(rn) | z(rm), z(rd)),
            Inst::Data3 { op, rd, rn, rm, ra, .. } => {
                let sum = !matches!(op, Data3::Smulh | Data3::Umulh);
                (u.reads, u.writes) = (z(rn) | z(rm) | if sum { z(ra) } else { 0 }, z(rd));
            }
            Inst::Bl { .. } => u.writes = z(30),
            Inst::BCond { cond, .. } => u.reads_flags = conditional(cond),
            Inst::Cbz { rt, .. } | Inst::Tbz { rt, .. } => u.reads = z(rt),
            Inst::Br { rn } | Inst::Ret { rn } => u.reads = z(rn),
            Inst::Blr { rn } => (u.reads, u.writes) = (z(rn), z(30)),
            Inst::Mrs { rt, reg } => (u.writes, u.reads_flags) = (z(rt), reg == sysreg::NZCV),
            Inst::Msr { rt, reg } => (u.reads, u.writes_flags) = (z(rt), reg == sysreg::NZCV),
            Inst::Cache { rt, .. } => u.reads = z(rt),
            Inst::LoadImm { op, rt, rn, index, .. } => {
                u.reads = s(rn);
                u.writes = if index == Index::Offset { 0 } else { s(rn) };
                if op == Access::Store { u.reads |= z(rt) } else { u.writes |= z(rt) }
            }
            Inst::LoadReg { op, rt, rn, rm, .. } => {
                u.reads = s(rn) | z(rm);
                if op == Access::Store { u.reads |= z(rt) } else { u.writes |= z(rt) }
            }
            Inst::LoadLit { rt, .. } => u.writes = z(rt),
            Inst::Pair { load, rt, rt2, rn, index, .. } => {
                u.reads = s(rn);
                u.writes = if index == Index::Offset { 0 } else { s(rn) };
                if load { u.writes |= z(rt) | z(rt2) } else { u.reads |= z(rt) | z(rt2) }
            }
            Inst::FLoadImm { load, rt, rn, index, .. } => {
                u.reads = s(rn);
                u.writes = if index == Index::Offset { 0 } else { s(rn) };
                if load { u.v_writes = v(rt) } else { u.v_reads = v(rt) }
            }
            Inst::FLoadReg { load, rt, rn, rm, .. } => {
                u.reads = s(rn) | z(rm);
                if load { u.v_writes = v(rt) } else { u.v_reads = v(rt) }
            }
            Inst::FLoadLit { rt, .. } => u.v_writes = v(rt),
            Inst::FPair { load, rt, rt2, rn, index, .. } => {
                u.reads = s(rn);
                u.writes = if index == Index::Offset { 0 } else { s(rn) };
                if load { u.v_writes = v(rt) | v(rt2) } else { u.v_reads = v(rt) | v(rt2) }
            }
            Inst::LoadExclusive { pair, rt, rt2, rn, .. } => {
                (u.reads, u.writes) = (s(rn), z(rt) | if pair { z(rt2) } else { 0 });
            }
            Inst::StoreExclusive { pair, rs, rt, rt2, rn, .. } => {
                (u.reads, u.writes) = (s(rn) | z(rt) | if pair { z(rt2) } else { 0 }, z(rs));
            }
            Inst::LoadAcquire { rt, rn, .. } => (u.reads, u.writes) = (s(rn), z(rt)),
            Inst::StoreRelease { rt, rn, .. } => u.reads = s(rn) | z(rt),
            Inst::Atomic { rs, rt, rn, .. } => (u.reads, u.writes) = (s(rn) | z(rs), z(rt)),
            Inst::Cas { rs, rt, rn, .. } => (u.reads, u.writes) = (s(rn) | z(rs) | z(rt), z(rs)),
            Inst::Casp { rs, rt, rn, .. } => {
                u.reads = s(rn) | z(rs) | z(rs + 1) | z(rt) | z(rt + 1);
                u.writes = z(rs) | z(rs + 1);
            }
            Inst::VLoadMulti { load, regs, rt, rn, post, .. } => {
                u.reads = s(rn) | post.map_or(0, z);
                u.writes = if post.is_some() { s(rn) } else { 0 };
                if load { u.v_writes = run(rt, regs) } else { u.v_reads = run(rt, regs) }
            }
            Inst::VLoadLane { load, replicate, elements, rt, rn, post, .. } => {
                u.reads = s(rn) | post.map_or(0, z);
                u.writes = if post.is_some() { s(rn) } else { 0 };
                let all = run(rt, elements);
                if load {
                    (u.v_reads, u.v_writes) = (if replicate { 0 } else { all }, all);
                } else {
                    u.v_reads = all;
                }
            }
            Inst::FpCompare { rn, rm, zero, .. } => {
                u.v_reads = v(rn) | if zero { 0 } else { v(rm) };
                u.writes_flags = true;
            }
            Inst::FpCondCompare { rn, rm, cond, .. } => {
                u.v_reads = v(rn) | v(rm);
                (u.reads_flags, u.writes_flags) = (conditional(cond), true);
            }
            Inst::FpSelect { rd, rn, rm, cond, .. } => {
                (u.v_reads, u.v_writes, u.reads_flags) = (v(rn) | v(rm), v(rd), conditional(cond));
            }
            Inst::Fp1 { rd, rn, .. } => (u.v_reads, u.v_writes) = (v(rn), v(rd)),
            Inst::Fp2 { rd, rn, rm, .. } => (u.v_reads, u.v_writes) = (v(rn) | v(rm), v(rd)),
            Inst::Fp3 { rd, rn, rm, ra, .. } => (u.v_reads, u.v_writes) = (v(rn) | v(rm) | v(ra), v(rd)),
            Inst::FpImm { rd, .. } => u.v_writes = v(rd),
            Inst::FpToInt { rd, rn, .. } | Inst::FmovToInt { rd, rn, .. } | Inst::MovLane { rd, rn, .. } => {
                (u.v_reads, u.writes) = (v(rn), z(rd));
            }
            Inst::IntToFp { rd, rn, .. }
            | Inst::FmovFromInt { rd, rn, .. }
            | Inst::DupGeneral { rd, rn, .. }
            | Inst::InsGeneral { rd, rn, .. } => (u.reads, u.v_writes) = (z(rn), v(rd)),
            Inst::V3 { rd, rn, rm, .. }
            | Inst::V3Fp { rd, rn, rm, .. }
            | Inst::V3Wide { rd, rn, rm, .. }
            | Inst::VIndexed { rd, rn, rm, .. }
            | Inst::Permute { rd, rn, rm, .. }
            | Inst::Ext { rd, rn, rm, .. }
            | Inst::Dot { rd, rn, rm, .. }
            | Inst::Crypto { rd, rn, rm, .. } => (u.v_reads, u.v_writes) = (v(rn) | v(rm), v(rd)),
            Inst::V2 { rd, rn, .. }
            | Inst::V2Fp { rd, rn, .. }
            | Inst::Across { rd, rn, .. }
            | Inst::AddPair { rd, rn }
            | Inst::FpPair { rd, rn, .. }
            | Inst::VShift { rd, rn, .. }
            | Inst::Dup { rd, rn, .. }
            | Inst::Ins { rd, rn, .. } => (u.v_reads, u.v_writes) = (v(rn), v(rd)),
            Inst::VImm { rd, .. } => u.v_writes = v(rd),
            Inst::Table { regs, rd, rn, rm, .. } => (u.v_reads, u.v_writes) = (run(rn, regs) | v(rm), v(rd)),
            Inst::B { .. }
            | Inst::Svc { .. }
            | Inst::Brk { .. }
            | Inst::Hlt { .. }
            | Inst::Nop
            | Inst::Yield
            | Inst::Clrex
            | Inst::Barrier(_)
            | Inst::Undefined => {}
            Inst::Cfinv => (u.reads_flags, u.writes_flags) = (true, true),
            // It can do everything.
            Inst::Rare(_) => {
                (u.reads, u.writes) = (u32::MAX, u32::MAX);
                (u.v_reads, u.v_writes) = (u32::MAX, u32::MAX);
                (u.reads_flags, u.writes_flags) = (true, true);
            }
        }
        if keeps_old(i) {
            u.v_reads |= u.v_writes;
        }
        u
    }
}

/// True for instructions that may touch memory, and so may fault.
pub fn touches_memory(i: &Inst) -> bool {
    matches!(
        i,
        Inst::LoadImm { .. }
            | Inst::LoadReg { .. }
            | Inst::LoadLit { .. }
            | Inst::Pair { .. }
            | Inst::FLoadImm { .. }
            | Inst::FLoadReg { .. }
            | Inst::FLoadLit { .. }
            | Inst::FPair { .. }
            | Inst::LoadExclusive { .. }
            | Inst::StoreExclusive { .. }
            | Inst::LoadAcquire { .. }
            | Inst::StoreRelease { .. }
            | Inst::Atomic { .. }
            | Inst::Cas { .. }
            | Inst::Casp { .. }
            | Inst::VLoadMulti { .. }
            | Inst::VLoadLane { .. }
            | Inst::Cache { op: Cache::Zva, .. }
    )
}
