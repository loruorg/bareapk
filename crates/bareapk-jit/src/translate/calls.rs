//! Calls of methods.

use bareapk_dex::Insn;
use bareapk_vm::Method;
use bareapk_vm::compiled::helper::{self, call};
use bareapk_vm::compiled::{is_exact, layout};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value, types::*};

use super::Translator;
use crate::Refused;
use crate::operands::{Bank, signature};
use crate::shape::{Shape, type_of};

/// Methods lie in the memory of the runtime, and their numbers are offsets there.
fn address(method: &Method) -> i64 {
    std::ptr::from_ref(method) as i64
}

impl Translator<'_> {
    pub(super) fn invoke(&mut self, n: usize, i: &Insn) -> Result<(), Refused> {
        let how = match i.code {
            0x6e | 0x74 => call::VIRTUAL,
            0x6f | 0x75 => call::SUPER,
            0x70 | 0x76 => call::DIRECT,
            0x71 | 0x77 => call::STATIC,
            _ => call::INTERFACE,
        };
        let s = signature(self.scope.source.dex(), i)?;
        let args: Vec<Value> = s.args.iter().map(|(r, l)| self.get(*r, Bank::of(*l))).collect();
        if self.scope.facts.makes_string.contains_key(&n) {
            return self.make_string(n, i, &args, &s.args);
        }
        let shape = Shape::new(s.args.iter().map(|a| a.1), s.result);
        let target = self.scope.source.target(i.index, how).filter(|m| Shape::of(m) == shape);
        let callee = match target {
            None => {
                let (index, how) = (self.int(i.index), self.int(how));
                let object = args.first().copied().filter(|_| i.code != 0x71 && i.code != 0x77);
                let object = object.unwrap_or(index);
                self.call_checked(n, helper::FIND_METHOD, &[index, how, object]).ok_or(Refused::Damaged)?
            }
            Some(m) => {
                if how == call::STATIC {
                    if let Some(class) = m.needs_start() {
                        self.start_class(n, class);
                    }
                } else if !self.scope.facts.not_null[n] {
                    self.guard(args[0], |t| {
                        let (index, how) = (t.int(i.index), t.int(how));
                        t.throw(n, helper::NULL_CALL, &[index, how]);
                    });
                }
                self.callee(n, m, how, args.first().copied())?
            }
        };
        let result = self.call_method(n, callee, &shape, &args)?;
        self.scope.result = result.map(|v| (v, s.result));
        Ok(())
    }

    /// The address of the method that a call reaches. The object is not null.
    fn callee(&mut self, n: usize, m: &'static Method, how: u32, object: Option<Value>) -> Result<Value, Refused> {
        let direct = matches!(how, call::SUPER | call::DIRECT | call::STATIC) || is_exact(m);
        let Some(object) = object.filter(|_| !direct) else { return Ok(self.constant(address(m))) };
        let class = self.class_word(object);
        if !m.class().is_interface() || how == call::VIRTUAL {
            let fixed = self.fixed();
            let at = self.heap(class);
            let method = self.b.ins().load(I32, fixed, at, layout::CLASS_TABLE + m.slot() as i32 * 4);
            return Ok(self.heap(method));
        }
        // The last answer is in a cell: the class in the low half, the method in the high half.
        let cell = self.shared.new_cell();
        let cell = self.constant(cell as i64);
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
        let declared = self.constant(address(m));
        let there = self
            .call_checked(n, helper::FIND_INTERFACE, &[class, declared, cell])
            .ok_or(Refused::Damaged)?;
        self.b.ins().jump(found, &[there.into()]);
        self.b.switch_to_block(found);
        self.b.seal_block(found);
        Ok(method)
    }

    fn call_method(&mut self, n: usize, callee: Value, shape: &Shape, args: &[Value]) -> Result<Option<Value>, Refused> {
        let stub = self.shared.leave(shape)?;
        self.at_site(self.scope.flow.insns[n].pc);
        let signature = self.signature(shape.signature(self.shared.conv));
        let mut all = vec![self.env, callee];
        all.extend(args);
        // Other threads give methods their code at any time.
        let flags = MemFlagsData::trusted().with_volatile(true);
        let entry = self.b.ins().load(I64, flags, callee, layout::METHOD_ENTRY);
        let (fast, slow, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let result = (shape.result != b'V').then(|| self.b.append_block_param(next, type_of(shape.result)));
        self.b.ins().brif(entry, fast, &[], slow, &[]);
        for block in [fast, slow] {
            self.b.switch_to_block(block);
            self.b.seal_block(block);
            let to = if block == fast { entry } else { self.constant(stub as i64) };
            let call = self.b.ins().call_indirect(signature, to, &all);
            let made = self.b.inst_results(call).first().map(|v| (*v).into());
            self.b.ins().jump(next, made.as_slice());
        }
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        self.check_exception(n);
        Ok(result)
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

    /// A constructor of `String`: the runtime makes the string, and it takes the place of the empty one in each register.
    fn make_string(&mut self, n: usize, i: &Insn, args: &[Value], types: &[(u16, u8)]) -> Result<(), Refused> {
        let typed: Vec<_> = args.iter().zip(types).map(|(v, (_, l))| (*v, *l)).collect();
        let words = self.words(&typed);
        let (index, count) = (self.int(i.index), self.int(u32::from(i.arg_count)));
        let made =
            self.call_checked(n, helper::NEW_STRING, &[index, words, count]).ok_or(Refused::Damaged)?;
        for register in self.scope.facts.makes_string[&n].clone() {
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
        let s = signature(self.scope.source.dex(), i)?;
        let typed: Vec<_> = s.args.iter().map(|(r, l)| (self.get(*r, Bank::of(*l)), *l)).collect();
        let words = self.words(&typed);
        let raw = self.call_checked(n, helper::DYNAMIC, &[words]).ok_or(Refused::Damaged)?;
        self.scope.result = Some((self.value_from(raw, Bank::of(s.result)), s.result));
        Ok(())
    }
}
