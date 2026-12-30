//! Operations on integers, jumps and the stack.

use super::decode::{Map, Prefix, Rm};
use super::expand::{
    CFINV, Expand, Form, RAX, RBP, RCX, RDX, RSP, Source, Test, alu, cond, mask,
    reg::{PARITY, T, V},
    width,
};
use super::flags::{C, O, P, S, distance};
use crate::a64::inst::Shift;
use crate::front::vectors::{count_ones, from_vector, sum_of_bytes, to_vector};
use crate::front::words::*;
use crate::front::{Item, Rare};

impl Expand {
    pub(super) fn one(&mut self) {
        let i = self.line;
        match i.map {
            Map::One => self.one_byte(i.code),
            Map::Two => self.two_bytes(i.code),
            _ => self.vector(),
        }
    }

    fn one_byte(&mut self, code: u8) {
        let i = self.line;
        // Many numbers come in pairs, of which the even one is for bytes.
        let size = if code & 1 == 0 { 0 } else { i.size() };
        match code {
            0..0x40 if code & 7 < 6 => {
                let op = code >> 3;
                match code & 7 {
                    0 | 1 => self.group_one(op, size, i.rm, Source::Reg(i.reg)),
                    2 | 3 => {
                        if size < 2 && matches!(op, alu::ADC | alu::SBB) {
                            return self.rare();
                        }
                        let b = self.value(size, i.rm, T[1]);
                        self.compute(op, size, Rm::Reg(i.reg), Source::Reg(b));
                    }
                    _ => self.group_one(op, size, Rm::Reg(RAX), Source::Imm(i.imm)),
                }
            }
            0x50..=0x57 => {
                let Rm::Reg(r) = i.rm else { return self.undefined() };
                if i.small {
                    return self.undefined();
                }
                self.push_value(r);
            }
            0x58..=0x5f => {
                let Rm::Reg(r) = i.rm else { return self.undefined() };
                if i.small {
                    return self.undefined();
                }
                self.touch();
                if r == RSP {
                    self.put(pop(T[0]));
                    self.put(mov_wide(RSP, T[0]));
                } else {
                    self.put(pop(r));
                }
            }
            0x63 => {
                let size = i.size();
                match i.rm {
                    Rm::Mem(m) if size == 3 => {
                        self.touch();
                        let at = self.place(m);
                        self.load(2, i.reg, at);
                        self.put(sxtw(i.reg, i.reg));
                    }
                    Rm::Reg(r) if size == 3 => self.put(sxtw(i.reg, r)),
                    rm => {
                        let v = self.value(size, rm, T[0]);
                        self.set(size, i.reg, v);
                    }
                }
            }
            0x68 | 0x6a => {
                self.constant(T[0], i.imm as u64);
                self.push_value(T[0]);
            }
            0x69 | 0x6b => {
                let a = self.value(i.size(), i.rm, T[0]);
                self.constant_of(T[1], i.size(), i.imm);
                self.multiply(a, T[1]);
            }
            0x70..=0x7f => self.jump_if(code & 15, i.imm as u64),
            0x80 | 0x81 | 0x83 => {
                let size = if code == 0x80 { 0 } else { i.size() };
                self.group_one(i.group(), size, i.rm, Source::Imm(i.imm));
            }
            0x84 | 0x85 => {
                let a = self.value(size, i.rm, T[0]);
                let b = self.get(size, i.reg, T[1]);
                self.alu(alu::TEST, size, a, Source::Reg(b), T[0]);
            }
            0x86 | 0x87 => self.exchange(size),
            0x88 | 0x89 => match i.rm {
                Rm::Reg(r) => {
                    let v = self.get(size, i.reg, T[0]);
                    self.set(size, r, v);
                }
                rm => {
                    let v = self.get(size, i.reg, T[0]);
                    self.write(size, rm, v);
                }
            },
            0x8a | 0x8b => match i.rm {
                Rm::Mem(m) if size >= 2 => {
                    self.touch();
                    let at = self.place(m);
                    self.load(size, i.reg, at);
                }
                rm => {
                    let v = self.value(size, rm, T[0]);
                    self.set(size, i.reg, v);
                }
            },
            0x8d => {
                let Rm::Mem(m) = i.rm else { return self.undefined() };
                let at = self.place(m);
                match (i.size(), at.index) {
                    (3, Some((x, s))) => self.put(shifted(ADD | WIDE, i.reg, at.base, x, Shift::Lsl, s)),
                    (3, None) => self.add(i.reg, at.base, at.imm),
                    (size, _) => {
                        let v = self.whole(at);
                        self.set(size, i.reg, v);
                    }
                }
            }
            0x8f => self.pop_operand(),
            // `pause`.
            0x90 if i.repeat == Prefix::F3 => self.put(YIELD),
            0x90 if i.rm == Rm::Reg(RAX) => {}
            0x90..=0x97 => {
                let Rm::Reg(r) = i.rm else { return self.undefined() };
                let size = i.size();
                self.put(mov_wide(T[0], RAX));
                self.set(size, RAX, r);
                self.set(size, r, T[0]);
            }
            0x98 => match i.size() {
                3 => self.put(sxtw(RAX, RAX)),
                2 => self.put(sbfx(RAX, RAX, 0, 16)),
                _ => {
                    self.put(sbfx(T[0], RAX, 0, 8));
                    self.set(1, RAX, T[0]);
                }
            },
            0x99 => match i.size() {
                1 => {
                    self.put(sbfx(T[0], RAX, 15, 1));
                    self.set(1, RDX, T[0]);
                }
                size => self.put(shifted(ORR | width(size), RDX, ZR, RAX, Shift::Asr, (8 << size) - 1)),
            },
            0xa8 | 0xa9 => self.alu(alu::TEST, size, RAX, Source::Imm(i.imm), T[0]),
            0xb0..=0xb7 => {
                let Rm::Reg(r) = i.rm else { return self.undefined() };
                self.constant(T[0], i.imm as u8 as u64);
                self.set(0, r, T[0]);
            }
            0xb8..=0xbf => {
                let Rm::Reg(r) = i.rm else { return self.undefined() };
                match i.size() {
                    1 => {
                        self.constant(T[0], i.imm as u16 as u64);
                        self.set(1, r, T[0]);
                    }
                    size => self.constant_of(r, size, i.imm),
                }
            }
            0xc0 | 0xc1 | 0xd0..=0xd3 => self.shift(size),
            0xc2 | 0xc3 => {
                self.touch();
                self.put(pop(T[0]));
                if code == 0xc2 {
                    self.add(RSP, RSP, i.imm as u16 as i64);
                }
                self.push(Item::Return(T[0]));
            }
            0xc6 | 0xc7 if i.group() == 0 => match i.rm {
                Rm::Reg(r) if size >= 2 => self.constant_of(r, size, i.imm),
                rm => {
                    let v = if i.imm == 0 && matches!(rm, Rm::Mem(_)) { ZR } else { T[0] };
                    if v != ZR {
                        self.constant_of(v, size, i.imm);
                    }
                    self.write(size, rm, v);
                }
            },
            0xc9 => {
                self.touch();
                self.put(mem(3, 1, T[0], RBP, 0).unwrap_or(0));
                self.add(RSP, RBP, 8);
                self.put(mov_wide(RBP, T[0]));
            }
            0xcc => {
                self.settle(self.before);
                self.push(Item::Breakpoint);
            }
            // `loop` and `jrcxz`.
            0xe2 | 0xe3 => {
                let size = if i.short { 2 } else { 3 };
                if code == 0xe2 {
                    self.put(sum_imm(SUB | width(size), RCX, RCX, 1).unwrap_or(0));
                }
                self.settle(self.live | self.taken);
                let rn = if size == 3 {
                    // The jump looks at 32 bits.
                    self.put(shifted(ORR | WIDE, T[0], RCX, RCX, Shift::Lsr, 32));
                    self.put(three(ORR, T[0], T[0], RCX));
                    T[0]
                } else {
                    RCX
                };
                self.push(Item::GotoIfZero { rn, nonzero: code == 0xe2, to: i.imm as u64 });
            }
            0xe8 => {
                self.touch();
                self.constant(T[0], i.next());
                self.put(push(T[0]));
                self.push(Item::Call(i.imm as u64, i.next()));
            }
            0xe9 | 0xeb => {
                self.settle(self.live | self.taken);
                self.push(Item::Goto(i.imm as u64));
            }
            0xf6 | 0xf7 => self.group_three(size),
            0xf5 | 0xf8 | 0xf9 => self.change_carry(code),
            0xfe | 0xff => self.group_five(size),
            // Work on texts, the flags as a number, the older unit for floating point numbers.
            0x9b..=0x9f | 0xa4..=0xa7 | 0xaa..=0xaf | 0xd8..=0xdf | 0xfc | 0xfd => self.rare(),
            _ => self.undefined(),
        }
    }

    fn two_bytes(&mut self, code: u8) {
        let i = self.line;
        let size = if code & 1 == 0 { 0 } else { i.size() };
        match code {
            0x05 => {
                self.settle(self.before);
                self.push(Item::Service(i.next()));
            }
            // Hints for the processor.
            0x0d | 0x18..=0x1f => {}
            0x31 | 0xa2 => self.rare(),
            0x40..=0x4f => self.choose(code & 15),
            0x80..=0x8f => self.jump_if(code & 15, i.imm as u64),
            0x90..=0x9f => {
                self.truth(code & 15, T[0]);
                self.write(0, i.rm, T[0]);
            }
            0xa3 | 0xab | 0xb3 | 0xbb | 0xba => self.bits(code),
            0xa4 | 0xac => {
                let n = distance(&i);
                if n == 0 {
                    // A write of 32 bits clears the upper half in every case.
                    return self.change(i.size(), i.rm, |e, v, d| {
                        e.put(three(ORR | width(i.size()), d, ZR, v));
                        d
                    });
                }
                if self.live != 0 || i.size() < 2 {
                    return self.rare();
                }
                let (size, all) = (i.size(), 8 << i.size());
                self.change(size, i.rm, |e, v, d| {
                    let (hi, lo, by) = if code == 0xa4 { (v, i.reg, all - n) } else { (i.reg, v, n) };
                    e.put(extract(size == 3, d, hi, lo, by));
                    d
                });
            }
            0xa5 | 0xad => {
                // With a count of zero, the flags stay.
                if self.live != 0 || i.size() < 2 {
                    return self.rare();
                }
                let w = width(i.size());
                let (there, back) = if code == 0xa5 { (LSLV, LSRV) } else { (LSRV, LSLV) };
                let one = if code == 0xa5 { Shift::Lsr } else { Shift::Lsl };
                self.change(i.size(), i.rm, |e, v, d| {
                    // The bits that come in go the rest of the way in two steps, because all of it is too much for one.
                    e.put(shifted(ORR | w, T[2], ZR, i.reg, one, 1));
                    e.put(three(ORN | w, T[3], ZR, RCX));
                    e.put(three(back | w, T[2], T[2], T[3]));
                    e.put(three(there | w, d, v, RCX));
                    e.put(three(ORR | w, d, d, T[2]));
                    d
                });
            }
            0xaf => {
                let b = self.value(i.size(), i.rm, T[1]);
                self.multiply(i.reg, b);
            }
            0xb0 | 0xb1 => self.compare_exchange(size),
            0xb6 | 0xb7 | 0xbe | 0xbf => self.extend(code),
            0xb8 if i.repeat == Prefix::F3 => {
                let size = i.size();
                let v = self.value(size, i.rm, T[0]);
                let v = self.whole_number(size, v);
                self.put(to_vector(true, V, v));
                self.put(count_ones(V));
                self.put(sum_of_bytes(V));
                self.put(from_vector(false, T[0], V));
                self.set(size, i.reg, T[0]);
                self.flags_of(T[0], 2);
                if self.live & P != 0 {
                    // Never even.
                    self.constant(PARITY, 1);
                }
            }
            0xbc | 0xbd => self.find_bit(code == 0xbd),
            0xc0 | 0xc1 => self.exchange_add(size),
            0xc3 => self.write(i.size(), i.rm, i.reg),
            0xc7 if i.group() == 1 => self.compare_exchange_pair(),
            0xc8..=0xcf => {
                let Rm::Reg(r) = i.rm else { return self.undefined() };
                self.put(two(if i.wide { REV_WIDE } else { REV }, r, r));
            }
            0xae => self.group_fences(),
            _ => self.vector(),
        }
    }

    /// The bits of a register up to a size, with zeros above.
    pub(super) fn whole_number(&mut self, size: u8, r: u8) -> u8 {
        match size {
            3 => return r,
            2 => self.put(mov(T[0], r)),
            _ => self.put(ubfx(T[0], r, 0, 8 << size)),
        }
        T[0]
    }

    // Sums and logical operations.

    /// An operation whose result goes to its first operand.
    fn group_one(&mut self, op: u8, size: u8, rm: Rm, b: Source) {
        let in_memory = matches!(rm, Rm::Mem(_));
        let carries = matches!(op, alu::ADC | alu::SBB);
        // An operation that reads the carry must not change it before a write that can fault.
        if carries && (size < 2 || in_memory) {
            return self.rare();
        }
        if self.line.lock && in_memory {
            return self.locked(op, size, b);
        }
        let b = match b {
            Source::Reg(r) => Source::Reg(self.get(size, r, T[1])),
            other => other,
        };
        self.compute(op, size, rm, b);
    }

    fn compute(&mut self, op: u8, size: u8, rm: Rm, b: Source) {
        if op == alu::CMP {
            let a = self.value(size, rm, T[0]);
            return self.alu(op, size, a, b, T[0]);
        }
        // A register is cleared with itself.
        if let (alu::XOR, Rm::Reg(r), Source::Reg(o)) = (op, rm, b)
            && r == o
            && size >= 2
        {
            self.constant(r, 0);
            return self.flags_of(r, 2);
        }
        self.change(size, rm, |e, a, d| {
            e.alu(op, size, a, b, d);
            d
        });
    }

    /// Computes with two operands into `d` and sets the flags that somebody reads. Of a result with less than 32 bits, only
    /// that many are right. Comparisons can use `d` too.
    pub(super) fn alu(&mut self, op: u8, size: u8, a: u8, b: Source, d: u8) {
        if size < 2 {
            return self.alu_small(op, size, a, b, d);
        }
        let w = width(size);
        let sets = self.live & !P != 0;
        let parity = self.live & P != 0;
        match op {
            alu::ADC | alu::SBB => {
                let add = op == alu::ADC;
                match (self.form, add) {
                    (Form::Usual, true) | (Form::Plain, false) => self.put(CFINV),
                    (Form::Float, _) => {
                        self.settle(C);
                        if add {
                            self.put(CFINV);
                        }
                    }
                    _ => {}
                }
                let b = self.in_register(size, b, T[1]);
                let word = match (add, sets) {
                    (true, false) => ADC,
                    (true, true) => ADCS,
                    (false, false) => SBC,
                    (false, true) => SBCS,
                };
                self.put(three(word | w, d, a, b));
                self.set_form(if add { Form::Plain } else { Form::Usual });
            }
            alu::ADD | alu::SUB | alu::CMP => {
                let add = op == alu::ADD;
                if op == alu::CMP && !sets && !parity {
                    return;
                }
                let d = if op == alu::CMP && !parity { ZR } else { d };
                let word = match (add, sets || d == ZR) {
                    (true, false) => ADD,
                    (true, true) => ADDS,
                    (false, false) => SUB,
                    (false, true) => SUBS,
                };
                self.sum(word | w, d, a, b, size);
                self.set_form(if add { Form::Plain } else { Form::Usual });
            }
            _ => {
                let word = match op {
                    alu::OR => ORR,
                    alu::XOR => EOR,
                    _ if sets => ANDS,
                    _ => AND,
                };
                if op == alu::TEST && !sets && !parity {
                    return;
                }
                let d = if op == alu::TEST && !parity { ZR } else { d };
                let by_constant = match b {
                    Source::Imm(v) => {
                        logic_imm_any(word | w, d, a, if size == 3 { v as u64 } else { v as u32 as u64 })
                    }
                    Source::Reg(_) => None,
                };
                match by_constant {
                    Some(x) => self.put(x),
                    None => {
                        let b = self.in_register(size, b, T[1]);
                        self.put(three(word | w, d, a, b));
                    }
                }
                if sets && word != ANDS {
                    self.put(three(ANDS | w, ZR, d, d));
                }
                self.set_form(Form::Plain);
            }
        }
        self.note_parity(d);
    }

    pub(super) fn in_register(&mut self, size: u8, b: Source, free: u8) -> u8 {
        match b {
            Source::Reg(r) => r,
            Source::Imm(v) => {
                self.constant_of(free, size, v);
                free
            }
        }
    }

    /// `op` is one of the sums. A negative constant is the other operation with a positive one, also for the flags.
    fn sum(&mut self, op: u32, d: u8, a: u8, b: Source, size: u8) {
        let word = match b {
            Source::Reg(r) => return self.put(three(op, d, a, r)),
            Source::Imm(v) => {
                let v = if size == 3 { v } else { v as i32 as i64 };
                let turned = if v < 0 { op ^ 0x4000_0000 } else { op };
                u32::try_from(v.unsigned_abs()).ok().and_then(|v| sum_imm(turned, d, a, v))
            }
        };
        match word {
            Some(w) => self.put(w),
            None => {
                let b = self.in_register(size, b, T[1]);
                self.put(three(op, d, a, b));
            }
        }
    }

    /// The same for 8 and 16 bits. The operands go to the upper end of a word when all flags matter.
    fn alu_small(&mut self, op: u8, size: u8, a: u8, b: Source, d: u8) {
        let (up, mask) = (32 - (8 << size), mask(size));
        let sets = self.live & !P != 0;
        let is_sum = matches!(op, alu::ADD | alu::SUB | alu::CMP);
        if is_sum {
            let add = op == alu::ADD;
            if !add && sets && self.live & (S | O) == 0 {
                // Numbers without a sign are enough.
                self.put(logic_imm(AND, T[2], a, mask).unwrap_or(0));
                match b {
                    Source::Imm(v) => self.sum(SUBS, d, T[2], Source::Imm((v as u32 & mask) as i64), 2),
                    Source::Reg(b) => {
                        self.put(logic_imm(AND, T[3], b, mask).unwrap_or(0));
                        self.put(three(SUBS, d, T[2], T[3]));
                    }
                }
                self.set_form(Form::Usual);
            } else if sets {
                self.put(shifted(ORR, T[2], ZR, a, Shift::Lsl, up));
                let word = if add { ADDS } else { SUBS };
                match b {
                    Source::Imm(v) => {
                        self.constant(T[3], ((v as u32) << up) as u64);
                        self.put(three(word, T[2], T[2], T[3]));
                    }
                    Source::Reg(b) => self.put(shifted(word, T[2], T[2], b, Shift::Lsl, up)),
                }
                if op != alu::CMP || self.live & P != 0 {
                    self.put(shifted(ORR, d, ZR, T[2], Shift::Lsr, up));
                }
                self.set_form(if add { Form::Plain } else { Form::Usual });
            } else if op != alu::CMP || self.live & P != 0 {
                self.sum(if add { ADD } else { SUB }, d, a, b, 2);
            }
            return self.note_parity(d);
        }
        let only_zero = self.live & S == 0;
        if let (alu::TEST, true, true, Source::Imm(v)) = (op, only_zero, sets, b)
            && self.live & P == 0
            && let Some(w) = logic_imm(ANDS, ZR, a, v as u32 & mask)
        {
            self.put(w);
            return self.set_form(Form::Plain);
        }
        let word = match op {
            alu::OR => ORR,
            alu::XOR => EOR,
            _ => AND,
        };
        let b = match b {
            Source::Imm(v) => {
                self.constant(T[3], (v as u32 & mask) as u64);
                T[3]
            }
            Source::Reg(r) => r,
        };
        self.put(three(word, d, a, b));
        self.flags_of_small(d, size);
    }

    /// The flags of a result with 8 or 16 bits, without carry and overflow.
    fn flags_of_small(&mut self, r: u8, size: u8) {
        if self.live & S != 0 {
            self.put(shifted(ORR, T[2], ZR, r, Shift::Lsl, 32 - (8 << size)));
            self.put(three(ANDS, ZR, T[2], T[2]));
            self.set_form(Form::Plain);
        } else if self.live & !P != 0 {
            self.put(logic_imm(ANDS, ZR, r, mask(size)).unwrap_or(0));
            self.set_form(Form::Plain);
        }
        self.note_parity(r);
    }

    fn change_carry(&mut self, code: u8) {
        if self.live & C == 0 {
            return;
        }
        if code == 0xf5 {
            // Nothing but the form changes.
            if self.form == Form::Float {
                self.settle(self.before);
            }
            self.form = if self.form == Form::Usual { Form::Plain } else { Form::Usual };
            return;
        }
        self.constant(T[0], (code == 0xf9) as u64);
        self.set_carry(T[0]);
    }

    /// `inc` and `dec`, which leave the carry.
    pub(super) fn step(&mut self, size: u8, rm: Rm, down: bool) {
        let in_memory = matches!(rm, Rm::Mem(_));
        if self.live & C != 0 && (in_memory || size < 2) {
            return self.rare();
        }
        let op = if down { alu::SUB } else { alu::ADD };
        if self.line.lock && in_memory {
            return self.locked(op, size, Source::Imm(1));
        }
        let keeps = self.live & C != 0;
        if keeps {
            self.settle(C);
            self.put(cset(T[3], cond::CS));
        }
        self.compute(op, size, rm, Source::Imm(1));
        if keeps {
            self.insert_flag(T[3], 29);
            self.form = Form::Usual;
        }
    }

    // Products and quotients.

    /// A product with the size of its operands, into the register of the instruction.
    fn multiply(&mut self, a: u8, b: u8) {
        let (size, d) = (self.line.size(), self.line.reg);
        let sets = self.live & (C | O) != 0;
        match size {
            3 if sets => {
                self.put(three(SMULH, T[2], a, b));
                self.put(four(MADD | WIDE, d, a, b, ZR));
                self.put(shifted(SUBS | WIDE, ZR, T[2], d, Shift::Asr, 63));
            }
            2 if sets => {
                self.put(four(SMADDL, T[2], a, b, ZR));
                self.put(mov(d, T[2]));
                self.put(shifted(ORR | WIDE, T[2], ZR, T[2], Shift::Asr, 32));
                self.put(shifted(SUBS, ZR, T[2], d, Shift::Asr, 31));
            }
            1 => {
                self.put(sbfx(T[2], a, 0, 16));
                self.put(sbfx(T[3], b, 0, 16));
                self.put(four(MADD, T[2], T[2], T[3], ZR));
                self.set(1, d, T[2]);
                if sets {
                    self.put(sbfx(T[3], T[2], 0, 16));
                    self.put(three(SUBS, ZR, T[2], T[3]));
                }
            }
            _ => self.put(four(MADD | width(size), d, a, b, ZR)),
        }
        if sets {
            self.flags_of_product();
        }
    }

    /// Carry and overflow are set when the last comparison was not equal.
    fn flags_of_product(&mut self) {
        self.put(cset(T[2], cond::NE));
        self.put(shifted(ORR, T[2], T[2], T[2], Shift::Lsl, 1));
        self.put(shifted(ORR, T[2], ZR, T[2], Shift::Lsl, 28));
        self.put(write_system(T[2], crate::a64::inst::sysreg::NZCV));
        self.form = Form::Plain;
        if self.live & C == 0 {
            self.form = Form::Usual;
        }
    }

    fn group_three(&mut self, size: u8) {
        let i = self.line;
        match i.group() {
            0 | 1 => {
                let a = self.value(size, i.rm, T[0]);
                self.alu(alu::TEST, size, a, Source::Imm(i.imm), T[0]);
            }
            2 if i.lock => self.rare(),
            2 => self.change(size, i.rm, |e, v, d| {
                e.put(three(ORN | width(size), d, ZR, v));
                d
            }),
            3 if i.lock || size < 2 && self.live != 0 => self.rare(),
            3 => self.change(size, i.rm, |e, v, d| {
                let sets = size >= 2 && e.live & !P != 0;
                e.put(three(if sets { SUBS } else { SUB } | width(size), d, ZR, v));
                if sets {
                    e.set_form(Form::Usual);
                }
                e.note_parity(d);
                d
            }),
            4 | 5 if size >= 2 => {
                let v = self.value(size, i.rm, T[0]);
                let signed = i.group() == 5;
                let sets = self.live & (C | O) != 0;
                if size == 3 {
                    self.put(three(if signed { SMULH } else { UMULH }, T[2], RAX, v));
                    self.put(four(MADD | WIDE, RAX, RAX, v, ZR));
                    self.put(mov_wide(RDX, T[2]));
                } else {
                    self.put(four(if signed { SMADDL } else { UMADDL }, T[2], RAX, v, ZR));
                    self.put(mov(RAX, T[2]));
                    self.put(lsr_wide(RDX, T[2], 32));
                }
                if sets {
                    let w = width(size);
                    match signed {
                        true => self.put(shifted(SUBS | w, ZR, RDX, RAX, Shift::Asr, (8 << size) - 1)),
                        false => self.put(three(SUBS | w, ZR, RDX, ZR)),
                    }
                    self.flags_of_product();
                }
            }
            6 | 7 if size >= 2 => self.divide(size, i.group() == 7),
            _ => self.rare(),
        }
    }

    /// Divides when the quotient surely fits. The rest is rare, and so is an error.
    fn divide(&mut self, size: u8, signed: bool) {
        let v = self.value(size, self.line.rm, T[0]);
        let rare = Item::Rare(Rare::X86(self.line));
        if size == 3 {
            // The upper half must be zero, or copies of the sign.
            match signed {
                true => self.put(shifted(SUBS | WIDE, ZR, RDX, RAX, Shift::Asr, 63)),
                false => self.put(three(SUBS | WIDE, ZR, RDX, ZR)),
            }
            // Equal from here on means that it is rare.
            self.put(compare_if(true, false, v, 0, 4, cond::EQ));
            if signed {
                self.put(compare_if(true, true, v, 1, 4, cond::NE));
            }
            self.when(cond::EQ, |e| e.push(rare));
            self.when(cond::NE, |e| {
                e.put(three(if signed { SDIV } else { UDIV } | WIDE, T[1], RAX, v));
                e.put(four(MSUB | WIDE, RDX, T[1], v, RAX));
                e.put(mov_wide(RAX, T[1]));
            });
        } else {
            self.put(mov(T[2], RAX));
            self.put(shifted(ORR | WIDE, T[2], T[2], RDX, Shift::Lsl, 32));
            // The divisor in 64 bits.
            self.put(if signed { sxtw(T[3], v) } else { mov(T[3], v) });
            self.put(three(if signed { SDIV } else { UDIV } | WIDE, T[1], T[2], T[3]));
            // The quotient must have 32 bits, and the divisor must not be zero.
            self.put(three(SUBS, ZR, T[3], ZR));
            self.put(if signed { sxtw(T[4], T[1]) } else { mov(T[4], T[1]) });
            self.put(three(EOR | WIDE, T[4], T[4], T[1]));
            self.put(compare_if(true, false, T[4], 0, 0, cond::NE));
            self.when(cond::NE, |e| e.push(rare));
            self.when(cond::EQ, |e| {
                e.put(four(MSUB | WIDE, T[2], T[1], T[3], T[2]));
                e.put(mov(RAX, T[1]));
                e.put(mov(RDX, T[2]));
            });
        }
        self.form = Form::Usual;
    }

    // Shifts and bits.

    fn shift(&mut self, size: u8) {
        let i = self.line;
        let (op, by_register) = (i.group(), matches!(i.code, 0xd2 | 0xd3));
        // A turn by 8 bits exchanges the bytes of 16.
        if size == 1 && !by_register && op < 2 && distance(&i) == 8 && self.live & (C | O) == 0 {
            return self.change(1, i.rm, |e, v, d| {
                e.put(two(REV16, d, v));
                d
            });
        }
        let n = distance(&i);
        if !by_register && n == 0 {
            if let (2, Rm::Reg(r)) = (size, i.rm) {
                self.put(mov(r, r));
            }
            return;
        }
        let flags = if op < 4 { self.live & (C | O) } else { self.live };
        let usual = matches!(op, 0 | 1 | 4..=7);
        // Overflow has a meaning only for one bit. The flags stay when a register has the distance and that is zero.
        let hard = by_register && flags != 0 || op < 4 && flags != 0 || flags & O != 0 && n == 1 || i.lock;
        if !usual || hard || size < 2 && (op < 4 || flags != 0 || by_register || n >= 8 << size) {
            return self.rare();
        }
        let w = width(size);
        self.change(size, i.rm, |e, v, d| {
            if by_register {
                let word = match op {
                    0 => {
                        // To the left by some bits is to the right by the others.
                        e.put(three(SUB, T[2], ZR, RCX));
                        e.put(three(RORV | w, d, v, T[2]));
                        return d;
                    }
                    1 => RORV,
                    5 => LSRV,
                    7 => ASRV,
                    _ => LSLV,
                };
                e.put(three(word | w, d, v, RCX));
                return d;
            }
            let all = 8 << size;
            // The last bit that goes out.
            if flags & C != 0 {
                e.put(ubfx_wide(T[3], v, if op == 5 || op == 7 { n - 1 } else { all - n }, 1));
            }
            if size < 2 {
                e.put(match op {
                    5 => ubfx(d, v, n, all - n),
                    7 => sbfx(d, v, n, all - n),
                    _ => shifted(ORR, d, ZR, v, Shift::Lsl, n),
                });
                return d;
            }
            let shift = match op {
                0 => return e.turn(size, d, v, all - n),
                1 => return e.turn(size, d, v, n),
                5 => Shift::Lsr,
                7 => Shift::Asr,
                _ => Shift::Lsl,
            };
            e.put(shifted(ORR | w, d, ZR, v, shift, n));
            d
        });
        if flags != 0 {
            let live = self.live;
            // The result is still in its register, or in that for the write.
            let d = if let Rm::Reg(r) = i.rm { r } else { T[0] };
            self.live = live & !C;
            self.flags_of(d, size);
            self.live = live;
            if live & C != 0 {
                self.put(logic_imm(EOR, T[3], T[3], 1).unwrap_or(0));
                self.insert_flag(T[3], 29);
                self.form = Form::Usual;
            }
        }
    }

    fn turn(&mut self, size: u8, d: u8, v: u8, n: u8) -> u8 {
        self.put(extract(size == 3, d, v, v, n));
        d
    }

    /// `bt`, `bts`, `btr` and `btc`.
    fn bits(&mut self, code: u8) {
        let i = self.line;
        let (size, by_constant) = (i.size(), code == 0xba);
        // 0 looks, 1 sets, 2 clears, 3 turns around.
        let op = if by_constant { i.group().wrapping_sub(4) } else { code >> 3 & 3 };
        let far = matches!(i.rm, Rm::Mem(_)) && !by_constant;
        if op > 3 {
            return self.undefined();
        }
        // A number in a register can lead to another place in memory.
        if far || size < 2 || i.lock || op != 0 && matches!(i.rm, Rm::Mem(_)) && self.before != 0 {
            return self.rare();
        }
        let w = width(size);
        let n = i.imm as u8 & ((8 << size) - 1);
        let look = |e: &mut Expand, v: u8| {
            if by_constant {
                e.put(ubfx_wide(T[1], v, n, 1));
            } else {
                e.put(three(LSRV | w, T[1], v, i.reg));
                e.put(logic_imm(AND, T[1], T[1], 1).unwrap_or(0));
            }
        };
        if op == 0 {
            let v = self.value(size, i.rm, T[0]);
            look(self, v);
            return self.set_carry(T[1]);
        }
        self.change(size, i.rm, |e, v, d| {
            look(e, v);
            e.constant(T[2], 1);
            if by_constant {
                e.put(shifted(ORR | w, T[2], ZR, T[2], Shift::Lsl, n));
            } else {
                e.put(three(LSLV | w, T[2], T[2], i.reg));
            }
            let word = match op {
                1 => ORR,
                2 => BIC,
                _ => EOR,
            };
            e.put(three(word | w, d, v, T[2]));
            d
        });
        self.set_carry(T[1]);
    }

    /// The number of the lowest or the highest bit that is set. Without one, the register keeps its value.
    fn find_bit(&mut self, highest: bool) {
        let i = self.line;
        let size = i.size();
        let v = self.value(size, i.rm, T[0]);
        let v = if size == 1 { self.whole_number(1, v) } else { v };
        let w = width(size);
        self.settle(0);
        self.put(three(ANDS | w, ZR, v, v));
        if highest {
            self.put(two(CLZ | w, T[1], v));
            self.put(logic_imm(EOR, T[1], T[1], if size == 3 { 63 } else { 31 }).unwrap_or(0));
        } else {
            self.put(two(RBIT | w, T[1], v));
            self.put(two(CLZ | w, T[1], T[1]));
        }
        if size == 1 {
            self.put(csel(T[1], T[1], i.reg, cond::NE));
            self.set(1, i.reg, T[1]);
        } else {
            // Without a bit, all of the register stays, also with 32 bits.
            self.put(csel(i.reg, T[1], i.reg, cond::NE) | WIDE);
        }
        self.set_form(Form::Plain);
        self.note_parity(T[1]);
    }

    fn extend(&mut self, code: u8) {
        let i = self.line;
        let (from, signed, size) = (code & 1, code & 8 != 0, i.size());
        let v = self.value(from, i.rm, T[0]);
        let in_memory = matches!(i.rm, Rm::Mem(_));
        let d = if size == 1 { T[0] } else { i.reg };
        match (signed, in_memory) {
            // A load has zeros above already.
            (false, true) => self.put(mov(d, v)),
            (false, false) => self.put(ubfx(d, v, 0, 8 << from)),
            (true, _) if size == 3 => self.put(sbfx_wide(d, v, 0, 8 << from)),
            (true, _) => self.put(sbfx(d, v, 0, 8 << from)),
        }
        if size == 1 {
            self.set(1, i.reg, d);
        }
    }

    /// `cmov`.
    fn choose(&mut self, cc: u8) {
        let i = self.line;
        let size = i.size();
        let v = self.value(size, i.rm, T[1]);
        let w = width(size);
        let d = if size == 1 { T[1] } else { i.reg };
        let other = i.reg;
        match self.test(cc) {
            Test::One(c) => self.put(csel(d, v, other, c) | w),
            Test::Any(a, b) => {
                self.put(csel(T[2], v, other, a) | w);
                self.put(csel(d, v, T[2], b) | w);
            }
            Test::Neither(a, b) => {
                self.put(csel(T[2], other, v, a) | w);
                self.put(csel(d, other, T[2], b) | w);
            }
            Test::Bit(r, ones) => {
                // Ones in all places when the first value is the right one.
                self.put(match ones {
                    true => three(SUB | WIDE, T[2], ZR, r),
                    false => sum_imm(SUB | WIDE, T[2], r, 1).unwrap_or(0),
                });
                self.put(three(AND | w, T[3], v, T[2]));
                self.put(three(BIC | w, T[2], other, T[2]));
                self.put(three(ORR | w, d, T[3], T[2]));
            }
        }
        if size == 1 {
            self.set(1, i.reg, d);
        }
    }
}
