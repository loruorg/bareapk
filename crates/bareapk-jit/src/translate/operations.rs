//! Methods of the core library that become machine instructions.

use bareapk_vm::compiled::layout;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types::*};

use super::Translator;
use crate::known::Op;
use crate::operands::Bank;
use crate::plan::{Call, Target};

impl Translator<'_> {
    /// The value of an operation, or None if this processor has no instruction for it. The object is not null.
    pub(super) fn operation(&mut self, n: usize, op: Op, args: &[Value], call: &Call) -> Option<Value> {
        let bank = Bank::of(call.args.last().map_or(b'I', |a| a.1));
        let a = args[0];
        let ins = self.b.ins();
        Some(match op {
            Op::Sqrt => ins.sqrt(a),
            Op::Floor | Op::Ceil | Op::Rint if !self.shared.isa.has_round() => return None,
            Op::Floor => ins.floor(a),
            Op::Ceil => ins.ceil(a),
            Op::Rint => ins.nearest(a),
            Op::Abs if matches!(bank, Bank::Float | Bank::Double) => ins.fabs(a),
            Op::Abs => {
                let negative = ins.ineg(a);
                let is_negative = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, a, 0);
                self.b.ins().select(is_negative, negative, a)
            }
            Op::MultiplyHigh => ins.smulhi(a, args[1]),
            Op::Bits => self.convert(a, bank.other()),
            Op::CountOnes | Op::LeadingZeros | Op::TrailingZeros => {
                let v = match op {
                    Op::CountOnes => ins.popcnt(a),
                    Op::LeadingZeros => ins.clz(a),
                    _ => ins.ctz(a),
                };
                if bank == Bank::Long { self.b.ins().ireduce(I32, v) } else { v }
            }
            Op::ReverseBytes => ins.bswap(a),
            Op::GetClass => {
                let class = self.class_word(a);
                let at = self.heap(class);
                let fixed = self.fixed();
                self.b.ins().load(I32, fixed, at, layout::CLASS_OBJECT)
            }
            Op::CharAt => return self.char_at(n, a, args[1], call),
        })
    }

    /// One character of a string, which has 8 or 16 bits for each.
    fn char_at(&mut self, n: usize, string: Value, index: Value, call: &Call) -> Option<Value> {
        let Target::Op(method, _) = call.target else { return None };
        let at = self.heap(string);
        let fixed = self.fixed();
        let count = self.b.ins().load(I32, fixed, at, layout::STRING_COUNT as i32);
        let length = self.b.ins().ushr_imm_s(count, 1);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, index, length);
        let (look, small, large, bad, next) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        self.b.set_cold_block(bad);
        let result = self.b.append_block_param(next, I32);
        self.b.ins().brif(inside, look, &[], bad, &[]);
        self.b.switch_to_block(bad);
        self.b.seal_block(bad);
        // The method itself throws the right exception.
        let v = self.call_native(n, method, call, &[string, index])?;
        self.b.ins().jump(next, &[v.into()]);
        self.b.switch_to_block(look);
        self.b.seal_block(look);
        let wide = self.b.ins().band_imm_s(count, 1);
        let index = self.b.ins().uextend(I64, index);
        self.b.ins().brif(wide, large, &[], small, &[]);
        for (block, is_wide) in [(small, false), (large, true)] {
            self.b.switch_to_block(block);
            self.b.seal_block(block);
            let distance = if is_wide { self.b.ins().ishl_imm_s(index, 1) } else { index };
            let place = self.b.ins().iadd(at, distance);
            let data = layout::STRING_DATA as i32;
            let v = if is_wide {
                self.b.ins().uload16(I32, fixed, place, data)
            } else {
                self.b.ins().uload8(I32, fixed, place, data)
            };
            self.b.ins().jump(next, &[v.into()]);
        }
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Some(result)
    }
}
