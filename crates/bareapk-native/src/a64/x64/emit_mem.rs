//! Translation of loads, stores and atomic operations.
//!
//! x86 keeps the order of loads and of stores, so a plain load is an acquire and a plain store a release. Only a store that
//! must come before later loads needs more. An instruction changes its base register last: when it faults, it can run again.

use std::mem::offset_of;

use super::super::cpu::Cpu;
use super::super::inst::*;
use super::asm::*;
use super::emit::{Emit, exclusive};
use super::emit_structs::Structures;

pub(super) fn exclusive_size() -> Rm {
    exclusive(offset_of!(Cpu, exclusive_size))
}

pub(super) fn thread_pointer() -> Rm {
    exclusive(offset_of!(Cpu, tpidr))
}

impl Emit<'_> {
    pub(super) fn memory(&mut self, i: &Inst) -> bool {
        match *i {
            Inst::LoadImm { size, op, rt, rn, imm, index } => {
                let at = self.address(rn, imm, index);
                self.access(size, op, rt, at);
                self.move_base(rn, imm, index);
            }
            Inst::LoadReg { size, op, rt, rn, rm, ext, amount } => {
                let at = self.indexed(rn, rm, ext, amount);
                self.access(size, op, rt, at);
            }
            Inst::LoadLit { size, signed, rt, offset } => {
                self.a.mov_guest(RAX, self.pc.wrapping_add(offset as i64 as u64));
                self.access(
                    size,
                    if signed { Access::LoadS64 } else { Access::Load },
                    rt,
                    Rm::Mem(RAX, None, 0),
                );
            }
            Inst::Pair { size, load, signed, rt, rt2, rn, imm, index } => {
                let at = self.address(rn, imm as i32, index);
                let Rm::Mem(base, x, d) = at else { return false };
                let second = Rm::Mem(base, x, d + (1 << size));
                let op = match (load, signed) {
                    (false, _) => Access::Store,
                    (_, true) => Access::LoadS64,
                    _ => Access::Load,
                };
                if load && rt == rn && rt != 31 {
                    // The first load would destroy the address of the second.
                    self.access(size, op, rt2, second);
                    self.access(size, op, rt, at);
                } else {
                    self.access(size, op, rt, at);
                    self.access(size, op, rt2, second);
                }
                self.move_base(rn, imm as i32, index);
            }
            Inst::FLoadImm { size, load, rt, rn, imm, index } => {
                let at = self.address(rn, imm, index);
                self.vaccess(size, load, rt, at);
                self.move_base(rn, imm, index);
            }
            Inst::FLoadReg { size, load, rt, rn, rm, ext, amount } => {
                let at = self.indexed(rn, rm, ext, amount);
                self.vaccess(size, load, rt, at);
            }
            Inst::FLoadLit { size, rt, offset } => {
                self.a.mov_guest(RAX, self.pc.wrapping_add(offset as i64 as u64));
                self.vaccess(size, true, rt, Rm::Mem(RAX, None, 0));
            }
            Inst::FPair { size, load, rt, rt2, rn, imm, index } => {
                let at = self.address(rn, imm as i32, index);
                let Rm::Mem(base, x, d) = at else { return false };
                self.vaccess(size, load, rt, at);
                self.vaccess(size, load, rt2, Rm::Mem(base, x, d + (1 << size)));
                self.move_base(rn, imm as i32, index);
            }
            Inst::LoadAcquire { size, rt, rn } => {
                let at = self.address(rn, 0, Index::Offset);
                self.access(size, Access::Load, rt, at);
            }
            Inst::StoreRelease { size, rt, rn } => {
                let at = self.address(rn, 0, Index::Offset);
                self.copy(true, rt, RCX);
                self.a.xchg(size, at, RCX);
            }
            Inst::LoadExclusive { size, pair, rt, rt2, rn, .. } => {
                if pair && size == 3 {
                    return false;
                }
                let base = self.value_sp(rn, RAX);
                let whole = size + pair as u8;
                self.load(whole, RCX, Rm::Mem(base, None, 0));
                self.a.store(3, exclusive(offset_of!(Cpu, exclusive_addr)), base);
                self.a.store_imm(2, exclusive_size(), 1 << whole);
                let value = exclusive(offset_of!(Cpu, exclusive_value));
                if pair {
                    // The interpreter keeps the halves apart, and so do we.
                    let high = exclusive(offset_of!(Cpu, exclusive_value) + 8);
                    self.a.mov(false, RDX, Rm::Reg(RCX));
                    self.a.store(3, value, RDX);
                    self.a.shift_imm(true, Sh::Shr, Rm::Reg(RCX), 32);
                    self.a.store(3, high, RCX);
                    self.put(rt, RDX);
                    self.put(rt2, RCX);
                } else {
                    self.a.store(3, value, RCX);
                    self.put(rt, RCX);
                }
            }
            Inst::StoreExclusive { size, pair, rs, rt, rt2, rn, .. } => {
                if pair && size == 3 {
                    return false;
                }
                let whole = size + pair as u8;
                let (fail, end) = (self.a.label(), self.a.label());
                let base = self.value_sp(rn, RDX);
                if base != RDX {
                    self.a.mov(true, RDX, Rm::Reg(base));
                }
                self.a.alu_imm(false, Alu::Cmp, exclusive_size(), 1 << whole);
                self.a.jcc(Cc::Ne, fail);
                self.a.alu(true, Alu::Cmp, RDX, exclusive(offset_of!(Cpu, exclusive_addr)));
                self.a.jcc(Cc::Ne, fail);
                let value = offset_of!(Cpu, exclusive_value);
                if pair {
                    // Both halves into one word: the old ones into RAX, the new ones into RCX.
                    self.copy(true, rt2, RCX);
                    self.a.shift_imm(true, Sh::Shl, Rm::Reg(RCX), 32);
                    self.copy(false, rt, RAX);
                    self.a.alu(true, Alu::Or, RCX, Rm::Reg(RAX));
                    self.a.mov(true, RAX, exclusive(value + 8));
                    self.a.shift_imm(true, Sh::Shl, Rm::Reg(RAX), 32);
                    self.a.alu(true, Alu::Or, RAX, exclusive(value));
                } else {
                    self.copy(true, rt, RCX);
                    self.a.mov(true, RAX, exclusive(value));
                }
                self.a.cmpxchg(whole, Rm::Mem(RDX, None, 0), RCX);
                self.a.mov_imm(RAX, 0);
                self.a.setcc(Cc::Ne, RAX);
                self.a.jmp(end);
                self.a.bind(fail);
                self.a.mov_imm(RAX, 1);
                self.a.bind(end);
                self.a.store_imm(2, exclusive_size(), 0);
                self.put(rs, RAX);
            }
            Inst::Atomic { op, size, rs, rt, rn, .. } => return self.atomic(op, size, rs, rt, rn),
            Inst::Cas { size, rs, rt, rn, .. } => {
                let base = self.value_sp(rn, RDX);
                self.copy(true, rs, RAX);
                let new = self.value(rt, RCX);
                self.a.cmpxchg(size, Rm::Mem(base, None, 0), new);
                self.clear_above(size);
                self.put(rs, RAX);
            }
            Inst::VLoadMulti { load, q, size: _, regs, elements: 1, rt, rn, post } => {
                let (kind, bytes) = if q { (4, 16) } else { (3, 8) };
                let base = self.value_sp(rn, RAX);
                for k in 0..regs {
                    self.vaccess(kind, load, (rt + k) & 31, Rm::Mem(base, None, k as i32 * bytes));
                }
                self.move_post(rn, post, regs as i32 * bytes);
            }
            Inst::VLoadMulti { load, q, size, regs, elements, rt, rn, post } => {
                let base = self.value_sp(rn, RAX);
                self.structures(Structures { q, size, rt, base }, load, elements);
                self.move_post(rn, post, regs as i32 * if q { 16 } else { 8 });
            }
            Inst::VLoadLane { load, replicate, q, size, elements, lane, rt, rn, post } => {
                let base = self.value_sp(rn, RAX);
                for k in 0..elements {
                    let (r, at) = ((rt + k) & 31, Rm::Mem(base, None, (k as i32) << size));
                    if replicate {
                        let d = self.vtarget(r, 0);
                        self.a.vi38([0x78, 0x79, 0x58, 0x59][size as usize], d, 0, at);
                        if !q {
                            self.a.vlow64(d, d);
                        }
                        self.vput(r, d);
                        continue;
                    }
                    let v = self.vvalue(r, 0);
                    if load {
                        self.insert(size, 0, v, at, lane);
                        self.vput(r, 0);
                    } else {
                        self.extract(size, at, v, lane);
                    }
                }
                self.move_post(rn, post, (elements as i32) << size);
            }
            Inst::Cache { op: Cache::Zva, rt } => {
                self.copy(true, rt, RAX);
                self.a.alu_imm(true, Alu::And, Rm::Reg(RAX), -64);
                self.a.vzero(0);
                for k in 0..4 {
                    self.a.vstore(4, Rm::Mem(RAX, None, 16 * k), 0);
                }
            }
            _ => return false,
        }
        true
    }

    /// The address of an access. What is not in a host register is loaded into RAX and RCX.
    fn address(&mut self, rn: u8, imm: i32, index: Index) -> Rm {
        if let Some((_, base, more)) = self.sum.filter(|s| s.0 == rn) {
            let base = self.value_sp(base, RAX);
            return Rm::Mem(base, Some((self.value_sp(more, RCX), 0)), imm);
        }
        let base = self.value_sp(rn, RAX);
        Rm::Mem(base, None, if index == Index::Post { 0 } else { imm })
    }

    fn move_base(&mut self, rn: u8, imm: i32, index: Index) {
        if index != Index::Offset {
            let d = self.target_of(rn, RAX);
            let n = self.value_sp(rn, RAX);
            self.a.lea(true, d, Rm::Mem(n, None, imm));
            self.put_sp(rn, d);
        }
    }

    fn move_post(&mut self, rn: u8, post: Option<u8>, bytes: i32) {
        match post {
            None => {}
            Some(31) => self.move_base(rn, bytes, Index::Post),
            Some(rm) => {
                let d = self.target_of(rn, RAX);
                let n = self.value_sp(rn, RAX);
                let m = self.value(rm, RCX);
                self.a.lea(true, d, Rm::Mem(n, Some((m, 0)), 0));
                self.put_sp(rn, d);
            }
        }
    }

    fn indexed(&mut self, rn: u8, rm: u8, ext: Extend, amount: u8) -> Rm {
        let base = self.value_sp(rn, RAX);
        if rm == 31 {
            return Rm::Mem(base, None, 0);
        }
        let whole = matches!(ext, Extend::Uxtx | Extend::Sxtx);
        let index = match self.place(rm) {
            Rm::Reg(h) if whole && amount <= 3 => h,
            _ => {
                self.extended(rm, ext, RCX);
                RCX
            }
        };
        if amount > 3 {
            // RCX has a copy that can be changed.
            self.a.shift_imm(true, Sh::Shl, Rm::Reg(RCX), amount);
            return Rm::Mem(base, Some((RCX, 0)), 0);
        }
        Rm::Mem(base, Some((index, amount)), 0)
    }

    /// Loads with zeros above.
    fn load(&mut self, size: u8, to: u8, from: Rm) {
        match size {
            0 | 1 => self.a.movzx(size, to, from),
            _ => self.a.mov(size == 3, to, from),
        }
    }

    /// Moves between a general register and memory. The address may use RAX and RCX.
    fn access(&mut self, size: u8, op: Access, rt: u8, at: Rm) {
        if op == Access::Store {
            if rt == 31 {
                self.a.store_imm(size, at, 0);
            } else {
                let v = self.value(rt, RDX);
                self.a.store(size, at, v);
            }
            return;
        }
        let d = if rt == 31 { RDX } else { self.target_of(rt, RDX) };
        match op {
            Access::LoadS64 if size < 3 => self.a.movsx(true, size, d, at),
            Access::LoadS32 => self.a.movsx(false, size, d, at),
            _ => self.load(size, d, at),
        }
        self.put(rt, d);
    }

    fn vaccess(&mut self, size: u8, load: bool, rt: u8, at: Rm) {
        if !load {
            let v = self.vvalue(rt, 0);
            match size {
                0 | 1 => self.extract(size, at, v, 0),
                _ => self.a.vstore(size, at, v),
            }
            return;
        }
        let d = self.vtarget(rt, 0);
        match size {
            0 | 1 => {
                self.a.movzx(size, RDX, at);
                self.a.vmov_from(false, d, Rm::Reg(RDX));
            }
            _ => self.a.vload(size, d, at),
        }
        self.vput(rt, d);
    }

    /// Puts a value from a register or memory into a lane.
    pub(super) fn insert(&mut self, size: u8, to: u8, old: u8, from: Rm, lane: u8) {
        match size {
            0 => self.a.vi3a(0x20, to, old, from, lane),
            1 => {
                self.a.vex(Pp::P66, 1, false, false, 0xc4, to, old, from, 1);
                self.a.code.push(lane);
            }
            _ => {
                self.a.vex(Pp::P66, 3, size == 3, false, 0x22, to, old, from, 1);
                self.a.code.push(lane);
            }
        }
    }

    /// Moves a lane to a general register or memory.
    pub(super) fn extract(&mut self, size: u8, to: Rm, from: u8, lane: u8) {
        let op = [0x14, 0x15, 0x16, 0x16][size as usize];
        self.a.vex(Pp::P66, 3, size == 3, false, op, from, 0, to, 1);
        self.a.code.push(lane);
    }

    /// Clears what an atomic operation of less than 4 bytes has left in RAX above its result.
    fn clear_above(&mut self, size: u8) {
        match size {
            0 | 1 => self.a.movzx(size, RAX, Rm::Reg(RAX)),
            2 => self.a.mov(false, RAX, Rm::Reg(RAX)),
            _ => {}
        }
    }

    fn atomic(&mut self, op: Atomic, size: u8, rs: u8, rt: u8, rn: u8) -> bool {
        match op {
            Atomic::Add => {
                let base = self.value_sp(rn, RDX);
                self.copy(true, rs, RAX);
                self.a.xadd(size, Rm::Mem(base, None, 0), RAX);
            }
            Atomic::Swp => {
                let base = self.value_sp(rn, RDX);
                self.copy(true, rs, RAX);
                self.a.xchg(size, Rm::Mem(base, None, 0), RAX);
            }
            Atomic::Clr | Atomic::Set | Atomic::Eor => {
                let base = self.value_sp(rn, RDX);
                let at = Rm::Mem(base, None, 0);
                self.load(size, RAX, at);
                let again = self.a.label();
                self.a.bind(again);
                self.copy(true, rs, RCX);
                if op == Atomic::Clr {
                    self.a.not(true, Rm::Reg(RCX));
                }
                let alu = match op {
                    Atomic::Clr => Alu::And,
                    Atomic::Set => Alu::Or,
                    _ => Alu::Xor,
                };
                self.a.alu(true, alu, RCX, Rm::Reg(RAX));
                self.a.cmpxchg(size, at, RCX);
                self.a.jcc(Cc::Ne, again);
            }
            _ => return false,
        }
        self.clear_above(size);
        self.put(rt, RAX);
        true
    }
}
