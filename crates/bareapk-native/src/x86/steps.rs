//! Exchanges with memory that other threads see as one step, the stack, and jumps to an address in a register.

use super::decode::{Prefix, Rm};
use super::expand::{Expand, Form, RAX, RBX, RCX, RDX, RSP, Source, alu, cond, reg::T, width};
use super::flags::Z;
use crate::front::Item;
use crate::front::words::*;

/// The atomic operations of arm64 that give the old value.
mod atomic {
    pub const ADD: u32 = 0;
    pub const CLEAR: u32 = 1;
    pub const TOGGLE: u32 = 2;
    pub const SET: u32 = 3;
}

impl Expand {
    /// True for an operation that reads and writes memory at once, where the host cannot do that.
    fn is_split(&self) -> bool {
        self.loose && matches!(self.line.rm, Rm::Mem(_))
    }

    /// The operand in memory as one register with the address.
    fn address(&mut self) -> Option<u8> {
        let Rm::Mem(m) = self.line.rm else { return None };
        self.touch();
        let at = self.place(m);
        Some(self.whole(at))
    }

    pub(super) fn exchange(&mut self, size: u8) {
        if self.is_split() {
            return self.rare();
        }
        let i = self.line;
        let v = self.get(size, i.reg, T[1]);
        if let Rm::Reg(r) = i.rm {
            let o = self.get(size, r, T[2]);
            self.put(mov_wide(T[0], o));
            self.set(size, r, v);
            return self.set(size, i.reg, T[0]);
        }
        let Some(at) = self.address() else { return };
        self.put(swap(size, v, T[0], at));
        self.set(size, i.reg, T[0]);
    }

    pub(super) fn exchange_add(&mut self, size: u8) {
        if self.is_split() {
            return self.rare();
        }
        let i = self.line;
        let v = self.get(size, i.reg, T[1]);
        if let Rm::Reg(r) = i.rm {
            let o = self.get(size, r, T[4]);
            self.put(mov_wide(T[0], o));
            // The flags first, while both operands are there.
            self.alu(alu::ADD, size, T[0], Source::Reg(v), T[5]);
            self.put(three(ADD | width(size), T[1], T[0], v));
            self.set(size, i.reg, T[0]);
            return self.set(size, r, T[1]);
        }
        let Some(at) = self.address() else { return };
        self.put(fetch(atomic::ADD, size, v, T[0], at));
        self.alu(alu::ADD, size, T[0], Source::Reg(v), T[4]);
        self.set(size, i.reg, T[0]);
    }

    /// An operation on memory that other threads see as one step.
    pub(super) fn locked(&mut self, op: u8, size: u8, b: Source) {
        if self.is_split() {
            return self.rare();
        }
        let b = match b {
            Source::Reg(r) => self.get(size, r, T[1]),
            Source::Imm(v) => {
                self.constant_of(T[1], size, v);
                T[1]
            }
        };
        let Some(at) = self.address() else { return };
        let w = width(size);
        let (kind, v) = match op {
            alu::ADD => (atomic::ADD, b),
            alu::SUB => {
                self.put(three(SUB | w, T[2], ZR, b));
                (atomic::ADD, T[2])
            }
            alu::AND => {
                self.put(three(ORN | w, T[2], ZR, b));
                (atomic::CLEAR, T[2])
            }
            alu::OR => (atomic::SET, b),
            alu::XOR => (atomic::TOGGLE, b),
            _ => return self.undefined(),
        };
        self.put(fetch(kind, size, v, T[0], at));
        if self.live != 0 {
            self.alu(op, size, T[0], Source::Reg(b), T[4]);
        }
    }

    pub(super) fn compare_exchange(&mut self, size: u8) {
        if self.is_split() {
            return self.rare();
        }
        let i = self.line;
        let v = self.get(size, i.reg, T[1]);
        let live = self.live;
        // The comparison decides here too.
        let compare = |e: &mut Expand| {
            e.live = live | Z;
            e.alu(alu::CMP, size, RAX, Source::Reg(T[0]), T[4]);
            e.live = live;
            if size >= 2 {
                e.put(csel(RAX, RAX, T[0], cond::EQ) | WIDE);
            } else {
                e.set(size, RAX, T[0]);
            }
        };
        if let Rm::Reg(r) = i.rm {
            if size >= 2 {
                // A register that is written loses its upper half with 32 bits. The other one keeps it.
                self.put(three(ORR | width(size), T[0], ZR, r));
                self.put(three(ORR | width(size), T[5], ZR, v));
                compare(self);
                return self.put(csel(r, T[5], r, cond::EQ) | WIDE);
            }
            let o = self.get(size, r, T[4]);
            self.put(mov_wide(T[0], o));
            self.put(mov_wide(T[5], v));
            compare(self);
            self.put(csel(T[5], T[5], T[0], cond::EQ) | WIDE);
            return self.set(size, r, T[5]);
        }
        let Some(at) = self.address() else { return };
        self.put(mov_wide(T[0], RAX));
        self.put(compare_and_swap(size, T[0], v, at));
        compare(self);
    }

    pub(super) fn compare_exchange_pair(&mut self) {
        if self.live & !Z != 0 || self.is_split() {
            return self.rare();
        }
        let Some(at) = self.address() else { return self.undefined() };
        // Pairs of registers begin with an even one: the old value, then the new one.
        const OLD: [u8; 2] = [T[1], T[2]];
        const NEW: [u8; 2] = [T[3], T[4]];
        let w = self.line.wide;
        let word = width(if w { 3 } else { 2 });
        for (to, from) in [(OLD[0], RAX), (OLD[1], RDX), (NEW[0], RBX), (NEW[1], RCX)] {
            self.put(mov_wide(to, from));
        }
        self.put(compare_and_swap_pair(w, OLD[0], NEW[0], at));
        self.put(three(EOR | word, T[3], OLD[0], RAX));
        self.put(three(EOR | word, T[4], OLD[1], RDX));
        self.put(three(ORR | WIDE, T[3], T[3], T[4]));
        self.put(three(SUBS | WIDE, ZR, T[3], ZR));
        for (to, from) in [(RAX, OLD[0]), (RDX, OLD[1])] {
            self.put(csel(to, to, from, cond::EQ) | WIDE);
        }
        self.form = Form::Usual;
    }

    // The stack and jumps.

    pub(super) fn push_value(&mut self, r: u8) {
        self.touch();
        let mut r = r;
        if r == RSP {
            self.put(mov_wide(T[0], RSP));
            r = T[0];
        }
        self.put(push(r));
    }

    pub(super) fn pop_operand(&mut self) {
        let i = self.line;
        self.touch();
        match i.rm {
            _ if i.small || i.group() != 0 => self.undefined(),
            Rm::Reg(r) => {
                self.put(pop(T[0]));
                self.put(mov_wide(r, T[0]));
            }
            Rm::Mem(mut m) => {
                // The address counts from the stack pointer behind the read.
                if m.base == Some(RSP) {
                    m.disp += 8;
                }
                self.put(mem(3, 1, T[0], RSP, 0).unwrap_or(0));
                let at = self.place(m);
                self.store(3, T[0], at);
                self.add(RSP, RSP, 8);
            }
        }
    }

    pub(super) fn group_five(&mut self, size: u8) {
        let i = self.line;
        match i.group() {
            op @ (0 | 1) => self.step(size, i.rm, op == 1),
            op @ (2 | 4) if size != 0 => {
                let mut to = self.value(3, i.rm, T[1]);
                if op == 2 {
                    if to == RSP {
                        self.put(mov_wide(T[1], RSP));
                        to = T[1];
                    }
                    self.touch();
                    self.constant(T[0], i.next());
                    self.put(push(T[0]));
                    return self.push(Item::CallReg(to, i.next()));
                }
                self.push(Item::GotoReg(to));
            }
            6 if size != 0 => {
                let v = self.value(3, i.rm, T[0]);
                self.push_value(v);
            }
            _ => self.undefined(),
        }
    }

    pub(super) fn group_fences(&mut self) {
        let i = self.line;
        match (i.rm, i.group()) {
            // `lfence`, `mfence`, `sfence`.
            (Rm::Reg(_), 5) if i.repeat == Prefix::None => self.put(DMB_LOAD),
            (Rm::Reg(_), 6) if i.repeat == Prefix::None => self.put(DMB),
            (Rm::Reg(_), 7) => self.put(DMB_STORE),
            // Work of the caches.
            (Rm::Mem(_), 7) => {}
            (Rm::Mem(_), 0..=3) => self.rare(),
            _ => self.undefined(),
        }
    }
}
