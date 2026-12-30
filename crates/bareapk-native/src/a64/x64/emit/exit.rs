//! Ways out of a region, calls, and functions of the host.

use std::mem::offset_of;

use super::super::super::code::{TARGETS, reason};
use super::super::super::cpu::Cpu;
use super::super::super::inst::*;
use super::super::super::region::Set;
use super::super::super::uses::touches_memory;
use super::super::asm::*;
use super::{BIAS, Cold, EMPTY, Emit, Exit, GENERAL, KEPT, LINK, Place, Upper, With, control, stack};
use crate::front::Rare;

impl Emit<'_> {
    /// Where the jump at the end of this block goes.
    pub(in crate::a64::x64) fn goal(&mut self) -> Label {
        // A jump without a target does not exist. The interpreter would find out what is wrong.
        match self.region.blocks[self.block].jump {
            Some(to) => self.target(to),
            None => self.exit(self.pc, reason::INTERPRET),
        }
    }

    /// The label of the block at `pc`, or of a way out to it.
    pub(in crate::a64::x64) fn target(&mut self, pc: u64) -> Label {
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

    /// The guest address behind the call at the end of this block, when that is a call.
    pub(in crate::a64::x64) fn back(&self) -> Option<u64> {
        self.region.blocks[self.block].back
    }

    /// Goes to the guest address in RAX.
    pub(in crate::a64::x64) fn jump_rax(&mut self) {
        self.hand_over();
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
        self.a.jmp_near(self.runtime.leave);
    }

    // Calls. A call of the guest is one of the host too, so that the processor can tell where the return goes. The stack of
    // the host has the guest address behind the call, and the place in the code. When a return finds another address there,
    // everything on the stack is worthless.

    /// Calls the code at a label. The guest goes on at `back`, which a register has.
    pub(in crate::a64::x64) fn call(&mut self, to: Label, register: u8, back: u64) {
        self.a.push(register);
        self.a.call(to);
        self.come_back(back);
    }

    /// Calls the guest address in RAX.
    pub(in crate::a64::x64) fn call_rax(&mut self, back: u64) {
        self.hand_over();
        self.look_up(|e| {
            e.a.mov_guest(RDX, back);
            e.a.push(RDX);
            e.a.call_rm(Rm::Mem(RCX, None, 8));
            e.come_back(back);
        });
    }

    /// Behind a call: nothing of the guest is in registers of the host but what is at its fixed place.
    fn come_back(&mut self, back: u64) {
        self.a.lea(true, RSP, Rm::Mem(RSP, None, 8));
        self.link(back);
    }

    /// Returns to the guest address in RAX.
    pub(in crate::a64::x64) fn return_to_rax(&mut self) {
        self.hand_over();
        let other = self.a.label();
        self.a.alu(true, Alu::Cmp, RAX, Rm::Mem(RSP, None, 8));
        self.a.jcc(Cc::Ne, other);
        self.a.ret();
        self.a.bind(other);
        self.a.mov(true, RSP, stack());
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
        self.a.mov_guest(RAX, pc);
        self.a.store(3, field!(pc), RAX);
        self.a.mov_imm(RAX, reason::LOOKUP as u64);
        self.a.jmp_near(self.runtime.leave);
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
        let at = &raw const *op as u64;
        if matches!(op, Rare::Function(..)) {
            // It changes the first register of the guest and no vectors.
            self.call_host(self.runtime.function, With::Function(at));
            self.load_all(1 | !self.kept(), 0);
        } else {
            self.call_host(self.runtime.rare, With::Rare(at));
            self.load_all(!self.region.temporary.0, !self.region.temporary.1);
        }
        // Loads do not change the flags of the test.
        let failed = self.exit_at(self.index);
        self.a.jcc(Cc::Ne, failed);
        (self.host_flags, self.memory_flags) = (None, true);
        self.upper = [Upper::Unknown; 32];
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
        let switches = !matches!(with, With::Function(_));
        if switches {
            self.a.mxcsr(true, control(0));
            self.a.mxcsr(false, control(1));
        }
        let (first, second) = if cfg!(windows) { (RCX, RDX) } else { (RDI, RSI) };
        self.a.lea(true, first, Rm::Mem(RBP, None, -BIAS));
        match with {
            With::Rare(at) | With::Function(at) => self.a.mov_imm(second, at),
            // Its place is known when all of them are.
            With::Inst(index) => {
                let at = self.a.mov_whole(second);
                self.helped.push((at, index));
            }
        }
        // Functions on Windows may write to 32 bytes above the address for their return.
        let room = if cfg!(windows) { 32 } else { 0 };
        if room != 0 {
            self.a.lea(true, RSP, Rm::Mem(RSP, None, -room));
        }
        self.a.call_rm(Rm::Near(function));
        if room != 0 {
            self.a.lea(true, RSP, Rm::Mem(RSP, None, room));
        }
        if switches {
            self.a.mxcsr(false, control(0));
        }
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
        while let Some(x) = self.exits.pop() {
            self.a.bind(x.label);
            if x.what & EMPTY == 0 {
                self.store_all(x.stores.0, x.stores.1);
                self.settle_all();
            }
            let what = x.what & !EMPTY;
            if what == LINK {
                self.link(x.pc);
                continue;
            }
            self.a.mov_guest(RAX, x.pc);
            self.a.store(3, field!(pc), RAX);
            self.a.mov_imm(RAX, what as u64);
            self.a.jmp_near(self.runtime.leave);
        }
    }
}
