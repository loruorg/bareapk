//! Statements.

use naga::{Block, Function, Handle, Statement, SwitchCase, SwitchValue};

use super::pointer::{Base, Pointer, Root};
use super::{Activation, Made, Scope, Translator, Value};
use crate::soft::shader::code::{Atomic, Reg, Step, Two};

impl<'a> Translator<'a> {
    /// Puts a function in the place of a call. The result is its value.
    pub(super) fn inline(
        &mut self,
        function: &'a Function,
        handle: Option<Handle<Function>>,
        arguments: Vec<Value>,
        result: usize,
    ) -> Made<Vec<Reg>> {
        let returned = self.zero();
        let result = self.registers(result);
        self.stack.push(Activation {
            function,
            handle,
            values: Default::default(),
            arguments,
            locals: Default::default(),
            result,
            returned,
            scopes: Vec::new(),
        });
        self.place_locals(function)?;
        let (before, mark) = (self.mask, self.left.len());
        self.block(&function.body)?;
        self.left.retain(|r| *r != returned);
        self.rejoin(before, mark);
        let done = self.stack.pop().expect("this function put it there");
        Ok(done.result)
    }

    /// A register that starts with zero.
    fn zero(&mut self) -> Reg {
        let (to, from) = (self.register(), self.constant(0));
        self.step(Step::Copy { to, from });
        to
    }

    fn place_locals(&mut self, function: &'a Function) -> Made<()> {
        for (handle, v) in function.local_variables.iter() {
            let size = self.size(v.ty);
            let is_counted =
                self.counted.get(&self.here().handle).is_some_and(|c| c.contains(&Root::Local(handle)));
            let base = if is_counted {
                self.code.memory += size;
                Base::Memory { first: self.code.memory - size, count: size }
            } else {
                Base::Registers(self.registers(size as usize))
            };
            self.here_mut().locals.insert(handle, base.clone());
            let start = match v.init {
                Some(init) => self.numbers(init)?,
                None => vec![self.constant(0); size as usize],
            };
            self.store_all(&Pointer { base, offset: 0, index: None, count: size }, &start);
        }
        Ok(())
    }

    /// The mask behind a statement: that of before, without those who left inside.
    fn rejoin(&mut self, before: Option<Reg>, mark: usize) {
        let mut inside = self.left[mark..].to_vec();
        inside.sort_unstable();
        inside.dedup();
        self.left.truncate(mark);
        self.left.extend(&inside);
        self.mask = before;
        for r in inside {
            let mask = self.mask();
            self.mask = Some(self.two(Two::AndNot, mask, r));
        }
    }

    /// Those that run leave, and a register notes it.
    fn leave(&mut self, note: Reg) {
        let mask = self.mask();
        self.step(Step::Two { step: Two::Or, to: note, a: note, b: mask });
        self.left.push(note);
    }

    /// Statements one after the other. True when nothing behind them runs.
    fn block(&mut self, block: &'a Block) -> Made<bool> {
        for s in block.iter() {
            if self.statement(s)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Statements for a part of those that run. Nothing happens when nobody does.
    fn masked(&mut self, mask: Reg, block: &'a Block) -> Made<()> {
        if block.is_empty() {
            return Ok(());
        }
        let end = self.label();
        self.step(Step::SkipUnless { mask, to: end });
        let before = self.mask.replace(mask);
        self.block(block)?;
        self.mask = before;
        self.step(Step::Label(end));
        Ok(())
    }

    fn statement(&mut self, s: &'a Statement) -> Made<bool> {
        match s {
            Statement::Emit(range) => {
                for e in range.clone() {
                    self.emit(e)?;
                }
            }
            Statement::Block(b) => return self.block(b),
            Statement::If { condition, accept, reject } => {
                let condition = self.numbers(*condition)?[0];
                let (before, mark) = (self.mask, self.left.len());
                let mask = self.mask();
                let yes = if before.is_none() { condition } else { self.two(Two::And, mask, condition) };
                let no = if reject.is_empty() { None } else { Some(self.two(Two::AndNot, mask, condition)) };
                self.masked(yes, accept)?;
                if let Some(no) = no {
                    self.masked(no, reject)?;
                }
                self.rejoin(before, mark);
            }
            Statement::Switch { selector, cases } => self.switch(*selector, cases)?,
            Statement::Loop { body, continuing, break_if } => self.repeat(body, continuing, *break_if)?,
            Statement::Break => {
                let note = self.here().scopes.last().ok_or("a break is outside of a loop")?.broken;
                self.leave(note);
                return Ok(true);
            }
            Statement::Continue => {
                let note = self.here().scopes.iter().rev().find_map(|s| s.continued);
                self.leave(note.ok_or("a continue is outside of a loop")?);
                return Ok(true);
            }
            Statement::Return { value } => {
                if let Some(value) = value {
                    let values = self.numbers(*value)?;
                    let to = self.here().result.clone();
                    to.into_iter().zip(values).for_each(|(to, from)| self.assign(to, from));
                }
                let note = self.here().returned;
                self.leave(note);
                return Ok(true);
            }
            Statement::Kill => {
                self.code.discards = true;
                self.leave(self.killed);
                return Ok(true);
            }
            Statement::Store { pointer, value } => {
                let values = self.numbers(*value)?;
                let Value::Pointer(p) = self.value(*pointer)? else {
                    return Err("a value is stored nowhere".into());
                };
                self.store(&p, &values);
            }
            Statement::ImageStore { image, coordinate, array_index, value } => {
                self.store_texel(*image, *coordinate, *array_index, *value)?;
            }
            Statement::Atomic { pointer, fun, value, result } => {
                let old = self.atomic(*pointer, fun, *value)?;
                if let Some(result) = result {
                    self.here_mut().values.insert(*result, Value::Numbers(old));
                }
            }
            Statement::Call { function, arguments, result } => {
                let module = self.module;
                let callee = &module.functions[*function];
                let arguments = arguments.iter().map(|a| self.value(*a)).collect::<Made<Vec<_>>>()?;
                let size = match &callee.result {
                    Some(r) => self.size(r.ty),
                    None => 0,
                };
                let values = self.inline(callee, Some(*function), arguments, size as usize)?;
                if let Some(result) = result {
                    self.here_mut().values.insert(*result, Value::Numbers(values));
                }
            }
            Statement::ControlBarrier(_) => {
                self.code.barriers += 1;
                self.step(Step::Barrier(self.code.barriers));
            }
            // Every store is seen by all others at once.
            Statement::MemoryBarrier(_) => {}
            other => return Err(format!("the statement {other:?} is not written")),
        }
        Ok(false)
    }

    fn repeat(&mut self, body: &'a Block, continuing: &'a Block, break_if: Option<super::E>) -> Made<()> {
        let before = self.mask;
        let (mask, active) = (self.mask(), self.register());
        self.step(Step::Copy { to: active, from: mask });
        let (broken, continued) = (self.zero(), self.zero());
        self.here_mut().scopes.push(Scope { broken, continued: Some(continued) });
        let head = self.label();
        self.step(Step::Label(head));
        let none = self.constant(0);
        self.step(Step::Copy { to: continued, from: none });
        let mark = self.left.len();
        self.mask = Some(active);
        self.block(body)?;
        self.left.retain(|r| *r != continued);
        self.rejoin(Some(active), mark);
        self.block(continuing)?;
        self.rejoin(self.mask, mark);
        if let Some(condition) = break_if {
            let condition = self.numbers(condition)?[0];
            let mask = self.mask();
            self.mask = Some(self.two(Two::AndNot, mask, condition));
        }
        let mask = self.mask();
        self.step(Step::Copy { to: active, from: mask });
        self.step(Step::Repeat { mask: active, to: head });
        self.here_mut().scopes.pop();
        self.left.retain(|r| *r != broken);
        self.rejoin(before, mark);
        Ok(())
    }

    fn switch(&mut self, selector: super::E, cases: &'a [SwitchCase]) -> Made<()> {
        let selector = self.numbers(selector)?[0];
        let (before, mark) = (self.mask, self.left.len());
        let mask = self.mask();
        // Which case each of the four starts in.
        let mut starts = Vec::new();
        let mut any = self.constant(0);
        for c in cases {
            let number = match c.value {
                SwitchValue::I32(v) => v as u32,
                SwitchValue::U32(v) => v,
                SwitchValue::Default => {
                    starts.push(None);
                    continue;
                }
            };
            let number = self.constant(number);
            let is_it = self.two(Two::IEqual, selector, number);
            any = self.two(Two::Or, any, is_it);
            starts.push(Some(is_it));
        }
        let broken = self.zero();
        self.here_mut().scopes.push(Scope { broken, continued: None });
        // Those that come from the case before.
        let mut fallen: Option<Reg> = None;
        for (c, start) in cases.iter().zip(starts) {
            let own = match start {
                Some(is_it) => self.two(Two::And, mask, is_it),
                None => self.two(Two::AndNot, mask, any),
            };
            let run = match fallen.take() {
                Some(f) => self.two(Two::Or, own, f),
                None => own,
            };
            let next = c.fall_through.then(|| self.zero());
            let end = self.label();
            self.step(Step::SkipUnless { mask: run, to: end });
            let inside = self.left.len();
            self.mask = Some(run);
            let ended = self.block(&c.body)?;
            self.rejoin(Some(run), inside);
            if let (Some(next), false) = (next, ended) {
                let from = self.mask();
                self.step(Step::Copy { to: next, from });
            }
            self.step(Step::Label(end));
            fallen = next;
        }
        self.here_mut().scopes.pop();
        self.left.retain(|r| *r != broken);
        self.rejoin(before, mark);
        Ok(())
    }

    fn atomic(&mut self, pointer: super::E, fun: &naga::AtomicFunction, value: super::E) -> Made<Vec<Reg>> {
        use naga::AtomicFunction as F;
        let signed = self.kind(value) == naga::ScalarKind::Sint;
        let mut value = self.numbers(value)?[0];
        let Value::Pointer(p) = self.value(pointer)? else {
            return Err("an atomic function has no place".into());
        };
        let (buffer, places) = self.bytes(&p).ok_or("an atomic function needs shared memory")?;
        let zero = self.constant(0);
        let mut compare = zero;
        let step = match fun {
            F::Add => Atomic::Add,
            F::Subtract => {
                value = self.two(Two::ISub, zero, value);
                Atomic::Add
            }
            F::And => Atomic::And,
            F::ExclusiveOr => Atomic::Xor,
            F::InclusiveOr => Atomic::Or,
            F::Min if signed => Atomic::IMin,
            F::Min => Atomic::UMin,
            F::Max if signed => Atomic::IMax,
            F::Max => Atomic::UMax,
            F::Exchange { compare: None } => Atomic::Exchange,
            F::Exchange { compare: Some(c) } => {
                compare = self.numbers(*c)?[0];
                Atomic::CompareExchange
            }
        };
        let (to, mask) = (self.register(), self.live());
        self.step(Step::Atomic { step, to, buffer, at: places[0], value, compare, mask });
        if step != Atomic::CompareExchange {
            return Ok(vec![to]);
        }
        let done = self.two(Two::IEqual, to, compare);
        Ok(vec![to, done])
    }
}

/// All calls in some statements, with their arguments.
pub(super) fn all_calls(block: &Block) -> Vec<(Handle<Function>, &[super::E])> {
    let mut out = Vec::new();
    for s in block.iter() {
        match s {
            Statement::Call { function, arguments, .. } => out.push((*function, &arguments[..])),
            Statement::Block(b) => out.extend(all_calls(b)),
            Statement::If { accept, reject, .. } => {
                out.extend(all_calls(accept));
                out.extend(all_calls(reject));
            }
            Statement::Switch { cases, .. } => cases.iter().for_each(|c| out.extend(all_calls(&c.body))),
            Statement::Loop { body, continuing, .. } => {
                out.extend(all_calls(body));
                out.extend(all_calls(continuing));
            }
            _ => {}
        }
    }
    out
}
