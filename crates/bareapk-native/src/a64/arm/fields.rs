//! Where an instruction has the numbers of its general registers.

use super::super::inst::*;

/// The lowest bit of a register number in the instruction, and whether 31 is the stack pointer there.
pub type Field = (u8, bool);

const D: Field = (0, false);
const N: Field = (5, false);
const M: Field = (16, false);
/// The third register of a sum, or the second one of a pair.
const A: Field = (10, false);
const D_SP: Field = (0, true);
const N_SP: Field = (5, true);

pub fn of(i: &Inst) -> &'static [Field] {
    match *i {
        Inst::AddImm { flags: true, .. } => &[D, N_SP],
        Inst::AddImm { .. } => &[D_SP, N_SP],
        Inst::AddExt { flags: true, .. } => &[D, N_SP, M],
        Inst::AddExt { .. } => &[D_SP, N_SP, M],
        Inst::LogicImm { op: Logic::Ands, .. } => &[D, N],
        Inst::LogicImm { .. } => &[D_SP, N],
        Inst::AddReg { .. }
        | Inst::AddCarry { .. }
        | Inst::LogicReg { .. }
        | Inst::Extract { .. }
        | Inst::Select { .. }
        | Inst::Data2 { .. } => &[D, N, M],
        Inst::Data3 { .. } => &[D, N, M, A],
        Inst::MoveWide { .. } | Inst::Mrs { .. } | Inst::Msr { .. } | Inst::Cache { .. } => &[D],
        Inst::Cbz { .. } | Inst::Tbz { .. } => &[D],
        Inst::Bitfield { .. } | Inst::Data1 { .. } => &[D, N],
        Inst::CondCompare { imm: true, .. } => &[N],
        Inst::CondCompare { .. } => &[N, M],
        Inst::LoadImm { .. } | Inst::LoadAcquire { .. } | Inst::StoreRelease { .. } => &[D, N_SP],
        Inst::LoadReg { .. } | Inst::Atomic { .. } | Inst::Cas { .. } | Inst::Casp { .. } => &[D, N_SP, M],
        Inst::Pair { .. } | Inst::LoadExclusive { pair: true, .. } => &[D, A, N_SP],
        Inst::LoadExclusive { .. } => &[D, N_SP],
        Inst::StoreExclusive { pair: true, .. } => &[D, A, N_SP, M],
        Inst::StoreExclusive { .. } => &[D, N_SP, M],
        Inst::FLoadImm { .. } | Inst::FPair { .. } => &[N_SP],
        Inst::FLoadReg { .. } => &[N_SP, M],
        // Without a register for the step, the number in its place is 0 or 31, and those stay as they are.
        Inst::VLoadMulti { .. } | Inst::VLoadLane { .. } => &[N_SP, M],
        Inst::FpToInt { .. } | Inst::FmovToInt { .. } | Inst::MovLane { .. } => &[D],
        Inst::IntToFp { .. }
        | Inst::FmovFromInt { .. }
        | Inst::DupGeneral { .. }
        | Inst::InsGeneral { .. } => &[N],
        _ => &[],
    }
}
