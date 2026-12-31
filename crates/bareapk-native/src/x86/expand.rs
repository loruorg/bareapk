//! From instructions of x86-64 to instructions of arm64 that do the same.
//!
//! The registers have the numbers that they have in instructions: `rax` to `r15` are `x0` to `x15`, `xmm0` to `xmm15` are `v0`
//! to `v15`, and `mm0` to `mm7` are the lower halves of `v24` to `v31`. The other registers of arm64 have what the code needs beside them, see [`reg`].
//!
//! The flags for zero, sign and overflow are those of arm64. Where one instruction can stop and another engine can go on,
//! the carry of arm64 is the opposite of the one of x86, because both processors differ in it after a subtraction, which is
//! the usual case. The parity is that of the lowest byte in a register of its own. Within a run of code, the flags can have
//! another [`Form`].
//!
//! An instruction that can fault changes the registers of the guest only behind its last access, so it can run again.

use super::decode::{Inst, Mem, Rm, Segment};
use super::flags::{self, C, P, of_condition};
use crate::a64::inst::{Shift, sysreg};
use crate::front::words::*;
use crate::front::{Item, Items, Rare};

/// Registers of arm64 that no register of the guest has.
pub mod reg {
    /// Values for one instruction. The last two are for addresses.
    pub const T: [u8; 6] = [19, 20, 21, 22, 23, 24];
    /// A number whose lowest byte tells the parity.
    pub const PARITY: u8 = 26;
    /// Not zero when work on texts goes from high to low addresses.
    pub const DIRECTION: u8 = 27;
    /// The control word of the older unit for floating point numbers, see `state`.
    pub const CONTROL: u8 = 28;
    /// The first vector register for values of one instruction.
    pub const V: u8 = 16;
    /// The first of eight registers of the older unit for floating point numbers, which MMX uses too.
    pub const MM: u8 = 24;
}

use reg::{PARITY, T};

pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
pub const RBX: u8 = 3;
pub const RSP: u8 = 4;
pub const RBP: u8 = 5;

/// Conditions of arm64. The lowest bit turns one around.
pub(super) mod cond {
    pub const EQ: u8 = 0;
    pub const NE: u8 = 1;
    pub const CS: u8 = 2;
    pub const CC: u8 = 3;
    pub const MI: u8 = 4;
    pub const VS: u8 = 6;
    pub const VC: u8 = 7;
    pub const LS: u8 = 9;
    pub const LT: u8 = 11;
    pub const LE: u8 = 13;
}

/// x86 keeps the order of loads and of stores for other threads. A host with the same rule needs nothing for that.
const ORDERED: bool = !cfg!(target_arch = "x86_64");

/// How the flags of arm64 stand for those of the guest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Form {
    /// The carry is the opposite.
    Usual,
    /// The carry is the same, as after a sum.
    Plain,
    /// The result of a comparison of floating point numbers.
    Float,
}

/// A condition of the guest in terms of arm64.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Test {
    One(u8),
    /// One of two conditions is true.
    Any(u8, u8),
    /// None of two conditions is true.
    Neither(u8, u8),
    /// The register is zero, or it is one.
    Bit(u8, bool),
}

/// The second operand of an operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Source {
    Reg(u8),
    Imm(i64),
}

/// Where an access goes.
#[derive(Clone, Copy, Debug)]
pub(super) struct At {
    pub base: u8,
    pub index: Option<(u8, u8)>,
    pub imm: i64,
    /// No other thread looks at this memory.
    pub own: bool,
}

/// The operations of the first group, by their numbers.
pub(super) mod alu {
    pub const ADD: u8 = 0;
    pub const OR: u8 = 1;
    pub const ADC: u8 = 2;
    pub const SBB: u8 = 3;
    pub const AND: u8 = 4;
    pub const SUB: u8 = 5;
    pub const XOR: u8 = 6;
    pub const CMP: u8 = 7;
    /// `test`, which has a place of its own.
    pub const TEST: u8 = 8;
}

/// Turns the carry around.
pub(super) const CFINV: u32 = 0xd500_401f;

pub struct Expand {
    items: Items,
    pub(super) line: Inst,
    /// Flags that somebody reads behind the instruction, and at its start.
    pub(super) live: u8,
    pub(super) before: u8,
    /// Flags that somebody reads at the target of its jump.
    pub(super) taken: u8,
    pub(super) form: Form,
    /// This access crosses the border of what the host can do at once, so barriers keep the order. One that reads and writes is
    /// a rare operation.
    pub(super) loose: bool,
}

/// Expands a run of instructions. `live` has the flags that are read behind each one, `taken` those at the target of its
/// jump. `loose` tells for an address whether its access to memory cannot be one with an order.
pub fn expand(lines: &[Inst], live: &[u8], taken: &[u8], loose: &dyn Fn(u64) -> bool) -> Items {
    let Some(&first) = lines.first() else { return Items::default() };
    let mut e = Expand {
        items: Items::default(),
        line: first,
        live: 0,
        before: 0,
        taken: 0,
        form: Form::Usual,
        loose: false,
    };
    for ((l, live), taken) in lines.iter().zip(live).zip(taken) {
        let (reads, writes) = flags::of(l);
        (e.line, e.live, e.taken) = (*l, *live, *taken);
        e.before = live & !writes | reads;
        e.loose = loose(l.pc);
        e.one();
    }
    if let (Some(l), Some(live)) = (lines.last(), live.last())
        && l.goes_on()
    {
        e.settle(*live);
        e.push(Item::Goto(l.next()));
    }
    e.items
}

/// The logarithm of the bytes to the word that chooses 64 bits.
pub(super) const fn width(size: u8) -> u32 {
    if size == 3 { WIDE } else { 0 }
}

pub(super) const fn mask(size: u8) -> u32 {
    if size == 0 { 0xff } else { 0xffff }
}

impl Expand {
    pub(super) fn push(&mut self, item: Item) {
        self.items.push((item, self.line.pc));
    }

    pub(super) fn put(&mut self, word: u32) {
        self.push(Item::Word(word));
    }

    pub(super) fn rare(&mut self) {
        self.settle(self.before);
        self.push(Item::Rare(Rare::X86(self.line)));
        self.form = Form::Usual;
    }

    pub(super) fn undefined(&mut self) {
        self.settle(self.before);
        self.push(Item::Undefined);
    }

    /// Items that only run when a condition of arm64 is true.
    pub(super) fn when(&mut self, cond: u8, f: impl FnOnce(&mut Expand)) {
        let at = self.items.len();
        self.push(Item::Unless(cond, 0));
        f(self);
        self.items[at].0 = Item::Unless(cond, (self.items.len() - at - 1) as u16);
    }

    // Flags.

    /// Brings the flags into the usual form. `live` has those that matter.
    pub(super) fn settle(&mut self, live: u8) {
        match self.form {
            Form::Usual => {}
            Form::Plain if live & C != 0 => self.put(CFINV),
            Form::Plain => {}
            Form::Float if live != 0 => {
                if live & P != 0 {
                    // One when both can be compared: an odd number of ones.
                    self.put(cset(PARITY, cond::VC));
                }
                // "Smaller" has the sign, which goes away. "Not comparable" has carry and overflow, and becomes zero alone.
                self.put(read_system(T[2], sysreg::NZCV));
                self.put(ubfx(T[3], T[2], 28, 1));
                self.put(logic_imm(AND, T[2], T[2], 3 << 29).unwrap_or(0));
                self.put(shifted(EOR, T[2], T[2], T[3], Shift::Lsl, 29));
                self.put(shifted(EOR, T[2], T[2], T[3], Shift::Lsl, 30));
                self.put(write_system(T[2], sysreg::NZCV));
            }
            Form::Float => {}
        }
        self.form = Form::Usual;
    }

    /// Notes what an operation on integers has left. Without readers, any form is right.
    pub(super) fn set_form(&mut self, form: Form) {
        self.form = if self.live & C != 0 { form } else { Form::Usual };
    }

    pub(super) fn set_float_form(&mut self) {
        self.form = if self.live != 0 { Form::Float } else { Form::Usual };
    }

    /// The flags after an operation that clears carry and overflow, from its result in a whole register.
    pub(super) fn flags_of(&mut self, r: u8, size: u8) {
        if self.live & !P != 0 {
            self.put(three(ANDS | width(size), ZR, r, r));
            self.set_form(Form::Plain);
        }
        self.note_parity(r);
    }

    pub(super) fn note_parity(&mut self, r: u8) {
        if self.live & P != 0 {
            self.put(mov(PARITY, r));
        }
    }

    /// Puts one flag, a bit in a register, among the others, which stay. `at` is its place in the flags of arm64.
    pub(super) fn insert_flag(&mut self, from: u8, at: u8) {
        self.put(read_system(T[2], sysreg::NZCV));
        self.put(bfi(T[2], from, at, 1));
        self.put(write_system(T[2], sysreg::NZCV));
    }

    /// Sets the carry from a bit in a register. The other flags stay if somebody reads them.
    pub(super) fn set_carry(&mut self, from: u8) {
        if self.live & C == 0 {
            return;
        }
        if self.live & !C == 0 {
            self.put(sum_imm(SUBS, ZR, from, 1).unwrap_or(0));
            return self.set_form(Form::Plain);
        }
        self.settle(self.live & !C);
        self.put(logic_imm(EOR, T[3], from, 1).unwrap_or(0));
        self.insert_flag(T[3], 29);
    }

    /// A condition of the guest.
    pub(super) fn test(&mut self, cc: u8) -> Test {
        use cond::*;
        let turned = cc & 1 != 0;
        let one = |yes: u8| Test::One(if turned { yes ^ 1 } else { yes });
        if self.form == Form::Float {
            match cc >> 1 {
                1 => return one(LT),
                2 if turned => return Test::Neither(EQ, VS),
                2 => return Test::Any(EQ, VS),
                3 => return one(LE),
                5 => return one(VS),
                // Flags that a comparison clears.
                _ => self.settle(of_condition(cc) | self.live | self.taken),
            }
        }
        match cc >> 1 {
            0 => one(VS),
            1 if self.form == Form::Plain => one(CS),
            1 => one(CC),
            2 => one(EQ),
            3 => {
                if self.form == Form::Plain {
                    self.settle(C);
                }
                one(LS)
            }
            4 => one(MI),
            5 => {
                let t = T[0];
                self.put(shifted(EOR, t, PARITY, PARITY, Shift::Lsr, 4));
                self.put(shifted(EOR, t, t, t, Shift::Lsr, 2));
                self.put(shifted(EOR, t, t, t, Shift::Lsr, 1));
                self.put(logic_imm(AND, t, t, 1).unwrap_or(0));
                Test::Bit(t, turned)
            }
            6 => one(LT),
            _ => one(LE),
        }
    }

    /// Whether a condition is true, as a number in a register.
    pub(super) fn truth(&mut self, cc: u8, rd: u8) {
        match self.test(cc) {
            Test::One(c) => self.put(cset(rd, c)),
            Test::Any(a, b) | Test::Neither(a, b) => {
                self.put(cset(rd, a));
                // One more than zero when the second condition is true.
                self.put(csinc(rd, rd, ZR, b ^ 1));
                if cc & 1 != 0 {
                    self.put(logic_imm(EOR, rd, rd, 1).unwrap_or(0));
                }
            }
            Test::Bit(r, true) => self.put(mov(rd, r)),
            Test::Bit(r, false) => self.put(logic_imm(EOR, rd, r, 1).unwrap_or(0)),
        }
    }

    /// Goes to an address with the flags in their usual form.
    pub(super) fn leave_to(&mut self, to: u64) {
        let form = self.form;
        self.settle(self.taken);
        self.push(Item::Goto(to));
        // The code behind it runs when this one does not.
        self.form = form;
    }

    pub(super) fn jump_if(&mut self, cc: u8, to: u64) {
        let test = self.test(cc);
        let ready = match self.form {
            Form::Usual => true,
            Form::Plain => self.taken & C == 0,
            Form::Float => self.taken == 0,
        };
        match test {
            Test::One(c) if ready => self.push(Item::GotoIf(c, to)),
            Test::One(c) => self.when(c, |e| e.leave_to(to)),
            Test::Any(a, b) => {
                self.when(a, |e| e.leave_to(to));
                self.when(b, |e| e.leave_to(to));
            }
            Test::Neither(a, b) => {
                self.put(cset(T[0], a));
                self.put(csinc(T[0], T[0], ZR, b ^ 1));
                self.settle(self.live | self.taken);
                self.push(Item::GotoIfZero { rn: T[0], nonzero: false, to });
            }
            Test::Bit(r, nonzero) => {
                self.settle(self.live | self.taken);
                self.push(Item::GotoIfZero { rn: r, nonzero, to });
            }
        }
    }

    // Registers and constants.

    pub(super) fn constant(&mut self, rd: u8, v: u64) {
        constant_wide(rd, v, &mut |w| self.items.push((Item::Word(w), self.line.pc)));
    }

    /// A constant in the size of the operands.
    pub(super) fn constant_of(&mut self, rd: u8, size: u8, v: i64) {
        self.constant(rd, if size == 3 { v as u64 } else { v as u32 as u64 });
    }

    /// The register with a byte: that itself, or `free` with the second byte of one of the first four.
    pub(super) fn byte(&mut self, r: u8, free: u8) -> u8 {
        if self.line.rex || !(4..8).contains(&r) {
            return r;
        }
        self.put(ubfx(free, r - 4, 8, 8));
        free
    }

    /// A register of the guest for reading. Bits above the size mean nothing.
    pub(super) fn get(&mut self, size: u8, r: u8, free: u8) -> u8 {
        if size == 0 { self.byte(r, free) } else { r }
    }

    /// Writes a register of the guest. A result of 32 bits clears the upper half, smaller ones leave the rest as it was.
    pub(super) fn set(&mut self, size: u8, r: u8, from: u8) {
        match size {
            3 => self.put(mov_wide(r, from)),
            2 => self.put(mov(r, from)),
            1 => self.put(bfi_wide(r, from, 0, 16)),
            _ if self.line.rex || !(4..8).contains(&r) => self.put(bfi_wide(r, from, 0, 8)),
            _ => self.put(bfi_wide(r - 4, from, 8, 8)),
        }
    }

    // Memory.

    /// `rd = rn + v` with 64 bits.
    pub(super) fn add(&mut self, rd: u8, rn: u8, v: i64) {
        let op = if v < 0 { SUB } else { ADD } | WIDE;
        let size = v.unsigned_abs();
        if v == 0 {
            return self.put(mov_wide(rd, rn));
        }
        match u32::try_from(size).ok().and_then(|s| sum_imm(op, rd, rn, s)) {
            Some(w) => self.put(w),
            None => {
                self.constant(T[4], v as u64);
                self.put(three(ADD | WIDE, rd, rn, T[4]));
            }
        }
    }

    /// The place of an operand in memory. It uses the last two temporary registers.
    pub(super) fn place(&mut self, m: Mem) -> At {
        let own = m.base == Some(RSP) && self.line.segment == Segment::None;
        let to = T[5];
        if self.line.short {
            // The sum has 32 bits.
            self.constant(to, m.disp as u32 as u64);
            if let Some(b) = m.base {
                self.put(three(ADD, to, to, b));
            }
            if let Some((x, s)) = m.index {
                self.put(shifted(ADD, to, to, x, Shift::Lsl, s));
            }
            self.add_segment(to, to);
            return At { base: to, index: None, imm: 0, own };
        }
        let mut base = m.base;
        if self.line.segment != Segment::None {
            match base {
                Some(b) => self.add_segment(to, b),
                None => self.put(read_system(to, sysreg::TPIDR_EL0)),
            }
            base = Some(to);
        }
        match (base, m.index) {
            (None, None) => {
                self.constant(to, m.disp as u64);
                At { base: to, index: None, imm: 0, own }
            }
            (Some(base), None) => At { base, index: None, imm: m.disp, own },
            (Some(base), Some(x)) if m.disp == 0 => At { base, index: Some(x), imm: 0, own },
            (base, Some((x, s))) => {
                let (op, base) = base.map_or((ORR, ZR), |b| (ADD, b));
                self.put(shifted(op | WIDE, to, base, x, Shift::Lsl, s));
                At { base: to, index: None, imm: m.disp, own }
            }
        }
    }

    fn add_segment(&mut self, rd: u8, rn: u8) {
        if self.line.segment == Segment::Fs {
            self.put(read_system(T[4], sysreg::TPIDR_EL0));
            self.put(three(ADD | WIDE, rd, rn, T[4]));
        } else if rd != rn {
            self.put(mov_wide(rd, rn));
        }
    }

    /// One register with the whole address.
    pub(super) fn whole(&mut self, at: At) -> u8 {
        let to = T[5];
        if let Some((x, s)) = at.index {
            self.put(shifted(ADD | WIDE, to, at.base, x, Shift::Lsl, s));
            return to;
        }
        if at.imm != 0 {
            self.add(to, at.base, at.imm);
            return to;
        }
        at.base
    }

    /// An access that nobody else has to see in its order. `word` makes the instruction from a base and a distance, and
    /// `indexed` from two registers when the factor of the second one is that of the size.
    pub(super) fn plain(
        &mut self,
        at: At,
        size: u8,
        word: impl Fn(u8, i32) -> Option<u32>,
        indexed: impl Fn(u8, u8, bool) -> u32,
    ) {
        if let Some((x, s)) = at.index
            && (s == 0 || s == size)
        {
            return self.put(indexed(at.base, x, s != 0));
        }
        let fits = i32::try_from(at.imm).ok().filter(|_| at.index.is_none()).and_then(|v| word(at.base, v));
        match fits {
            Some(w) => self.put(w),
            None => {
                let base = self.whole(at);
                self.put(word(base, 0).unwrap_or(0));
            }
        }
    }

    /// Loads a number of the size, with zeros above it.
    pub(super) fn load(&mut self, size: u8, rt: u8, at: At) {
        if ORDERED && !at.own && !self.loose {
            let base = self.whole(at);
            return self.put(load_acquire(size, rt, base));
        }
        let loose = ORDERED && self.loose;
        self.plain(at, size, |b, v| mem(size, 1, rt, b, v), |b, x, s| mem_index_by(size, 1, rt, b, x, s));
        if loose {
            self.put(DMB_LOAD);
        }
    }

    pub(super) fn store(&mut self, size: u8, rt: u8, at: At) {
        if ORDERED && !at.own && !self.loose {
            let base = self.whole(at);
            return self.put(store_release(size, rt, base));
        }
        if ORDERED && self.loose {
            self.put(DMB);
        }
        self.plain(at, size, |b, v| mem(size, 0, rt, b, v), |b, x, s| mem_index_by(size, 0, rt, b, x, s));
    }

    /// Before an access: another engine may go on from here.
    pub(super) fn touch(&mut self) {
        self.settle(self.before);
    }

    /// An operand for reading. One in memory comes into `free`.
    pub(super) fn value(&mut self, size: u8, rm: Rm, free: u8) -> u8 {
        match rm {
            Rm::Reg(r) => self.get(size, r, free),
            Rm::Mem(m) => {
                self.touch();
                let at = self.place(m);
                self.load(size, free, at);
                free
            }
        }
    }

    /// Writes an operand that was not read before.
    pub(super) fn write(&mut self, size: u8, rm: Rm, from: u8) {
        match rm {
            Rm::Reg(r) => self.set(size, r, from),
            Rm::Mem(m) => {
                self.touch();
                let at = self.place(m);
                self.store(size, from, at);
            }
        }
    }

    /// A place that can be used for more than one access.
    fn steady(&mut self, at: At, size: u8) -> At {
        let near = i32::try_from(at.imm).is_ok_and(|v| mem(size, 0, 0, 0, v).is_some());
        if (at.own || !ORDERED || self.loose) && at.index.is_none() && near {
            return at;
        }
        At { base: self.whole(at), index: None, imm: 0, own: at.own }
    }

    /// Reads an operand, changes it with `f`, which gets its register and one for the result, and writes it. `f` returns the
    /// register with the result. When the operand is in memory, `f` may change flags only if nobody reads the old ones,
    /// because the write can fault and then all begins again.
    pub(super) fn change(&mut self, size: u8, rm: Rm, f: impl FnOnce(&mut Expand, u8, u8) -> u8) {
        match rm {
            Rm::Reg(r) if size >= 2 => {
                let out = f(self, r, r);
                if out != r {
                    self.set(size, r, out);
                }
            }
            Rm::Reg(r) => {
                let v = self.get(size, r, T[0]);
                let out = f(self, v, T[0]);
                self.set(size, r, out);
            }
            Rm::Mem(m) => {
                self.touch();
                let at = self.place(m);
                let at = self.steady(at, size);
                self.load(size, T[0], at);
                let out = f(self, T[0], T[0]);
                self.store(size, out, at);
            }
        }
    }
}
