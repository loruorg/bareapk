//! Calls of methods.

use std::rc::Rc;

use bareapk_dex::Insn;
use bareapk_vm::Method;
use bareapk_vm::compiled::helper::{self, call};
use bareapk_vm::compiled::feedback::SEEN;
use bareapk_vm::compiled::{LinkTarget, Probe, layout};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Value, types::*};

use super::{Callee, Returns, Scope, Translator, region};
use crate::Refused;
use crate::known::Op;
use crate::operands::{Bank, Signature, signature};
use crate::plan::{Body, Call, Target};
use crate::compile::CONV;
use crate::shape::{Shape, native_signature, type_of};

impl Translator<'_> {
    /// The address of a method.
    fn method(&mut self, method: &Method) -> Value {
        let number = self.int(method.number());
        self.heap(number)
    }

    pub(super) fn invoke(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let body = self.scope.body.clone();
        let call = body.calls.get(&n).ok_or(Refused::Damaged)?;
        let args: Vec<Value> = call.args.iter().map(|(r, l)| self.get(*r, Bank::of(*l))).collect();
        if let Target::String(factory) = call.target {
            return self.make_string(n, i, &args, call, factory);
        }
        if !matches!(call.target, Target::Unknown) && call.how != call::STATIC && !body.facts.not_null[n] {
            self.guard(args[0], |t| {
                let (index, how) = (t.int(i.index), t.int(call.how));
                t.throw(n, helper::NULL_CALL, &[index, how]);
            });
        }
        let result = self.reach(n, i, call, &call.target, &args)?;
        self.scope.result = result.map(|v| (v, call.result));
        Ok(())
    }

    /// Makes the way to a target, whose object is not null.
    fn reach(
        &mut self,
        n: usize,
        i: &Insn,
        call: &Call,
        target: &Target,
        args: &[Value],
    ) -> Result<Option<Value>, Refused> {
        Ok(match target {
            Target::Unknown => {
                let (index, how) = (self.int(i.index), self.int(call.how));
                let object = args.first().copied().filter(|_| call.how != call::STATIC);
                let object = object.unwrap_or(index);
                let callee = self.call_checked(n, helper::FIND_METHOD, &[index, how, object]);
                self.call_method(n, callee.ok_or(Refused::Damaged)?, None, &call.shape, args)
            }
            Target::Method { method, exact } => {
                self.start_class_of(n, method);
                let callee = self.callee(n, method, *exact, args.first().copied())?;
                self.call_method(n, callee, exact.then_some(*method), &call.shape, args)
            }
            Target::Native(method) => {
                self.start_class_of(n, method);
                self.call_native(n, method, call, args)
            }
            Target::Op(method, op) => match self.operation(n, method, *op, args, call) {
                Some(v) => Some(v),
                None if matches!(op, Op::WriteVolatile(_)) => None,
                None => {
                    let callee = self.method(method);
                    self.call_method(n, callee, Some(method), &call.shape, args)
                }
            },
            Target::Inline { method, exact: true, body } => {
                self.start_class_of(n, method);
                self.inline(n, body, args, &call.shape)?
            }
            Target::Inline { method, body, .. } => self.inline_or_call(n, method, body, args, &call.shape)?,
            Target::String(_) => None,
            Target::Seen(targets, method) => self.guess(n, i, call, targets, method, args)?,
        })
    }

    /// Compares the class of the object with those that earlier code has seen. All others take the normal way.
    fn guess(
        &mut self,
        n: usize,
        i: &Insn,
        call: &Call,
        targets: &[(u32, Target)],
        method: &'static Method,
        args: &[Value],
    ) -> Result<Option<Value>, Refused> {
        let class = self.class_word(args[0]);
        let next = self.b.create_block();
        let result = (call.shape.result != b'V').then(|| self.b.append_block_param(next, type_of(call.shape.result)));
        for (id, target) in targets {
            let (here, other) = (self.b.create_block(), self.b.create_block());
            let same = self.b.ins().icmp_imm_s(IntCC::Equal, class, i64::from(*id));
            self.b.ins().brif(same, here, &[], other, &[]);
            self.b.switch_to_block(here);
            self.b.seal_block(here);
            let v = self.reach(n, i, call, target, args)?.map(|v| v.into());
            self.b.ins().jump(next, v.as_slice());
            self.b.switch_to_block(other);
            self.b.seal_block(other);
        }
        if let Some(b) = self.b.current_block() {
            self.b.set_cold_block(b);
        }
        let callee = self.callee(n, method, false, Some(args[0]))?;
        let v = self.call_method(n, callee, None, &call.shape, args).map(|v| v.into());
        self.b.ins().jump(next, v.as_slice());
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Ok(result)
    }

    fn start_class_of(&mut self, n: usize, method: &Method) {
        if let Some(class) = self.names.needs_start(method) {
            self.start_class(n, class);
        }
    }

    /// The method that an object of a class has in its table in the place of `m`, as a number.
    fn table_entry(&mut self, class: Value, m: &Method) -> Value {
        let fixed = self.fixed();
        let at = self.heap(class);
        self.b.ins().load(I32, fixed, at, layout::CLASS_TABLE + m.slot() as i32 * 4)
    }

    /// The address of a word that belongs to a call and to a class. Bits of the number of the class choose it. Classes lie at
    /// multiples of eight, and most are some hundred bytes long.
    fn cell_for(&mut self, n: usize, class: Value) -> Result<Value, Refused> {
        const { assert!(SEEN == 4) };
        let cells = self.shared.new_cells(SEEN)?;
        if self.counter.is_some() {
            let site = self.site(self.scope.body.flow.insns[n].pc);
            self.probes.push(Probe { site, cells });
        }
        let cells = self.int(cells);
        let cells = self.heap(cells);
        let part = self.b.ins().ushr_imm_s(class, 2);
        let part = self.b.ins().band_imm_s(part, 3 << 3);
        let part = self.b.ins().uextend(I64, part);
        Ok(self.b.ins().iadd(cells, part))
    }

    /// The address of the method that a call reaches. The object is not null.
    fn callee(&mut self, n: usize, m: &'static Method, exact: bool, object: Option<Value>) -> Result<Value, Refused> {
        let Some(object) = object.filter(|_| !exact) else { return Ok(self.method(m)) };
        let class = self.class_word(object);
        let looks = self.counter.is_some() && !self.scope.is_cold;
        if !m.is_of_interface() {
            if looks {
                let cell = self.cell_for(n, class)?;
                self.b.ins().store(MemFlagsData::trusted().with_volatile(true), class, cell, 0);
            }
            let method = self.table_entry(class, m);
            return Ok(self.heap(method));
        }
        // Some cells have the last answers: the class in the low half, the method in the high half.
        let cell = self.cell_for(n, class)?;
        let known = self.b.ins().load(I64, MemFlagsData::trusted().with_volatile(true), cell, 0);
        let of = self.b.ins().ireduce(I32, known);
        let same = self.b.ins().icmp(IntCC::Equal, of, class);
        let (hit, miss, found) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        let method = self.b.append_block_param(found, I64);
        self.b.ins().brif(same, hit, &[], miss, &[]);
        self.b.switch_to_block(hit);
        self.b.seal_block(hit);
        let offset = self.b.ins().ushr_imm_s(known, 32);
        let there = self.b.ins().iadd(self.base, offset);
        self.b.ins().jump(found, &[there.into()]);
        self.b.switch_to_block(miss);
        self.b.seal_block(miss);
        let declared = self.method(m);
        let there = self.call_checked(n, helper::FIND_INTERFACE, &[class, declared, cell]);
        self.b.ins().jump(found, &[there.ok_or(Refused::Damaged)?.into()]);
        self.b.switch_to_block(found);
        self.b.seal_block(found);
        Ok(method)
    }

    /// Makes the code of a method a part of this one. The result is where its returns meet.
    fn inline(
        &mut self,
        n: usize,
        body: &Rc<Body>,
        args: &[Value],
        shape: &Shape,
    ) -> Result<Option<Value>, Refused> {
        let caller = self.site(self.scope.body.flow.insns[n].pc);
        let outer = self.landing(n);
        let after = self.b.create_block();
        let result = (shape.result != b'V').then(|| self.b.append_block_param(after, type_of(shape.result)));
        let inner = Scope::new(&mut self.b, body.clone(), Returns::To(after), outer, Some(caller));
        let mine = std::mem::replace(&mut self.scope, inner);
        self.start_registers(args);
        let first = self.scope.blocks[self.scope.body.flow.entry];
        self.b.ins().jump(first, &[]);
        self.translate_scope()?;
        self.scope = mine;
        self.b.switch_to_block(after);
        self.b.seal_block(after);
        Ok(result)
    }

    /// The same for a method that no class overrides so far. An object that has another one gets a normal call.
    fn inline_or_call(
        &mut self,
        n: usize,
        method: &'static Method,
        body: &Rc<Body>,
        args: &[Value],
        shape: &Shape,
    ) -> Result<Option<Value>, Refused> {
        let class = self.class_word(args[0]);
        let has = self.table_entry(class, method);
        let same = self.b.ins().icmp_imm_s(IntCC::Equal, has, i64::from(method.number()));
        let (part, other, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(other);
        let result = (shape.result != b'V').then(|| self.b.append_block_param(next, type_of(shape.result)));
        self.b.ins().brif(same, part, &[], other, &[]);
        self.b.switch_to_block(part);
        self.b.seal_block(part);
        let v = self.inline(n, body, args, shape)?.map(|v| v.into());
        self.b.ins().jump(next, v.as_slice());
        self.b.switch_to_block(other);
        self.b.seal_block(other);
        let callee = self.heap(has);
        let v = self.call_method(n, callee, None, shape, args).map(|v| v.into());
        self.b.ins().jump(next, v.as_slice());
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Ok(result)
    }

    /// Calls the function of a native method. Its frame, with the arguments behind it, is on this stack too.
    pub(super) fn call_native(&mut self, n: usize, method: &Method, call: &Call, args: &[Value]) -> Option<Value> {
        self.at_site(self.scope.body.flow.insns[n].pc);
        let words: u32 = call.args.iter().map(|(_, l)| 1 + u32::from(Bank::of(*l).is_wide())).sum();
        let size = layout::FRAME_SIZE + words * 4;
        let slot = match self.native_frame {
            Some(s) if self.b.func.sized_stack_slots[s].size >= size => s,
            _ => {
                let data = StackSlotData::new(StackSlotKind::ExplicitSlot, size.max(64), 3);
                self.b.create_sized_stack_slot(data)
            }
        };
        self.native_frame = Some(slot);
        let flags = self.flags(region::NATIVE).with_aligned(false);
        let frame = self.b.ins().stack_addr(I64, slot, 0);
        let env = self.flags(region::ENV);
        let prev = self.b.ins().load(I64, env, self.env, layout::ENV_FRAME);
        let callee = self.method(method);
        let site = self.site(self.scope.body.flow.insns[n].pc);
        let site = self.constant((i64::from(self.unit) << 32) | i64::from(site));
        let pointer = self.b.ins().get_frame_pointer(I64);
        let from_code = self.constant(layout::FRAME_FROM_CODE);
        for (v, at) in [
            (prev, layout::FRAME_PREV),
            (callee, layout::FRAME_METHOD),
            (site, layout::FRAME_SITE),
            (pointer, layout::FRAME_POINTER),
            (from_code, layout::FRAME_FLAGS),
        ] {
            self.b.ins().store(flags, v, frame, at);
        }
        let mut at = layout::FRAME_REGISTERS;
        for (value, (_, letter)) in args.iter().zip(&call.args) {
            self.b.ins().store(flags, *value, frame, at);
            at += if Bank::of(*letter).is_wide() { 8 } else { 4 };
        }
        self.b.ins().store(env, frame, self.env, layout::ENV_FRAME);
        // Libraries can give a method other code at any time.
        let any = MemFlagsData::trusted().with_volatile(true);
        let word = self.b.ins().load(I32, any, callee, layout::METHOD_NATIVE);
        let word = self.heap(word);
        let native = self.b.ins().load(I64, any, word, 0);
        let fixed = self.fixed();
        let function = self.b.ins().load(I64, fixed, native, layout::NATIVE_CALL);
        let data = self.b.ins().load(I64, fixed, native, layout::NATIVE_DATA);
        let signature = self.signature(native_signature(self.shared.native_conv));
        let words = self.b.ins().iadd_imm_s(frame, i64::from(layout::FRAME_REGISTERS));
        let made = self.b.ins().call_indirect(signature, function, &[data, self.env, callee, words]);
        let raw = self.b.inst_results(made)[0];
        self.b.ins().store(env, prev, self.env, layout::ENV_FRAME);
        self.check_exception(n);
        (call.shape.result != b'V').then(|| self.value_from(raw, Bank::of(call.result)))
    }

    /// Calls a method by its address. `exact` is the same method if it is known.
    fn call_method(
        &mut self,
        n: usize,
        callee: Value,
        exact: Option<&'static Method>,
        shape: &Shape,
        args: &[Value],
    ) -> Option<Value> {
        self.at_site(self.scope.body.flow.insns[n].pc);
        let signature = self.signature(shape.signature(CONV));
        let mut all = vec![self.env, callee];
        all.extend(args);
        let own = exact.filter(|m| m.number() == self.method && !self.is_loop).map(|_| LinkTarget::Own);
        let to = match own.or_else(|| self.shared.link_to(self.vm, exact?)) {
            Some(target) => Callee::Code(target),
            None => {
                // Other threads give methods their code at any time. Until then the entry leads to the interpreter.
                let flags = MemFlagsData::trusted().with_volatile(true);
                let entry = self.b.ins().load(I32, flags, callee, layout::METHOD_ENTRY);
                Callee::Address(self.heap(entry))
            }
        };
        let landing = self.landing(n);
        self.call_out(to, signature, &all, landing)
    }

    /// Runs the static initializer of a class that was not ready when the code was made.
    pub(super) fn start_class(&mut self, n: usize, class: u32) {
        let id = self.int(class);
        let at = self.heap(id);
        let flags = MemFlagsData::trusted().with_volatile(true);
        let status = self.b.ins().load(I8, flags, at, layout::CLASS_STATUS);
        let waits = self.b.ins().icmp_imm_s(IntCC::NotEqual, status, layout::CLASS_READY);
        self.sometimes(waits, |t| {
            t.call_checked(n, helper::INITIALIZE, &[id]);
        });
    }

    /// A constructor of `String`: another method makes the string, and it takes the place of the empty one in each register.
    fn make_string(
        &mut self,
        n: usize,
        i: &Insn,
        args: &[Value],
        call: &Call,
        factory: Option<&'static Method>,
    ) -> Result<(), Refused> {
        let made = match factory {
            Some(f) => {
                let shape = Shape::of(f);
                let callee = self.method(f);
                self.call_method(n, callee, Some(f), &shape, &args[1..])
            }
            None => {
                let typed: Vec<_> = args.iter().zip(&call.args).map(|(v, (_, l))| (*v, *l)).collect();
                let words = self.words(&typed);
                let (index, count) = (self.int(i.index), self.int(u32::from(i.arg_count)));
                self.call_checked(n, helper::NEW_STRING, &[index, words, count])
            }
        };
        let made = made.ok_or(Refused::Damaged)?;
        for register in self.scope.body.facts.makes_string[&n].clone() {
            let v = self.get(register, Bank::Int);
            let same = self.b.ins().icmp(IntCC::Equal, v, args[0]);
            let now = self.b.ins().select(same, made, v);
            self.define(register, Bank::Int, now, Bank::Int.bit());
        }
        Ok(())
    }

    /// Calls whose target is made at run time, and method handles and types as constants.
    pub(super) fn dynamic(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        if matches!(i.code, 0xfe | 0xff) {
            let none = self.words(&[]);
            let raw = self.call_checked(n, helper::DYNAMIC, &[none]).ok_or(Refused::Damaged)?;
            let v = self.value_from(raw, Bank::Int);
            self.set(n, Bank::Int, v);
            return Ok(());
        }
        let s = signature(self.scope.body.source.dex(), i)?;
        let typed: Vec<_> = s.args.iter().map(|(r, l)| (self.get(*r, Bank::of(*l)), *l)).collect();
        let value = match self.variable_op(i, &s) {
            Some((op, letter)) => self.use_variable(n, op, letter, &typed, s.result)?,
            None => self.dynamic_call(n, &typed, s.result)?,
        };
        self.scope.result = Some((value, s.result));
        Ok(())
    }

    /// Lets the runtime do a call whose target is not a method of a class.
    fn dynamic_call(&mut self, n: usize, args: &[(Value, u8)], result: u8) -> Result<Value, Refused> {
        let words = self.words(args);
        let raw = self.call_checked(n, helper::DYNAMIC, &[words]).ok_or(Refused::Damaged)?;
        Ok(self.value_from(raw, Bank::of(result)))
    }

    /// The operation for a call of `VarHandle` on a field, with the letter of the field, if there is one.
    fn variable_op(&self, i: &Insn, s: &Signature) -> Option<(Op, u8)> {
        let dex = self.scope.body.source.dex();
        let method = dex.method(i.index).ok().filter(|_| matches!(i.code, 0xfa | 0xfb))?;
        if dex.type_name(method.class).ok()?.as_bytes() != b"Ljava/lang/invoke/VarHandle;" {
            return None;
        }
        // A read has the type of the variable as its result, and the others have it as their last value.
        let name = dex.string(method.name).ok()?.to_str();
        let letter = if name.starts_with("get") && !name.starts_with("getAnd") { s.result } else { s.args.last()?.1 };
        let (op, values) = Op::of_variable(&name, letter)?;
        // The handle comes first, then the object if there is one. Elements of arrays have an index too.
        let coordinates = s.args.get(1..s.args.len().checked_sub(values)?)?;
        (coordinates.is_empty() || matches!(coordinates, [(_, b'L')])).then_some((op, letter))
    }

    /// Uses a field through a `VarHandle`. A cell has the last handle that passed here and the place of its field. All others,
    /// and an object that is null, take the slow way.
    fn use_variable(
        &mut self,
        n: usize,
        op: Op,
        letter: u8,
        args: &[(Value, u8)],
        result: u8,
    ) -> Result<Value, Refused> {
        let values = match op {
            Op::ReadVolatile(_) => 0,
            Op::CompareAndSet(_) => 2,
            _ => 1,
        };
        let (handle, object) = (args[0].0, args[1..args.len() - values].first().map(|a| a.0));
        if object.is_none() && letter == b'L' && values > 0 {
            // The collector has to hear which class got the reference, and only the handle knows that.
            return self.dynamic_call(n, args, result);
        }
        let number = self.shared.new_cells(1)?;
        let (quick, slow, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let made = self.b.append_block_param(next, type_of(result));
        let cell = self.int(number);
        let cell = self.heap(cell);
        let known = self.b.ins().load(I64, MemFlagsData::trusted().with_volatile(true), cell, 0);
        let of = self.b.ins().ireduce(I32, known);
        let same = self.b.ins().icmp(IntCC::Equal, of, handle);
        // An empty cell looks like that of no handle.
        let is_full = self.b.ins().icmp_imm_s(IntCC::NotEqual, known, 0);
        let mut passes = self.b.ins().band(same, is_full);
        if let Some(object) = object {
            let there = self.b.ins().icmp_imm_s(IntCC::NotEqual, object, 0);
            passes = self.b.ins().band(passes, there);
        }
        self.b.ins().brif(passes, quick, &[], slow, &[]);
        self.b.switch_to_block(slow);
        self.b.seal_block(slow);
        // The runtime writes 1 for a handle that never has a quick way.
        let may_learn = self.b.ins().icmp_imm_s(IntCC::NotEqual, of, 1);
        self.sometimes(may_learn, |t| {
            t.at_site(t.scope.body.flow.insns[n].pc);
            let number = t.int(number);
            t.call_helper(helper::LEARN_VARIABLE, &[handle, number]);
        });
        let v = self.dynamic_call(n, args, result)?;
        self.b.ins().jump(next, &[v.into()]);
        self.b.switch_to_block(quick);
        self.b.seal_block(quick);
        let place = self.b.ins().ushr_imm_s(known, 32);
        let start = object.map_or(self.base, |o| self.heap(o));
        let at = self.b.ins().iadd(start, place);
        let given: Vec<Value> = args[args.len() - values..].iter().map(|a| a.0).collect();
        let v = match self.atomic(op, letter, object.unwrap_or(handle), at, &given) {
            Some(v) => v,
            // A write has no result, and nobody asks for this one.
            None => self.int(0),
        };
        self.b.ins().jump(next, &[v.into()]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        Ok(made)
    }
}
