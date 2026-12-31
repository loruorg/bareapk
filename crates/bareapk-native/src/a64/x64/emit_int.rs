//! Translation of integer instructions and jumps.

use super::super::inst::*;
use super::asm::*;
use super::emit::{Emit, Kind, Test};
use crate::abi::Abi;

fn shift_op(s: Shift) -> Sh {
    match s {
        Shift::Lsl => Sh::Shl,
        Shift::Lsr => Sh::Shr,
        Shift::Asr => Sh::Sar,
        Shift::Ror => Sh::Ror,
    }
}

impl Emit<'_> {
    pub(super) fn integer(&mut self, i: &Inst) -> bool {
        match *i {
            Inst::AddImm { sf, sub, flags, rd, rn, imm } => self.add_imm(sf, sub, flags, rd, rn, imm),
            Inst::AddReg { sf, sub, flags, rd, rn, rm, shift, amount } => {
                let kind = if sub { Kind::Sub } else { Kind::Add };
                if flags {
                    if amount == 0 && rm != 31 {
                        if rd == 31 && sub && rn != 31 {
                            let n = self.value(rn, RAX);
                            self.a.alu(sf, Alu::Cmp, n, self.place(rm));
                        } else {
                            self.apply(sf, if sub { Alu::Sub } else { Alu::Add }, rd, rn, self.place(rm));
                        }
                    } else {
                        self.shifted(sf, rm, shift, amount, RCX);
                        self.apply(sf, if sub { Alu::Sub } else { Alu::Add }, rd, rn, Rm::Reg(RCX));
                    }
                    self.set_flags(kind);
                } else if rd != 31 {
                    self.add_reg(sf, sub, rd, rn, rm, shift, amount);
                }
            }
            Inst::AddExt { sf, sub, flags, rd, rn, rm, ext, amount } => {
                self.extended(rm, ext, RCX);
                if !sub && !flags && amount <= 3 {
                    let n = self.value_sp(rn, RAX);
                    let d = self.target_of(rd, RAX);
                    self.a.lea(sf, d, Rm::Mem(n, Some((RCX, amount)), 0));
                    self.put_sp(rd, d);
                    return true;
                }
                self.a.shift_imm(true, Sh::Shl, Rm::Reg(RCX), amount);
                self.a.mov(sf, RAX, self.place(rn));
                self.a.alu(sf, if sub { Alu::Sub } else { Alu::Add }, RAX, Rm::Reg(RCX));
                if flags {
                    self.put(rd, RAX);
                    self.set_flags(if sub { Kind::Sub } else { Kind::Add });
                } else {
                    self.put_sp(rd, RAX);
                }
            }
            Inst::AddCarry { sf, sub, flags, rd, rn, rm } => {
                // The moves do not change the carry.
                self.want_carry(!sub);
                self.copy(sf, rn, RAX);
                let m = self.value(rm, RCX);
                self.a.alu(sf, if sub { Alu::Sbb } else { Alu::Adc }, RAX, Rm::Reg(m));
                self.put(rd, RAX);
                if flags {
                    self.set_flags(if sub { Kind::Sub } else { Kind::Add });
                }
            }
            Inst::LogicImm { sf, op, rd, rn, imm } => {
                let alu = match op {
                    Logic::And | Logic::Ands => Alu::And,
                    Logic::Orr => Alu::Or,
                    Logic::Eor => Alu::Xor,
                };
                if op == Logic::Orr && rn == 31 {
                    let d = self.target_of(rd, RAX);
                    self.a.mov_imm(d, imm);
                    self.put_sp(rd, d);
                    return true;
                }
                let small = if sf { i32::try_from(imm as i64).ok() } else { Some(imm as u32 as i32) };
                if op == Logic::Ands && rd == 31 && rn != 31 && small.is_some() {
                    self.a.test_imm(sf, self.place(rn), small.unwrap_or(0));
                    self.set_flags(Kind::Add);
                    return true;
                }
                // Here, 31 is the stack pointer, except with flags.
                let d = if op == Logic::Ands && rd == 31 { RAX } else { self.target_of(rd, RAX) };
                if self.place(rn) != Rm::Reg(d) || rn == 31 {
                    self.copy(sf, rn, d);
                }
                match small {
                    Some(v) => self.a.alu_imm(sf, alu, Rm::Reg(d), v),
                    // The upper half becomes zero by itself.
                    None if op == Logic::And && imm >> 32 == 0 => {
                        self.a.alu_imm(false, alu, Rm::Reg(d), imm as u32 as i32);
                    }
                    None => {
                        self.a.mov_imm(RCX, imm);
                        self.a.alu(sf, alu, d, Rm::Reg(RCX));
                    }
                }
                if op == Logic::Ands {
                    self.put(rd, d);
                    self.set_flags(Kind::Add);
                } else {
                    self.put_sp(rd, d);
                }
            }
            Inst::LogicReg { sf, op, invert, rd, rn, rm, shift, amount } => {
                self.logic(sf, op, invert, rd, rn, rm, shift, amount);
            }
            Inst::MoveWide { sf, op, rd, imm, shift } => {
                if rd == 31 {
                    return true;
                }
                let v = (imm as u64) << shift;
                match op {
                    MoveWide::Movz | MoveWide::Movn => {
                        let v = if op == MoveWide::Movn { !v } else { v };
                        let d = self.target_of(rd, RAX);
                        self.a.mov_imm(d, if sf { v } else { v as u32 as u64 });
                        self.put(rd, d);
                    }
                    MoveWide::Movk => {
                        self.copy(sf, rd, RAX);
                        let mask = !(0xffffu64 << shift);
                        if shift == 0 {
                            // `movk` of the lowest part.
                            self.a.alu_imm(sf, Alu::And, Rm::Reg(RAX), 0xffff_0000u32 as i32);
                            self.a.alu_imm(sf, Alu::Or, Rm::Reg(RAX), imm as i32);
                        } else if shift == 16 && !sf {
                            self.a.alu_imm(false, Alu::And, Rm::Reg(RAX), 0xffff);
                            self.a.alu_imm(false, Alu::Or, Rm::Reg(RAX), ((imm as u32) << 16) as i32);
                        } else {
                            self.a.mov_imm(RCX, mask);
                            self.a.alu(true, Alu::And, RAX, Rm::Reg(RCX));
                            self.a.mov_imm(RCX, v);
                            self.a.alu(true, Alu::Or, RAX, Rm::Reg(RCX));
                        }
                        self.put(rd, RAX);
                    }
                }
            }
            Inst::Adr { page, rd, offset } => {
                if rd != 31 {
                    let base = if page { self.pc & !0xfff } else { self.pc };
                    let d = self.target_of(rd, RAX);
                    let v = base.wrapping_add(offset as u64);
                    // The upper half of the program counter is no part of an address of 32 bits.
                    let is_small = self.runtime.options.guest == Abi::Arm32;
                    self.a.mov_guest(d, if is_small { v as u32 as u64 } else { v });
                    self.put(rd, d);
                }
            }
            Inst::Bitfield { sf, op, rd, rn, immr, imms } => self.bitfield(sf, op, rd, rn, immr, imms),
            Inst::Extract { sf, rd, rn, rm, lsb } => {
                if rn == rm {
                    let m = self.value(rm, RAX);
                    self.a.rorx(sf, RAX, Rm::Reg(m), lsb);
                } else {
                    self.copy(sf, rm, RAX);
                    let n = self.value(rn, RCX);
                    if lsb != 0 {
                        self.a.shrd(sf, Rm::Reg(RAX), n, lsb);
                    } else if !sf {
                        self.a.mov(false, RAX, Rm::Reg(RAX));
                    }
                }
                self.put(rd, RAX);
            }
            Inst::Select { sf, op, rd, rn, rm, cond } => self.select(sf, op, rd, rn, rm, cond),
            Inst::CondCompare { sf, sub, imm, rn, rm, nzcv, cond } => {
                let kind = if sub { Kind::Sub } else { Kind::Add };
                let (skip, end) = (self.a.label(), self.a.label());
                let always = cond >= 14;
                if !always {
                    let t = self.test(cond ^ 1);
                    self.jump_if(t, skip);
                }
                self.copy(sf, rn, RAX);
                let alu = if sub { Alu::Cmp } else { Alu::Add };
                if imm {
                    self.a.alu_imm(sf, alu, Rm::Reg(RAX), rm as i32);
                } else {
                    let m = self.value(rm, RCX);
                    self.a.alu(sf, alu, RAX, Rm::Reg(m));
                }
                if !always {
                    self.a.jmp(end);
                    self.a.bind(skip);
                    // N, Z, C and V as the flags after an instruction of the same kind.
                    let bit = |k: u8| (nzcv >> k & 1) as u64;
                    let carry = if sub { bit(1) ^ 1 } else { bit(1) };
                    let word = bit(3) << 15 | bit(2) << 14 | carry << 8 | bit(0);
                    self.a.mov_imm(RAX, word);
                    self.a.add_al(0x7f);
                    self.a.sahf();
                    self.a.bind(end);
                }
                self.set_flags(kind);
            }
            Inst::Data1 { sf, op, rd, rn } => self.data1(sf, op, rd, rn),
            Inst::Data2 { sf, op, rd, rn, rm } => return self.data2(sf, op, rd, rn, rm),
            Inst::Data3 { sf, op, rd, rn, rm, ra } => self.data3(sf, op, rd, rn, rm, ra),

            Inst::B { .. } => match (self.back(), self.jump()) {
                (Some(back), _) => {
                    let l = self.goal();
                    self.a.mov_guest(RCX, back);
                    self.call(l, RCX, back);
                }
                (None, Some(to)) => self.go_to(to),
                (None, None) => self.leave_to_interpreter(),
            },
            Inst::Bl { .. } => {
                let r = self.link_register();
                let l = self.goal();
                self.call(l, r, self.pc + 4);
            }
            Inst::BCond { cond, .. } => {
                let t = self.test(cond);
                let l = self.goal();
                self.jump_if(t, l);
            }
            Inst::Cbz { sf, nonzero, rt, .. } => {
                let l = self.goal();
                if rt == 31 {
                    if !nonzero {
                        self.a.jmp(l);
                    }
                    return true;
                }
                match self.place(rt) {
                    Rm::Reg(h) => self.a.test(sf, Rm::Reg(h), h),
                    m => self.a.alu_imm(sf, Alu::Cmp, m, 0),
                }
                self.a.jcc(if nonzero { Cc::Ne } else { Cc::E }, l);
            }
            Inst::Tbz { nonzero, rt, bit, .. } => {
                let l = self.goal();
                if rt == 31 {
                    if !nonzero {
                        self.a.jmp(l);
                    }
                    return true;
                }
                let place = self.place(rt);
                if bit < 31 {
                    self.a.test_imm(false, place, 1 << bit);
                    self.a.jcc(if nonzero { Cc::Ne } else { Cc::E }, l);
                } else {
                    self.a.bt_imm(true, place, bit);
                    self.a.jcc(if nonzero { Cc::B } else { Cc::Ae }, l);
                }
            }
            Inst::Br { rn } => {
                self.copy(true, rn, RAX);
                match self.back() {
                    Some(back) => self.call_rax(back),
                    None => self.jump_rax(),
                }
            }
            Inst::Ret { rn } => {
                self.hand_over_flags();
                self.copy(true, rn, RAX);
                self.return_to_rax();
            }
            Inst::Blr { rn } => {
                self.copy(true, rn, RAX);
                self.link_register();
                self.call_rax(self.pc + 4);
            }
            Inst::Svc { .. } | Inst::Brk { .. } | Inst::Hlt { .. } | Inst::Undefined => {
                self.leave_to_interpreter()
            }
            Inst::Cache { op: Cache::Instructions, .. } => self.leave_to_interpreter(),
            Inst::Cache { op: Cache::Data, .. } | Inst::Nop => {}
            Inst::Yield => self.a.pause(),
            Inst::Cfinv => self.turn_carry(),
            Inst::Clrex => {
                self.a.store_imm(2, super::emit_mem::exclusive_size(), 0);
            }
            Inst::Barrier(b) => match b {
                // x86 keeps loads in order, and stores.
                Barrier::DmbLoad | Barrier::DmbStore | Barrier::Isb => {}
                Barrier::Dmb | Barrier::Dsb => {
                    self.a.lock();
                    self.a.alu_imm(false, Alu::Or, Rm::Mem(RSP, None, 0), 0);
                }
            },
            Inst::Mrs { rt, reg: sysreg::TPIDR_EL0 } => {
                let d = if rt == 31 { RAX } else { self.target_of(rt, RAX) };
                self.a.mov(true, d, super::emit_mem::thread_pointer());
                self.put(rt, d);
            }
            Inst::Mrs {
                reg: sysreg::CNTVCT_EL0 | sysreg::CNTFRQ_EL0 | sysreg::CTR_EL0 | sysreg::DCZID_EL0,
                ..
            } => {
                return false;
            }
            Inst::Mrs { rt, reg: sysreg::NZCV } => self.read_flags(rt),
            Inst::Msr { rt, reg: sysreg::NZCV } => self.write_flags(rt),
            // The control and flag registers of the vector unit are not in memory now.
            Inst::Mrs { .. } | Inst::Msr { .. } => self.leave_to_interpreter(),
            _ => return false,
        }
        true
    }

    /// Writes the address behind a call to register 30, without a change of RAX. Returns the register of the host with it.
    fn link_register(&mut self) -> u8 {
        let d = self.target_of(30, RCX);
        self.a.mov_guest(d, self.pc + 4);
        self.put(30, d);
        d
    }

    fn add_imm(&mut self, sf: bool, sub: bool, flags: bool, rd: u8, rn: u8, imm: u32) {
        let v = imm as i32;
        if !flags {
            // `lea` leaves the flags alone.
            let d = self.target_of(rd, RAX);
            if v == 0 {
                self.a.mov(sf, d, self.place(rn));
            } else {
                let n = self.value_sp(rn, RAX);
                self.a.lea(sf, d, Rm::Mem(n, None, if sub { -v } else { v }));
            }
            self.put_sp(rd, d);
            return;
        }
        if rd == 31 && sub {
            match self.place(rn) {
                Rm::Reg(h) if v == 0 => self.a.test(sf, Rm::Reg(h), h),
                place => self.a.alu_imm(sf, Alu::Cmp, place, v),
            }
            // A test against zero has no borrow, as the subtraction of zero.
        } else {
            let d = if rd == 31 { RAX } else { self.target_of(rd, RAX) };
            let from = self.place(rn);
            if from != Rm::Reg(d) {
                self.a.mov(sf, d, from);
            }
            self.a.alu_imm(sf, if sub { Alu::Sub } else { Alu::Add }, Rm::Reg(d), v);
            self.put(rd, d);
        }
        self.set_flags(if sub { Kind::Sub } else { Kind::Add });
    }

    /// `rd = rn op m`, in the place of `rd` when that is possible. 31 is zero, or nothing for `rd`.
    fn apply(&mut self, sf: bool, op: Alu, rd: u8, rn: u8, m: Rm) {
        let d = if rd == 31 { RAX } else { self.target_of(rd, RAX) };
        let n = if rn == 31 { None } else { Some(self.place(rn)) };
        if n == Some(Rm::Reg(d)) {
            return self.a.alu(sf, op, d, m);
        }
        if m == Rm::Reg(d) {
            // The second operand is the target.
            let free = if let (Some(n), true) = (n, matches!(op, Alu::Add | Alu::And | Alu::Or | Alu::Xor)) {
                self.a.alu(sf, op, d, n);
                d
            } else {
                let free = if d == RAX { RCX } else { RAX };
                self.copy(sf, rn, free);
                self.a.alu(sf, op, free, m);
                free
            };
            return self.put(rd, free);
        }
        self.copy(sf, rn, d);
        self.a.alu(sf, op, d, m);
        self.put(rd, d);
    }

    /// Puts a shifted register into `to`.
    fn shifted(&mut self, sf: bool, r: u8, shift: Shift, amount: u8, to: u8) {
        self.copy(sf, r, to);
        self.a.shift_imm(sf, shift_op(shift), Rm::Reg(to), amount);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_reg(&mut self, sf: bool, sub: bool, rd: u8, rn: u8, rm: u8, shift: Shift, amount: u8) {
        let d = self.target_of(rd, RAX);
        if !sub && shift == Shift::Lsl && amount <= 3 {
            let n = self.value(rn, RAX);
            let m = self.value(rm, RCX);
            self.a.lea(sf, d, Rm::Mem(n, Some((m, amount)), 0));
            self.put(rd, d);
            return;
        }
        if rn == 31 {
            self.shifted(sf, rm, shift, amount, RAX);
            if sub {
                self.a.neg(sf, Rm::Reg(RAX));
            }
            self.put(rd, RAX);
            return;
        }
        let op = if sub { Alu::Sub } else { Alu::Add };
        if amount == 0 && rm != 31 {
            return self.apply(sf, op, rd, rn, self.place(rm));
        }
        self.shifted(sf, rm, shift, amount, RCX);
        self.apply(sf, op, rd, rn, Rm::Reg(RCX));
    }

    /// Puts an extended register into `to`.
    pub(super) fn extended(&mut self, r: u8, ext: Extend, to: u8) {
        if r == 31 {
            self.a.mov_imm(to, 0);
            return;
        }
        let from = self.place(r);
        match ext {
            Extend::Uxtb => self.a.movzx(0, to, from),
            Extend::Uxth => self.a.movzx(1, to, from),
            Extend::Uxtw => self.a.mov(false, to, from),
            Extend::Uxtx | Extend::Sxtx => self.a.mov(true, to, from),
            Extend::Sxtb => self.a.movsx(true, 0, to, from),
            Extend::Sxth => self.a.movsx(true, 1, to, from),
            Extend::Sxtw => self.a.movsx(true, 2, to, from),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn logic(&mut self, sf: bool, op: Logic, invert: bool, rd: u8, rn: u8, rm: u8, shift: Shift, amount: u8) {
        let alu = match op {
            Logic::And | Logic::Ands => Alu::And,
            Logic::Orr => Alu::Or,
            Logic::Eor => Alu::Xor,
        };
        if op == Logic::Orr && rn == 31 && amount == 0 {
            // `MOV` and `MVN`.
            if rd == 31 {
                return;
            }
            let d = self.target_of(rd, RAX);
            self.copy(sf, rm, d);
            if invert {
                self.a.not(sf, Rm::Reg(d));
            }
            self.put(rd, d);
            return;
        }
        if op == Logic::Ands && rd == 31 && !invert && amount == 0 && rn != 31 && rm != 31 {
            let m = self.value(rm, RAX);
            self.a.test(sf, self.place(rn), m);
            self.set_flags(Kind::Add);
            return;
        }
        if !invert && amount == 0 && rm != 31 {
            self.apply(sf, alu, rd, rn, self.place(rm));
        } else if alu == Alu::And && invert && !self.a.old {
            let m = if amount == 0 {
                self.value(rm, RCX)
            } else {
                self.shifted(sf, rm, shift, amount, RCX);
                RCX
            };
            let d = if rd == 31 { RAX } else { self.target_of(rd, RAX) };
            // The flags are those of a test of the result.
            let n = self.value(rn, RAX);
            self.a.andn(sf, d, m, Rm::Reg(n));
            self.put(rd, d);
        } else {
            self.shifted(sf, rm, shift, amount, RCX);
            if invert {
                self.a.not(sf, Rm::Reg(RCX));
            }
            self.apply(sf, alu, rd, rn, Rm::Reg(RCX));
        }
        if op == Logic::Ands {
            self.set_flags(Kind::Add);
        }
    }

    fn bitfield(&mut self, sf: bool, op: Bitfield, rd: u8, rn: u8, immr: u8, imms: u8) {
        if rd == 31 {
            return;
        }
        let width: u8 = if sf { 64 } else { 32 };
        // The field in the source, where it goes, and its length.
        let (from, to, len) =
            if imms >= immr { (immr, 0, imms - immr + 1) } else { (0, width - immr, imms + 1) };
        if op == Bitfield::Bfm {
            // The field, then the old bits around it.
            self.copy(true, rn, RCX);
            self.a.shift_imm(true, Sh::Shr, Rm::Reg(RCX), from);
            let ones = if len == 64 { u64::MAX } else { (1 << len) - 1 };
            self.a.mov_imm(RAX, ones);
            self.a.alu(true, Alu::And, RCX, Rm::Reg(RAX));
            self.a.shift_imm(true, Sh::Shl, Rm::Reg(RCX), to);
            self.a.mov_imm(RAX, !(ones << to));
            self.a.alu(true, Alu::And, RAX, self.place(rd));
            self.a.alu(sf, Alu::Or, RAX, Rm::Reg(RCX));
            self.put(rd, RAX);
            return;
        }
        let d = self.target_of(rd, RAX);
        if rn == 31 {
            self.a.mov_imm(d, 0);
            self.put(rd, d);
            return;
        }
        let source = self.place(rn);
        let signed = op == Bitfield::Sbfm;
        match (from, to, len) {
            (0, 0, 8) if signed => self.a.movsx(sf, 0, d, source),
            (0, 0, 16) if signed => self.a.movsx(sf, 1, d, source),
            (0, 0, 32) if signed => self.a.movsx(sf, 2, d, source),
            (0, 0, 8) => self.a.movzx(0, d, source),
            (0, 0, 16) => self.a.movzx(1, d, source),
            (0, 0, 32) => self.a.mov(false, d, source),
            // A shift to the left keeps all lower bits, and one to the right all upper ones.
            (0, _, _) if to + len == width => {
                self.begin(sf, d, source);
                self.a.shift_imm(sf, Sh::Shl, Rm::Reg(d), to);
            }
            (_, 0, _) if from + len == width => {
                self.begin(sf, d, source);
                self.a.shift_imm(sf, if signed { Sh::Sar } else { Sh::Shr }, Rm::Reg(d), from);
            }
            (0, _, 8 | 16 | 32) => {
                // An index with its sign or without, times the size of an element.
                match (signed, len) {
                    (true, _) => self.a.movsx(sf, len.trailing_zeros() as u8 - 3, d, source),
                    (false, 32) => self.a.mov(false, d, source),
                    (false, _) => self.a.movzx(len.trailing_zeros() as u8 - 3, d, source),
                }
                self.a.shift_imm(sf, Sh::Shl, Rm::Reg(d), to);
            }
            _ => {
                // To the top, and back down to its place.
                self.begin(sf, d, source);
                self.a.shift_imm(sf, Sh::Shl, Rm::Reg(d), width - from - len);
                self.a.shift_imm(sf, if signed { Sh::Sar } else { Sh::Shr }, Rm::Reg(d), width - len);
                self.a.shift_imm(sf, Sh::Shl, Rm::Reg(d), to);
            }
        }
        if !sf {
            // `movsx` to 32 bits and all others clear the upper half already.
        }
        self.put(rd, d);
    }

    /// Copies an operand to the place of the result, before an operation that clears the upper half itself.
    fn begin(&mut self, sf: bool, d: u8, from: Rm) {
        if from != Rm::Reg(d) {
            self.a.mov(sf, d, from);
        }
    }

    fn select(&mut self, sf: bool, op: Select, rd: u8, rn: u8, rm: u8, cond: u8) {
        if rd == 31 {
            return;
        }
        let t = self.test(cond);
        if op == Select::Csinc && rn == 31 && rm == 31 {
            // `CSET` of the opposite condition.
            let d = if matches!(t, Test::One(_)) { self.target_of(rd, RAX) } else { RAX };
            self.a.mov_imm(d, 0);
            match t {
                Test::One(c) => self.a.setcc(c.not(), d),
                Test::Always => {}
                Test::And(c) => {
                    self.a.mov_imm(RCX, 1);
                    self.a.setcc(c.not(), RAX);
                    self.a.cmov(false, Cc::P, RAX, Rm::Reg(RCX));
                }
                Test::Or(c) => {
                    self.a.mov_imm(RCX, 0);
                    self.a.setcc(c.not(), RAX);
                    self.a.cmov(false, Cc::P, RAX, Rm::Reg(RCX));
                }
            }
            self.put(rd, d);
            return;
        }
        // The value for "no". None of these instructions changes a flag.
        if let Test::One(c) = t {
            let d = self.target_of(rd, RAX);
            if op == Select::Csel && rm != 31 && self.place(rn) == Rm::Reg(d) && rn != 31 {
                // The value for "yes" is there already.
                self.a.cmov(sf, c.not(), d, self.place(rm));
                return;
            }
            let n = self.value(rn, RCX);
            if n != d {
                self.copy(sf, rm, d);
                self.change(sf, op, d);
                self.a.cmov(sf, c, d, Rm::Reg(n));
                return self.put(rd, d);
            }
        }
        self.copy(sf, rm, RAX);
        self.change(sf, op, RAX);
        let n = self.value(rn, RCX);
        match t {
            Test::Always => self.a.mov(sf, RAX, Rm::Reg(n)),
            Test::One(c) => self.a.cmov(sf, c, RAX, Rm::Reg(n)),
            Test::Or(c) => {
                self.a.cmov(sf, c, RAX, Rm::Reg(n));
                self.a.cmov(sf, Cc::P, RAX, Rm::Reg(n));
            }
            Test::And(c) => {
                self.a.mov(sf, RDX, Rm::Reg(RAX));
                self.a.cmov(sf, c, RAX, Rm::Reg(n));
                self.a.cmov(sf, Cc::P, RAX, Rm::Reg(RDX));
            }
        }
        self.put(rd, RAX);
    }

    /// What an instruction that selects does to its second operand.
    fn change(&mut self, sf: bool, op: Select, r: u8) {
        if matches!(op, Select::Csinv | Select::Csneg) {
            self.a.not(sf, Rm::Reg(r));
        }
        if matches!(op, Select::Csinc | Select::Csneg) {
            self.a.lea(sf, r, Rm::Mem(r, None, 1));
        }
    }

    /// Swaps bits in groups: `(x >> by & mask) | (x & mask) << by`.
    fn swap_bits(&mut self, w: bool, by: u8, mask: u64) {
        self.a.mov(w, RCX, Rm::Reg(RAX));
        self.a.shift_imm(w, Sh::Shr, Rm::Reg(RCX), by);
        self.a.mov_imm(RDX, if w { mask } else { mask as u32 as u64 });
        self.a.alu(w, Alu::And, RCX, Rm::Reg(RDX));
        self.a.alu(w, Alu::And, RAX, Rm::Reg(RDX));
        self.a.shift_imm(w, Sh::Shl, Rm::Reg(RAX), by);
        self.a.alu(w, Alu::Or, RAX, Rm::Reg(RCX));
    }

    fn data1(&mut self, sf: bool, op: Data1, rd: u8, rn: u8) {
        self.copy(sf, rn, RAX);
        match op {
            Data1::Rbit => {
                self.a.bswap(sf, RAX);
                self.swap_bits(sf, 4, 0x0f0f_0f0f_0f0f_0f0f);
                self.swap_bits(sf, 2, 0x3333_3333_3333_3333);
                self.swap_bits(sf, 1, 0x5555_5555_5555_5555);
            }
            Data1::Rev16 => self.swap_bits(sf, 8, 0x00ff_00ff_00ff_00ff),
            Data1::Rev32 if sf => {
                self.a.bswap(true, RAX);
                self.a.rorx(true, RAX, Rm::Reg(RAX), 32);
            }
            Data1::Rev32 | Data1::Rev64 => self.a.bswap(sf, RAX),
            Data1::Clz => self.a.lzcnt(sf, RAX, Rm::Reg(RAX)),
            Data1::Cls => {
                self.a.lea(sf, RCX, Rm::Mem(RAX, Some((RAX, 0)), 0));
                self.a.alu(sf, Alu::Xor, RAX, Rm::Reg(RCX));
                self.a.alu_imm(sf, Alu::Or, Rm::Reg(RAX), 1);
                self.a.lzcnt(sf, RAX, Rm::Reg(RAX));
            }
        }
        self.put(rd, RAX);
    }

    fn data2(&mut self, sf: bool, op: Data2, rd: u8, rn: u8, rm: u8) -> bool {
        match op {
            Data2::Lslv | Data2::Lsrv | Data2::Asrv => {
                let n = self.value(rn, RAX);
                let m = self.value(rm, RCX);
                let kind = match op {
                    Data2::Lslv => Sh::Shl,
                    Data2::Lsrv => Sh::Shr,
                    _ => Sh::Sar,
                };
                // On older processors, the target gets its value before the distance is read.
                let d = if self.a.old || rd == 31 { RAX } else { self.target_of(rd, RAX) };
                self.a.shiftx(sf, kind, d, Rm::Reg(n), m);
                self.put(rd, d);
                return true;
            }
            Data2::Rorv => {
                self.copy(sf, rn, RAX);
                self.copy(true, rm, RCX);
                self.a.shift_cl(sf, Sh::Ror, Rm::Reg(RAX));
            }
            Data2::Udiv | Data2::Sdiv => {
                let signed = op == Data2::Sdiv;
                self.copy(sf, rm, RCX);
                self.copy(sf, rn, RAX);
                let (zero, end) = (self.a.label(), self.a.label());
                self.a.test(sf, Rm::Reg(RCX), RCX);
                self.a.jcc(Cc::E, zero);
                if signed {
                    // The smallest number divided by -1 is a fault on x86.
                    let normal = self.a.label();
                    self.a.alu_imm(sf, Alu::Cmp, Rm::Reg(RCX), -1);
                    self.a.jcc(Cc::Ne, normal);
                    self.a.neg(sf, Rm::Reg(RAX));
                    self.a.jmp(end);
                    self.a.bind(normal);
                    self.a.cqo(sf);
                } else {
                    self.a.mov_imm(RDX, 0);
                }
                if sf && !signed {
                    // Numbers of 32 bits are common, and their division is much faster.
                    let long = self.a.label();
                    self.a.mov(true, RDX, Rm::Reg(RAX));
                    self.a.alu(true, Alu::Or, RDX, Rm::Reg(RCX));
                    self.a.shift_imm(true, Sh::Shr, Rm::Reg(RDX), 32);
                    self.a.mov_imm(RDX, 0);
                    self.a.jcc(Cc::Ne, long);
                    self.a.div(false, false, Rm::Reg(RCX));
                    self.a.jmp(end);
                    self.a.bind(long);
                }
                self.a.div(sf, signed, Rm::Reg(RCX));
                self.a.jmp(end);
                self.a.bind(zero);
                self.a.mov_imm(RAX, 0);
                self.a.bind(end);
            }
            Data2::Crc32 { size, castagnoli: true } => {
                self.copy(false, rn, RAX);
                let m = self.value(rm, RCX);
                self.a.crc32c(size, RAX, Rm::Reg(m));
            }
            Data2::Crc32 { .. } => return false,
        }
        self.put(rd, RAX);
        true
    }

    fn data3(&mut self, sf: bool, op: Data3, rd: u8, rn: u8, rm: u8, ra: u8) {
        if rd == 31 {
            return;
        }
        match op {
            Data3::Madd if ra == 31 && rm != 31 => {
                // The product goes to its place at once.
                let d = self.target_of(rd, RAX);
                let (first, second) = if self.place(rm) == Rm::Reg(d) { (rm, rn) } else { (rn, rm) };
                let second = self.value(second, RCX);
                self.copy(sf, first, d);
                self.a.imul(sf, d, Rm::Reg(second));
                return self.put(rd, d);
            }
            Data3::Madd | Data3::Msub => {
                self.copy(sf, rn, RAX);
                let m = self.value(rm, RCX);
                self.a.imul(sf, RAX, Rm::Reg(m));
            }
            Data3::Smaddl | Data3::Smsubl => {
                self.extended(rn, Extend::Sxtw, RAX);
                self.extended(rm, Extend::Sxtw, RCX);
                self.a.imul(true, RAX, Rm::Reg(RCX));
            }
            Data3::Umaddl | Data3::Umsubl => {
                self.extended(rn, Extend::Uxtw, RAX);
                self.extended(rm, Extend::Uxtw, RCX);
                self.a.imul(true, RAX, Rm::Reg(RCX));
            }
            Data3::Smulh | Data3::Umulh => {
                self.copy(true, rn, RAX);
                let m = self.value(rm, RCX);
                self.a.mul(true, op == Data3::Smulh, Rm::Reg(m));
                self.put(rd, RDX);
                return;
            }
        }
        if matches!(op, Data3::Msub | Data3::Smsubl | Data3::Umsubl) {
            self.apply(sf, Alu::Sub, rd, ra, Rm::Reg(RAX));
        } else if ra == 31 {
            self.put(rd, RAX);
        } else {
            self.apply(sf, Alu::Add, rd, ra, Rm::Reg(RAX));
        }
    }
}
