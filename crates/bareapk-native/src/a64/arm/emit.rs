//! Copies a region, with changes where the host's processor is not the guest's.

use super::super::code::{TARGETS, Translation, reason};
use super::super::inst::*;
use super::super::notes::{self, Writer, can_fault};
use super::super::region::{INNER, Region};
use super::super::uses::Uses;
use super::asm::{self, *};
use super::fields;
use super::run::{Able, Recovery};

/// A way out of a region: go on at an address.
const LINK: u32 = 1 << 16;
const NOTHING: u8 = 255;
const BORROWED: usize = 2;

/// Where the code of an instruction begins.
#[derive(Clone, Copy)]
pub struct Place {
    pub at: u32,
    /// Number of the instruction in the region.
    pub index: u32,
    /// Registers of the guest whose values are in the frame while the instruction runs, else 255.
    pub borrowed: [u8; BORROWED],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Label(u32);

struct Exit {
    label: Label,
    pc: u64,
    what: u32,
    /// The jump may close a loop, so another thread must be able to stop it.
    check: bool,
}

struct Emit<'a> {
    region: &'a Region,
    base: u64,
    /// Leaves translated code. The guest's address is in the first free register, the reason in the second.
    leave: u64,
    able: Able,
    code: Vec<u32>,
    labels: Vec<u32>,
    fixups: Vec<(usize, Label)>,
    exits: Vec<Exit>,
    blocks: Vec<Label>,
    /// Guest registers whose values are in the two free registers.
    held: [u8; 2],
    places: Vec<Place>,
    links: Vec<(u64, u64)>,
    index: usize,
    block: usize,
    pc: u64,
}

const _: () = assert!(TARGETS == 1 << 12, "`insert_index` takes 12 bits of an address");

pub fn translate(region: &Region, base: u64, leave: u64, able: Able) -> Translation {
    let mut e = Emit {
        region,
        base,
        leave,
        able,
        code: Vec::with_capacity(2 * region.code.len() + 32),
        labels: vec![],
        fixups: vec![],
        exits: vec![],
        blocks: vec![],
        held: [NOTHING; 2],
        places: Vec::with_capacity(region.code.len()),
        links: vec![],
        index: 0,
        block: 0,
        pc: region.entry,
    };
    e.run();
    let entries = region
        .blocks
        .iter()
        .zip(&e.blocks)
        .filter(|(b, _)| b.pc & INNER == 0)
        .map(|(b, l)| (b.pc, 4 * e.labels[l.0 as usize]))
        .collect();
    let mut notes = Writer::new(region.entry);
    for p in e.places.iter().filter(|p| can_fault(&region.code[p.index as usize])) {
        let (at, pc) = (p.at, region.pcs[p.index as usize]);
        notes.place(notes::Place { at, pc, kind: 0, set: borrowed_set(p.borrowed) });
    }
    Translation {
        code: e.code.iter().flat_map(|w| w.to_le_bytes()).collect(),
        places: Default::default(),
        links: e.links,
        entries,
        recovery: Recovery { notes: notes.finish() },
    }
}

/// The borrowed registers as the second number of a place, which is zero for most of them.
fn borrowed_set(all: [u8; BORROWED]) -> u64 {
    all.iter().rev().fold(0, |set, r| set << 8 | !*r as u64)
}

/// The registers in such a number.
pub fn borrowed_of(set: u64) -> [u8; BORROWED] {
    std::array::from_fn(|k| !(set >> (8 * k)) as u8)
}

impl Emit<'_> {
    fn put(&mut self, word: u32) {
        self.code.push(word);
    }

    fn label(&mut self) -> Label {
        self.labels.push(u32::MAX);
        Label(self.labels.len() as u32 - 1)
    }

    fn bind(&mut self, l: Label) {
        self.labels[l.0 as usize] = self.code.len() as u32;
    }

    /// Emits a jump whose distance comes when the label is known.
    fn jump_to(&mut self, word: u32, l: Label) {
        self.fixups.push((self.code.len(), l));
        self.put(word);
    }

    fn finish(&mut self) {
        for (at, l) in &self.fixups {
            let distance = self.labels[l.0 as usize] as i32 - *at as i32;
            let w = &mut self.code[*at];
            let (low, bits) = match *w >> 24 {
                0x14..=0x17 => (0, 26),
                0x36 | 0x37 | 0xb6 | 0xb7 => (5, 14),
                _ => (5, 19),
            };
            debug_assert!(distance >= -(1 << (bits - 1)) && distance < 1 << (bits - 1));
            *w |= (distance as u32 & ((1 << bits) - 1)) << low;
        }
    }

    fn run(&mut self) {
        let region = self.region;
        self.blocks = region.blocks.iter().map(|_| self.label()).collect();
        let heads = region.heads();
        for (k, b) in region.blocks.iter().enumerate() {
            let l = self.blocks[k];
            self.bind(l);
            self.held = [NOTHING; 2];
            self.block = k;
            if heads[k] {
                self.check_attention(b.pc);
            }
            for i in b.first..b.first + b.len {
                self.index = i;
                self.one();
            }
            // A block that ends without a jump goes on behind it.
            if let Some(next) = b.next
                && region.blocks.get(k + 1).is_none_or(|n| n.pc != next)
            {
                let l = self.target(next);
                self.jump_to(jump(0), l);
            }
        }
        while let Some(x) = self.exits.pop() {
            self.bind(x.label);
            if x.check {
                self.check_attention(x.pc);
            }
            let what = if x.what == LINK {
                self.links.push((self.base + 4 * self.code.len() as u64, x.pc));
                self.put(jump(4));
                reason::LOOKUP
            } else {
                x.what
            };
            constant(T0, x.pc, &mut self.code);
            self.leave(what);
        }
        self.finish();
    }

    /// Where the jump at the end of this block goes.
    fn goal(&mut self) -> Label {
        // A jump without a target does not exist. The interpreter would find out what is wrong.
        match self.region.blocks[self.block].jump {
            Some(to) => self.target(to),
            None => self.exit(self.pc, reason::INTERPRET),
        }
    }

    /// The label of the block at `pc`, or of a way out to it.
    fn target(&mut self, pc: u64) -> Label {
        match self.region.block_at(pc) {
            Some(k) => self.blocks[k],
            None => self.exit(pc, LINK),
        }
    }

    fn exit(&mut self, pc: u64, what: u32) -> Label {
        let check = what == LINK && pc <= self.pc;
        if let Some(e) = self.exits.iter_mut().find(|e| e.pc == pc && e.what == what) {
            e.check |= check;
            return e.label;
        }
        let label = self.label();
        self.exits.push(Exit { label, pc, what, check });
        label
    }

    /// Leaves with the address in the first free register.
    fn leave(&mut self, what: u32) {
        constant(T1, what as u64, &mut self.code);
        let here = self.base + 4 * self.code.len() as u64;
        self.put(jump(self.leave.wrapping_sub(here) as i32));
    }

    /// Leaves when another thread wants it.
    fn check_attention(&mut self, pc: u64) {
        let l = self.exit(pc, reason::ATTENTION);
        self.put(load(T0, SP, frame::ATTENTION));
        self.put(load_word(T0, T0, 0));
        self.jump_to(jump_if_set(false, T0), l);
        self.held[0] = NOTHING;
    }

    /// The interpreter runs this instruction, and the code goes on in another region.
    fn leave_to_interpreter(&mut self) {
        let l = self.exit(self.pc, reason::INTERPRET);
        self.jump_to(jump(0), l);
    }

    /// The register of the host for a guest register that the instruction only reads.
    fn read(&mut self, r: u8, free: u8) -> u8 {
        let Some(slot) = slot(r) else { return r };
        if let Some(k) = self.held.iter().position(|h| *h == r) {
            return T0 + k as u8;
        }
        self.put(load(free, SP, slot));
        self.held[(free - T0) as usize] = r;
        free
    }

    /// Writes a constant into a guest register.
    fn set(&mut self, r: u8, v: u64) {
        match slot(r) {
            _ if r == 31 => {}
            None => constant(r, v, &mut self.code),
            Some(slot) => {
                self.held = [r, if self.held[1] == r { NOTHING } else { self.held[1] }];
                constant(T0, v, &mut self.code);
                self.put(store(T0, SP, slot));
            }
        }
    }

    fn one(&mut self) {
        let region = self.region;
        self.pc = region.pcs[self.index];
        let (i, raw) = (&region.code[self.index], region.raw[self.index]);
        self.places.push(Place {
            at: 4 * self.code.len() as u32,
            index: self.index as u32,
            borrowed: [NOTHING; BORROWED],
        });
        let pc = self.pc;
        let to = |offset: i32| pc.wrapping_add(offset as i64 as u64);
        match *i {
            Inst::Nop | Inst::Cache { op: Cache::Data, .. } | Inst::Barrier(Barrier::Isb) => {}
            Inst::Adr { page, rd, offset } => {
                let base = if page { self.pc & !0xfff } else { self.pc };
                self.set(rd, base.wrapping_add(offset as u64));
            }
            Inst::B { .. } => {
                let l = self.goal();
                self.jump_to(jump(0), l);
            }
            Inst::Bl { .. } => {
                self.set(30, self.pc + 4);
                let l = self.goal();
                self.jump_to(jump(0), l);
            }
            Inst::BCond { cond, .. } => {
                let l = self.goal();
                self.jump_to(0x5400_0000 | cond as u32, l);
            }
            Inst::Cbz { rt, .. } => {
                let l = self.goal();
                let r = self.read(rt, T0);
                self.jump_to(raw & 0xff00_0000 | r as u32, l);
            }
            Inst::Tbz { rt, .. } => {
                let l = self.goal();
                let r = self.read(rt, T0);
                self.jump_to(raw & 0xfff8_0000 | r as u32, l);
            }
            // An instruction that a front end has expanded may have done something before its jump, so it cannot run again.
            Inst::Br { rn } if self.region.is_expanded => {
                let (stop, r) = (self.label(), self.read(rn, T0));
                self.put(load(T1, SP, frame::ATTENTION));
                self.put(load_word(T1, T1, 0));
                self.jump_to(jump_if_set(false, T1), stop);
                self.jump_indirect(rn, false);
                self.bind(stop);
                self.put(copy(T0, r));
                self.leave(reason::LOOKUP);
            }
            Inst::Br { rn } => {
                self.check_attention(self.pc);
                self.jump_indirect(rn, false);
            }
            Inst::Ret { rn } => self.jump_indirect(rn, false),
            Inst::Blr { rn } => self.jump_indirect(rn, true),
            Inst::Svc { .. } | Inst::Brk { .. } | Inst::Hlt { .. } | Inst::Rare(_) | Inst::Undefined => {
                self.leave_to_interpreter();
            }
            Inst::Cache { op: Cache::Instructions, .. } => self.leave_to_interpreter(),
            Inst::Cache { op: Cache::Zva, .. } if !self.able.clears => self.leave_to_interpreter(),
            Inst::Cfinv if !self.able.turns_carry => {
                // The flags as a number, with one bit turned around.
                self.held[1] = NOTHING;
                let r = T1 as u32;
                for word in [0xd53b_4200 | r, 0xd263_0000 | r << 5 | r, 0xd51b_4200 | r] {
                    self.put(word);
                }
            }
            Inst::Mrs { rt, reg: sysreg::TPIDR_EL0 } => {
                if rt == 31 {
                    return;
                }
                let d = if slot(rt).is_some() { T0 } else { rt };
                self.put(load(d, SP, frame::THREAD));
                if let Some(slot) = slot(rt) {
                    self.put(store(T0, SP, slot));
                    self.held = [NOTHING; 2];
                }
            }
            Inst::Msr { rt, reg: sysreg::TPIDR_EL0 } => {
                let r = self.read(rt, T0);
                self.put(store(r, SP, frame::THREAD));
            }
            Inst::Mrs { reg: sysreg::NZCV | sysreg::FPCR | sysreg::FPSR, .. }
            | Inst::Msr { reg: sysreg::NZCV, .. } => self.changed(raw),
            Inst::Mrs { .. } | Inst::Msr { .. } => self.leave_to_interpreter(),
            Inst::LoadLit { size, signed, rt, offset } => {
                let at = to(offset);
                self.held = [NOTHING; 2];
                constant(T0, at, &mut self.code);
                let op = match (size, signed) {
                    (3, _) => 0xf940_0000,
                    (_, false) => 0xb940_0000,
                    (_, true) => 0xb980_0000,
                };
                let d = if slot(rt).is_some() { T1 } else { rt };
                self.put(op | (T0 as u32) << 5 | d as u32);
                if let Some(slot) = slot(rt) {
                    self.put(store(T1, SP, slot));
                    self.held[1] = rt;
                }
            }
            Inst::FLoadLit { size, rt, offset } => {
                let at = to(offset);
                self.held[0] = NOTHING;
                constant(T0, at, &mut self.code);
                let op = match size {
                    2 => 0xbd40_0000,
                    3 => 0xfd40_0000,
                    _ => 0x3dc0_0000,
                };
                self.put(op | (T0 as u32) << 5 | rt as u32);
            }
            // The numbers of the second registers are not in the instruction.
            Inst::Casp { rs, rt, .. } if [rs, rs + 1, rt, rt + 1].iter().any(|r| slot(*r).is_some()) => {
                self.leave_to_interpreter();
            }
            _ => self.changed(raw),
        }
    }

    /// Copies an instruction with other registers in the place of those that the host does not have.
    fn changed(&mut self, raw: u32) {
        let region = self.region;
        let uses: Uses = region.uses[self.index];
        let list = fields::of(&region.code[self.index]);
        let numbers = list.iter().map(|(at, _)| (raw >> at & 31) as u8);
        let mut homes: [(u8, u8); 4] = [(NOTHING, 0); 4];
        let mut count = 0;
        for r in numbers.clone().filter(|r| slot(*r).is_some()) {
            if !homes[..count].iter().any(|h| h.0 == r) {
                homes[count] = (r, NOTHING);
                count += 1;
            }
        }
        let homes = &mut homes[..count];
        let mut taken = [false; 2];
        for (r, home) in homes.iter_mut() {
            if let Some(k) = self.held.iter().position(|h| h == r) {
                (*home, taken[k]) = (T0 + k as u8, true);
            }
        }
        let mut borrowed = [NOTHING; BORROWED];
        for (r, home) in homes.iter_mut().filter(|h| h.1 == NOTHING) {
            if let Some(k) = (0..2).find(|k| !taken[*k]) {
                (*home, taken[k]) = (T0 + k as u8, true);
                self.held[k] = NOTHING;
            } else {
                let free = (0..16).find(|x| {
                    (uses.reads | uses.writes) >> x & 1 == 0
                        && !borrowed.contains(x)
                        && !numbers.clone().any(|n| n == *x)
                });
                let k = borrowed.iter().position(|b| *b == NOTHING).unwrap_or(0);
                let x = free.unwrap_or(0);
                borrowed[k] = x;
                *home = x;
                self.put(store(x, SP, frame::SAVED + 8 * k as u32));
            }
            if uses.reads >> *r & 1 != 0 {
                self.put(load(*home, SP, slot(*r).unwrap_or(0)));
                if *home >= T0 {
                    self.held[(*home - T0) as usize] = *r;
                }
            }
        }
        if let Some(p) = self.places.last_mut()
            && borrowed[0] != NOTHING
        {
            // The registers are borrowed from here on. Before this point nothing can fault.
            (p.at, p.borrowed) = (4 * self.code.len() as u32, borrowed);
        }
        let mut word = raw;
        for (at, stack) in list {
            let r = (raw >> at & 31) as u8;
            let new = match homes.iter().find(|h| h.0 == r) {
                Some(h) => h.1,
                None if r == 31 && *stack => STACK,
                None => r,
            };
            word = word & !(31 << at) | (new as u32) << at;
        }
        self.put(word);
        for (r, home) in homes.iter().filter(|h| uses.writes >> h.0 & 1 != 0) {
            self.put(store(*home, SP, slot(*r).unwrap_or(0)));
            if *home >= T0 {
                self.held[(*home - T0) as usize] = *r;
            }
        }
        for (k, x) in borrowed.iter().enumerate().filter(|(_, x)| **x != NOTHING) {
            self.put(load(*x, SP, frame::SAVED + 8 * k as u32));
        }
    }

    /// Jumps to the address in a register, through the table of the thread. A call writes the register for the way back.
    fn jump_indirect(&mut self, rn: u8, call: bool) {
        let saved = 15;
        let slot = slot(rn);
        // One more register than the two free ones when the address is not in its own.
        let (r, free) = if let Some(slot) = slot {
            self.put(load(T0, SP, slot));
            self.put(store(saved, SP, frame::SAVED));
            (T0, saved)
        } else if rn == 31 {
            self.put(copy(T0, 31));
            self.leave(reason::LOOKUP);
            return;
        } else {
            (rn, T0)
        };
        self.put(load(T1, SP, frame::TARGETS));
        self.put(insert_index(self.region.is_expanded, T1, r));
        self.put(load(free, T1, 0));
        self.put(subtract(free, free, r));
        let miss = self.label();
        self.jump_to(jump_if_set(true, free), miss);
        self.put(load(T1, T1, 8));
        if slot.is_some() {
            self.put(load(saved, SP, frame::SAVED));
        }
        if call {
            constant(30, self.pc + 4, &mut self.code);
        }
        self.put(jump_register(T1));
        self.bind(miss);
        if slot.is_some() {
            self.put(load(saved, SP, frame::SAVED));
        } else {
            self.put(asm::copy(T0, r));
        }
        if call {
            constant(30, self.pc + 4, &mut self.code);
        }
        self.leave(reason::LOOKUP);
        self.held = [NOTHING; 2];
    }
}
