//! Methods of the core library that become machine instructions.

use bareapk_vm::Method;
use bareapk_vm::compiled::layout;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AtomicRmwOp, InstBuilder, MemFlagsData, Value, types::*};

use super::{Translator, region};
use crate::known::Op;
use crate::operands::Bank;
use crate::plan::Call;

impl Translator<'_> {
    /// The value of an operation, or None if this processor has no instruction for it. The object is not null.
    pub(super) fn operation(
        &mut self,
        n: usize,
        method: &'static Method,
        op: Op,
        args: &[Value],
        call: &Call,
    ) -> Option<Value> {
        let bank = Bank::of(call.args.last().map_or(b'I', |a| a.1));
        if op == Op::CurrentThread {
            let env = self.fixed();
            return Some(self.b.ins().load(I32, env, self.env, layout::ENV_PEER));
        }
        let a = args[0];
        if op == Op::Read(b'J') {
            return self.read_long(n, method, args, call);
        }
        if let Some(done) = self.unsafe_operation(op, args) {
            return done;
        }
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
            Op::CharAt => return self.char_at(n, method, a, args[1], call),
            Op::AppendChar => return self.append_char(n, method, a, args[1], call),
            Op::SameText => return self.same_text(n, method, a, args[1], call),
            Op::IdentityHash => {
                // The same as `Env::identity_hash`, which gives 0 for null too.
                let place = ins.ushr_imm_s(a, 3);
                let x = self.b.ins().imul_imm_s(place, i64::from(0x9e37_79b1_u32 as i32));
                let high = self.b.ins().ushr_imm_s(x, 15);
                let mixed = self.b.ins().bxor(x, high);
                self.b.ins().band_imm_s(mixed, 0x0fff_ffff)
            }
            Op::Referent => {
                // The collector clears it while all threads wait.
                let at = self.heap(a);
                let offset = self.shared.referent;
                let flags = self.flags(region::FIELD + offset);
                self.b.ins().load(I32, flags, at, offset as i32)
            }
            _ => return None,
        })
    }

    /// The operations of `Unsafe`. The arguments are the `Unsafe`, an object or null, an offset, and values.
    fn unsafe_operation(&mut self, op: Op, args: &[Value]) -> Option<Option<Value>> {
        let (Op::Read(letter)
        | Op::ReadVolatile(letter)
        | Op::WriteVolatile(letter)
        | Op::CompareAndSet(letter)
        | Op::GetAndAdd(letter)
        | Op::GetAndSet(letter)) = op
        else {
            return None;
        };
        // Without an object the offset is an address.
        let object = self.heap(args[1]);
        let zero = self.constant(0);
        let start = self.b.ins().select(args[1], object, zero);
        let at = self.b.ins().iadd(start, args[2]);
        Some(self.atomic(op, letter, args[1], at, &args[3..]))
    }

    /// `Unsafe.getLong` of an object. The field `Class.methods` has nothing in memory, and only the native method knows its
    /// value.
    fn read_long(
        &mut self,
        n: usize,
        method: &'static Method,
        args: &[Value],
        call: &Call,
    ) -> Option<Value> {
        let (plain, special, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(special);
        let result = self.b.append_block_param(next, I64);
        let field = i64::from(self.vm.class_methods_offset());
        let is_special = self.b.ins().icmp_imm_s(IntCC::Equal, args[2], field);
        self.b.ins().brif(is_special, special, &[], plain, &[]);
        self.b.switch_to_block(special);
        self.b.seal_block(special);
        let made = self.call_native(n, method, call, args)?;
        self.b.ins().jump(next, &[made.into()]);
        self.b.switch_to_block(plain);
        self.b.seal_block(plain);
        let read = self.unsafe_operation(Op::Read(b'J'), args)??;
        self.b.ins().jump(next, &[read.into()]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Some(result)
    }

    /// Reads or changes a variable in one step.
    /// `object` has the variable. Null stands for the memory of the host, which has no references.
    pub(super) fn atomic(
        &mut self,
        op: Op,
        letter: u8,
        object: Value,
        at: Value,
        values: &[Value],
    ) -> Option<Value> {
        let ty = if letter == b'J' { I64 } else { I32 };
        // The place can be any field or element, so nobody may keep or move this access.
        let flags = MemFlagsData::trusted().with_volatile(true);
        let made = match op {
            Op::Read(_) => Some(self.b.ins().load(ty, flags, at, 0)),
            Op::ReadVolatile(_) => Some(self.b.ins().atomic_load(ty, flags, at)),
            Op::WriteVolatile(_) => {
                self.b.ins().atomic_store(flags, values[0], at);
                None
            }
            Op::CompareAndSet(_) => {
                let old = self.b.ins().atomic_cas(flags, at, values[0], values[1]);
                let is = self.b.ins().icmp(IntCC::Equal, old, values[0]);
                Some(self.b.ins().uextend(I32, is))
            }
            Op::GetAndAdd(_) => Some(self.b.ins().atomic_rmw(ty, flags, AtomicRmwOp::Add, at, values[0])),
            _ => Some(self.b.ins().atomic_rmw(ty, flags, AtomicRmwOp::Xchg, at, values[0])),
        };
        // Without an object the note is for the place zero, which nobody asks for.
        match op {
            Op::WriteVolatile(b'L') | Op::GetAndSet(b'L') => self.note_refs(values[0], object),
            Op::CompareAndSet(b'L') => self.note_refs(values[1], object),
            _ => {}
        }
        made
    }

    /// Adds a character to a builder that has one byte for each, if there is room. The native method does all else.
    fn append_char(
        &mut self,
        n: usize,
        method: &'static Method,
        builder: Value,
        character: Value,
        call: &Call,
    ) -> Option<Value> {
        let [value, coder, count] = self.vm.builder_offsets();
        let at = self.heap(builder);
        let [of_value, of_coder, of_count] = [value, coder, count].map(|f| self.flags(region::FIELD + f));
        let (small, room, slow, next) =
            (self.b.create_block(), self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let result = self.b.append_block_param(next, I32);
        let array = self.b.ins().load(I32, of_value, at, value as i32);
        let is_wide = self.b.ins().uload8(I32, of_coder, at, coder as i32);
        let length = self.b.ins().load(I32, of_count, at, count as i32);
        // The upper half of a wide character counts like the mark of a wide builder.
        let high = self.b.ins().ushr_imm_s(character, 8);
        let high = self.b.ins().bor(high, is_wide);
        let is_there = self.b.ins().icmp_imm_s(IntCC::NotEqual, array, 0);
        let fits = self.b.ins().icmp_imm_s(IntCC::Equal, high, 0);
        let fits = self.b.ins().band(fits, is_there);
        self.b.ins().brif(fits, small, &[], slow, &[]);
        self.b.switch_to_block(small);
        self.b.seal_block(small);
        let data = self.heap(array);
        let lengths = self.flags(region::LENGTH);
        let most = self.b.ins().load(I32, lengths, data, layout::ARRAY_LENGTH as i32);
        let has_room = self.b.ins().icmp(IntCC::UnsignedLessThan, length, most);
        self.b.ins().brif(has_room, room, &[], slow, &[]);
        self.b.switch_to_block(room);
        self.b.seal_block(room);
        self.b.seal_block(slow);
        let index = self.b.ins().uextend(I64, length);
        let place = self.b.ins().iadd(data, index);
        let bytes = self.flags(region::ELEMENTS);
        self.b.ins().istore8(bytes, character, place, layout::array_data(0) as i32);
        let more = self.b.ins().iadd_imm_s(length, 1);
        self.b.ins().store(of_count, more, at, count as i32);
        self.b.ins().jump(next, &[builder.into()]);
        self.b.switch_to_block(slow);
        let made = self.call_native(n, method, call, &[builder, character])?;
        self.b.ins().jump(next, &[made.into()]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Some(result)
    }

    /// Compares a string with an object. Most answers need no look at the characters: it is the same object, or null, or
    /// something else than a string, or a string with another length.
    fn same_text(
        &mut self,
        n: usize,
        method: &'static Method,
        string: Value,
        other: Value,
        call: &Call,
    ) -> Option<Value> {
        let (one, two) = (self.b.create_block(), self.b.create_block());
        let (kind, length, text, next) =
            (self.b.create_block(), self.b.create_block(), self.b.create_block(), self.b.create_block());
        let result = self.b.append_block_param(next, I32);
        let (no, yes) = (self.int(0), self.int(1));
        let is_same = self.b.ins().icmp(IntCC::Equal, string, other);
        self.b.ins().brif(is_same, one, &[], two, &[]);
        self.b.switch_to_block(one);
        self.b.seal_block(one);
        self.b.ins().jump(next, &[yes.into()]);
        self.b.switch_to_block(two);
        self.b.seal_block(two);
        self.b.ins().brif(other, kind, &[], next, &[no.into()]);
        self.b.switch_to_block(kind);
        self.b.seal_block(kind);
        let (own, its) = (self.class_word(string), self.class_word(other));
        let is_string = self.b.ins().icmp(IntCC::Equal, own, its);
        self.b.ins().brif(is_string, length, &[], next, &[no.into()]);
        self.b.switch_to_block(length);
        self.b.seal_block(length);
        // The word also tells how wide the characters are. Text that fits into 8 bits is always stored so.
        let fixed = self.fixed();
        let [own, its] = [string, other].map(|s| {
            let at = self.heap(s);
            self.b.ins().load(I32, fixed, at, layout::STRING_COUNT as i32)
        });
        let is_as_long = self.b.ins().icmp(IntCC::Equal, own, its);
        self.b.ins().brif(is_as_long, text, &[], next, &[no.into()]);
        self.b.switch_to_block(text);
        self.b.seal_block(text);
        let v = self.call_native(n, method, call, &[string, other])?;
        self.b.ins().jump(next, &[v.into()]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Some(result)
    }

    /// One character of a string, which has 8 or 16 bits for each.
    fn char_at(
        &mut self,
        n: usize,
        method: &'static Method,
        string: Value,
        index: Value,
        call: &Call,
    ) -> Option<Value> {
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
