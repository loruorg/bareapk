//! From instructions of 32-bit Arm to instructions of arm64 that do the same.
//!
//! The registers `r0` to `r14` are the lower halves of `x0` to `x14`, whose upper halves are always zero. `Q0` to `Q15` are
//! `v0` to `v15`. The condition flags have the same meaning on both. The other registers of arm64 have what the code needs
//! beside them, see [`reg`]. Guest addresses are distances from the start of the window, which one of them has.
//!
//! An instruction that can fault changes the registers of the guest only behind its last access, so it can run again.

use super::copies::Copies;
use super::op::*;
use crate::a64::inst::sysreg;
use crate::front::words::{self, *};
use crate::front::{Item, Items, Rare};

/// Registers of arm64 that no register of the guest has.
pub mod reg {
    /// Values for one instruction.
    pub const T: [u8; 6] = [19, 20, 21, 22, 23, 29];
    /// The address of the next instruction, when it is computed.
    pub const NEXT: u8 = 15;
    /// The flags for `SEL`, as a mask of 32 bits.
    pub const GE: u8 = 24;
    /// Not zero when a sum was too large since the program has looked at the bit for that.
    pub const Q: u8 = 25;
    /// The start of the window with the memory of the guest.
    pub const BASE: u8 = 27;
    /// The condition flags of the vector unit, in the place that they have in `FPSCR`.
    pub const FP_FLAGS: u8 = 30;
    /// The first vector register for values of one instruction. Those from 24 on belong to [`Copies`](super::copies::Copies).
    pub const V: u8 = 16;
}

use reg::T;

pub struct Expand {
    items: Items,
    /// The instruction.
    pub(super) line: Line,
    /// The flags that somebody reads behind the instruction.
    pub(super) live: u8,
    /// The number of items when the condition flags had the result of a comparison of floating point numbers.
    compared: usize,
    pub(super) copies: Copies,
}

/// Expands instructions that follow each other. `live` has the flags that somebody may read behind each one.
pub fn expand(lines: &[Line], live: &[u8]) -> Items {
    let Some(&first) = lines.first() else { return Items::default() };
    let mut e = Expand {
        items: Items::default(),
        line: first,
        live: 0,
        compared: usize::MAX,
        copies: Copies::default(),
    };
    let mut chosen = 0;
    for (i, (l, live)) in lines.iter().zip(live).enumerate() {
        (e.line, e.live) = (*l, *live);
        if i < chosen {
            continue;
        }
        // Several instructions with the same condition need one jump over all of them. For one or two, a choice is cheaper,
        // because nobody can guess such a jump wrongly.
        let same = |k: usize| lines.get(k).is_some_and(|o| o.cond == l.cond);
        if l.cond < 14 && !same(i.wrapping_sub(1)) {
            let done = match lines.get(i + 1).filter(|_| same(i + 1)) {
                None if e.choose(l.op) => 1,
                Some(next) if !same(i + 2) && e.choose_two(l, next) => 2,
                _ => 0,
            };
            if done != 0 {
                chosen = i + done;
                continue;
            }
        }
        e.one();
    }
    if let Some(l) = lines.last()
        && (!l.op.ends_block() || l.cond < 14 || matches!(l.op, Op::BranchZero { .. }))
    {
        e.push(Item::Goto(l.next_key()));
    }
    e.items
}

impl Expand {
    pub(super) fn push(&mut self, item: Item) {
        // Only the registers of the guest go through a jump.
        if !matches!(item, Item::Word(_)) {
            self.copies.forget_all();
        }
        self.items.push((item, self.line.key()));
    }

    pub(super) fn put(&mut self, word: u32) {
        self.push(Item::Word(word));
    }

    /// Notes that the condition flags have the result of a comparison, which nobody else needed there.
    pub(super) fn note_comparison(&mut self) {
        if self.line.cond >= 14 {
            self.compared = self.items.len();
        }
    }

    /// True when they still have it.
    pub(super) fn has_comparison(&self) -> bool {
        self.compared == self.items.len()
    }

    fn one(&mut self) {
        let l = self.line;
        if l.cond >= 14 {
            return self.operation(l.op);
        }
        match l.op {
            Op::Branch { to, link: None } => self.push(Item::GotoIf(l.cond, to.into())),
            _ => {
                let at = self.items.len();
                self.push(Item::Unless(l.cond, 0));
                self.operation(l.op);
                let count = (self.items.len() - at - 1) as u16;
                self.items[at].0 = Item::Unless(l.cond, count);
                self.copies.forget_all();
            }
        }
    }

    /// The target of an operation whose result can be taken or not. `None` when it does more than that.
    fn choice(op: Op) -> Option<u8> {
        match op {
            Op::Const { rd, .. } if rd != 15 => Some(rd),
            Op::Data { op: Alu::Mov, s: false, rd, b: Operand::Imm(..), .. } if rd != 15 => Some(rd),
            Op::Data { op, s: false, rd, .. } if rd != 15 && !op.is_compare() => Some(rd),
            _ => None,
        }
    }

    /// True when such an operation reads a register.
    fn needs(op: Op, r: u8) -> bool {
        let Op::Data { op, rn, b, .. } = op else { return false };
        !matches!(op, Alu::Mov | Alu::Mvn) && rn == r
            || match b {
                Operand::Imm(..) => false,
                Operand::Reg { rm, .. } | Operand::Rrx(rm) => rm == r,
                Operand::ByReg { rm, rs, .. } => rm == r || rs == r,
            }
    }

    /// Computes such a result, and returns its register, which is `free` or one of the guest.
    fn compute(&mut self, op: Op, free: u8) -> u8 {
        match op {
            Op::Const { v, .. } | Op::Data { op: Alu::Mov, b: Operand::Imm(v, _), .. } => {
                self.constant(free, v)
            }
            Op::Data { op: Alu::Mov, b: Operand::Reg { rm, amount: 0, .. }, .. } if rm != 15 => return rm,
            Op::Data { op, rn, b, .. } => self.data(op, false, free, rn, b),
            _ => {}
        }
        free
    }

    /// An operation with a condition as one without, whose result is then taken or not. False when it does more than that.
    fn choose(&mut self, op: Op) -> bool {
        let Some(rd) = Self::choice(op) else { return false };
        let from = self.compute(op, T[3]);
        self.put(csel(rd, from, rd, self.line.cond));
        true
    }

    /// The same for two with one condition. The second one must not need the first one, and none may read the flags, so that
    /// both can be computed before the comparison.
    fn choose_two(&mut self, first: &Line, second: &Line) -> bool {
        let (Some(a), Some(b)) = (Self::choice(first.op), Self::choice(second.op)) else { return false };
        let reads_flags = [first, second].iter().any(|l| l.op.flags().0 != 0);
        if a == b || Self::needs(second.op, a) || reads_flags {
            return false;
        }
        let from_first = self.compute(first.op, T[2]);
        self.line = *second;
        let from_second = self.compute(second.op, T[3]);
        self.put(csel(a, from_first, a, first.cond));
        self.put(csel(b, from_second, b, second.cond));
        true
    }

    fn operation(&mut self, op: Op) {
        match op {
            Op::Data { op, s, rd, rn, b } => self.data(op, s, rd, rn, b),
            Op::Const { rd, v } => self.constant(rd, v),
            Op::Address { rd, v } => self.address_of(rd, v),
            Op::MoveTop { rd, imm } => self.put(0x72a0_0000 | (imm as u32) << 5 | rd as u32),
            Op::Mem { load, unit, rt, rn, offset, mode } => self.mem(load, unit, rt, rn, offset, mode),
            Op::Dual { load, rt, rt2, rn, offset, mode } => self.dual(load, rt, rt2, rn, offset, mode),
            Op::Many { load, rn, list, up, before, back } => self.many(load, rn, list, up, before, back),
            Op::LoadExclusive { size, rt, rt2, rn, imm } => {
                let at = self.place(rn, imm as i32);
                self.put(load_exclusive(size, size == 3, rt, if size == 3 { rt2 } else { ZR }, at));
            }
            Op::StoreExclusive { size, rd, rt, rt2, rn, imm } => {
                let at = self.place(rn, imm as i32);
                self.put(store_exclusive(size, size == 3, rd, rt, if size == 3 { rt2 } else { ZR }, at));
            }
            Op::Clrex => self.put(CLREX),
            Op::Swap { byte, rt, rt2, rn } => {
                let at = self.place(rn, 0);
                self.put(swap(if byte { 0 } else { 2 }, rt2, rt, at));
            }
            Op::Branch { to, link } => match link {
                Some(l) => {
                    self.address_of(14, l);
                    self.push(Item::Call(to.into(), l.into()));
                }
                None => self.push(Item::Goto(to.into())),
            },
            Op::BranchReg { rm, link } => {
                let mut to = self.get(rm, reg::NEXT);
                if let Some(l) = link {
                    if to == 14 {
                        self.put(mov(reg::NEXT, 14));
                        to = reg::NEXT;
                    }
                    self.address_of(14, l);
                }
                self.push(match link {
                    Some(l) => Item::CallReg(to, l.into()),
                    None if rm == 14 => Item::Return(to),
                    None => Item::GotoReg(to),
                });
            }
            Op::BranchZero { rn, nonzero, to } => {
                self.push(Item::GotoIfZero { rn, nonzero, to: to.into() });
            }
            Op::Table { half, rn, rm } => self.table(half, rn, rm),
            Op::Service => self.push(Item::Service(self.line.next_key())),
            Op::Undefined => self.push(Item::Undefined),
            Op::Breakpoint => self.push(Item::Breakpoint),
            Op::Nop => {}
            Op::Yield => self.put(YIELD),
            Op::Barrier => self.put(DMB),
            Op::BarrierCode => {
                self.put(DMB);
                self.push(Item::NewCode(self.line.next_key()));
            }
            Op::ReadThread { rt } => self.put(read_system(rt, sysreg::TPIDR_EL0)),
            Op::ReadCounter { rt, rt2 } => {
                self.put(read_system(T[0], sysreg::CNTVCT_EL0));
                self.put(mov(rt, T[0]));
                self.put(lsr_wide(rt2, T[0], 32));
            }
            Op::Vector(raw) => self.vector(raw),
            _ => self.arithmetic(op),
        }
    }

    // Registers.

    pub(super) fn constant(&mut self, rd: u8, v: u32) {
        words::constant(rd, v, &mut |w| self.put(w));
    }

    /// An address near this instruction. It counts from the instruction, so that the code is right wherever its library lies.
    pub(super) fn address_of(&mut self, rd: u8, v: u32) {
        let distance = v.wrapping_sub(self.line.pc);
        debug_assert!((distance as i32).unsigned_abs() < 1 << 20);
        // `adr`: the lowest two bits of the distance lie apart from the others.
        self.put(0x1000_0000 | (distance & 3) << 29 | (distance >> 2 & 0x7_ffff) << 5 | rd as u32);
        if self.line.then.0 != 0 {
            // The upper half of the program counter has the conditions of the instructions behind an `IT`.
            self.put(mov(rd, rd));
        }
    }

    /// A register with the value of `r`. The program counter is a constant, which goes into `free`.
    pub(super) fn get(&mut self, r: u8, free: u8) -> u8 {
        if r != 15 {
            return r;
        }
        self.address_of(free, self.line.here());
        free
    }

    /// The register in which a result for `rd` is computed. A result for the program counter is a jump, see [`done`].
    pub(super) fn target(rd: u8) -> u8 {
        if rd == 15 { reg::NEXT } else { rd }
    }

    /// Ends an operation whose result may have gone to the program counter.
    fn done(&mut self, rd: u8) {
        if rd == 15 {
            // In T32 code, such a jump does not change the instruction set.
            if self.line.pc & 1 != 0
                && let Some(w) = logic_imm(ORR, reg::NEXT, reg::NEXT, 1)
            {
                self.put(w);
            }
            self.push(Item::GotoReg(reg::NEXT));
        }
    }

    // Two operands.

    /// The second operand as a register that has its value.
    pub(super) fn operand(&mut self, b: Operand, free: u8) -> u8 {
        match b {
            Operand::Imm(v, _) => {
                self.constant(free, v);
                free
            }
            Operand::Reg { rm, amount: 0, .. } => self.get(rm, free),
            Operand::Reg { rm, shift, amount } => {
                let rm = self.get(rm, free);
                match (shift, amount) {
                    (Shift::Lsr, 32) => self.constant(free, 0),
                    (Shift::Asr, 32) => self.put(shifted(ORR, free, ZR, rm, Shift::Asr, 31)),
                    _ => self.put(shifted(ORR, free, ZR, rm, shift, amount)),
                }
                free
            }
            Operand::Rrx(rm) => {
                let rm = self.get(rm, free);
                // The carry as a number, and both registers in a row turned by one bit.
                self.put(three(ADC, T[5], ZR, ZR));
                self.put(0x1380_0000 | (rm as u32) << 16 | 1 << 10 | (T[5] as u32) << 5 | free as u32);
                free
            }
            Operand::ByReg { rm, shift, rs } => {
                self.shift_by(free, rm, shift, rs);
                free
            }
        }
    }

    /// Shifts by the lowest byte of a register. Amounts from 32 on give zeros or copies of the sign.
    fn shift_by(&mut self, rd: u8, rm: u8, shift: Shift, rs: u8) {
        let (rm, rs) = (self.get(rm, T[4]), self.get(rs, T[5]));
        let (n, over) = (T[4], T[5]);
        match shift {
            Shift::Ror => self.put(three(RORV, rd, rm, rs)),
            Shift::Lsl | Shift::Lsr => {
                let op = if shift == Shift::Lsl { LSLV } else { LSRV };
                // The sign of the amount less 32 tells whether something is left.
                self.put(ubfx(over, rs, 0, 8));
                self.put(three(op, n, rm, over));
                self.put(sum_imm(SUB, over, over, 32).unwrap_or(0));
                self.put(words::shifted(AND, rd, n, over, Shift::Asr, 31));
            }
            Shift::Asr => {
                self.put(sxtw(n, rm));
                self.put(ubfx(over, rs, 0, 8));
                // An amount above 31 becomes 63.
                self.constant(reg::NEXT, 31);
                self.put(three(SUB, reg::NEXT, reg::NEXT, over));
                self.put(words::shifted(ORR, over, over, reg::NEXT, Shift::Asr, 31));
                self.put(three(ASRV | WIDE, n, n, over));
                self.put(mov(rd, n));
            }
        }
    }

    /// The carry that the shift of the second operand makes, as a bit in a register. `None` when it stays.
    fn carry(&mut self, b: Operand) -> Option<u8> {
        let t = T[2];
        match b {
            Operand::Imm(_, None) | Operand::Reg { amount: 0, .. } => return None,
            Operand::Imm(_, Some(c)) => self.constant(t, c as u32),
            Operand::Reg { rm, shift, amount } => {
                let rm = self.get(rm, t);
                let from = if shift == Shift::Lsl { 32 - amount } else { amount - 1 };
                self.put(ubfx(t, rm, from, 1));
            }
            Operand::Rrx(rm) => {
                let rm = self.get(rm, t);
                self.put(ubfx(t, rm, 0, 1));
            }
            Operand::ByReg { .. } => return None,
        }
        Some(t)
    }

    fn data(&mut self, op: Alu, s: bool, rd: u8, rn: u8, b: Operand) {
        // A return from an exception. Programs cannot do that.
        if s && rd == 15 && !op.is_compare() {
            return self.push(Item::Undefined);
        }
        if op.is_logical() {
            self.logical(op, s, rd, rn, b)
        } else {
            self.sum(op, s, rd, rn, b)
        }
        if !op.is_compare() {
            self.done(rd);
        }
    }

    fn logical(&mut self, op: Alu, s: bool, rd: u8, rn: u8, b: Operand) {
        // The carry of a shift by a register has too many cases for code.
        if s && self.live & flag::C != 0 && matches!(b, Operand::ByReg { .. }) {
            return self.push(Item::Rare(Rare::Arm32(Op::Data { op, s, rd, rn, b })));
        }
        let keeps = if s { self.live & (flag::C | flag::V) } else { 0 };
        let carry = if keeps & flag::C != 0 { self.carry(b) } else { None };
        if keeps != 0 {
            self.put(read_system(T[3], sysreg::NZCV));
        }
        let d = if op.is_compare() { T[1] } else { Self::target(rd) };
        let copies = matches!(op, Alu::Mov | Alu::Mvn);
        // Both operands can be the program counter.
        let n = if copies { ZR } else { self.get(rn, T[1]) };
        let (word, inverted) = match op {
            Alu::And | Alu::Tst => (AND, false),
            Alu::Eor | Alu::Teq => (EOR, false),
            Alu::Orr | Alu::Mov => (ORR, false),
            Alu::Bic => (AND, true),
            _ => (ORR, true),
        };
        match b {
            Operand::Imm(v, _) => {
                let v = if inverted { !v } else { v };
                match logic_imm(word, d, n, v) {
                    _ if copies => self.constant(d, v),
                    Some(w) => self.put(w),
                    None => {
                        self.constant(T[0], v);
                        self.put(three(word, d, n, T[0]));
                    }
                }
            }
            Operand::Reg { rm, shift, amount } if amount < 32 && rm != 15 => {
                let word = word | (inverted as u32) << 21;
                self.put(words::shifted(word, d, n, rm, shift, amount));
            }
            _ => {
                let m = self.operand(b, T[0]);
                self.put(three(word | (inverted as u32) << 21, d, n, m));
            }
        }
        if s {
            self.flags_of(d, false, keeps, carry);
        }
    }

    /// Sets N and Z from a result. `keeps` has those of C and V that somebody reads: the carry comes from a register, or both
    /// stay as they were in `T[3]`.
    pub(super) fn flags_of(&mut self, r: u8, wide: bool, keeps: u8, carry: Option<u8>) {
        if self.live == 0 {
            return;
        }
        self.put(three(ANDS | if wide { WIDE } else { 0 }, ZR, r, r));
        if keeps == 0 {
            return;
        }
        // The operation has cleared C and V.
        self.put(read_system(T[4], sysreg::NZCV));
        let old = if carry.is_some() { 1 << 28 } else { 3 << 28 };
        self.put(logic_imm(AND, T[3], T[3], old).unwrap_or(0));
        self.put(three(ORR, T[4], T[4], T[3]));
        if let Some(c) = carry {
            self.put(words::shifted(ORR, T[4], T[4], c, Shift::Lsl, 29));
        }
        self.put(write_system(T[4], sysreg::NZCV));
    }

    fn sum(&mut self, op: Alu, s: bool, rd: u8, rn: u8, b: Operand) {
        let s = s && self.live != 0;
        if op.is_compare() && !s {
            return;
        }
        let d = if op.is_compare() { ZR } else { Self::target(rd) };
        let n = self.get(rn, T[1]);
        let subtract = matches!(op, Alu::Sub | Alu::Cmp);
        let word = match (subtract || op == Alu::Rsb, s) {
            (false, false) => ADD,
            (false, true) => ADDS,
            (true, false) => SUB,
            (true, true) => SUBS,
        };
        match op {
            Alu::Adc => {
                let m = self.operand(b, T[0]);
                self.put(three(if s { ADCS } else { ADC }, d, n, m));
            }
            Alu::Sbc => {
                let m = self.operand(b, T[0]);
                self.put(three(if s { SBCS } else { SBC }, d, n, m));
            }
            Alu::Rsc => {
                let m = self.operand(b, T[0]);
                self.put(three(if s { SBCS } else { SBC }, d, m, n));
            }
            Alu::Rsb => {
                let m = if b == Operand::Imm(0, None) { ZR } else { self.operand(b, T[0]) };
                self.put(three(word, d, m, n));
            }
            _ => match b {
                Operand::Imm(v, _) => {
                    // Without flags, a negative constant is the other operation with a positive one.
                    let other = if word == ADD { SUB } else { ADD };
                    let turned = if s { None } else { sum_imm(other, d, n, v.wrapping_neg()) };
                    match sum_imm(word, d, n, v).or(turned) {
                        Some(w) => self.put(w),
                        None => {
                            self.constant(T[0], v);
                            self.put(three(word, d, n, T[0]));
                        }
                    }
                }
                Operand::Reg { rm, shift, amount } if amount < 32 && shift != Shift::Ror && rm != 15 => {
                    self.put(words::shifted(word, d, n, rm, shift, amount));
                }
                _ => {
                    let m = self.operand(b, T[0]);
                    self.put(three(word, d, n, m));
                }
            },
        }
    }

    // Memory.

    /// A register with the place of the guest address `rn + imm` in this program.
    pub(super) fn place(&mut self, rn: u8, imm: i32) -> u8 {
        let mut a = rn;
        if imm != 0 {
            a = T[2];
            self.add(a, rn, imm);
        }
        self.put(three(ADD | WIDE, T[2], reg::BASE, a));
        T[2]
    }

    /// `rd = rn + imm`.
    pub(super) fn add(&mut self, rd: u8, rn: u8, imm: i32) {
        let op = if imm < 0 { SUB } else { ADD };
        match sum_imm(op, rd, rn, imm.unsigned_abs()) {
            Some(w) => self.put(w),
            None => {
                self.constant(T[4], imm as u32);
                self.put(three(ADD, rd, rn, T[4]));
            }
        }
    }

    /// `rd = rn + offset`.
    fn moved(&mut self, rd: u8, rn: u8, offset: Offset) {
        match offset {
            Offset::Imm(0) => self.put(mov(rd, rn)),
            Offset::Imm(v) => self.add(rd, rn, v),
            Offset::Reg { rm, shift, amount, minus } => {
                let op = if minus { SUB } else { ADD };
                if amount < 32 && shift != Shift::Ror && rm != 15 {
                    self.put(words::shifted(op, rd, rn, rm, shift, amount));
                } else {
                    let m = self.operand(Operand::Reg { rm, shift, amount }, T[4]);
                    self.put(three(op, rd, rn, m));
                }
            }
        }
    }

    /// Where an access goes: a register to which the start of the window must be added, and a distance behind that. The new
    /// value of the base register comes back too.
    fn address(&mut self, rn: u8, offset: Offset, mode: Mode, near: impl Fn(i32) -> bool) -> (u8, i32) {
        let near = |v: i32| near(v);
        if rn == 15 {
            // Data beside the code. The address counts from a multiple of 4.
            let here = self.line.here() & !3;
            match offset {
                Offset::Imm(v) => self.address_of(T[2], here.wrapping_add(v as u32)),
                _ => {
                    self.address_of(T[2], here);
                    self.moved(T[2], T[2], offset);
                }
            }
            return (T[2], 0);
        }
        match (mode, offset) {
            (Mode::Post, _) => (rn, 0),
            (Mode::Offset, Offset::Imm(v)) if near(v) => (rn, v),
            _ => {
                self.moved(T[2], rn, offset);
                (T[2], 0)
            }
        }
    }

    /// Writes the new value of the base register behind the access.
    fn back(&mut self, rn: u8, offset: Offset, mode: Mode) {
        match mode {
            Mode::Offset => {}
            Mode::Pre => self.put(mov(rn, T[2])),
            Mode::Post => self.moved(rn, rn, offset),
        }
    }

    fn mem(&mut self, load: bool, unit: Unit, rt: u8, rn: u8, offset: Offset, mode: Mode) {
        let (size, op) = match unit {
            Unit::Byte => (0, load as u8),
            Unit::Half => (1, load as u8),
            Unit::Word => (2, load as u8),
            Unit::SignedByte => (0, 3),
            Unit::SignedHalf => (1, 3),
        };
        // An index that the load changes is needed behind it.
        let offset = match offset {
            Offset::Reg { rm, shift, amount, minus } if load && rm == rt && mode == Mode::Post => {
                self.put(mov(T[5], rm));
                Offset::Reg { rm: T[5], shift, amount, minus }
            }
            other => other,
        };
        let t = if load { Self::target(rt) } else { self.get(rt, T[0]) };
        let (at, imm) = self.address(rn, offset, mode, |v| words::mem(size, op, 0, 0, v).is_some());
        if imm == 0 {
            self.put(mem_index(size, op, t, reg::BASE, at));
        } else {
            self.put(three(ADD | WIDE, T[2], reg::BASE, at));
            self.put(words::mem(size, op, t, T[2], imm).unwrap_or(0));
        }
        self.back(rn, offset, mode);
        if load && rt == 15 {
            // `ldr pc, [sp], #4` is the return of a function that has saved one register.
            self.push(if rn == 13 { Item::Return(reg::NEXT) } else { Item::GotoReg(reg::NEXT) });
        }
    }

    fn dual(&mut self, load: bool, rt: u8, rt2: u8, rn: u8, offset: Offset, mode: Mode) {
        if rt == 15 || rt2 == 15 || load && rt == rt2 {
            return self.push(Item::Undefined);
        }
        let offset = match offset {
            Offset::Reg { rm, shift, amount, minus }
                if load && (rm == rt || rm == rt2) && mode == Mode::Post =>
            {
                self.put(mov(T[5], rm));
                Offset::Reg { rm: T[5], shift, amount, minus }
            }
            other => other,
        };
        let (at, imm) = self.address(rn, offset, mode, |v| pair(load, 0, 1, 0, v).is_some());
        // The new base stays in its register, so the place needs another one.
        self.put(three(ADD | WIDE, T[3], reg::BASE, at));
        self.put(pair(load, rt, rt2, T[3], imm).unwrap_or(0));
        self.back(rn, offset, mode);
    }

    fn many(&mut self, load: bool, rn: u8, list: u16, up: bool, before: bool, back: bool) {
        if rn == 15 {
            return self.push(Item::Undefined);
        }
        let size = 4 * list.count_ones() as i32;
        let start = match (up, before) {
            (true, false) => 0,
            (true, true) => 4,
            (false, true) => -size,
            (false, false) => 4 - size,
        };
        let at = self.place(rn, start);
        let own = load && list >> rn & 1 != 0;
        let mut all = [0u8; 16];
        let mut count = 0;
        for r in (0..16u8).filter(|r| list >> r & 1 != 0) {
            all[count] = match r {
                15 if load => reg::NEXT,
                15 => self.get(15, T[1]),
                _ if own && r == rn => T[0],
                _ => r,
            };
            count += 1;
        }
        for (i, two) in all[..count].chunks(2).enumerate() {
            let distance = 8 * i as i32;
            match *two {
                [a, b] => self.put(pair(load, a, b, at, distance).unwrap_or(0)),
                [a] => self.put(words::mem(2, load as u8, a, at, distance).unwrap_or(0)),
                _ => {}
            }
        }
        if own {
            self.put(mov(rn, T[0]));
        } else if back {
            self.add(rn, rn, if up { size } else { -size });
        }
        if load && list >> 15 != 0 {
            self.push(Item::Return(reg::NEXT));
        }
    }

    fn table(&mut self, half: bool, rn: u8, rm: u8) {
        let base = self.get(rn, T[2]);
        self.put(words::shifted(ADD, T[2], base, rm, Shift::Lsl, half as u8));
        self.put(mem_index(half as u8, 1, T[2], reg::BASE, T[2]));
        self.address_of(reg::NEXT, self.line.here() | 1);
        self.put(words::shifted(ADD, reg::NEXT, reg::NEXT, T[2], Shift::Lsl, 1));
        self.push(Item::GotoReg(reg::NEXT));
    }
}
