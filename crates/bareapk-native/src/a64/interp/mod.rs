//! The interpreter: the definition of what each instruction does. It is portable Rust and runs on every host.
//!
//! Guest memory is host memory, so a load is a load of the host. A bad address faults there. `Cpu::pc` is right at every
//! instruction that can fault, and no function in here owns anything while it touches guest memory, so the handler of the
//! fault can leave this code by a jump (see `fault`).

pub mod crypto;
pub mod fp;
mod integer;
pub(crate) mod memory;
pub(crate) mod ops;
pub mod soft;
mod vector;
mod vector_fp;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

use super::cpu::{C, Cpu, FPCR_MASK, FPSR_MASK, N, Stop, V};
use super::decode::decode_at;
use super::inst::*;
use ops::{Builder, End, Row};

/// What comes after an instruction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    Next,
    /// `pc` is set.
    Jump,
    Stop(Stop),
}

/// Frequency of the counter that programs read, as on many phones.
pub const COUNTER_HZ: u64 = 19_200_000;

fn counter() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let t = START.get_or_init(Instant::now).elapsed();
    // An offset, because no computer reads the counter in the first moment after its start.
    (1 << 32) + t.as_secs() * COUNTER_HZ + t.subsec_nanos() as u64 * COUNTER_HZ / 1_000_000_000
}

/// Reads a system register. `None` for one that user code may not read.
pub fn read_system(cpu: &Cpu, reg: u16) -> Option<u64> {
    Some(match reg {
        sysreg::TPIDR_EL0 => cpu.tpidr,
        sysreg::TPIDRRO_EL0 => 0,
        sysreg::NZCV => (cpu.nzcv & (N | V | 3 << 29)) as u64,
        sysreg::FPCR => cpu.fpcr as u64,
        sysreg::FPSR => cpu.fpsr as u64,
        // Lines of 64 bytes. The instruction cache sees new code without maintenance of the data cache.
        sysreg::CTR_EL0 => 0x8444_c004 | 1 << 28,
        sysreg::DCZID_EL0 => 4,
        sysreg::CNTFRQ_EL0 => COUNTER_HZ,
        sysreg::CNTVCT_EL0 => counter(),
        _ => return None,
    })
}

pub fn write_system(cpu: &mut Cpu, reg: u16, value: u64) -> bool {
    match reg {
        sysreg::TPIDR_EL0 => cpu.tpidr = value,
        sysreg::NZCV => cpu.nzcv = value as u32 & (15 << 28),
        sysreg::FPCR => cpu.fpcr = value as u32 & FPCR_MASK,
        sysreg::FPSR => cpu.fpsr = value as u32 & FPSR_MASK,
        _ => return false,
    }
    true
}

/// Runs one instruction. `cpu.pc` is its address. The caller moves `pc` on for [`Flow::Next`].
#[inline]
pub fn execute(cpu: &mut Cpu, inst: &Inst) -> Flow {
    let jump = |cpu: &mut Cpu, offset: i32| {
        cpu.pc = cpu.pc.wrapping_add(offset as i64 as u64);
        Flow::Jump
    };
    match *inst {
        Inst::B { offset } => return jump(cpu, offset),
        Inst::Bl { offset } => {
            cpu.x[30] = cpu.pc.wrapping_add(4);
            return jump(cpu, offset);
        }
        Inst::BCond { cond, offset } => {
            if cpu.condition(cond) {
                return jump(cpu, offset);
            }
        }
        Inst::Cbz { sf, nonzero, rt, offset } => {
            let v = cpu.get(rt);
            if ((if sf { v } else { v as u32 as u64 }) != 0) == nonzero {
                return jump(cpu, offset);
            }
        }
        Inst::Tbz { nonzero, rt, bit, offset } => {
            if (cpu.get(rt) >> bit & 1 != 0) == nonzero {
                return jump(cpu, offset);
            }
        }
        Inst::Br { rn } | Inst::Ret { rn } => {
            cpu.pc = cpu.get(rn);
            return Flow::Jump;
        }
        Inst::Blr { rn } => {
            let to = cpu.get(rn);
            cpu.x[30] = cpu.pc.wrapping_add(4);
            cpu.pc = to;
            return Flow::Jump;
        }
        Inst::Svc { .. } => {
            cpu.pc = cpu.pc.wrapping_add(4);
            return Flow::Stop(Stop::Service);
        }
        Inst::Hlt { imm } => {
            cpu.pc = cpu.pc.wrapping_add(4);
            return Flow::Stop(Stop::Host(imm));
        }
        Inst::Brk { imm } => return Flow::Stop(Stop::Break(imm)),
        Inst::Undefined | Inst::Rare(_) => return Flow::Stop(Stop::Undefined),
        Inst::Nop => {}
        Inst::Yield => std::hint::spin_loop(),
        Inst::Clrex => cpu.exclusive_size = 0,
        Inst::Cfinv => cpu.nzcv ^= C,
        Inst::Barrier(b) => {
            if b != Barrier::Isb {
                std::sync::atomic::fence(Ordering::SeqCst);
            }
        }
        Inst::Mrs { rt, reg } => match read_system(cpu, reg) {
            Some(v) => cpu.set(rt, v),
            None => return Flow::Stop(Stop::Undefined),
        },
        Inst::Msr { rt, reg } => {
            let v = cpu.get(rt);
            if !write_system(cpu, reg, v) {
                return Flow::Stop(Stop::Undefined);
            }
        }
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
        | Inst::Cache { .. } => return memory::execute(cpu, inst),
        Inst::FpCompare { .. }
        | Inst::FpCondCompare { .. }
        | Inst::FpSelect { .. }
        | Inst::Fp1 { .. }
        | Inst::Fp2 { .. }
        | Inst::Fp3 { .. }
        | Inst::FpImm { .. }
        | Inst::FpToInt { .. }
        | Inst::IntToFp { .. }
        | Inst::FmovToInt { .. }
        | Inst::FmovFromInt { .. } => fp::execute(cpu, inst),
        Inst::V3Fp { .. } | Inst::V2Fp { .. } | Inst::FpPair { .. } => vector_fp::execute(cpu, inst),
        Inst::V3 { .. }
        | Inst::V3Wide { .. }
        | Inst::V2 { .. }
        | Inst::Across { .. }
        | Inst::AddPair { .. }
        | Inst::VIndexed { .. }
        | Inst::VShift { .. }
        | Inst::VImm { .. }
        | Inst::Dup { .. }
        | Inst::DupGeneral { .. }
        | Inst::Ins { .. }
        | Inst::InsGeneral { .. }
        | Inst::MovLane { .. }
        | Inst::Permute { .. }
        | Inst::Ext { .. }
        | Inst::Table { .. }
        | Inst::Dot { .. } => vector::execute(cpu, inst),
        Inst::Crypto { op, rd, rn, rm } => crypto::execute(cpu, op, rd, rn, rm),
        _ => integer::execute(cpu, inst),
    }
    Flow::Next
}

/// Runs the instruction at `cpu.pc`.
pub fn step(cpu: &mut Cpu) -> Flow {
    // SAFETY: the address of guest code. If nothing is there, the guest faults as on its own processor.
    let (_, inst) = unsafe { decode_at(cpu.pc, cpu.tagging) };
    let flow = execute(cpu, &inst);
    if flow == Flow::Next {
        cpu.pc = cpu.pc.wrapping_add(4);
    }
    flow
}

/// Decoded code of one thread. A row ends at a jump without a condition and at the border of a page.
#[derive(Default)]
pub struct Interpreter {
    rows: HashMap<u64, Box<Row>, Hash>,
    /// Rows by the low bits of their address.
    recent: Vec<(u64, *const Row)>,
    generation: u32,
}

type Hash = std::hash::BuildHasherDefault<AddressHasher>;

/// Addresses are spread well enough by one multiplication.
#[derive(Default)]
pub struct AddressHasher(u64);

impl std::hash::Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0 ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
    }
}

const RECENT: usize = 4096;
const LONGEST: usize = 128;

fn decode_row(pc: u64, tagging: [u64; 2]) -> Row {
    let mut row = Builder::default();
    let mut at = pc;
    loop {
        // SAFETY: the address of guest code, as in `step`. Nothing is owned across the read but the row, which leaks at worst.
        let (_, inst) = unsafe { decode_at(at, tagging) };
        row.inst(at, &inst);
        at += 4;
        let goes_on = matches!(inst, Inst::BCond { .. } | Inst::Cbz { .. } | Inst::Tbz { .. });
        if inst.ends_block() && !goes_on || at & 0xfff == 0 || row.len() == LONGEST {
            return row.finish(at);
        }
    }
}

impl Interpreter {
    /// Runs until something stops the processor. `code_changes` counts how often guest code was replaced; decoded code from
    /// before is not used again. `budget` is the number of rows at most.
    pub fn run(&mut self, cpu: &mut Cpu, code_changes: &AtomicU32, budget: u64) -> Stop {
        for _ in 0..budget {
            if cpu.attention != 0 {
                // SAFETY: the field is an aligned word. Another thread may write it at the same time.
                unsafe { AtomicU32::from_ptr(&raw mut cpu.attention) }.store(0, Ordering::Relaxed);
                return Stop::Attention;
            }
            let now = code_changes.load(Ordering::Acquire);
            if now != self.generation || self.recent.is_empty() {
                self.generation = now;
                self.recent.clear();
                self.recent.resize(RECENT, (u64::MAX, std::ptr::null()));
                self.rows.clear();
            }
            let pc = cpu.pc;
            let slot = (pc >> 2) as usize % RECENT;
            if self.recent[slot].0 != pc {
                let row = self.rows.entry(pc).or_insert_with(|| Box::new(decode_row(pc, cpu.tagging)));
                self.recent[slot] = (pc, &**row);
            }
            // SAFETY: rows live in boxes that only `clear` above frees, and that empties `recent` too.
            let row = unsafe { &*self.recent[slot].1 };
            if row.run(cpu) == End::Stop {
                return cpu.stopped;
            }
        }
        Stop::Budget
    }
}
