//! Objects, arrays, fields, types and monitors.

use bareapk_dex::Insn;
use bareapk_vm::Class;
use bareapk_vm::compiled::{FieldPlace, TypeFacts, helper, layout};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, InstructionData, MemFlagsData, Opcode, Value, ValueDef, types::*};

use super::{Translator, region};
use crate::Refused;
use crate::names::Text;
use crate::operands::Bank;

impl Translator<'_> {
    /// The address of an offset in the memory of the runtime.
    pub(super) fn heap(&mut self, offset: Value) -> Value {
        let wide = self.b.ins().uextend(I64, offset);
        self.b.ins().iadd(self.base, wide)
    }

    /// The number of the class of an object that is not null.
    pub(super) fn class_word(&mut self, object: Value) -> Value {
        let at = self.heap(object);
        let fixed = self.fixed();
        self.b.ins().load(I32, fixed, at, layout::CLASS_WORD as i32)
    }

    pub(super) fn access(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        if self.known_object(n, i)? {
            return Ok(());
        }
        match i.code {
            0x1a | 0x1b => {
                let v = match self.names.string(&self.scope.body.source, i.index) {
                    Text::Known(known) => self.int(known),
                    Text::At(place) => self.string_at(n, place, i.index)?,
                    Text::Unknown => self.by_index(n, helper::STRING, i.index)?,
                };
                self.set(n, Bank::Int, v);
            }
            0x1c => {
                let v = match self.names.class(&self.scope.body.source, i.index) {
                    Some(c) if self.names.has_fixed_object(c) => self.int(self.names.facts(c).object),
                    Some(c) => self.object_of(c),
                    None => self.by_index(n, helper::CLASS, i.index)?,
                };
                self.set(n, Bank::Int, v);
            }
            0x1d | 0x1e => {
                let object = self.get(i.a, Bank::Int);
                self.call_checked(n, if i.code == 0x1d { helper::ENTER } else { helper::EXIT }, &[object]);
            }
            0x1f => self.check_cast(n, i)?,
            0x20 => self.instance_of(n, i)?,
            0x21 => {
                let array = self.get(i.b, Bank::Int);
                if !self.scope.body.facts.not_null[n] {
                    self.guard(array, |t| t.throw(n, helper::NULL_LENGTH, &[]));
                }
                let v = self.length(array);
                self.set(n, Bank::Int, v);
            }
            0x22 => self.new_object(n, i)?,
            0x23 => self.new_array(n, i)?,
            0x24 | 0x25 => {
                let v = self.filled_array(n, i)?;
                self.scope.result = v.map(|v| (v, b'L'));
            }
            0x26 => {
                let array = self.get(i.a, Bank::Int);
                self.call_checked(n, helper::FILL_ARRAY, &[array]);
            }
            0x27 => {
                let object = self.get(i.a, Bank::Int);
                self.throw(n, helper::THROW, &[object]);
            }
            0x44..=0x4a => self.read_element(n, i),
            0x4b..=0x51 => self.write_element(n, i),
            0x52..=0x58 => self.read_field(n, i)?,
            0x59..=0x5f => self.write_field(n, i),
            0x60..=0x66 => self.read_static(n, i)?,
            _ => self.write_static(n, i),
        }
        Ok(())
    }

    fn by_index(&mut self, n: usize, h: helper::Helper, index: u32) -> Result<Value, Refused> {
        let index = self.int(index);
        self.call_checked(n, h, &[index]).ok_or(Refused::Damaged)
    }

    // --- Elements ---

    fn length(&mut self, array: Value) -> Value {
        let at = self.heap(array);
        let flags = self.flags(region::LENGTH).with_readonly(true);
        self.b.ins().load(I32, flags, at, layout::ARRAY_LENGTH as i32)
    }

    /// Checks an access to an element, and gives its address without the offset of the first one.
    fn element(&mut self, n: usize, i: &Insn, shift: u32, write: bool) -> Value {
        let (array, index) = (self.get(i.b, Bank::Int), self.get(i.c, Bank::Int));
        let bad = self.b.create_block();
        self.b.set_cold_block(bad);
        if !self.scope.body.facts.not_null[n] {
            let next = self.b.create_block();
            self.b.ins().brif(array, next, &[], bad, &[]);
            self.b.switch_to_block(next);
            self.b.seal_block(next);
        }
        let length = self.length(array);
        self.note_comparison(n, index, length);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, index, length);
        let next = self.b.create_block();
        self.b.ins().brif(inside, next, &[], bad, &[]);
        self.b.switch_to_block(bad);
        self.b.seal_block(bad);
        let how = self.int(write.into());
        self.throw(n, helper::ELEMENT, &[array, index, how]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        let start = self.heap(array);
        let index = self.b.ins().uextend(I64, index);
        let distance = self.b.ins().ishl_imm_s(index, i64::from(shift));
        self.b.ins().iadd(start, distance)
    }

    fn read_element(&mut self, n: usize, i: &Insn) {
        let letter = b"IJLZBCS"[usize::from(i.code - 0x44)];
        let shift = layout::shift_of(letter);
        let at = self.element(n, i, shift, false);
        let flags = self.flags(region::ELEMENTS + shift);
        self.load_to(n, letter, flags, at, layout::array_data(shift) as i32);
    }

    /// Loads a value for the result of instruction `n`. Its type only tells the size, so the readers choose the kind.
    fn load_to(&mut self, n: usize, letter: u8, flags: MemFlagsData, at: Value, offset: i32) {
        let wanted = self.scope.body.facts.wanted[n];
        let ins = self.b.ins();
        let (bank, v) = match letter {
            b'Z' | b'B' => (Bank::Int, ins.sload8(I32, flags, at, offset)),
            b'C' => (Bank::Int, ins.uload16(I32, flags, at, offset)),
            b'S' => (Bank::Int, ins.sload16(I32, flags, at, offset)),
            b'J' | b'D' if wanted & Bank::Long.bit() == 0 => (Bank::Double, ins.load(F64, flags, at, offset)),
            b'J' | b'D' => (Bank::Long, ins.load(I64, flags, at, offset)),
            _ if wanted & Bank::Int.bit() == 0 => (Bank::Float, ins.load(F32, flags, at, offset)),
            _ => (Bank::Int, ins.load(I32, flags, at, offset)),
        };
        self.set(n, bank, v);
    }

    fn write_element(&mut self, n: usize, i: &Insn) {
        let letter = b"IJLZBCS"[usize::from(i.code - 0x4b)];
        let bank = if letter == b'L' { Bank::Int } else { self.scope.body.facts.stored[n] };
        let shift = layout::shift_of(letter);
        let at = self.element(n, i, shift, true);
        let value = self.get(i.a, bank);
        if letter == b'L' {
            self.check_element(n, i, value);
        }
        let flags = self.flags(region::ELEMENTS + shift);
        self.store(letter, flags, value, at, layout::array_data(shift) as i32);
        if letter == b'L' {
            let array = self.get(i.b, Bank::Int);
            self.note_refs(value, array);
        }
    }

    /// Notes for the collector that an object got a reference, after the store.
    pub(super) fn note_refs(&mut self, value: Value, object: Value) {
        if self.is_null(value) {
            return;
        }
        let card = self.b.ins().ushr_imm_s(object, i64::from(layout::CARD_SHIFT));
        let card = self.b.ins().uextend(I64, card);
        let card = self.b.ins().iadd(self.base, card);
        self.set_card(card, layout::CARDS_START);
    }

    /// The collector can take a note away at any moment and look at the object. So each reference needs a note of its own, and
    /// `volatile` keeps Cranelift from removing the second of two equal stores.
    fn set_card(&mut self, at: Value, offset: u32) {
        let flags = self.flags(region::CARDS).with_volatile(true);
        if self.shared.weak_stores {
            // Who sees the note must see the reference.
            let at = self.b.ins().iadd_imm_s(at, i64::from(offset));
            let one = self.b.ins().iconst(I8, 1);
            self.b.ins().atomic_store(flags, one, at);
        } else {
            let one = self.int(1);
            self.b.ins().istore8(flags, one, at, offset as i32);
        }
    }

    fn is_null(&self, value: Value) -> bool {
        let f = &self.b.func.dfg;
        let ValueDef::Result(i, _) = f.value_def(f.resolve_aliases(value)) else { return false };
        matches!(f.insts[i], InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } if imm.bits() == 0)
    }

    /// Throws if the reference cannot be an element of the array.
    fn check_element(&mut self, n: usize, i: &Insn, value: Value) {
        let array = self.get(i.b, Bank::Int);
        let (look, ask, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.ins().brif(value, look, &[], next, &[]);
        self.b.switch_to_block(look);
        self.b.seal_block(look);
        let class = self.class_word(array);
        let class = self.heap(class);
        let fixed = self.fixed();
        let of = self.b.ins().load(I32, fixed, class, layout::CLASS_COMPONENT);
        let of = self.heap(of);
        // The first word of a class is its own number.
        let of = self.b.ins().load(I32, fixed, of, 0);
        let is = self.class_word(value);
        let same = self.b.ins().icmp(IntCC::Equal, of, is);
        let any = self.b.ins().icmp_imm_s(IntCC::Equal, of, i64::from(self.shared.object_class));
        let fits = self.b.ins().bor(same, any);
        self.b.ins().brif(fits, next, &[], ask, &[]);
        self.b.switch_to_block(ask);
        self.b.seal_block(ask);
        self.call_checked(n, helper::CHECK_ELEMENT, &[value, array]);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
    }

    fn store(&mut self, letter: u8, flags: MemFlagsData, value: Value, at: Value, offset: i32) {
        match letter {
            b'Z' | b'B' => self.b.ins().istore8(flags, value, at, offset),
            b'C' | b'S' => self.b.ins().istore16(flags, value, at, offset),
            // Who finds the reference must see the object behind it complete. Some processors reorder stores.
            b'L' if self.shared.weak_stores => {
                let at = self.b.ins().iadd_imm_s(at, i64::from(offset));
                self.b.ins().atomic_store(flags, value, at)
            }
            _ => self.b.ins().store(flags, value, at, offset),
        };
    }

    // --- Fields ---

    /// The address of an object that has a field, after the check for null.
    fn object_with(&mut self, n: usize, i: &Insn, throw: impl FnOnce(&mut Self)) -> Value {
        let object = self.get(i.b, Bank::Int);
        if !self.scope.body.facts.not_null[n] {
            self.guard(object, throw);
        }
        self.heap(object)
    }

    fn read_field(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let index = self.int(i.index);
        let Some(field) = self.names.field(&self.scope.body.source, i.index, false, false) else {
            let object = self.get(i.b, Bank::Int);
            let raw = self.call_checked(n, helper::GET_FIELD, &[index, object]).ok_or(Refused::Damaged)?;
            self.set_raw(n, i, raw);
            return Ok(());
        };
        let at = self.object_with(n, i, |t| {
            let null = t.int(0);
            t.throw(n, helper::GET_FIELD, &[index, null]);
        });
        let flags = self.flags(region::FIELD + field.offset);
        self.read(n, field, flags, at);
        Ok(())
    }

    fn write_field(&mut self, n: usize, i: &Insn) {
        let index = self.int(i.index);
        let Some(field) = self.names.field(&self.scope.body.source, i.index, false, true) else {
            let object = self.get(i.b, Bank::Int);
            let raw = self.raw_operand(i);
            self.call_checked(n, helper::PUT_FIELD, &[index, object, raw]);
            return;
        };
        let at = self.object_with(n, i, |t| {
            let (null, zero) = (t.int(0), t.constant(0));
            t.throw(n, helper::PUT_FIELD, &[index, null, zero]);
        });
        let flags = self.flags(region::FIELD + field.offset);
        let value = self.write(i, field, flags, at);
        if field.letter == b'L' {
            let object = self.get(i.b, Bank::Int);
            self.note_refs(value, object);
        }
    }

    /// What is known about the class of an index.
    fn type_of(&self, index: u32) -> Option<TypeFacts> {
        self.names.class(&self.scope.body.source, index).map(|c| self.names.facts(c))
    }

    /// The `Class` object of a class, which is not at the same place in each session.
    fn object_of(&mut self, class: &Class) -> Value {
        let id = self.int(class.number());
        let at = self.heap(id);
        let fixed = self.fixed();
        self.b.ins().load(I32, fixed, at, layout::CLASS_OBJECT)
    }

    /// The address and the offset of a static field.
    fn statics(&mut self, field: &FieldPlace) -> (Value, u32) {
        if self.names.has_fixed_object(field.class) {
            return (self.base, field.offset);
        }
        let object = self.object_of(field.class);
        (self.heap(object), field.inside)
    }

    /// The string of an index, out of its word in the table of the DEX file. The first one who needs it makes it.
    fn string_at(&mut self, n: usize, place: u32, index: u32) -> Result<Value, Refused> {
        let (make, next) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(make);
        let result = self.b.append_block_param(next, I32);
        let word = self.int(place);
        let word = self.heap(word);
        let known = self.b.ins().load(I32, MemFlagsData::trusted().with_volatile(true), word, 0);
        self.b.ins().brif(known, next, &[known.into()], make, &[]);
        self.b.switch_to_block(make);
        self.b.seal_block(make);
        let made = self.by_index(n, helper::STRING, index)?;
        self.b.ins().jump(next, &[made.into()]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Ok(result)
    }

    fn read_static(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let Some(field) = self.names.field(&self.scope.body.source, i.index, true, false) else {
            let index = self.int(i.index);
            let raw = self.call_checked(n, helper::GET_STATIC, &[index]).ok_or(Refused::Damaged)?;
            self.set_raw(n, i, raw);
            return Ok(());
        };
        if let Some(class) = field.start {
            self.start_class(n, class);
        }
        let flags = self.flags(region::STATIC + field.offset);
        let (at, offset) = self.statics(&field);
        self.read(n, FieldPlace { offset, ..field }, flags, at);
        Ok(())
    }

    fn write_static(&mut self, n: usize, i: &Insn) {
        let Some(field) = self.names.field(&self.scope.body.source, i.index, true, true) else {
            let index = self.int(i.index);
            let raw = self.raw_operand(i);
            self.call_checked(n, helper::PUT_STATIC, &[index, raw]);
            return;
        };
        if let Some(class) = field.start {
            self.start_class(n, class);
        }
        let flags = self.flags(region::STATIC + field.offset);
        let (at, offset) = self.statics(&field);
        let value = self.write(i, FieldPlace { offset, ..field }, flags, at);
        if field.letter == b'L' {
            if self.names.has_fixed_object(field.class) {
                if !self.is_null(value) {
                    self.set_card(self.base, layout::CARDS_START + (offset >> layout::CARD_SHIFT));
                }
            } else {
                let object = self.object_of(field.class);
                self.note_refs(value, object);
            }
        }
    }

    fn read(&mut self, n: usize, field: FieldPlace, flags: MemFlagsData, at: Value) {
        let offset = field.offset as i32;
        if !field.volatile {
            return self.load_to(n, field.letter, flags, at, offset);
        }
        let at = self.b.ins().iadd_imm_s(at, i64::from(offset));
        let ty = match field.letter {
            b'Z' | b'B' => I8,
            b'C' | b'S' => I16,
            b'J' | b'D' => I64,
            _ => I32,
        };
        let v = self.b.ins().atomic_load(ty, flags, at);
        let (bank, v) = match field.letter {
            b'J' | b'D' => (Bank::Long, v),
            b'Z' | b'B' | b'S' => (Bank::Int, self.b.ins().sextend(I32, v)),
            b'C' => (Bank::Int, self.b.ins().uextend(I32, v)),
            _ => (Bank::Int, v),
        };
        self.set(n, bank, v);
    }

    /// Gives the value that was stored.
    fn write(&mut self, i: &Insn, field: FieldPlace, flags: MemFlagsData, at: Value) -> Value {
        let bank = Bank::of(field.letter);
        let value = self.get(i.a, bank);
        let offset = field.offset as i32;
        if !field.volatile {
            self.store(field.letter, flags, value, at, offset);
            return value;
        }
        let bits = match field.letter {
            b'Z' | b'B' => self.b.ins().ireduce(I8, value),
            b'C' | b'S' => self.b.ins().ireduce(I16, value),
            b'F' | b'D' => self.convert(value, bank.other()),
            _ => value,
        };
        let at = self.b.ins().iadd_imm_s(at, i64::from(offset));
        self.b.ins().atomic_store(flags, bits, at);
        value
    }

    /// The kind of the value of a field access whose field the runtime has not looked up.
    fn field_bank(&self, i: &Insn) -> Bank {
        let dex = self.scope.body.source.dex();
        let name = dex.field(i.index).and_then(|f| dex.type_name(f.ty));
        name.map_or(Bank::Int, |n| Bank::of(n.as_bytes().first().copied().unwrap_or(b'L')))
    }

    fn set_raw(&mut self, n: usize, i: &Insn, raw: Value) {
        let bank = self.field_bank(i);
        let value = self.value_from(raw, bank);
        self.set(n, bank, value);
    }

    fn raw_operand(&mut self, i: &Insn) -> Value {
        let bank = self.field_bank(i);
        let value = self.get(i.a, bank);
        self.raw_from(value, bank)
    }

    // --- Types ---

    /// 1 if a class, by its number, is `class` or one of its subclasses. None if a look at one word does not tell.
    fn is_below(&mut self, word: Value, class: &TypeFacts) -> Option<Value> {
        let depth = class.depth?;
        let at = self.heap(word);
        let fixed = self.fixed();
        let above = self.b.ins().load(I32, fixed, at, layout::CLASS_SUPERS + depth as i32 * 4);
        Some(self.b.ins().icmp_imm_s(IntCC::Equal, above, i64::from(class.id)))
    }

    fn check_cast(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let object = self.get(i.a, Bank::Int);
        let class = self.type_of(i.index);
        if class.is_some_and(|c| c.depth == Some(0)) {
            // Everything is an `Object`.
            return Ok(());
        }
        let (look, next) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(object, look, &[], next, &[]);
        self.b.switch_to_block(look);
        self.b.seal_block(look);
        let word = self.class_word(object);
        // A class that is known has a number, and the others an index that leads to them.
        let (cast, wanted) = class.map_or((helper::CHECK_CAST, i.index), |c| (helper::CAST, c.id));
        let wanted = self.int(wanted);
        match class.and_then(|c| self.is_below(word, &c)) {
            Some(fits) => self.guard(fits, |t| t.throw(n, cast, &[wanted, object])),
            None => {
                // The last class that passed is in a cell.
                let cell = self.int(self.shared.new_cells(1)?);
                let cell = self.heap(cell);
                let flags = MemFlagsData::trusted().with_volatile(true);
                let known = self.b.ins().load(I32, flags, cell, 0);
                let differs = self.b.ins().icmp(IntCC::NotEqual, known, word);
                self.sometimes(differs, |t| {
                    if let Some(passed) = t.call_checked(n, cast, &[wanted, object]) {
                        t.b.ins().store(flags, passed, cell, 0);
                    }
                });
            }
        }
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Ok(())
    }

    fn instance_of(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let object = self.get(i.b, Bank::Int);
        let index = self.int(i.index);
        let Some(class) = self.type_of(i.index) else {
            let v = self.call_checked(n, helper::INSTANCE_OF, &[index, object]).ok_or(Refused::Damaged)?;
            self.set(n, Bank::Int, v);
            return Ok(());
        };
        let (look, next) = (self.b.create_block(), self.b.create_block());
        let result = self.b.append_block_param(next, I32);
        let no = self.int(0);
        self.b.ins().brif(object, look, &[], next, &[no.into()]);
        self.b.switch_to_block(look);
        self.b.seal_block(look);
        let word = self.class_word(object);
        let v = match self.is_below(word, &class) {
            Some(is) => self.b.ins().uextend(I32, is),
            None => {
                let id = self.int(class.id);
                self.at_site(self.scope.body.flow.insns[n].pc);
                self.call_helper(helper::IS_INSTANCE, &[id, object]).ok_or(Refused::Damaged)?
            }
        };
        self.b.ins().jump(next, &[v.into()]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        self.set(n, Bank::Int, result);
        Ok(())
    }

    // --- New objects ---

    /// Takes `size` bytes from the free memory of the thread, or lets `slow` make the object. `fits` tells that the size
    /// is one that the free memory can have.
    fn allocate(
        &mut self,
        size: Value,
        class: u32,
        fits: Option<Value>,
        slow: impl FnOnce(&mut Self) -> Option<Value>,
    ) -> Value {
        let env = self.flags(region::ENV);
        let (quick, cold, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(cold);
        let made = self.b.append_block_param(next, I32);
        let at = self.b.ins().load(I32, env, self.env, layout::ENV_FREE);
        let end = self.b.ins().load(I32, env, self.env, layout::ENV_FREE_END);
        let left = self.b.ins().isub(end, at);
        let mut room = self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, size, left);
        if let Some(fits) = fits {
            room = self.b.ins().band(room, fits);
        }
        self.b.ins().brif(room, quick, &[], cold, &[]);
        self.b.switch_to_block(quick);
        self.b.seal_block(quick);
        let behind = self.b.ins().iadd(at, size);
        self.b.ins().store(env, behind, self.env, layout::ENV_FREE);
        // A bit for the start of the object. No other thread changes this word, because the memory around is ours.
        let unit = self.b.ins().iadd_imm_s(at, -i64::from(layout::HEAP_START));
        let word = self.b.ins().ushr_imm_s(unit, 9);
        let word = self.b.ins().uextend(I64, word);
        let word = self.b.ins().ishl_imm_s(word, 3);
        let fixed = self.fixed();
        let bits = self.b.ins().load(I64, fixed, self.env, layout::ENV_STARTS);
        let word = self.b.ins().iadd(bits, word);
        let one = self.constant(1);
        let number = self.b.ins().ushr_imm_s(at, 3);
        let bit = self.b.ins().ishl(one, number);
        let flags = self.flags(region::HEAP_BITS);
        let old = self.b.ins().load(I64, flags, word, 0);
        let new = self.b.ins().bor(old, bit);
        self.b.ins().store(flags, new, word, 0);
        let object = self.heap(at);
        let id = self.int(class);
        let fixed = self.flags(region::FIXED);
        self.b.ins().store(fixed, id, object, layout::CLASS_WORD as i32);
        self.b.ins().jump(next, &[at.into()]);
        self.b.switch_to_block(cold);
        self.b.seal_block(cold);
        let other = slow(self).unwrap_or(at);
        self.b.ins().jump(next, &[other.into()]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        made
    }

    fn new_object(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let class = self.type_of(i.index);
        let v = match class {
            Some(c) if self.scope.is_cold => {
                let index = if c.ready { c.id } else { i.index };
                let index = self.int(index);
                let h = if c.ready { helper::NEW_OBJECT } else { helper::NEW };
                self.call_checked(n, h, &[index]).ok_or(Refused::Damaged)?
            }
            Some(c) if c.quick_size != 0 => {
                let size = self.int(c.quick_size);
                self.allocate(size, c.id, None, |t| {
                    let id = t.int(c.id);
                    t.call_checked(n, helper::NEW_OBJECT, &[id])
                })
            }
            Some(c) if c.ready => {
                let id = self.int(c.id);
                self.call_checked(n, helper::NEW_OBJECT, &[id]).ok_or(Refused::Damaged)?
            }
            Some(c) => {
                // The static initializer has not run yet, and afterwards the class has the size of its objects.
                let id = self.int(c.id);
                let at = self.heap(id);
                let flags = MemFlagsData::trusted().with_volatile(true);
                let size = self.b.ins().load(I32, flags, at, layout::CLASS_QUICK_SIZE);
                let is_known = self.b.ins().icmp_imm_s(IntCC::NotEqual, size, 0);
                let index = self.int(i.index);
                self.allocate(size, c.id, Some(is_known), |t| t.call_checked(n, helper::NEW, &[index]))
            }
            None => self.by_index(n, helper::NEW, i.index)?,
        };
        self.set(n, Bank::Int, v);
        Ok(())
    }

    fn new_array(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let length = self.get(i.b, Bank::Int);
        let v = match self.type_of(i.index).filter(|c| c.is_array) {
            None => {
                let index = self.int(i.index);
                self.call_checked(n, helper::NEW_ARRAY_OF, &[index, length]).ok_or(Refused::Damaged)?
            }
            Some(c) => self.array_of(n, c.id, c.letter, length),
        };
        self.set(n, Bank::Int, v);
        Ok(())
    }

    /// An array of a known class, whose elements have the type of the letter.
    fn array_of(&mut self, n: usize, class: u32, letter: u8, length: Value) -> Value {
        /// Arrays that can lie in the free memory of a thread have fewer elements.
        const SMALL: i64 = 1000;
        let shift = layout::shift_of(letter);
        let small = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThan, length, SMALL);
        let bytes = self.b.ins().ishl_imm_s(length, i64::from(shift));
        let padded = self.b.ins().iadd_imm_s(bytes, i64::from(layout::array_data(shift)) + 7);
        let size = self.b.ins().band_imm_s(padded, !7);
        let made = self.allocate(size, class, Some(small), |t| {
            let id = t.int(class);
            t.call_checked(n, helper::NEW_ARRAY, &[id, length])
        });
        let at = self.heap(made);
        let flags = self.flags(region::LENGTH);
        // The slow way has written it already.
        self.b.ins().store(flags, length, at, layout::ARRAY_LENGTH as i32);
        made
    }

    /// `filled-new-array`: an array with the values of registers.
    fn filled_array(&mut self, n: usize, i: &Insn) -> Result<Option<Value>, Refused> {
        let name = self.scope.body.source.dex().type_name(i.index).map_err(|_| Refused::Damaged)?.as_bytes();
        let letter = name.get(1).copied().unwrap_or(b'I');
        let values: Vec<_> = i.args().map(|r| (self.get(r, Bank::of(letter)), letter)).collect();
        let count = self.int(values.len() as u32);
        let class = self.type_of(i.index).filter(|c| c.is_array && matches!(c.letter, b'I' | b'L'));
        let Some(class) = class else {
            let (index, words) = (self.int(i.index), self.words(&values));
            return Ok(self.call_checked(n, helper::FILLED_ARRAY, &[index, words, count]));
        };
        let made = self.array_of(n, class.id, class.letter, count);
        let at = self.heap(made);
        let shift = layout::shift_of(class.letter);
        let flags = self.flags(region::ELEMENTS + shift);
        for (k, (value, _)) in values.into_iter().enumerate() {
            let place = layout::array_data(shift) as i32 + ((k as i32) << shift);
            // The collector looks at all of an object that came after its last work, so this needs no note.
            self.store(class.letter, flags, value, at, place);
        }
        Ok(Some(made))
    }
}
