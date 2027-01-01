//! Translation of a region: registers, flags, control flow.
//!
//! A region has one assignment of guest registers to host registers. It is loaded at the entry and stored at every way out, so
//! at any instruction the state of the guest is known: what the region writes is in host registers, the rest is in memory.
//! RBP points at the state, RAX, RCX, RDX and XMM0 to XMM2 are free for one instruction.
//!
//! Eight registers of the guest have a place in the host for all regions, see [`fixed`]. They stay there from one region to the
//! next, and what the state in memory has for them is old. A region that needs such a place for something else puts the
//! register into memory at its entry, and back at every way out.

use std::mem::offset_of;

use super::super::code::{Options, Translation};
use super::super::cpu::Cpu;
use super::super::inst::*;
use super::super::notes::{self, Writer, can_fault};
use super::super::region::{Flow, Region, Set, Ways, best};
use super::asm::*;
use super::consts::Consts;
use super::run::{Hosts, Recovery};
use crate::abi::Abi;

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

/// Host registers with a fixed meaning. Functions of the host keep the first ones on every system.
const HOMES: [u8; 8] = [RBX, 12, 13, 14, 15, RSI, RDI, 8];

const fn at_home(guest: [u8; 8]) -> [(u8, u8); 8] {
    let mut all = [(0, 0); 8];
    let mut k = 0;
    while k < 8 {
        all[k] = (guest[k], HOMES[k]);
        k += 1;
    }
    all
}

/// The registers of the guest that stay in one register of the host, as pairs: those that calls and returns use most.
pub fn fixed(options: Options) -> &'static [(u8, u8)] {
    use crate::a32::expand::reg::BASE;
    // Stack pointer, two arguments, one register that functions keep, the frame, the address for the return, and one more of
    // both.
    static ARM64: [(u8, u8); 8] = at_home([31, 0, 1, 19, 29, 30, 20, 2]);
    static ARM32: [(u8, u8); 8] = at_home([BASE, 13, 0, 1, 4, 14, 5, 2]);
    // `rsp`, `rax`, `rdi`, `rsi`, `rbx`, `rbp`, `rdx` and `rcx`.
    static X86_64: [(u8, u8); 8] = at_home([4, 0, 7, 6, 3, 5, 2, 1]);
    match options.guest {
        _ if options.no_registers => &[],
        Abi::Arm64 => &ARM64,
        Abi::Arm32 => &ARM32,
        Abi::X86_64 => &X86_64,
    }
}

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
    /// The start of the code memory. The rest of these lie there.
    pub head: u64,
    /// Leaves translated code with the reason in EDX. The guest goes on at the address in RAX.
    pub leave_at: u64,
    /// The same when there is no translation for that address yet.
    pub leave_for_target: u64,
    /// Goes on at the address in RAX when the stack of the host says something else.
    pub lost: u64,
    /// Loads the registers with a fixed place, and goes to the address in RAX.
    pub enter: u64,
    /// The address of `extern "C" fn(*mut Cpu, *const Inst) -> u32`, which runs one instruction. Not zero when it did not work.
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
    pub(super) index: usize,
}

struct Exit {
    label: Label,
    pc: u64,
    what: u32,
    /// What it stores.
    stores: Set,
}

/// A way from block to block on which registers go to memory.
struct Way {
    label: Label,
    to: usize,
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
    /// Those of them that are at the place that they have in all regions, and the pairs of registers that lost it here.
    settled: u32,
    evicted: Vec<(u8, u8)>,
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
    ways: Vec<Way>,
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

pub mod exit;

/// Translates a region to the address `base`. `library` has the address of its library, and where the code finds that.
pub fn translate(
    region: &Region,
    base: u64,
    runtime: Runtime,
    consts: &Consts,
    library: Option<(u64, u64)>,
) -> Translation {
    let (general_weights, vector_weights) = region.weights();
    let mut e = Emit {
        a: Asm::new(base, runtime.head, runtime.is_old),
        region,
        consts,
        runtime,
        general: [None; 32],
        vector: [None; 32],
        held: Set::default(),
        settled: 0,
        evicted: vec![],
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
        ways: vec![],
        helped: vec![],
        places: vec![],
        links: vec![],
    };
    e.a.library = library;
    let count = |most: usize| if runtime.options.no_registers { 0 } else { most };
    e.place_general(&general_weights, best(&general_weights, count(GENERAL.len())));
    // The last one is for longer forms on older processors.
    let vectors = VECTOR.len() - runtime.is_old as usize;
    // One use is as good in memory.
    let used = best(&vector_weights, count(vectors)).into_iter().filter(|g| vector_weights[*g as usize] > 1);
    for (g, h) in used.zip(VECTOR) {
        e.vector[g as usize] = Some(h);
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
    let mut places = std::mem::take(&mut e.a.places);
    places.helped = e.helped.iter().map(|(at, index)| (*at as u32, region.raw[*index])).collect();
    let mut notes = Writer::new(region.entry);
    Hosts { general: e.general, vector: e.vector, settled: e.settled }.write(&mut notes);
    // The settled ones are always in the host, and the ones without a register there are in memory.
    let held = e.held & !Set(e.settled, 0);
    for p in e.places.iter().filter(|p| can_fault(&region.code[p.index as usize])) {
        let Set(general, vector) = e.flow.written[p.index as usize] & held;
        notes.place(notes::Place {
            at: p.at,
            pc: region.pcs[p.index as usize],
            kind: p.flags.map_or(3, |k| k as u8),
            set: general as u64 | (vector as u64) << 32,
        });
    }
    Translation {
        code: e.a.code,
        places,
        links: e.links,
        entries: vec![(region.entry, 0)],
        recovery: Recovery { notes: notes.finish(), _helped: helped },
    }
}

impl Emit<'_> {
    fn run(&mut self) {
        let region = self.region;
        self.blocks = region.blocks.iter().map(|_| self.a.label()).collect();
        // The entry: a look at the flag for attention, and all registers.
        self.check_attention(region.entry, false);
        let entry = region.block_at(region.entry).unwrap_or(0);
        self.settle_in(entry);
        if entry != 0 {
            let l = self.blocks[entry];
            self.a.jmp(l);
        }
        let heads = region.heads();
        for (k, b) in region.blocks.iter().enumerate() {
            let l = self.blocks[k];
            self.a.bind(l);
            (self.host_flags, self.memory_flags) = self.left_flags[k].unwrap_or((None, true));
            self.upper = [Upper::Unknown; 32];
            self.sum = None;
            self.block = k;
            self.written = self.flow.at_start[k];
            if heads[k] {
                self.check_attention(b.pc, true);
            }
            for i in b.first..b.first + b.len {
                self.index = i;
                self.one(i + 1 == b.first + b.len);
            }
            // The last instruction of a block stores the flags for code elsewhere, and this one has none.
            if b.len == 0 && region.flags_in[k] && !self.memory_flags && self.flags_go_to_memory() {
                self.save_flags();
            }
            self.pass_flags();
            if let Some(i) = (b.first..b.first + b.len).next_back() {
                let u = &region.uses[i];
                self.written = self.flow.written[i] | Set(u.writes, u.v_writes);
            }
            // A block that ends without a jump goes on behind it.
            if let Some(next) = b.next {
                self.go_to(next);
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
        // This one can fault after it has read the flags, or belongs to an instruction with a condition. The interpreter then
        // needs them once more.
        let may_repeat = matches!(i, Inst::FpCondCompare { .. }) || u.needs_flags && !keeps;
        let returns = matches!(i, Inst::Ret { .. });
        if !self.memory_flags
            && !returns
            && (may_repeat || (later && (!keeps || last && self.flags_go_to_memory())))
        {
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
        let done = if self.is_invalid(&i) {
            self.without_signal(&i)
        } else {
            is_known && (self.integer(&i) || self.memory(&i) || self.float(&i) || self.vector(&i))
        };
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
        if self.a.old && needs_newer(i, self.runtime.has_aes) || self.is_invalid(i) {
            return false;
        }
        match *i {
            Inst::MoveWide { op, .. } => op != MoveWide::Movk,
            Inst::AddImm { flags: false, .. } | Inst::Adr { .. } | Inst::Nop => true,
            Inst::AddReg { flags: false, sub: false, shift: Shift::Lsl, amount: 0..=3, .. } => true,
            Inst::AddExt { flags: false, sub: false, amount: 0..=3, .. } => true,
            Inst::Data2 { op: Data2::Lslv | Data2::Lsrv | Data2::Asrv, .. } => !self.a.old,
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

    /// Gives registers of the host to the `best` ones of the guest.
    fn place_general(&mut self, weights: &[u32; 32], best: Vec<u8>) {
        let homes = fixed(self.runtime.options);
        // One use is as good in memory.
        let best = best.into_iter().filter(|g| weights[*g as usize] > 1);
        let (at_home, others): (Vec<u8>, Vec<u8>) = best.partition(|g| homes.iter().any(|h| h.0 == *g));
        let mut free = GENERAL.into_iter().filter(|h| homes.iter().all(|x| x.1 != *h));
        // Homes whose owner is not among the best, the least used one first.
        let mut lost: Vec<(u8, u8)> = homes.iter().copied().filter(|h| !at_home.contains(&h.0)).collect();
        lost.sort_by_key(|h| std::cmp::Reverse(weights[h.0 as usize]));
        for g in others {
            let place = free.next().or_else(|| {
                // To leave and to come back takes two accesses to memory.
                let f = lost.pop_if(|f| weights[g as usize] > weights[f.0 as usize].saturating_add(3))?;
                self.evicted.push(f);
                Some(f.1)
            });
            self.general[g as usize] = place;
        }
        for (g, h) in homes {
            if !self.evicted.contains(&(*g, *h)) {
                self.general[*g as usize] = Some(*h);
                self.settled |= 1 << g;
            }
        }
    }

    /// Where a guest register is: 31 is the stack pointer.
    pub(super) fn place(&self, r: u8) -> Rm {
        match self.general[r as usize] {
            Some(h) => Rm::Reg(h),
            None => home(r),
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

    /// Copies a vector register of the guest to one of the host.
    pub(super) fn vcopy(&mut self, r: u8, to: u8) {
        match self.vplace(r) {
            Rm::Reg(h) => self.a.vmov(to, h),
            m => self.a.vload(4, to, m),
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
                self.a.mov(true, h, home(r));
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
                self.a.store(3, home(r), h);
            }
            if set_v >> r & 1 != 0
                && let Some(h) = self.vector[r as usize]
            {
                self.a.vstore(4, Rm::Mem(RBP, None, offset_of!(Cpu, v) as i32 + 16 * r as i32 - BIAS), h);
            }
        }
    }

    /// Brings all registers to the places where other regions expect them.
    fn hand_over(&mut self) {
        let set = self.lasting();
        self.store_all(set.0, set.1);
        self.settle_all();
    }

    /// The other way, for code that goes on at block `to`: its registers come from the places where other regions leave them.
    fn settle_in(&mut self, to: usize) {
        for (g, h) in self.evicted.clone() {
            self.a.store(3, home(g), h);
        }
        let load = self.flow.live[to] & !self.region.temporary & !Set(self.settled, 0);
        self.load_all(load.0, load.1);
    }

    /// The registers that lost their place in this region get it back.
    fn settle_all(&mut self) {
        for (g, h) in self.evicted.clone() {
            self.a.mov(true, h, home(g));
        }
    }

    /// Registers that must be stored on a way out from here.
    fn lasting(&self) -> Set {
        self.written & self.held & !self.region.temporary & !Set(self.settled, 0)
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

/// Where the state in memory has a general register. 31 is the stack pointer.
pub fn home(r: u8) -> Rm {
    if r == 31 { field!(sp) } else { Rm::Mem(RBP, None, 8 * r as i32 - BIAS) }
}

/// The stack of the host at the start.
pub fn stack() -> Rm {
    Rm::Mem(RBP, None, offset_of!(Cpu, stack) as i32 - BIAS)
}

/// Instructions whose translation needs a processor with AVX2 and what came with it: products with one rounding, numbers of
/// 16 bits with a point, the comparison "equal or unordered", and shifts by another distance for each lane. The interpreter
/// runs them on older ones.
fn needs_newer(i: &Inst, has_aes: bool) -> bool {
    match *i {
        Inst::Fp3 { .. } => true,
        Inst::V3Fp { op, .. } | Inst::VIndexed { op: VIndexed::Fp(op), .. } => {
            matches!(op, V3Fp::Mla | V3Fp::Mls | V3Fp::Recps | V3Fp::Rsqrts)
        }
        Inst::Fp1 { ty: 3, .. } | Inst::Fp1 { op: Fp1::Cvt(3), .. } => true,
        Inst::V2Fp { op: V2Fp::Cvtl | V2Fp::Cvtn, double: false, .. } => true,
        Inst::Crypto { .. } | Inst::V3Wide { op: V3Wide::Pmull, .. } => !has_aes,
        Inst::V3 { op, size, .. } => {
            use V3::*;
            size != 0 && matches!(op, Sshl | Ushl | Srshl | Urshl | Sqshl | Uqshl | Sqrshl | Uqrshl)
        }
        _ => false,
    }
}

fn control(which: i32) -> Rm {
    Rm::Mem(RBP, None, offset_of!(Cpu, control) as i32 + 4 * which - BIAS)
}

pub(super) fn exclusive(field_offset: usize) -> Rm {
    Rm::Mem(RBP, None, field_offset as i32 - BIAS)
}
