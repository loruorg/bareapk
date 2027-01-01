//! Ways out of a region, calls, and functions of the host.

use std::mem::offset_of;

use super::super::super::code::{TARGETS, reason};
use super::super::super::cpu::Cpu;
use super::super::super::inst::*;
use super::super::super::region::Set;
use super::super::super::uses::touches_memory;
use super::super::asm::*;
use super::{
    BIAS, Cold, EMPTY, Emit, Exit, GENERAL, KEPT, Kind, LINK, Place, Upper, Way, With, control, home,
};
use crate::a32::expand::reg::BASE;
use crate::abi::Abi;
use crate::front::Rare;
use crate::functions::Function;

impl Emit<'_> {
    /// Where the jump at the end of this block goes.
    pub(in crate::a64::x64) fn goal(&mut self) -> Label {
        // A jump without a target does not exist. The interpreter would find out what is wrong.
        match self.region.blocks[self.block].jump {
            Some(to) => self.target(to),
            None => self.exit(self.pc, reason::INTERPRET),
        }
    }

    /// The label of the block at `pc`, or of a way to it.
    fn target(&mut self, pc: u64) -> Label {
        let Some(to) = self.region.block_at(pc) else { return self.exit(pc, LINK) };
        let stores = self.left_behind(to);
        if stores == Set::default() {
            return self.blocks[to];
        }
        if let Some(w) = self.ways.iter().find(|w| (w.to, w.stores) == (to, stores)) {
            return w.label;
        }
        let label = self.a.label();
        self.ways.push(Way { label, to, stores });
        label
    }

    /// Registers that have a new value here, and that block `to` expects in memory.
    fn left_behind(&self, to: usize) -> Set {
        self.lasting() & !self.flow.at_start[to]
    }

    /// Goes on at `pc`, where the code of the next block may follow.
    pub(in crate::a64::x64) fn go_to(&mut self, pc: u64) {
        match self.region.block_at(pc) {
            Some(to) => {
                let stores = self.left_behind(to);
                self.store_all(stores.0, stores.1);
                if to != self.block + 1 {
                    let l = self.blocks[to];
                    self.a.jmp(l);
                }
            }
            None => {
                let l = self.exit(pc, LINK);
                self.a.jmp(l);
            }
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
    pub(in crate::a64::x64) fn leave_to_interpreter(&mut self) {
        let l = self.exit_at(self.index);
        self.a.jmp(l);
    }

    /// Leaves when another thread wants it, or when calls of the guest have used up the stack. `loaded` tells whether the
    /// registers are in the host already.
    pub(super) fn check_attention(&mut self, pc: u64, loaded: bool) {
        self.a.alu(true, Alu::Cmp, RSP, field!(limit));
        let l = self.exit(pc, if loaded { reason::ATTENTION } else { reason::ATTENTION | EMPTY });
        self.a.jcc(Cc::Be, l);
    }

    /// The target of the jump at the end of this block.
    pub(in crate::a64::x64) fn jump(&self) -> Option<u64> {
        self.region.blocks[self.block].jump
    }

    /// The guest address behind the call at the end of this block, when that is a call.
    pub(in crate::a64::x64) fn back(&self) -> Option<u64> {
        self.region.blocks[self.block].back
    }

    /// Goes to the guest address in RAX.
    pub(in crate::a64::x64) fn jump_rax(&mut self) {
        self.hand_over();
        self.look_up();
        self.a.jmp_rm(Rm::Mem(RCX, None, 8));
    }

    /// Finds the translation for the guest address in RAX: RCX leads to the entry of the table. Leaves when there is none.
    fn look_up(&mut self) {
        find_target(&mut self.a);
        self.a.jcc_near(Cc::Ne, self.runtime.leave_for_target);
    }

    // Calls. A call of the guest is one of the host too, so that the processor can tell where the return goes. The stack of
    // the host has the guest address behind the call, and the place in the code. A return goes where the stack says, with the
    // guest address in RAX, and the code there compares both addresses. When they differ, everything on the stack is
    // worthless.

    /// Calls the code at a label. The guest goes on at `back`, which a register has.
    pub(in crate::a64::x64) fn call(&mut self, to: Label, register: u8, back: u64) {
        self.a.push(register);
        self.a.call(to);
        self.come_back(back);
    }

    /// Calls the guest address in RAX.
    pub(in crate::a64::x64) fn call_rax(&mut self, back: u64) {
        self.hand_over();
        self.look_up();
        self.a.mov_guest(RDX, back);
        self.a.push(RDX);
        self.a.call_rm(Rm::Mem(RCX, None, 8));
        self.come_back(back);
    }

    /// Behind a call: nothing of the guest is in registers of the host but what is at its fixed place.
    fn come_back(&mut self, back: u64) {
        if self.region.blocks[self.block].reads_result {
            self.a.mov(true, RDX, Rm::Reg(RAX));
            take_flags(&mut self.a);
            self.a.mov(true, RAX, Rm::Reg(RDX));
        }
        self.a.pop(RCX);
        self.a.alu(true, Alu::Cmp, RAX, Rm::Reg(RCX));
        self.a.jcc_near(Cc::Ne, self.runtime.lost);
        let Some(to) = self.region.returns_to(self.block) else { return self.link(back) };
        // The registers of this region come to their places again, as at its entry.
        self.settle_in(to);
        if to != self.block + 1 {
            let l = self.blocks[to];
            self.a.jmp(l);
        }
    }

    /// Before a return: the caller finds the flags in the processor, with the carry of a subtraction, and a mark in memory
    /// says so. Without the mark, they are in memory.
    pub(in crate::a64::x64) fn hand_over_flags(&mut self) {
        if self.memory_flags {
            return;
        }
        if self.host_flags == Some(Kind::Fp) {
            return self.save_flags();
        }
        self.want_carry(false);
        self.a.store_imm(1, field!(host_flags), IN_PROCESSOR);
    }

    /// Returns to the guest address in RAX.
    pub(in crate::a64::x64) fn return_to_rax(&mut self) {
        self.hand_over();
        self.a.ret();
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
        self.a.mov_guest(RAX, pc);
        self.a.jmp_near(self.runtime.leave_for_target);
    }

    /// Runs an operation that has no instructions here.
    pub(super) fn rare(&mut self, number: usize) {
        if !self.memory_flags {
            self.save_flags();
        }
        let all = self.lasting() | Set(self.settled, 0);
        self.store_all(all.0, all.1);
        // It can fault in the memory of the guest.
        self.a.mov_guest(RAX, self.pc);
        self.a.store(3, field!(pc), RAX);
        let op = &self.region.rare[number];
        (self.host_flags, self.upper) = (None, [Upper::Unknown; 32]);
        if let Rare::Function(abi, f) = op {
            return self.call_function(*abi, *f);
        }
        self.call_host(self.runtime.rare, With::Rare(&raw const *op as u64));
        self.load_all(!self.region.temporary.0, !self.region.temporary.1);
        // Loads do not change the flags of the test.
        let failed = self.exit_at(self.index);
        self.a.jcc(Cc::Ne, failed);
    }

    /// Runs a function of the C library with the arguments in registers. The state in memory is complete, in case it faults.
    fn call_function(&mut self, abi: Abi, f: Function) {
        let all = if cfg!(windows) { [RCX, RDX, 8] } else { [RDI, RSI, RDX] };
        for (to, from) in all.into_iter().zip(abi.arguments()) {
            let from = *from as u8;
            // The place of an argument can have another one already.
            let place = match self.place(from) {
                Rm::Reg(h) if h != to && all.contains(&h) => home(from),
                other => other,
            };
            self.a.mov(true, to, place);
        }
        if !abi.is_wide() {
            // Addresses of the guest count from the start of its memory.
            for to in &all[..f.addresses()] {
                self.a.alu(true, Alu::Add, *to, home(BASE));
            }
        }
        self.a.mov_imm(RAX, f.entry() as *const () as u64);
        self.call_with_room(Rm::Reg(RAX));
        if !abi.is_wide() {
            self.a.mov(false, RAX, Rm::Reg(RAX));
        }
        self.load_all(!self.kept() & !1, 0);
        // The register for results has number 0 on all of them.
        self.put(0, RAX);
    }

    /// Calls a function of the host. Those on Windows may write to 32 bytes above the address for their return.
    fn call_with_room(&mut self, to: Rm) {
        let room = if cfg!(windows) { 32 } else { 0 };
        if room != 0 {
            self.a.lea(true, RSP, Rm::Mem(RSP, None, -room));
        }
        self.a.call_rm(to);
        if room != 0 {
            self.a.lea(true, RSP, Rm::Mem(RSP, None, room));
        }
    }

    /// True when the instruction adds two registers for the accesses behind it and nothing else, so that they can do it.
    pub(super) fn is_only_address(&mut self, i: &Inst) -> bool {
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

    /// The registers of the guest that a function of the host leaves where they are.
    fn kept(&self) -> u32 {
        let is_kept = |r: &usize| self.general[*r].is_some_and(|h| GENERAL[..KEPT].contains(&h));
        (0..32).filter(is_kept).fold(0, |m, r| m | 1 << r)
    }

    /// Lets the interpreter run instruction `index`. Everything it may need goes to memory.
    pub(super) fn call_helper(&mut self, index: usize) {
        let i = &self.region.code[index];
        let u = self.region.uses[index];
        let faults = touches_memory(i);
        let kept = self.kept();
        let needed = if faults { u32::MAX } else { u.reads | !kept };
        let written = self.flow.written[index] | Set(self.settled, 0);
        self.store_all(written.0 & needed, written.1);
        if faults || matches!(i, Inst::Mrs { .. }) {
            let pc = self.region.pcs[index];
            self.a.mov_guest(RAX, pc);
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
        self.call_with_room(Rm::Near(function));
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
    pub(in crate::a64::x64) fn slow(&mut self, back: Label) -> Label {
        let label = self.a.label();
        self.cold.push(Cold { label, back, index: self.index });
        label
    }

    pub(super) fn finish_cold(&mut self) {
        for c in std::mem::take(&mut self.cold) {
            self.a.bind(c.label);
            self.places.push(Place { at: self.a.code.len() as u32, index: c.index as u32, flags: None });
            self.call_helper(c.index);
            self.a.jmp(c.back);
        }
        for w in std::mem::take(&mut self.ways) {
            self.a.bind(w.label);
            self.store_all(w.stores.0, w.stores.1);
            let l = self.blocks[w.to];
            self.a.jmp(l);
        }
        // Ways out that store the same registers share that part.
        let mut ends: Vec<(Set, Label)> = vec![];
        while let Some(x) = self.exits.pop() {
            self.a.bind(x.label);
            if x.what == LINK {
                self.store_all(x.stores.0, x.stores.1);
                self.settle_all();
                self.link(x.pc);
                continue;
            }
            self.a.mov_guest(RAX, x.pc);
            self.a.mov_imm(RDX, (x.what & !EMPTY) as u64);
            if x.what & EMPTY != 0 {
                self.a.jmp_near(self.runtime.leave_at);
                continue;
            }
            let known = ends.iter().find(|e| e.0 == x.stores).map(|e| e.1);
            let end = known.unwrap_or_else(|| {
                let label = self.a.label();
                ends.push((x.stores, label));
                label
            });
            self.a.jmp(end);
        }
        for (stores, label) in ends {
            self.a.bind(label);
            self.store_all(stores.0, stores.1);
            self.settle_all();
            self.a.jmp_near(self.runtime.leave_at);
        }
    }
}

/// In the place of the flags in memory: they are in the processor. The way in which flags are stored never gives this.
const IN_PROCESSOR: i32 = 0xff;

/// Brings the flags that a return has left in the processor to memory. Changes RAX and RCX.
pub fn take_flags(a: &mut Asm) {
    a.cmc();
    a.lahf();
    a.setcc(Cc::O, RAX);
    a.movzx(1, RCX, field!(host_flags));
    a.alu_imm(false, Alu::Cmp, Rm::Reg(RCX), IN_PROCESSOR);
    let done = a.label();
    a.jcc(Cc::Ne, done);
    a.store(1, field!(host_flags), RAX);
    a.bind(done);
}

/// RCX leads to the place in the table of targets for the guest address in RAX. The host flags tell whether it has that one.
pub fn find_target(a: &mut Asm) {
    // Instructions have 4 bytes and entries 16.
    a.mov(false, RCX, Rm::Reg(RAX));
    a.shift_imm(false, Sh::Shl, Rm::Reg(RCX), 2);
    a.alu_imm(false, Alu::And, Rm::Reg(RCX), ((TARGETS - 1) << 4) as i32);
    a.alu(true, Alu::Add, RCX, field!(targets));
    a.alu(true, Alu::Cmp, RAX, Rm::Mem(RCX, None, 0));
}
