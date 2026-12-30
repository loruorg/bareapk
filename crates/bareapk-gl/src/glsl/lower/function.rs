//! Functions and statements.

use std::collections::HashMap;

use naga::{
    AddressSpace, Block, Expression, Function, FunctionArgument, FunctionResult, Handle, Literal,
    LocalVariable, Span, Statement, SwitchCase, SwitchValue, TypeInner,
};

use super::Lowered;
use super::module::{Builder, has_numbers, opaque_count};
use crate::glsl::tree::{Case, Direction, FunctionId, Loop, Statement as Tree, Storage, VariableId};
use crate::glsl::types::Type;

pub(super) type H = Handle<Expression>;

/// Makes one function.
pub(super) struct Writer<'a, 'b> {
    pub m: &'b mut Builder<'a>,
    pub function: Function,
    block: Block,
    /// Expressions from this number on are not in a statement yet.
    start: usize,
    /// Nothing after this place runs.
    ended: bool,
    /// Pointers to local variables and parameters.
    pub locals: HashMap<VariableId, H>,
    /// The first sampler of parameters that have some.
    pub samplers: HashMap<VariableId, u32>,
    /// Uniforms that were read, for each block around this place. Their values never change.
    pub loaded: Vec<HashMap<(u32, u32, u32), H>>,
}

impl<'a, 'b> Writer<'a, 'b> {
    pub fn new(m: &'b mut Builder<'a>) -> Self {
        Self {
            m,
            function: Function::default(),
            block: Block::new(),
            start: 0,
            ended: false,
            locals: HashMap::new(),
            samplers: HashMap::new(),
            loaded: vec![HashMap::new()],
        }
    }

    /// Adds an expression. Its value is calculated at this place.
    pub fn push(&mut self, e: Expression) -> H {
        let early =
            e.needs_pre_emit() || matches!(e, Expression::CallResult(_) | Expression::AtomicResult { .. });
        if early {
            self.flush();
        }
        let handle = self.function.expressions.append(e, Span::UNDEFINED);
        if early {
            self.start = self.function.expressions.len();
        }
        handle
    }

    /// Puts all expressions so far into a statement.
    pub fn flush(&mut self) {
        let len = self.function.expressions.len();
        if len > self.start && !self.ended {
            let range = self.function.expressions.range_from(self.start);
            self.block.push(Statement::Emit(range), Span::UNDEFINED);
        }
        self.start = len;
    }

    /// Puts the expressions from a number on into statements. Some of them, such as numbers, need none.
    pub fn emit_from(&mut self, first: usize) {
        let handles: Vec<_> = self.function.expressions.iter().skip(first).collect();
        let mut run: Option<(H, H)> = None;
        let mut ranges = Vec::new();
        for (handle, e) in handles {
            if e.needs_pre_emit() {
                ranges.extend(run.take());
            } else {
                run = Some((run.map_or(handle, |r| r.0), handle));
            }
        }
        ranges.extend(run);
        for (from, to) in ranges.into_iter().filter(|_| !self.ended) {
            let range = naga::Range::new_from_bounds(from, to);
            self.block.push(Statement::Emit(range), Span::UNDEFINED);
        }
        self.start = self.function.expressions.len();
    }

    pub fn statement(&mut self, s: Statement) {
        self.flush();
        if !self.ended {
            self.ended = matches!(
                s,
                Statement::Return { .. } | Statement::Break | Statement::Continue | Statement::Kill
            );
            self.block.push(s, Span::UNDEFINED);
        }
    }

    /// Makes a block of its own.
    pub fn inner(&mut self, f: impl FnOnce(&mut Self) -> Lowered<()>) -> Lowered<Block> {
        self.flush();
        let (before, ended) = (std::mem::take(&mut self.block), std::mem::replace(&mut self.ended, false));
        self.loaded.push(HashMap::new());
        let done = f(self);
        self.flush();
        self.loaded.pop();
        self.ended = ended;
        let made = std::mem::replace(&mut self.block, before);
        done.map(|()| made)
    }

    /// A new local variable, and the pointer to it.
    pub fn local(&mut self, ty: &Type) -> H {
        let ty = self.m.ty(ty);
        let local = LocalVariable { name: None, ty, init: None };
        let local = self.function.local_variables.append(local, Span::UNDEFINED);
        self.push(Expression::LocalVariable(local))
    }

    pub fn store(&mut self, pointer: H, value: H) {
        self.statement(Statement::Store { pointer, value });
    }

    pub fn load(&mut self, pointer: H) -> H {
        self.push(Expression::Load { pointer })
    }

    pub fn finish(mut self) -> Function {
        self.flush();
        self.function.body = self.block;
        self.function
    }

    pub fn statements(&mut self, list: &[Tree]) -> Lowered<()> {
        list.iter().try_for_each(|s| self.lower(s))
    }

    fn lower(&mut self, s: &Tree) -> Lowered<()> {
        if self.ended {
            return Ok(());
        }
        match s {
            Tree::Expr(e) => {
                self.effect(e)?;
            }
            Tree::Declare(id, value) => {
                let ty = self.m.shader.variables[*id as usize].ty.clone();
                let value = value.as_ref().map(|v| self.value(v)).transpose()?;
                let pointer = self.local(&ty);
                self.locals.insert(*id, pointer);
                if let Some(value) = value {
                    self.store(pointer, value);
                }
            }
            Tree::Block(list) => self.statements(list)?,
            Tree::If(condition, yes, no) => {
                let condition = self.value(condition)?;
                let accept = self.inner(|w| w.statements(yes))?;
                let reject = self.inner(|w| w.statements(no))?;
                self.statement(Statement::If { condition, accept, reject });
            }
            Tree::Loop(l) => self.any_loop(l)?,
            Tree::Switch(value, cases) => self.switch(value, cases)?,
            Tree::Return(value) => {
                let value = value.as_ref().map(|v| self.value(v)).transpose()?;
                self.statement(Statement::Return { value });
            }
            Tree::Break => self.statement(Statement::Break),
            Tree::Continue => self.statement(Statement::Continue),
            Tree::Discard => self.statement(Statement::Kill),
        }
        Ok(())
    }

    fn any_loop(&mut self, l: &Loop) -> Lowered<()> {
        let mut break_if = None;
        let body = self.inner(|w| {
            if let Some(condition) = l.condition.as_ref().filter(|_| !l.late) {
                let go = w.value(condition)?;
                let accept = w.inner(|_| Ok(()))?;
                let reject = w.inner(|w| {
                    w.statement(Statement::Break);
                    Ok(())
                })?;
                w.statement(Statement::If { condition: go, accept, reject });
            }
            w.statements(&l.body)
        })?;
        let continuing = self.inner(|w| {
            if let Some(step) = &l.step {
                w.effect(step)?;
            }
            if let Some(condition) = l.condition.as_ref().filter(|_| l.late) {
                let go = w.value(condition)?;
                let op = naga::UnaryOperator::LogicalNot;
                break_if = Some(w.push(Expression::Unary { op, expr: go }));
            }
            Ok(())
        })?;
        self.statement(Statement::Loop { body, continuing, break_if });
        Ok(())
    }

    fn switch(&mut self, value: &crate::glsl::tree::Expr, cases: &[Case]) -> Lowered<()> {
        let unsigned = value.ty == Type::UINT;
        let selector = self.value(value)?;
        let mut made = Vec::with_capacity(cases.len() + 1);
        for (i, case) in cases.iter().enumerate() {
            let mut ends = false;
            let body = self.inner(|w| {
                w.statements(&case.body)?;
                ends = w.ended;
                Ok(())
            })?;
            let value = match case.label {
                None => SwitchValue::Default,
                Some(v) if unsigned => SwitchValue::U32(v as u32),
                Some(v) => SwitchValue::I32(v),
            };
            made.push(SwitchCase { value, body, fall_through: !ends && i + 1 < cases.len() });
        }
        if !cases.iter().any(|c| c.label.is_none()) {
            made.push(SwitchCase { value: SwitchValue::Default, body: Block::new(), fall_through: false });
            // The case before was the last one and goes on after the switch.
        }
        self.statement(Statement::Switch { selector, cases: made });
        Ok(())
    }

    /// Runs `f` for the sampler that a number chooses, and gives its result. `ty` is the type of the result.
    pub fn choose(
        &mut self,
        first: u32,
        chosen: Option<(H, u32)>,
        ty: Option<&Type>,
        f: &mut dyn FnMut(&mut Self, u32) -> Lowered<Option<H>>,
    ) -> Lowered<Option<H>> {
        let Some((selector, count)) = chosen else { return f(self, first) };
        let result = ty.map(|ty| self.local(ty));
        let mut cases = Vec::new();
        for i in 0..count.max(1) {
            let body = self.inner(|w| {
                let value = f(w, first + i)?;
                if let (Some(to), Some(value)) = (result, value) {
                    w.store(to, value);
                }
                Ok(())
            })?;
            let last = i + 1 >= count;
            let value = if last { SwitchValue::Default } else { SwitchValue::I32(i as i32) };
            cases.push(SwitchCase { value, body, fall_through: false });
        }
        self.statement(Statement::Switch { selector, cases });
        Ok(result.map(|r| self.load(r)))
    }

    pub fn literal(&mut self, l: Literal) -> H {
        self.push(Expression::Literal(l))
    }
}

/// How an argument reaches a function.
pub(super) enum Passing {
    Value,
    /// A pointer to a copy, which goes back to the variable after the call.
    Pointer(Direction),
    /// Only samplers, which are a part of the function.
    Nothing,
}

pub(super) fn passing(ty: &Type, storage: Storage) -> Passing {
    match storage {
        _ if !has_numbers(ty) => Passing::Nothing,
        Storage::Parameter(d @ (Direction::Out | Direction::InOut)) => Passing::Pointer(d),
        _ => Passing::Value,
    }
}

impl Builder<'_> {
    /// Makes a function of the shader for the samplers that its arguments have.
    pub fn function(&mut self, id: FunctionId, samplers: Vec<u32>) -> Lowered<Handle<Function>> {
        let key = (id, samplers);
        if let Some(known) = self.functions.get(&key) {
            return Ok(*known);
        }
        let shader = self.shader;
        let code = self.code;
        let f = &code.functions[id as usize];
        let mut writer = Writer::new(self);
        let mut slots = key.1.iter();
        for p in &f.parameters {
            let v = &shader.variables[*p as usize];
            if opaque_count(&v.ty) > 0
                && let Some(slot) = slots.next()
            {
                writer.samplers.insert(*p, *slot);
            }
            let index = writer.function.arguments.len() as u32;
            match passing(&v.ty, v.storage) {
                // A structure of samplers has no members here, and there are no types without members.
                Passing::Nothing => {}
                Passing::Value => {
                    let base = writer.m.ty(&v.ty);
                    writer.function.arguments.push(FunctionArgument { name: None, ty: base, binding: None });
                    let value = writer.push(Expression::FunctionArgument(index));
                    let own = writer.local(&v.ty);
                    writer.store(own, value);
                    writer.locals.insert(*p, own);
                }
                Passing::Pointer(_) => {
                    let base = writer.m.ty(&v.ty);
                    let ty = writer.m.insert(TypeInner::Pointer { base, space: AddressSpace::Function });
                    writer.function.arguments.push(FunctionArgument { name: None, ty, binding: None });
                    let pointer = writer.push(Expression::FunctionArgument(index));
                    writer.locals.insert(*p, pointer);
                }
            }
        }
        writer.statements(f.body.as_deref().unwrap_or_default())?;
        if f.result != Type::Void {
            let ty = writer.m.ty(&f.result);
            writer.function.result = Some(FunctionResult { ty, binding: None });
            if !writer.ended {
                let value = writer.push(Expression::ZeroValue(ty));
                writer.statement(Statement::Return { value: Some(value) });
            }
        }
        let function = writer.finish();
        let made = self.module.functions.append(function, Span::UNDEFINED);
        self.functions.insert(key, made);
        Ok(made)
    }
}
