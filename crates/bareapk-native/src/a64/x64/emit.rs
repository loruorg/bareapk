//! Translation of a region: registers, flags, control flow.
//!
//! A region has one assignment of guest registers to host registers. It is loaded at the entry and stored at every way out, so
//! at any instruction the state of the guest is known: what the region writes is in host registers, the rest is in memory.
//! RBP points at the state, RAX, RCX, RDX and XMM0 to XMM2 are free for one instruction.

use std::mem::offset_of;

use super::super::code::{Options, TARGETS, Translation, reason};
use super::super::cpu::Cpu;
use super::super::inst::*;
use super::super::region::{Flow, Region, Set, Ways, best};
use super::asm::*;
use super::consts::Consts;
use super::run::Recovery;

/// RBP points this far into the state, so that the general registers need one byte for their distance.
pub const BIAS: i32 = 128;

/// Host registers for guest registers, most used first. The ones that calls keep come first.
#[cfg(not(windows))]
const GENERAL: [u8; 11] = [RBX, 12, 13, 14, 15, RSI, RDI, 8, 9, 10, 11];
#[cfg(windows)]
const GENERAL: [u8; 11] = [RBX, RSI, RDI, 12, 13, 14, 15, 8, 9, 10, 11];
/// How many of them a call keeps.
const KEPT: usize = if cfg!(windows) { 7 } else { 5 };
const VECTOR: [u8; 13] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// The places of N, Z, C and V in the form that `lahf` and `seto` give.
const HOST_FLAGS: u64 = 1 << 15 | 1 << 14 | 1 << 8 | 1;

/// A way out of a region: go on at an address.
const LINK: u32 = 1 << 16;
/// The registers of the host have nothing yet that belongs to the guest.
const EMPTY: u32 = 1 << 17;

/// Addresses that translated code uses.
#[derive(Clone, Copy)]
pub struct Runtime {
    pub options: Options,
    /// Leaves translated code with the reason in EAX.
    pub leave: u64,
    /// `extern "C" fn(*mut Cpu, *const Inst) -> u32`: runs one instruction. Not zero when it did not work.
    pub helper: u64,
    /// The same with an operation of a front end.
    pub rare: u64,
    /// The processor has no AVX and nothing else from the years after it, and maybe no AES.
    pub is_old: bool,
    pub has_aes: bool,
}

/// How the host flags stand for the guest's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// The carry is that of a subtraction on x86, which is the opposite of the guest's.
    Sub,
    /// The carry is the guest's.
    Add,
    /// The result of `vucomisd`.
    Fp,
}

/// A condition as tests of the host flags.
pub enum Test {
    Always,
    One(Cc),
    /// This one, and not "unordered".
    And(Cc),
    /// This one, or "unordered".
    Or(Cc),
}

/// Whether the upper part of a vector register in the host is zero, as a scalar result needs it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Upper {
    #[default]
    Unknown,
    /// Zero above 64 bits.
    Clean64,
    /// Zero above 32 bits.
    Clean32,
}

/// What a function of the host gets beside the state.
enum With {
    /// The address of a rare operation.
    Rare(u64),
    /// The number of an instruction in the region.
    Inst(usize),
}

/// Code that rarely runs. It lies behind the region.
struct Cold {
    label: Label,
    back: Label,
    index: usize,
}

struct Exit {
    label: Label,
    pc: u64,
    what: u32,
    /// What it stores.
    stores: Set,
}

pub struct Emit<'a> {
    pub a: Asm,
    pub(super) region: &'a Region,
    pub(super) consts: &'a Consts,
    pub(super) runtime: Runtime,
    /// Host register of each guest register. 31 is the stack pointer.
    general: [Option<u8>; 32],
    vector: [Option<u8>; 32],
    /// The registers of the guest that have one of the host.
    held: Set,
    flow: Flow,
    /// What must be stored on a way out from here.
    written: Set,
    /// The host flags have the guest's flags in this form.
    host_flags: Option<Kind>,
    /// The state in memory has them.
    memory_flags: bool,
    /// Blocks that begin with the flags where the code before has left them, and where that is.
    takes_flags: Vec<Ways>,
    left_flags: Vec<Option<(Option<Kind>, bool)>>,
    pub(super) upper: [Upper; 32],
    /// A temporary register whose value is the sum of two others and was not computed. All its readers are accesses to
    /// memory, which add these themselves.
    pub(super) sum: Option<(u8, u8, u8)>,
    index: usize,
    block: usize,
    pub(super) pc: u64,
    blocks: Vec<Label>,
    cold: Vec<Cold>,
    exits: Vec<Exit>,
    /// Instructions that the interpreter runs, by their number, and where the code has their addresses.
    helped: Vec<(usize, usize)>,
    pub places: Vec<Place>,
    /// Jumps to other regions: where their distance is, and where they go.
    pub links: Vec<(u64, u64)>,
}

/// Where the code of an instruction begins.
#[derive(Clone, Copy)]
pub struct Place {
    pub at: u32,
    /// Number of the instruction in the region.
    pub index: u32,
    /// The guest's flags are only in the host's flag register while it runs.
    pub flags: Option<Kind>,
}

macro_rules! field {
    ($name:ident) => {
        Rm::Mem(RBP, None, offset_of!(Cpu, $name) as i32 - BIAS)
    };
}

/// Translates a region to the address `base`.
pub fn translate(region: &Region, base: u64, runtime: Runtime, consts: &Consts) -> Translation {
    let (general_weights, vector_weights) = region.weights();
    let mut e = Emit {
        a: Asm::new(base, runtime.is_old),
        region,
        consts,
        runtime,
        general: [None; 32],
        vector: [None; 32],
        held: Set::default(),
        flow: region.flow(),
        written: Set::default(),
        host_flags: None,
        memory_flags: true,
        takes_flags: region.takes_flags(),
        left_flags: vec![None; region.blocks.len()],
        upper: [Upper::Unknown; 32],
        sum: None,
        index: 0,
        block: 0,
        pc: region.entry,
        blocks: vec![],
        cold: vec![],
        exits: vec![],
        helped: vec![],
        places: vec![],
        links: vec![],
    };
    let count = |most: usize| if runtime.options.no_registers { 0 } else { most };
    for (g, h) in best(&general_weights, count(GENERAL.len())).iter().zip(GENERAL) {
        e.general[*g as usize] = Some(h);
    }
    // The last one is for longer forms on older processors.
    let vectors = VECTOR.len() - runtime.is_old as usize;
    for (g, h) in best(&vector_weights, count(vectors)).iter().zip(VECTOR) {
        e.vector[*g as usize] = Some(h);
    }
    for r in 0..32 {
        e.held.0 |= (e.general[r].is_some() as u32) << r;
        e.held.1 |= (e.vector[r].is_some() as u32) << r;
    }
    e.run();
    let helped: Box<[Inst]> = e.helped.iter().map(|(_, index)| region.code[*index]).collect();
    for ((at, _), i) in e.helped.iter().zip(&helped) {
        e.a.code[*at..at + 8].copy_from_slice(&(&raw const *i as u64).to_le_bytes());
    }
    e.places.shrink_to_fit();
    Translation {
        code: e.a.code,
        links: e.links,
        entries: vec![(region.entry, 0)],
        recovery: Recovery {
            places: e.places,
            general: e.general,
            vector: e.vector,
            held: e.held,
            _helped: helped,
        },
    }
}

impl Emit<'_> {
    fn run(&mut self) {
        let region = self.region;
        self.blocks = region.blocks.iter().map(|_| self.a.label()).collect();
        // The entry: a look at the flag for attention, and all registers.
        self.check_attention(region.entry, false);
        let load = self.flow.load & !region.temporary;
        self.load_all(load.0, load.1);
        let entry = region.block_at(region.entry).unwrap_or(0);
        if entry != 0 {
            let l = self.blocks[entry];
            self.a.jmp(l);
        }
        let heads: Vec<usize> = (0..region.blocks.len()).filter_map(|k| region.loop_of(k)).collect();
        for (k, b) in region.blocks.iter().enumerate() {
            let l = self.blocks[k];
            self.a.bind(l);
            (self.host_flags, self.memory_flags) = self.left_flags[k].unwrap_or((None, true));
            self.upper = [Upper::Unknown; 32];
            self.sum = None;
            self.block = k;
            self.written = self.flow.at_start[k];
            if heads.contains(&k) {
                self.check_attention(b.pc, true);
            }
            for i in b.first..b.first + b.len {
                self.index = i;
                self.one(i + 1 == b.first + b.len);
            }
            self.pass_flags();
            if let Some(i) = (b.first..b.first + b.len).next_back() {
                let u = &region.uses[i];
                self.written = self.flow.written[i] | Set(u.writes, u.v_writes);
            }
            // A block that ends without a jump goes on behind it.
            if let Some(next) = b.next
                && region.blocks.get(k + 1).is_none_or(|n| n.pc != next)
            {
                let l = self.target(next);
                self.a.jmp(l);
            }
        }
        self.finish_cold();
        self.a.finish();
    }

    /// Translates one instruction. `last` is true at the end of a block.
    fn one(&mut self, last: bool) {
        self.pc = self.region.pcs[self.index];
        let i = self.region.code[self.index];
        let u = self.region.uses[self.index];
        self.written = self.flow.written[self.index];
        if matches!(i, Inst::Bl { .. } | Inst::Blr { .. }) {
            // A call writes a register before it goes.
            self.written = self.written | Set(u.writes, u.v_writes);
        }
        let keeps = self.keeps_flags(&i);
        let flags = self.host_flags.filter(|_| keeps && !self.memory_flags);
        self.places.push(Place { at: self.a.code.len() as u32, index: self.index as u32, flags });
        // The flags from before are needed after this instruction, and it would destroy them.
        let later = self.region.flags_live[self.index] && !u.writes_flags;
        // This one can fault after it has read the flags, and the interpreter needs them then.
        let may_repeat = matches!(i, Inst::FpCondCompare { .. });
        if !self.memory_flags && (may_repeat || (later && (!keeps || last && self.flags_go_to_memory()))) {
            self.save_flags();
        }
        if let Inst::Rare(n) = i {
            return self.rare(n as usize);
        }
        if self.is_only_address(&i) {
            return;
        }
        // The flags as a number come from the memory at once.
        if u.reads_flags && self.host_flags.is_none() && !matches!(i, Inst::Mrs { .. }) {
            self.restore_flags();
        }
        let is_known = !self.a.old || !needs_newer(&i, self.runtime.has_aes);
        let done = is_known && (self.integer(&i) || self.memory(&i) || self.float(&i) || self.vector(&i));
        if !done {
            debug_assert!(
                !u.writes_flags && !u.reads_flags,
                "{i:?} needs a translation because of its flags"
            );
            self.call_helper(self.index);
        }
        if !u.writes_flags && !keeps {
            self.host_flags = None;
        }
        self.track_upper(&i, done);
        if self.sum.is_some_and(|s| u.writes >> s.0 & 1 != 0) {
            self.sum = None;
        }
        if last && u.writes_flags && self.region.flags_live[self.index] && self.flags_go_to_memory() {
            self.save_flags();
        }
    }

    /// True when a way out of this block needs the flags in memory.
    fn flags_go_to_memory(&self) -> bool {
        let region = self.region;
        region.leaves_with_flags(self.block)
            || region.after(self.block).into_iter().flatten().any(|to| {
                region.flags_in[to]
                    && match self.takes_flags[to] {
                        Ways::One => false,
                        // The second way must be able to give the flags in the same form.
                        Ways::Two => self.host_flags == Some(Kind::Fp),
                        Ways::Any => true,
                    }
            })
    }

    /// At the end of a block: notes where the flags are for the blocks behind it.
    fn pass_flags(&mut self) {
        for to in self.region.after(self.block).into_iter().flatten() {
            if self.takes_flags[to] == Ways::Any || !self.region.flags_in[to] {
                continue;
            }
            match self.left_flags[to] {
                None => {
                    let is_exact = self.takes_flags[to] == Ways::One || self.host_flags != Some(Kind::Fp);
                    self.left_flags[to] = Some((self.host_flags.filter(|_| is_exact), self.memory_flags));
                }
                // The other way was a jump, and this one goes on here. It brings the flags into the same places.
                Some((host, memory)) => {
                    if memory && !self.memory_flags || host != self.host_flags && host.is_some() {
                        self.save_flags();
                    }
                    if host.is_some() && host != self.host_flags {
                        self.restore_flags();
                        self.want_carry(host == Some(Kind::Add));
                    }
                }
            }
        }
    }

    /// Instructions whose translation leaves the host flags alone.
    fn keeps_flags(&self, i: &Inst) -> bool {
        if self.a.old && needs_newer(i, self.runtime.has_aes) {
            return false;
        }
        match *i {
            Inst::MoveWide { op, .. } => op != MoveWide::Movk,
            Inst::AddImm { flags: false, .. } | Inst::Adr { .. } | Inst::Nop => true,
            Inst::AddReg { flags: false, sub: false, shift: Shift::Lsl, amount: 0..=3, .. } => true,
            Inst::LogicReg { op: Logic::Orr, invert: false, rn: 31, amount: 0, .. } => true,
            Inst::LoadImm { .. } | Inst::LoadLit { .. } | Inst::Pair { .. } => true,
            Inst::LoadReg { ext: Extend::Uxtx | Extend::Sxtx | Extend::Uxtw | Extend::Sxtw, .. } => true,
            Inst::FLoadImm { size, .. } | Inst::FLoadLit { size, .. } => size >= 2,
            Inst::FPair { .. } | Inst::LoadAcquire { .. } => true,
            Inst::FLoadReg { size, amount, .. } => size >= 2 && amount <= 3,
            Inst::Cfinv
            | Inst::B { .. }
            | Inst::BCond { .. }
            | Inst::Select { .. }
            | Inst::FpSelect { .. } => true,
            Inst::Fp1 { op: Fp1::Mov | Fp1::Abs | Fp1::Neg, .. } => true,
            // The look for a NaN uses the flags.
            Inst::Fp2 { op: Fp2::Add | Fp2::Sub | Fp2::Mul | Fp2::Div, .. } => {
                !self.runtime.options.default_nan
            }
            Inst::Fp3 { .. } => !self.runtime.options.default_nan,
            Inst::V3Fp { op, .. } => {
                use V3Fp::*;
                matches!(op, Add | Sub | Mul | Mla | Mls | CmEq | CmGe | CmGt)
                    && !self.runtime.options.default_nan
            }
            Inst::FmovToInt { .. } | Inst::FmovFromInt { .. } | Inst::Mrs { reg: sysreg::NZCV, .. } => true,
            _ => false,
        }
    }

    // Registers.

    /// Where a guest register is: 31 is the stack pointer.
    pub(super) fn place(&self, r: u8) -> Rm {
        match self.general[r as usize] {
            Some(h) => Rm::Reg(h),
            None if r == 31 => field!(sp),
            None => Rm::Mem(RBP, None, 8 * r as i32 - BIAS),
        }
    }

    /// A host register with the value of a guest register, where 31 is zero. It must not be changed.
    pub(super) fn value(&mut self, r: u8, free: u8) -> u8 {
        if r == 31 {
            self.a.mov_imm(free, 0);
            return free;
        }
        self.value_sp(r, free)
    }

    /// The same where 31 is the stack pointer.
    pub(super) fn value_sp(&mut self, r: u8, free: u8) -> u8 {
        match self.place(r) {
            Rm::Reg(h) => h,
            m => {
                self.a.mov(true, free, m);
                free
            }
        }
    }

    /// Copies a guest register, where 31 is zero, into a host register that can be changed.
    pub(super) fn copy(&mut self, w: bool, r: u8, to: u8) {
        if r == 31 { self.a.mov_imm(to, 0) } else { self.a.mov(w, to, self.place(r)) }
    }

    /// The host register in which to compute a result, or `free`. 31 is the stack pointer.
    pub(super) fn target_of(&self, r: u8, free: u8) -> u8 {
        self.general[r as usize].unwrap_or(free)
    }

    /// Stores a result when its register is in memory. 31 is the stack pointer.
    pub(super) fn put_sp(&mut self, r: u8, from: u8) {
        match self.place(r) {
            Rm::Reg(h) => {
                if h != from {
                    self.a.mov(true, h, Rm::Reg(from));
                }
            }
            m => self.a.store(3, m, from),
        }
    }

    /// The same where 31 loses the value.
    pub(super) fn put(&mut self, r: u8, from: u8) {
        if r != 31 {
            self.put_sp(r, from);
        }
    }

    pub(super) fn vplace(&self, r: u8) -> Rm {
        match self.vector[r as usize & 31] {
            Some(h) => Rm::Reg(h),
            None => Rm::Mem(RBP, None, offset_of!(Cpu, v) as i32 + 16 * (r as i32 & 31) - BIAS),
        }
    }

    pub(super) fn vvalue(&mut self, r: u8, free: u8) -> u8 {
        match self.vplace(r) {
            Rm::Reg(h) => h,
            m => {
                self.a.vload(4, free, m);
                free
            }
        }
    }

    pub(super) fn vtarget(&self, r: u8, free: u8) -> u8 {
        self.vector[r as usize].unwrap_or(free)
    }

    pub(super) fn vput(&mut self, r: u8, from: u8) {
        match self.vplace(r) {
            Rm::Reg(h) => self.a.vmov(h, from),
            m => self.a.vstore(4, m, from),
        }
    }

    fn load_all(&mut self, set: u32, set_v: u32) {
        for r in 0..32u8 {
            if set >> r & 1 != 0
                && let Some(h) = self.general[r as usize]
            {
                let from = if r == 31 { field!(sp) } else { Rm::Mem(RBP, None, 8 * r as i32 - BIAS) };
                self.a.mov(true, h, from);
            }
            if set_v >> r & 1 != 0
                && let Some(h) = self.vector[r as usize]
            {
                self.a.vload(4, h, Rm::Mem(RBP, None, offset_of!(Cpu, v) as i32 + 16 * r as i32 - BIAS));
            }
        }
    }

    fn store_all(&mut self, set: u32, set_v: u32) {
        for r in 0..32u8 {
            if set >> r & 1 != 0
                && let Some(h) = self.general[r as usize]
            {
                let to = if r == 31 { field!(sp) } else { Rm::Mem(RBP, None, 8 * r as i32 - BIAS) };
                self.a.store(3, to, h);
            }
            if set_v >> r & 1 != 0
                && let Some(h) = self.vector[r as usize]
            {
                self.a.vstore(4, Rm::Mem(RBP, None, offset_of!(Cpu, v) as i32 + 16 * r as i32 - BIAS), h);
            }
        }
    }

    /// Stores what the region has changed and what matters behind it.
    fn store_lasting(&mut self) {
        let set = self.lasting();
        self.store_all(set.0, set.1);
    }

    /// Registers that must be stored on a way out from here.
    fn lasting(&self) -> Set {
        self.written & self.held & !self.region.temporary
    }

    // Flags.

    /// The host flags now stand for the guest's.
    pub(super) fn set_flags(&mut self, kind: Kind) {
        self.host_flags = Some(kind);
        self.memory_flags = false;
    }

    /// Stores the flags: overflow in the lowest bit, and the byte of `lahf` with the guest's carry above it.
    fn save_flags(&mut self) {
        match self.host_flags {
            Some(Kind::Add) => {}
            Some(Kind::Sub) => {
                self.a.cmc();
                self.host_flags = Some(Kind::Add);
            }
            Some(Kind::Fp) => {
                self.a.lahf();
                self.a.ah_to_rax();
                self.a.lea(true, RCX, Rm::Near(self.consts.fp_flags));
                self.a.movzx(1, RAX, Rm::Mem(RCX, Some((RAX, 1)), 0));
                self.a.store(1, field!(host_flags), RAX);
                self.memory_flags = true;
                return;
            }
            None => return,
        }
        self.a.lahf();
        self.a.setcc(Cc::O, RAX);
        self.a.store(1, field!(host_flags), RAX);
        self.memory_flags = true;
    }

    /// The flags as the program reads them: four bits at the upper end.
    pub(super) fn read_flags(&mut self, rt: u8) {
        if !self.memory_flags {
            self.save_flags();
        }
        self.a.movzx(1, RAX, field!(host_flags));
        if self.a.old {
            // N and Z, C, V: each to its place, and then together.
            self.move_bits(&[(0xc000, 16), (0x100, 21), (1, 28)]);
            self.host_flags = None;
        } else {
            self.a.mov_imm(RCX, HOST_FLAGS);
            self.a.bits(true, RAX, RAX, RCX);
            self.a.rorx(false, RAX, Rm::Reg(RAX), 4);
        }
        self.put(rt, RAX);
    }

    /// Takes parts out of RAX, shifts them to the left, and leaves all of them there.
    fn move_bits(&mut self, parts: &[(i32, u8)]) {
        self.a.mov_imm(RDX, 0);
        for (mask, by) in parts {
            self.a.mov(false, RCX, Rm::Reg(RAX));
            self.a.alu_imm(false, Alu::And, Rm::Reg(RCX), *mask);
            self.a.shift_imm(false, Sh::Shl, Rm::Reg(RCX), *by);
            self.a.alu(false, Alu::Or, RDX, Rm::Reg(RCX));
        }
        self.a.mov(false, RAX, Rm::Reg(RDX));
    }

    pub(super) fn write_flags(&mut self, rt: u8) {
        self.copy(false, rt, RAX);
        self.a.shift_imm(false, Sh::Shr, Rm::Reg(RAX), 28);
        if self.a.old {
            self.move_bits(&[(0xc, 12), (2, 7), (1, 0)]);
        } else {
            self.a.mov_imm(RCX, HOST_FLAGS);
            self.a.bits(false, RAX, RAX, RCX);
        }
        self.a.add_al(0x7f);
        self.a.sahf();
        self.set_flags(Kind::Add);
    }

    fn restore_flags(&mut self) {
        self.a.movzx(1, RAX, field!(host_flags));
        // 1 plus 127 overflows, 0 plus 127 does not.
        self.a.add_al(0x7f);
        self.a.sahf();
        self.host_flags = Some(Kind::Add);
        self.memory_flags = true;
    }

    /// The carry of the guest becomes the opposite. That of the host stays and means the other thing.
    pub(super) fn turn_carry(&mut self) {
        if self.host_flags == Some(Kind::Fp) {
            self.want_carry(true);
        }
        self.set_flags(if self.host_flags == Some(Kind::Sub) { Kind::Add } else { Kind::Sub });
    }

    /// Makes the carry of the host what an instruction wants. True: the guest's own.
    pub(super) fn want_carry(&mut self, own: bool) {
        match (self.host_flags, own) {
            (Some(Kind::Sub), true) => {
                self.a.cmc();
                self.host_flags = Some(Kind::Add);
            }
            (Some(Kind::Add), false) => {
                self.a.cmc();
                self.host_flags = Some(Kind::Sub);
            }
            (Some(Kind::Fp), _) => {
                self.save_flags();
                self.restore_flags();
                self.want_carry(own);
            }
            _ => {}
        }
    }

    /// The test of the host flags for a condition of the guest.
    pub(super) fn test(&mut self, cond: u8) -> Test {
        if cond >= 14 {
            return Test::Always;
        }
        if self.host_flags == Some(Kind::Fp) {
            return match cond {
                0 => Test::And(Cc::E),
                1 => Test::Or(Cc::Ne),
                2 | 5 => Test::Or(Cc::Ae),
                3 | 4 => Test::And(Cc::B),
                6 => Test::One(Cc::P),
                7 => Test::One(Cc::Np),
                8 => Test::Or(Cc::A),
                9 => Test::And(Cc::Be),
                10 => Test::One(Cc::Ae),
                11 => Test::One(Cc::B),
                12 => Test::One(Cc::A),
                _ => Test::One(Cc::Be),
            };
        }
        if matches!(cond, 8 | 9) {
            // Carry and not zero has a test only for the carry of a subtraction.
            self.want_carry(false);
        }
        let sub = self.host_flags == Some(Kind::Sub);
        Test::One(match cond {
            0 => Cc::E,
            1 => Cc::Ne,
            2 => {
                if sub {
                    Cc::Ae
                } else {
                    Cc::B
                }
            }
            3 => {
                if sub {
                    Cc::B
                } else {
                    Cc::Ae
                }
            }
            4 => Cc::S,
            5 => Cc::Ns,
            6 => Cc::O,
            7 => Cc::No,
            8 => Cc::A,
            9 => Cc::Be,
            10 => Cc::Ge,
            11 => Cc::L,
            12 => Cc::G,
            _ => Cc::Le,
        })
    }

    pub(super) fn jump_if(&mut self, t: Test, to: Label) {
        match t {
            Test::Always => self.a.jmp(to),
            Test::One(c) => self.a.jcc(c, to),
            Test::And(c) => {
                let skip = self.a.label();
                self.a.jcc(Cc::P, skip);
                self.a.jcc(c, to);
                self.a.bind(skip);
            }
            Test::Or(c) => {
                self.a.jcc(c, to);
                self.a.jcc(Cc::P, to);
            }
        }
    }

    // Ways out.

    /// Where the jump at the end of this block goes.
    pub(super) fn goal(&mut self) -> Label {
        // A jump without a target does not exist. The interpreter would find out what is wrong.
        match self.region.blocks[self.block].jump {
            Some(to) => self.target(to),
            None => self.exit(self.pc, reason::INTERPRET),
        }
    }

    /// The label of the block at `pc`, or of a way out to it.
    pub(super) fn target(&mut self, pc: u64) -> Label {
        match self.region.block_at(pc) {
            Some(k) => self.blocks[k],
            None => self.exit(pc, LINK),
        }
    }

    fn exit(&mut self, pc: u64, what: u32) -> Label {
        let stores = self.lasting();
        if let Some(e) = self.exits.iter().find(|e| (e.pc, e.what, e.stores) == (pc, what, stores)) {
            return e.label;
        }
        let label = self.a.label();
        self.exits.push(Exit { label, pc, what, stores });
        label
    }

    /// Ends the region here: the interpreter runs this instruction.
    pub(super) fn leave_to_interpreter(&mut self) {
        let l = self.exit_at(self.index);
        self.a.jmp(l);
    }

    /// Leaves when another thread wants it. `loaded` tells whether the registers are in the host already.
    fn check_attention(&mut self, pc: u64, loaded: bool) {
        self.a.alu_imm(false, Alu::Cmp, field!(attention), 0);
        let l = self.exit(pc, if loaded { reason::ATTENTION } else { reason::ATTENTION | EMPTY });
        self.a.jcc(Cc::Ne, l);
    }

    /// The guest address behind the call at the end of this block, when that is a call.
    pub(super) fn back(&self) -> Option<u64> {
        self.region.blocks[self.block].back
    }

    /// Goes to the guest address in RAX.
    pub(super) fn jump_rax(&mut self) {
        self.store_lasting();
        self.look_up(|e| e.a.jmp_rm(Rm::Mem(RCX, None, 8)));
    }

    /// Finds the translation for the guest address in RAX, and goes there with `go` when it is known.
    fn look_up(&mut self, go: impl FnOnce(&mut Self)) {
        // Instructions have 4 bytes and entries 16.
        self.a.mov(false, RCX, Rm::Reg(RAX));
        self.a.shift_imm(false, Sh::Shl, Rm::Reg(RCX), 2);
        self.a.alu_imm(false, Alu::And, Rm::Reg(RCX), ((TARGETS - 1) << 4) as i32);
        self.a.alu(true, Alu::Add, RCX, field!(targets));
        self.a.alu(true, Alu::Cmp, RAX, Rm::Mem(RCX, None, 0));
        let miss = self.a.label();
        self.a.jcc(Cc::Ne, miss);
        go(self);
        self.a.bind(miss);
        self.a.store(3, field!(pc), RAX);
        self.a.mov_imm(RAX, reason::LOOKUP as u64);
        self.a.jmp_to(self.runtime.leave);
    }

    // Calls. A call of the guest is one of the host too, so that the processor can tell where the return goes. The stack of
    // the host has the guest address behind the call, and the place in the code. When a return finds another address there,
    // everything on the stack is worthless.

    /// Makes room for a call when the guest has gone very deep.
    fn make_room(&mut self) {
        let enough = self.a.label();
        self.a.alu(true, Alu::Cmp, RSP, stack(1));
        self.a.jcc(Cc::A, enough);
        self.a.mov(true, RSP, stack(0));
        self.a.bind(enough);
    }

    /// Calls the code at a label. The guest goes on at `back`.
    pub(super) fn call(&mut self, to: Label, back: u64) {
        self.make_room();
        self.a.mov_imm(RCX, back);
        self.a.push(RCX);
        self.a.call(to);
        self.come_back(back);
    }

    /// Calls the guest address in RAX.
    pub(super) fn call_rax(&mut self, back: u64) {
        self.store_lasting();
        self.make_room();
        self.look_up(|e| {
            e.a.mov_imm(RDX, back);
            e.a.push(RDX);
            e.a.call_rm(Rm::Mem(RCX, None, 8));
            e.come_back(back);
        });
    }

    /// Behind a call: nothing of the guest is in registers of the host.
    fn come_back(&mut self, back: u64) {
        self.a.lea(true, RSP, Rm::Mem(RSP, None, 8));
        self.link(back);
    }

    /// Returns to the guest address in RAX.
    pub(super) fn return_to_rax(&mut self) {
        self.store_lasting();
        let other = self.a.label();
        self.a.alu(true, Alu::Cmp, RAX, Rm::Mem(RSP, None, 8));
        self.a.jcc(Cc::Ne, other);
        self.a.ret();
        self.a.bind(other);
        self.a.mov(true, RSP, stack(0));
        self.look_up(|e| e.a.jmp_rm(Rm::Mem(RCX, None, 8)));
    }

    /// A jump to another region.
    fn link(&mut self, pc: u64) {
        let after = self.a.here();
        // At first the jump goes to the code behind it, which asks for the connection.
        let site = self.a.jmp_patchable(after);
        let next = self.a.here();
        let at = (site - self.a.base) as usize;
        self.a.code[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
        debug_assert_eq!(next, site + 4);
        self.links.push((site, pc));
        self.a.mov_imm(RAX, pc);
        self.a.store(3, field!(pc), RAX);
        self.a.mov_imm(RAX, reason::LOOKUP as u64);
        self.a.jmp_to(self.runtime.leave);
    }

    /// Runs an operation that has no instructions here.
    fn rare(&mut self, number: usize) {
        if !self.memory_flags {
            self.save_flags();
        }
        self.store_lasting();
        // It can fault in the memory of the guest.
        self.a.mov_imm(RAX, self.pc);
        self.a.store(3, field!(pc), RAX);
        self.call_host(self.runtime.rare, With::Rare(&raw const self.region.rare[number] as u64));
        self.load_all(!self.region.temporary.0, !self.region.temporary.1);
        // Loads do not change the flags of the test.
        let failed = self.exit_at(self.index);
        self.a.jcc(Cc::Ne, failed);
        (self.host_flags, self.memory_flags) = (None, true);
        self.upper = [Upper::Unknown; 32];
    }

    /// True when the instruction adds two registers for the accesses behind it and nothing else, so that they can do it.
    fn is_only_address(&mut self, i: &Inst) -> bool {
        let region = self.region;
        let Inst::AddReg { sf: true, sub: false, flags: false, rd, rn, rm, shift: Shift::Lsl, amount: 0 } =
            *i
        else {
            return false;
        };
        if self.sum.is_some_and(|s| s.0 == rd) {
            self.sum = None;
        }
        if region.temporary.0 >> rd & 1 == 0 || [rn, rm].iter().any(|r| *r == 31 || *r == rd) {
            return false;
        }
        let block = &region.blocks[self.block];
        // One of both has another value from here on.
        let mut changed = false;
        for k in self.index + 1..block.first + block.len {
            let u = &region.uses[k];
            if u.reads >> rd & 1 != 0 {
                let fits = match region.code[k] {
                    Inst::LoadImm { op, rt, rn: base, index: Index::Offset, .. } => {
                        base == rd && (op != Access::Store || rt != rd)
                    }
                    // The first load of the two must not change the address of the second.
                    Inst::Pair { load: true, rt, rn: base, index: Index::Offset, .. } => {
                        base == rd && ![rd, rn, rm].contains(&rt)
                    }
                    Inst::Pair { load: false, rt, rt2, rn: base, index: Index::Offset, .. } => {
                        base == rd && ![rt, rt2].contains(&rd)
                    }
                    Inst::FLoadImm { rn: base, index: Index::Offset, .. }
                    | Inst::FPair { rn: base, index: Index::Offset, .. } => base == rd,
                    _ => false,
                };
                if !fits || changed {
                    return false;
                }
            }
            changed |= u.writes & (1 << rn | 1 << rm) != 0;
            if u.writes >> rd & 1 != 0 {
                break;
            }
        }
        self.sum = Some((rd, rn, rm));
        true
    }

    /// Lets the interpreter run instruction `index`. Everything it may need goes to memory.
    fn call_helper(&mut self, index: usize) {
        let i = &self.region.code[index];
        let u = self.region.uses[index];
        let faults = super::super::uses::touches_memory(i);
        let kept: u32 = (0..32)
            .filter(|r| self.general[*r].is_some_and(|h| GENERAL[..KEPT].contains(&h)))
            .fold(0, |m, r| m | 1 << r);
        let needed = if faults { u32::MAX } else { u.reads | !kept };
        let written = self.flow.written[index];
        self.store_all(written.0 & needed, written.1);
        if faults || matches!(i, Inst::Mrs { .. }) {
            let pc = self.region.pcs[index];
            self.a.mov_imm(RAX, pc);
            self.a.store(3, field!(pc), RAX);
        }
        self.call_host(self.runtime.helper, With::Inst(index));
        self.load_all(!kept | u.writes, u32::MAX);
        // Loads do not change the flags of the test.
        let failed = self.exit_at(index);
        self.a.jcc(Cc::Ne, failed);
    }

    /// Calls a function of the host with the state and one more address. The host flags tell whether the result is zero.
    fn call_host(&mut self, function: u64, with: With) {
        self.a.mxcsr(true, control(0));
        self.a.mxcsr(false, control(1));
        let (first, second) = if cfg!(windows) { (RCX, RDX) } else { (RDI, RSI) };
        self.a.lea(true, first, Rm::Mem(RBP, None, -BIAS));
        match with {
            With::Rare(at) => self.a.mov_imm(second, at),
            // Its place is known when all of them are.
            With::Inst(index) => {
                let at = self.a.mov_whole(second);
                self.helped.push((at, index));
            }
        }
        self.a.mov_imm(RAX, function);
        // Functions on Windows may write to 32 bytes above the address for their return.
        let room = if cfg!(windows) { 32 } else { 0 };
        if room != 0 {
            self.a.lea(true, RSP, Rm::Mem(RSP, None, -room));
        }
        self.a.call_rm(Rm::Reg(RAX));
        if room != 0 {
            self.a.lea(true, RSP, Rm::Mem(RSP, None, room));
        }
        self.a.mxcsr(false, control(0));
        self.a.test(false, Rm::Reg(RAX), RAX);
    }

    fn exit_at(&mut self, index: usize) -> Label {
        let pc = self.region.pcs[index];
        let now = std::mem::replace(&mut self.written, self.flow.written[index]);
        let label = self.exit(pc, reason::INTERPRET);
        self.written = now;
        label
    }

    /// A label for the case that the fast code of this instruction is not good enough. The interpreter runs it then, and the
    /// code goes on at `back`.
    pub(super) fn slow(&mut self, back: Label) -> Label {
        let label = self.a.label();
        self.cold.push(Cold { label, back, index: self.index });
        label
    }

    fn finish_cold(&mut self) {
        for c in std::mem::take(&mut self.cold) {
            self.a.bind(c.label);
            self.places.push(Place { at: self.a.code.len() as u32, index: c.index as u32, flags: None });
            self.call_helper(c.index);
            self.a.jmp(c.back);
        }
        while let Some(x) = self.exits.pop() {
            self.a.bind(x.label);
            if x.what & EMPTY == 0 {
                self.store_all(x.stores.0, x.stores.1);
            }
            let what = x.what & !EMPTY;
            if what == LINK {
                self.link(x.pc);
                continue;
            }
            self.a.mov_imm(RAX, x.pc);
            self.a.store(3, field!(pc), RAX);
            self.a.mov_imm(RAX, what as u64);
            self.a.jmp_to(self.runtime.leave);
        }
    }

    /// Follows which vector registers have zeros above their scalar.
    fn track_upper(&mut self, i: &Inst, done: bool) {
        let u = self.region.uses[self.index];
        let of = |ty: u8| if ty == 1 { Upper::Clean64 } else { Upper::Clean32 };
        let new = match *i {
            _ if !done => Upper::Unknown,
            Inst::FLoadImm { size, .. } | Inst::FLoadReg { size, .. } | Inst::FLoadLit { size, .. } => {
                match size {
                    4 => Upper::Unknown,
                    3 => Upper::Clean64,
                    _ => Upper::Clean32,
                }
            }
            Inst::FPair { size, .. } => match size {
                4 => Upper::Unknown,
                3 => Upper::Clean64,
                _ => Upper::Clean32,
            },
            Inst::Fp1 { op: Fp1::Cvt(to), .. } => of(to),
            Inst::Fp1 { ty, .. }
            | Inst::Fp2 { ty, .. }
            | Inst::Fp3 { ty, .. }
            | Inst::FpSelect { ty, .. }
            | Inst::FpImm { ty, .. }
            | Inst::IntToFp { ty, .. } => of(ty),
            Inst::FmovFromInt { size, top: false, .. } => {
                if size == 3 {
                    Upper::Clean64
                } else {
                    Upper::Clean32
                }
            }
            _ => Upper::Unknown,
        };
        for (r, upper) in self.upper.iter_mut().enumerate() {
            if u.v_writes >> r & 1 != 0 {
                *upper = new;
            }
        }
    }
}

/// The stack of the host at the start, and its end for calls of the guest.
fn stack(which: i32) -> Rm {
    Rm::Mem(RBP, None, offset_of!(Cpu, stack) as i32 + 8 * which - BIAS)
}

/// Instructions whose translation needs a processor with AVX2 and what came with it: products with one rounding, numbers of
/// 16 bits with a point, and the comparison "equal or unordered". The interpreter runs them on older ones.
fn needs_newer(i: &Inst, has_aes: bool) -> bool {
    match *i {
        Inst::Fp3 { .. } => true,
        Inst::V3Fp { op, .. } | Inst::VIndexed { op: VIndexed::Fp(op), .. } => {
            matches!(op, V3Fp::Mla | V3Fp::Mls | V3Fp::Max | V3Fp::Min | V3Fp::MaxNm | V3Fp::MinNm)
        }
        Inst::Fp1 { ty: 3, .. } | Inst::Fp1 { op: Fp1::Cvt(3), .. } => true,
        Inst::V2Fp { op: V2Fp::Cvtl | V2Fp::Cvtn, double: false, .. } => true,
        Inst::Crypto { .. } | Inst::V3Wide { op: V3Wide::Pmull, .. } => !has_aes,
        _ => false,
    }
}

fn control(which: i32) -> Rm {
    Rm::Mem(RBP, None, offset_of!(Cpu, control) as i32 + 4 * which - BIAS)
}

pub(super) fn exclusive(field_offset: usize) -> Rm {
    Rm::Mem(RBP, None, field_offset as i32 - BIAS)
}
