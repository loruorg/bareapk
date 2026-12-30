//! Constants, moves, arithmetic, comparisons and branches.

use bareapk_dex::{Insn, Payload};
use bareapk_vm::compiled::helper;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{InstBuilder, Value, types::*};
use cranelift_frontend::Switch;

use super::{Compared, Translator};
use crate::Refused;
use crate::operands::Bank::{self, *};

impl Translator<'_> {
    pub(super) fn compute(&mut self, n: usize, i: &Insn) {
        match i.code {
            0x01..=0x06 => {
                let banks = if i.code < 0x04 { [Int, Float] } else { [Long, Double] };
                let wanted = self.scope.body.facts.wanted[n];
                // Each kind moves on its own, so no value changes its kind only because of a move.
                let values = banks.map(|b| (wanted & b.bit() != 0).then(|| self.get(i.b, b)));
                for (bank, value) in banks.into_iter().zip(values) {
                    if let Some(v) = value {
                        self.define(i.a, bank, v, bank.bit());
                    }
                }
            }
            0x07..=0x09 => {
                let v = self.get(i.b, Int);
                self.set(n, Int, v);
            }
            0x12..=0x19 => self.constants(n, i),
            0x2d..=0x31 => self.compare(n, i),
            0x7b..=0x8f => self.unary(n, i),
            0x90..=0xaf => {
                let (left, right) = operand_banks(i.code);
                let (a, b) = (self.get(i.b, left), self.get(i.c, right));
                self.binary(n, i.code, a, b);
            }
            0xb0..=0xcf => {
                let code = i.code - 0x20;
                let (left, right) = operand_banks(code);
                let (a, b) = (self.get(i.a, left), self.get(i.b, right));
                self.binary(n, code, a, b);
            }
            _ => {
                // The operations with 16 bits come first, those with 8 bits have the shifts too.
                let a = self.get(i.b, Int);
                let b = self.b.ins().iconst(I32, i64::from(i.literal as i32 as u32));
                let kind = if i.code < 0xd8 { i.code - 0xd0 } else { i.code - 0xd8 };
                match kind {
                    1 => self.binary(n, 0x91, b, a),
                    // The place of the subtraction in the other list has the same operation the other way round.
                    0 | 2..=7 => self.binary(n, 0x90 + kind, a, b),
                    _ => self.binary(n, 0x98 + kind - 8, a, b),
                }
            }
        }
    }

    fn constants(&mut self, n: usize, i: &Insn) {
        let wanted = self.scope.body.facts.wanted[n];
        let bits = i.literal;
        for bank in Bank::ALL.into_iter().filter(|b| wanted & b.bit() != 0) {
            let v = match bank {
                Int => self.b.ins().iconst(I32, i64::from(bits as u32)),
                Float => self.b.ins().f32const(f32::from_bits(bits as u32)),
                Long => self.b.ins().iconst(I64, bits),
                Double => self.b.ins().f64const(f64::from_bits(bits as u64)),
            };
            self.define(i.a, bank, v, bank.bit());
        }
    }

    fn unary(&mut self, n: usize, i: &Insn) {
        let from = match i.code {
            0x7b | 0x7c | 0x81..=0x83 | 0x8d..=0x8f => Int,
            0x7d | 0x7e | 0x84..=0x86 => Long,
            0x7f | 0x87..=0x89 => Float,
            _ => Double,
        };
        let v = self.get(i.b, from);
        let ins = self.b.ins();
        let (bank, v) = match i.code {
            0x7b | 0x7d => (from, ins.ineg(v)),
            0x7c | 0x7e => (from, ins.bnot(v)),
            0x7f | 0x80 => (from, ins.fneg(v)),
            0x81 => (Long, ins.sextend(I64, v)),
            0x82 | 0x85 => (Float, ins.fcvt_from_sint(F32, v)),
            0x83 | 0x86 => (Double, ins.fcvt_from_sint(F64, v)),
            0x84 => (Int, ins.ireduce(I32, v)),
            0x87 | 0x8a => (Int, ins.fcvt_to_sint_sat(I32, v)),
            0x88 | 0x8b => (Long, ins.fcvt_to_sint_sat(I64, v)),
            0x89 => (Double, ins.fpromote(F64, v)),
            0x8c => (Float, ins.fdemote(F32, v)),
            0x8d => {
                let low = ins.ireduce(I8, v);
                (Int, self.b.ins().sextend(I32, low))
            }
            0x8e => {
                let low = ins.ireduce(I16, v);
                (Int, self.b.ins().uextend(I32, low))
            }
            _ => {
                let low = ins.ireduce(I16, v);
                (Int, self.b.ins().sextend(I32, low))
            }
        };
        self.set(n, bank, v);
    }

    /// One of the operations with three registers, by its code.
    fn binary(&mut self, n: usize, code: u8, a: Value, b: Value) {
        let bank = operand_banks(code).0;
        let v = match code {
            0x93 | 0x94 | 0x9e | 0x9f => self.divide(n, matches!(code, 0x94 | 0x9f), a, b),
            0xaa => self.remainder(helper::REMAINDER_F, a, b),
            0xaf => self.remainder(helper::REMAINDER_D, a, b),
            _ => {
                let ins = self.b.ins();
                match code {
                    0x90 | 0x9b => ins.iadd(a, b),
                    0x91 | 0x9c => ins.isub(a, b),
                    0x92 | 0x9d => ins.imul(a, b),
                    0x95 | 0xa0 => ins.band(a, b),
                    0x96 | 0xa1 => ins.bor(a, b),
                    0x97 | 0xa2 => ins.bxor(a, b),
                    // The low bits of the distance count, as in Java.
                    0x98 | 0xa3 => ins.ishl(a, b),
                    0x99 | 0xa4 => ins.sshr(a, b),
                    0x9a | 0xa5 => ins.ushr(a, b),
                    0xa6 | 0xab => ins.fadd(a, b),
                    0xa7 | 0xac => ins.fsub(a, b),
                    0xa8 | 0xad => ins.fmul(a, b),
                    _ => ins.fdiv(a, b),
                }
            }
        };
        self.set(n, bank, v);
    }

    fn remainder(&mut self, h: helper::Helper, a: Value, b: Value) -> Value {
        self.call_helper(h, &[a, b]).unwrap_or(a)
    }

    fn divide(&mut self, n: usize, remainder: bool, a: Value, b: Value) -> Value {
        let known = match self.b.func.dfg.value_def(b).inst().map(|i| self.b.func.dfg.insts[i]) {
            Some(cranelift_codegen::ir::InstructionData::UnaryImm { imm, .. }) => Some(imm.bits()),
            _ => None,
        };
        let is_minus_one = |v: i64| v as i32 == -1;
        if known.is_none_or(|v| v == 0) {
            self.guard(b, |t| t.throw(n, helper::DIVISION, &[]));
        }
        if known.is_some_and(|v| v != 0 && !is_minus_one(v)) {
            return if remainder { self.b.ins().srem(a, b) } else { self.b.ins().sdiv(a, b) };
        }
        // The processor or Cranelift would trap for the smallest number divided by -1, where Java wraps.
        let minus = self.b.ins().icmp_imm_s(IntCC::Equal, b, -1);
        let ty = self.b.func.dfg.value_type(b);
        let one = self.b.ins().iconst(ty, 1);
        let safe = self.b.ins().select(minus, one, b);
        if remainder {
            return self.b.ins().srem(a, safe);
        }
        let quotient = self.b.ins().sdiv(a, safe);
        let negative = self.b.ins().ineg(a);
        self.b.ins().select(minus, negative, quotient)
    }

    fn compare(&mut self, n: usize, i: &Insn) {
        let bank = match i.code {
            0x2d | 0x2e => Float,
            0x2f | 0x30 => Double,
            _ => Long,
        };
        let (a, b) = (self.get(i.b, bank), self.get(i.c, bank));
        let compared = match i.code {
            0x31 => Compared::Longs(a, b),
            0x2d | 0x2f => Compared::Floats(a, b, -1),
            _ => Compared::Floats(a, b, 1),
        };
        // The branch behind it uses the comparison itself, and then nobody needs this number.
        let above = self.test(compared, IntCC::SignedGreaterThan);
        let below = self.test(compared, IntCC::SignedLessThan);
        let (above, below) = (self.b.ins().uextend(I32, above), self.b.ins().uextend(I32, below));
        let v = self.b.ins().isub(above, below);
        self.set(n, Int, v);
        self.scope.compared = Some((i.a, compared));
    }

    /// Compares the result of a comparison with zero, without making it a number.
    fn test(&mut self, compared: Compared, how: IntCC) -> Value {
        match compared {
            Compared::Longs(a, b) => self.b.ins().icmp(how, a, b),
            Compared::Floats(a, b, unordered) => {
                let how = match (how, unordered < 0) {
                    (IntCC::Equal, _) => FloatCC::Equal,
                    (IntCC::NotEqual, _) => FloatCC::NotEqual,
                    (IntCC::SignedLessThan, true) => FloatCC::UnorderedOrLessThan,
                    (IntCC::SignedLessThan, false) => FloatCC::LessThan,
                    (IntCC::SignedLessThanOrEqual, true) => FloatCC::UnorderedOrLessThanOrEqual,
                    (IntCC::SignedLessThanOrEqual, false) => FloatCC::LessThanOrEqual,
                    (IntCC::SignedGreaterThan, true) => FloatCC::GreaterThan,
                    (IntCC::SignedGreaterThan, false) => FloatCC::UnorderedOrGreaterThan,
                    (_, true) => FloatCC::GreaterThanOrEqual,
                    (_, false) => FloatCC::UnorderedOrGreaterThanOrEqual,
                };
                self.b.ins().fcmp(how, a, b)
            }
        }
    }

    pub(super) fn branch(&mut self, n: usize, i: &Insn, block: usize) -> Result<(), Refused> {
        let next = self.scope.body.flow.blocks[block].next.clone();
        if matches!(i.code, 0x2b | 0x2c) {
            return self.switch(n, i, &next);
        }
        let how = [
            IntCC::Equal,
            IntCC::NotEqual,
            IntCC::SignedLessThan,
            IntCC::SignedGreaterThanOrEqual,
            IntCC::SignedGreaterThan,
            IntCC::SignedLessThanOrEqual,
        ];
        let test = if i.code < 0x38 {
            let (a, b) = (self.get(i.a, Int), self.get(i.b, Int));
            // `a < b`, `a >= b`, `a > b` and `a <= b`: the first two limit `a`, the others `b`.
            match i.code {
                0x34 | 0x35 => self.note_comparison(n, a, b),
                0x36 | 0x37 => self.note_comparison(n, b, a),
                _ => {}
            }
            self.b.ins().icmp(how[usize::from(i.code - 0x32)], a, b)
        } else {
            let how = how[usize::from(i.code - 0x38)];
            match self.scope.compared {
                Some((r, compared)) if r == i.a => self.test(compared, how),
                _ => {
                    let a = self.get(i.a, Int);
                    self.b.ins().icmp_imm_s(how, a, 0)
                }
            }
        };
        let (yes, no) = (self.scope.blocks[next[0]], self.scope.blocks[next[1]]);
        self.b.ins().brif(test, yes, &[], no, &[]);
        Ok(())
    }

    fn switch(&mut self, n: usize, i: &Insn, next: &[usize]) -> Result<(), Refused> {
        let code = self.scope.body.source.code().ok_or(Refused::Damaged)?;
        let at = self.scope.body.flow.insns[n].pc.wrapping_add_signed(i.offset) as usize;
        let cases = Payload::decode(code.insns, at).map_err(|_| Refused::Damaged)?.cases();
        let (otherwise, targets) = next.split_last().ok_or(Refused::Damaged)?;
        let mut switch = Switch::new();
        for ((key, _), to) in cases.iter().zip(targets) {
            let key = u128::from(*key as u32);
            // The first of two equal keys counts.
            if !switch.entries().contains_key(&key) {
                switch.set_entry(key, self.scope.blocks[*to]);
            }
        }
        let value = self.get(i.a, Int);
        switch.emit(&mut self.b, value, self.scope.blocks[*otherwise]);
        Ok(())
    }
}

/// The kinds of the operands of an operation with three registers.
fn operand_banks(code: u8) -> (Bank, Bank) {
    match code {
        0x90..=0x9a => (Int, Int),
        0x9b..=0xa2 => (Long, Long),
        0xa3..=0xa5 => (Long, Int),
        0xa6..=0xaa => (Float, Float),
        _ => (Double, Double),
    }
}
