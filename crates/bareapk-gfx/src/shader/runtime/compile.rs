//! From the tree to code. Functions are put in place of their calls, short loops are written out, and values that
//! do not depend on the pixel are computed once.

use std::collections::HashMap;

use super::CompileError;
use super::analyze::{assigns, changes, contains_return};
use super::ast::{Declared, Expr, Function, Module, Pass, Stmt, Ty, basic_type};
use super::vm::{BANK, Bin, Code, Insn, Slot, Un, binary_one, unary_one};

/// One number of a value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Part {
    Const(f32),
    Uniform(u16),
    Reg(Slot),
}

#[derive(Clone, Debug)]
pub(super) struct Value {
    pub ty: Ty,
    pub parts: Vec<Part>,
}

/// What a program is for. It decides the arguments of `main`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Shader,
    ColorFilter,
    Blender,
    /// Runs for each corner of a mesh.
    Corner,
    /// Runs for each pixel of a mesh.
    Pixel,
}

#[derive(Clone, Debug)]
pub(super) struct Variable {
    pub ty: Ty,
    pub place: Place,
}

#[derive(Clone, Debug)]
pub(super) enum Place {
    /// Registers that can change.
    Regs(Vec<Slot>),
    /// A value that never changes.
    Fixed(Vec<Part>),
    Child(u16),
}

pub(super) struct Frame {
    pub result: Vec<Slot>,
    pub result_ty: Ty,
    /// One while the function still runs, for functions that return from the middle.
    pub alive: Option<Slot>,
}

pub(super) struct Compiler<'a> {
    pub module: &'a Module,
    pub insns: Vec<Insn>,
    pub next: usize,
    pub highest: usize,
    /// Registers from here on hold passing values of the current statement.
    pub fresh: usize,
    pub counters: usize,
    pub counters_used: usize,
    pub scopes: Vec<HashMap<String, Variable>>,
    /// Scopes below this one belong to the caller of the function.
    pub visible: usize,
    /// Where the current statement takes effect. `None` is everywhere.
    pub mask: Option<Part>,
    pub frames: Vec<Frame>,
    /// `break` and `continue` registers of the loops around.
    pub loops: Vec<(Option<Slot>, Option<Slot>)>,
    pub consts: Vec<f32>,
    pub uniform_count: usize,
    pub line: u32,
    pub calls: u32,
}

/// Programs that grow larger than this when written out are refused.
pub(super) const MAX_INSNS: usize = 1 << 17;

pub(super) type Res<T> = Result<T, CompileError>;

/// The code, the constants, and the kind of the program.
pub(super) fn compile(module: &Module, kind: Kind) -> Res<(Code, Vec<f32>)> {
    let root = if kind == Kind::Pixel { "shown_" } else { "main" };
    let main = module
        .functions
        .iter()
        .find(|f| f.name == root)
        .ok_or_else(|| CompileError::new(1, "the program has no function 'main'"))?;
    let mut c = Compiler {
        module,
        insns: Vec::new(),
        next: 0,
        highest: 0,
        fresh: 0,
        counters: 0,
        counters_used: 0,
        scopes: vec![HashMap::new()],
        visible: 1,
        mask: None,
        frames: Vec::new(),
        loops: Vec::new(),
        consts: Vec::new(),
        uniform_count: 0,
        line: 1,
        calls: 0,
    };
    let is_named = |ty: &Ty, name: &str| matches!(ty, Ty::Struct(i) if module.structs[*i].0 == name);
    let widths: Vec<usize> = main.params.iter().map(|p| c.size(&p.0)).collect::<Res<_>>()?;
    let numbers = main.params.iter().all(|p| p.0.width().is_some());
    let fits = match kind {
        Kind::Shader => numbers && widths == [2],
        Kind::ColorFilter => numbers && widths == [4],
        Kind::Blender => numbers && widths == [4, 4],
        Kind::Corner => {
            matches!(&main.params[..], [p] if is_named(&p.0, "Attributes"))
                && is_named(&main.result, "Varyings")
        }
        Kind::Pixel => true,
    };
    if !fits {
        return Err(CompileError::new(1, format!("'main' has wrong parameters for a {kind:?}")));
    }
    c.declare_uniforms()?;
    for (g, line) in &module.globals {
        c.line = *line;
        c.declare(g)?;
    }
    let input = c.alloc(widths.iter().sum());
    let mut args = Vec::new();
    let mut at = input as usize;
    for (p, n) in main.params.iter().zip(widths) {
        args.push(Value { ty: p.0.clone(), parts: (at..at + n).map(|i| Part::Reg(i as Slot)).collect() });
        at += n;
    }
    let out = c.inline(main, args, &[])?;
    let out = match out.ty.width() {
        _ if matches!(kind, Kind::Corner | Kind::Pixel) => out.parts,
        Some(4) => out.parts,
        Some(3) => [&out.parts[..], &[Part::Const(1.0)]].concat(),
        _ => return Err(CompileError::new(1, "'main' must return half4")),
    };
    let mut output: Vec<Slot> = out.into_iter().map(|part| c.slot(part)).collect();
    let mut insns = c.insns;
    let uniforms = c.uniform_count as u16;
    // Constants lie behind the uniforms, whose count is known only now.
    let fix = |s: &mut Slot| {
        if *s & (BANK | CONST) == BANK | CONST {
            *s = BANK | ((*s & !(BANK | CONST)) + uniforms);
        }
    };
    output.iter_mut().for_each(fix);
    for i in &mut insns {
        match i {
            Insn::Un(_, _, a) | Insn::JumpIfNone(a, _) => fix(a),
            Insn::Bin(_, _, a, b) => [a, b].into_iter().for_each(fix),
            Insn::MulAdd(_, a, b, c) | Insn::Select(_, a, b, c) => [a, b, c].into_iter().for_each(fix),
            Insn::Masked { from, mask, .. } => [from, mask].into_iter().for_each(fix),
            Insn::Child { .. }
            | Insn::Jump(_)
            | Insn::SetCounter(..)
            | Insn::Repeat(..)
            | Insn::Native(_) => {}
        }
    }
    if c.consts.len() + c.uniform_count >= CONST as usize || c.highest >= BANK as usize {
        return Err(CompileError::new(1, "the program needs too many values"));
    }
    let mut code =
        Code { insns, registers: c.highest.max(1), counters: c.counters, input, output, machine: None };
    super::fuse::fuse(&mut code);
    Ok((code, c.consts))
}

/// Marks a constant while the count of uniforms is not known.
const CONST: Slot = 0x4000;

impl Compiler<'_> {
    pub(super) fn error<T>(&self, text: impl Into<String>) -> Res<T> {
        Err(CompileError::new(self.line, text))
    }

    fn declare_uniforms(&mut self) -> Res<()> {
        let mut child = 0;
        for u in &self.module.uniforms {
            let place = if u.ty.is_child() {
                child += 1;
                Place::Child(child - 1)
            } else {
                let n = self.size(&u.ty)?;
                let from = self.uniform_count;
                self.uniform_count += n;
                if self.uniform_count >= CONST as usize {
                    return self.error("too many uniforms");
                }
                Place::Fixed((from..from + n).map(|i| Part::Uniform(i as u16)).collect())
            };
            self.scopes[0].insert(u.name.clone(), Variable { ty: u.ty.clone(), place });
        }
        Ok(())
    }

    /// How many numbers a value of a type has.
    pub(super) fn size(&self, ty: &Ty) -> Res<usize> {
        size_of(self.module, ty).map_err(|e| CompileError::new(self.line, e))
    }

    pub(super) fn alloc(&mut self, n: usize) -> Slot {
        let at = self.next;
        self.next += n;
        self.highest = self.highest.max(self.next);
        at as Slot
    }

    fn alloc_list(&mut self, n: usize) -> Vec<Slot> {
        let at = self.alloc(n);
        (0..n as Slot).map(|i| at + i).collect()
    }

    pub(super) fn slot(&mut self, p: Part) -> Slot {
        match p {
            Part::Reg(r) => r,
            Part::Uniform(u) => BANK | u,
            Part::Const(v) => {
                let i = self.consts.iter().position(|c| c.to_bits() == v.to_bits()).unwrap_or_else(|| {
                    self.consts.push(v);
                    self.consts.len() - 1
                });
                BANK | CONST | (i as Slot & (CONST - 1))
            }
        }
    }

    pub(super) fn un(&mut self, op: Un, a: Part) -> Part {
        if let Part::Const(v) = a {
            return Part::Const(unary_one(op, v));
        }
        let a = self.slot(a);
        let to = self.alloc(1);
        self.insns.push(Insn::Un(op, to, a));
        Part::Reg(to)
    }

    pub(super) fn bin(&mut self, op: Bin, a: Part, b: Part) -> Part {
        use Part::Const;
        match (op, a, b) {
            (_, Const(x), Const(y)) => return Const(binary_one(op, x, y)),
            (Bin::Add, Const(0.0), v) | (Bin::Add | Bin::Sub, v, Const(0.0)) => return v,
            (Bin::Mul | Bin::And, Const(1.0), v) | (Bin::Mul | Bin::Div | Bin::And, v, Const(1.0)) => {
                return v;
            }
            (Bin::And, Const(0.0), _) | (Bin::And, _, Const(0.0)) => return Const(0.0),
            (Bin::Or, Const(0.0), v) | (Bin::Or, v, Const(0.0)) => return v,
            _ => {}
        }
        let (a, b) = (self.slot(a), self.slot(b));
        let to = self.alloc(1);
        self.insns.push(Insn::Bin(op, to, a, b));
        Part::Reg(to)
    }

    pub(super) fn select(&mut self, c: Part, a: Part, b: Part) -> Part {
        if let Part::Const(v) = c {
            return if v != 0.0 { a } else { b };
        }
        if a == b {
            return a;
        }
        let (c, a, b) = (self.slot(c), self.slot(a), self.slot(b));
        let to = self.alloc(1);
        self.insns.push(Insn::Select(to, c, a, b));
        Part::Reg(to)
    }

    /// Writes to a register everywhere.
    pub(super) fn store(&mut self, to: Slot, from: Part) {
        if from != Part::Reg(to) {
            let from = self.slot(from);
            self.insns.push(Insn::Un(Un::Move, to, from));
        }
    }

    /// Lets the step that made a passing value write to the variable itself. False when that is not possible.
    fn retarget(&mut self, from: Part, to: Slot) -> bool {
        let Part::Reg(r) = from else { return false };
        if (r as usize) < self.fresh {
            return false;
        }
        for i in self.insns.iter_mut().rev().take(12) {
            let (writes, reads) = i.touched();
            if writes == Some(r) {
                let ok = matches!(i, Insn::Un(..) | Insn::Bin(..) | Insn::MulAdd(..) | Insn::Select(..));
                if ok
                    && let Insn::Un(_, t, _) | Insn::Bin(_, t, ..) | Insn::MulAdd(t, ..) | Insn::Select(t, ..) =
                        i
                {
                    *t = to;
                }
                return ok;
            }
            if i.is_control() || writes == Some(to) || reads.contains(&Some(r)) || reads.contains(&Some(to)) {
                return false;
            }
        }
        false
    }

    /// Writes a value to a variable where the current mask is set. With `new` nobody has read the variable yet, so
    /// the mask does not matter.
    pub(super) fn write_all(&mut self, slots: &[Slot], parts: Vec<Part>, new: bool) {
        // `v.xy = v.yx` reads what it writes, so the values are copied first.
        let overlaps =
            parts.len() > 1 && parts.iter().any(|p| matches!(p, Part::Reg(r) if slots.contains(r)));
        let parts = if overlaps { self.copied(Value { ty: Ty::Void, parts }).parts } else { parts };
        for (i, (s, p)) in slots.iter().zip(&parts).enumerate() {
            if self.mask.is_some() && !new {
                self.assign(*s, *p);
            } else {
                let alone = !parts.iter().enumerate().any(|(k, q)| k != i && q == p);
                if !(alone && self.retarget(*p, *s)) {
                    self.store(*s, *p);
                }
            }
        }
    }

    /// Writes to a register where the current mask is set.
    pub(super) fn assign(&mut self, to: Slot, from: Part) {
        match self.mask {
            None => self.store(to, from),
            Some(m) => {
                if from != Part::Reg(to) {
                    let (from, mask) = (self.slot(from), self.slot(m));
                    self.insns.push(Insn::Masked { to, from, mask });
                }
            }
        }
    }

    /// The same value in registers of its own, so that later writes to a variable do not change it.
    pub(super) fn copied(&mut self, v: Value) -> Value {
        let parts = v.parts.iter().map(|p| match p {
            Part::Reg(r) => {
                let to = self.alloc(1);
                self.insns.push(Insn::Un(Un::Move, to, *r));
                Part::Reg(to)
            }
            p => *p,
        });
        Value { parts: parts.collect(), ty: v.ty }
    }

    pub(super) fn find(&self, name: &str) -> Option<&Variable> {
        self.scopes[self.visible..].iter().rev().chain(&self.scopes[..1]).find_map(|s| s.get(name))
    }

    pub(super) fn bind(&mut self, name: &str, v: Variable) {
        self.scopes.last_mut().expect("there is always a scope").insert(name.to_owned(), v);
    }

    pub(super) fn declare(&mut self, d: &Declared) -> Res<()> {
        let n = self.size(&d.ty)?;
        let regs = self.alloc_list(n);
        let mark = self.next;
        self.fresh = mark;
        if let Some(e) = &d.init {
            let v = self.expr(e)?;
            let v = self.coerce(v, &d.ty)?;
            self.write_all(&regs, v.parts, true);
        }
        self.next = mark;
        self.bind(&d.name, Variable { ty: d.ty.clone(), place: Place::Regs(regs) });
        Ok(())
    }

    /// Puts the body of a function here. `targets` are the places of `out` parameters.
    fn inline(&mut self, f: &Function, args: Vec<Value>, targets: &[Option<Vec<Slot>>]) -> Res<Value> {
        self.calls += 1;
        if self.frames.len() > 64 || self.calls > 20_000 {
            return self.error(format!("'{}' calls itself or too much else", f.name));
        }
        let n = self.size(&f.result)?;
        let result = self.alloc_list(n);
        let Stmt::Block(list) = &f.body else { return self.error("a function without a body") };
        let mut scope = HashMap::new();
        let mut outs = Vec::new();
        for (i, ((ty, name, pass), v)) in f.params.iter().zip(args).enumerate() {
            let target = targets.get(i).cloned().flatten();
            let place = if *pass == Pass::In && !assigns(&f.body, name) {
                Place::Fixed(v.parts)
            } else {
                let regs = self.alloc_list(v.parts.len());
                for (r, p) in regs.iter().zip(&v.parts) {
                    let from = self.slot(*p);
                    self.insns.push(Insn::Un(Un::Move, *r, from));
                }
                if let Some(t) = target {
                    outs.push((t, regs.clone()));
                }
                Place::Regs(regs)
            };
            scope.insert(name.clone(), Variable { ty: ty.clone(), place });
        }
        // A single return at the end needs no flag.
        let early = match list.split_last() {
            Some((Stmt::Return(..), rest)) => rest.iter().any(contains_return),
            _ => list.iter().any(contains_return),
        };
        let alive = early.then(|| self.flag(1.0));
        let outer = self.mask;
        let fresh = self.fresh;
        let visible = std::mem::replace(&mut self.visible, self.scopes.len());
        let loops = std::mem::take(&mut self.loops);
        self.scopes.push(scope);
        self.frames.push(Frame { result: result.clone(), result_ty: f.result.clone(), alive });
        let done = self.statement(&f.body);
        self.frames.pop();
        self.scopes.pop();
        self.loops = loops;
        self.visible = visible;
        self.fresh = fresh;
        self.mask = outer;
        done?;
        for (to, from) in outs {
            for (t, r) in to.into_iter().zip(from) {
                self.assign(t, Part::Reg(r));
            }
        }
        Ok(Value { ty: f.result.clone(), parts: result.into_iter().map(Part::Reg).collect() })
    }

    pub(super) fn expr(&mut self, e: &Expr) -> Res<Value> {
        let one = |ty, p| Ok(Value { ty, parts: vec![p] });
        match e {
            Expr::Float(v) => one(Ty::Float(1), Part::Const(*v)),
            Expr::Int(v) => one(Ty::Int(1), Part::Const(*v as f32)),
            Expr::Bool(v) => one(Ty::Bool(1), Part::Const(if *v { 1.0 } else { 0.0 })),
            Expr::Var(name) => match self.find(name) {
                Some(Variable { ty, place: Place::Regs(r) }) => {
                    Ok(Value { ty: ty.clone(), parts: r.iter().map(|r| Part::Reg(*r)).collect() })
                }
                Some(Variable { ty, place: Place::Fixed(p) }) => {
                    Ok(Value { ty: ty.clone(), parts: p.clone() })
                }
                Some(Variable { place: Place::Child(_), .. }) => {
                    self.error(format!("'{name}' can only be used with eval"))
                }
                None => self.error(format!("unknown identifier '{name}'")),
            },
            Expr::Unary(op, a) => {
                let v = self.expr(a)?;
                let un = match (*op, &v.ty) {
                    ("!", Ty::Bool(1)) => Un::Not,
                    ("-", Ty::Int(_) | Ty::Float(_) | Ty::Mat(_)) => Un::Neg,
                    _ => return self.error(format!("'{op}' cannot be used on this type")),
                };
                Ok(Value { parts: v.parts.iter().map(|p| self.un(un, *p)).collect(), ty: v.ty })
            }
            Expr::Binary(",", a, b) => {
                self.expr(a)?;
                self.expr(b)
            }
            Expr::Binary(op @ ("&&" | "||"), a, b) if changes(b) => {
                // The second part runs only where it is needed.
                let first = self.condition(a)?;
                let result = self.flag(0.0);
                self.store(result, first);
                let c = if *op == "&&" { Part::Reg(result) } else { self.un(Un::Not, Part::Reg(result)) };
                let c = self.copied(Value { ty: Ty::Bool(1), parts: vec![c] }).parts[0];
                let outer = self.mask;
                self.mask = Some(match outer {
                    Some(o) => self.bin(Bin::And, o, c),
                    None => c,
                });
                let second = self.condition(b)?;
                self.assign(result, second);
                self.mask = outer;
                one(Ty::Bool(1), Part::Reg(result))
            }
            Expr::Binary(op, a, b) => {
                let mut x = self.expr(a)?;
                if changes(b) {
                    x = self.copied(x);
                }
                let y = self.expr(b)?;
                self.binary(op, x, y)
            }
            Expr::Assign(op, target, value) => {
                let v = self.expr(value)?;
                let (ty, places) = self.target(target)?;
                let v = match op {
                    None => v,
                    Some(op) => {
                        let old = self.expr(target)?;
                        self.binary(op, old, v)?
                    }
                };
                let v = self.coerce(v, &ty)?;
                self.write(places, v.parts);
                self.expr(target)
            }
            Expr::Step { by, before, target } => {
                let old = self.expr(target)?;
                let old = if *before { old } else { self.copied(old) };
                let (_, places) = self.target(target)?;
                let new: Vec<Part> =
                    old.parts.iter().map(|p| self.bin(Bin::Add, *p, Part::Const(*by as f32))).collect();
                self.write(places, new);
                if *before { self.expr(target) } else { Ok(old) }
            }
            Expr::Choose(c, a, b) => {
                let c = self.condition(c)?;
                if let Part::Const(v) = c {
                    return if v != 0.0 { self.expr(a) } else { self.expr(b) };
                }
                let c = self.copied(Value { ty: Ty::Bool(1), parts: vec![c] }).parts[0];
                let outer = self.mask;
                let masked = changes(a) || changes(b);
                let side = |s: &mut Self, m: Part, e: &Expr| {
                    if masked {
                        s.mask = Some(match outer {
                            Some(o) => s.bin(Bin::And, o, m),
                            None => m,
                        });
                    }
                    let v = s.expr(e);
                    s.mask = outer;
                    v
                };
                let x = side(self, c, a)?;
                let x = if masked { self.copied(x) } else { x };
                let not = if masked { self.un(Un::Not, c) } else { c };
                let y = side(self, not, b)?;
                let (x, y) = self.same_type(x, y)?;
                let parts = x.parts.iter().zip(&y.parts).map(|(x, y)| self.select(c, *x, *y)).collect();
                Ok(Value { ty: x.ty, parts })
            }
            Expr::Field(a, name) => {
                let v = self.expr(a)?;
                self.field(v, name)
            }
            Expr::Index(a, i) => {
                let v = self.expr(a)?;
                let i = self.expr(i)?;
                self.index(v, i.parts[0])
            }
            Expr::ArrayOf(ty, args) => {
                let Ty::Array(item, n) = ty else { return self.error("this is not an array type") };
                if args.len() != *n {
                    return self.error("wrong count of values for the array");
                }
                let mut parts = Vec::new();
                for a in args {
                    let v = self.expr(a)?;
                    parts.extend(self.coerce(v, item)?.parts);
                }
                Ok(Value { ty: ty.clone(), parts })
            }
            Expr::Method(object, name, args) => self.child(object, name, args),
            Expr::Call(name, args) => self.call(name, args),
        }
    }

    fn child(&mut self, object: &Expr, name: &str, args: &[Expr]) -> Res<Value> {
        let index = match object {
            Expr::Var(n) => match self.find(n) {
                Some(Variable { ty, place: Place::Child(i) }) => (ty.clone(), *i),
                _ => return self.error(format!("'{n}' has no method '{name}'")),
            },
            _ => return self.error(format!("no method '{name}' here")),
        };
        let widths: &[Ty] = match index.0 {
            Ty::Shader => &[Ty::Float(2)],
            Ty::ColorFilter => &[Ty::Float(4)],
            _ => &[Ty::Float(4), Ty::Float(4)],
        };
        if name != "eval" || args.len() != widths.len() {
            return self.error(format!("no method '{name}' with {} arguments", args.len()));
        }
        let mut parts = Vec::new();
        for (a, ty) in args.iter().zip(widths) {
            let v = self.expr(a)?;
            parts.extend(self.coerce(v, ty)?.parts);
        }
        // The machine hands eight registers to a child.
        let regs = self.alloc(8);
        for (i, p) in parts.iter().enumerate() {
            let from = self.slot(*p);
            self.insns.push(Insn::Un(Un::Move, regs + i as Slot, from));
        }
        let to = self.alloc(4);
        self.insns.push(Insn::Child { index: index.1, args: regs, to });
        Ok(Value { ty: Ty::Float(4), parts: (to..to + 4).map(Part::Reg).collect() })
    }

    fn call(&mut self, name: &str, args: &[Expr]) -> Res<Value> {
        let ty =
            basic_type(name).or_else(|| self.module.structs.iter().position(|s| s.0 == name).map(Ty::Struct));
        let mut values = Vec::with_capacity(args.len());
        let any_changes = args.iter().any(changes);
        for a in args {
            let v = self.expr(a)?;
            values.push(if any_changes { self.copied(v) } else { v });
        }
        if let Some(ty) = ty {
            return self.construct(ty, values);
        }
        let module = self.module;
        let fits = |f: &&Function, exact: bool| {
            f.name == name
                && f.params.len() == values.len()
                && f.params.iter().zip(&values).all(|(p, v)| {
                    p.0 == v.ty || (!exact && matches!((&p.0, &v.ty), (Ty::Float(a), Ty::Int(b)) if a == b))
                })
        };
        let f = module.functions.iter().find(|f| fits(f, true));
        let f = f.or_else(|| module.functions.iter().find(|f| fits(f, false)));
        let Some(f) = f else {
            if module.functions.iter().any(|f| f.name == name) {
                return self.error(format!("no version of '{name}' takes these arguments"));
            }
            return self.builtin(name, values);
        };
        let mut targets = Vec::new();
        for (p, a) in f.params.iter().zip(args) {
            targets.push(if p.2 == Pass::In {
                None
            } else {
                match self.target(a)?.1 {
                    Target::Slots(s) => Some(s),
                    Target::Dynamic { .. } => {
                        return self.error("an element with a computed index cannot be an out argument");
                    }
                }
            });
        }
        let has_out = targets.iter().any(Option::is_some);
        if has_out {
            values = values.into_iter().map(|v| self.copied(v)).collect();
        }
        for (v, p) in values.iter_mut().zip(&f.params) {
            let old = std::mem::replace(v, Value { ty: Ty::Void, parts: Vec::new() });
            *v = self.coerce(old, &p.0)?;
        }
        self.inline(f, values, &targets)
    }

    /// The registers behind something that can be assigned.
    fn target(&mut self, e: &Expr) -> Res<(Ty, Target)> {
        match e {
            Expr::Var(name) => match self.find(name) {
                Some(Variable { ty, place: Place::Regs(r) }) => Ok((ty.clone(), Target::Slots(r.clone()))),
                Some(_) => self.error(format!("'{name}' cannot be changed")),
                None => self.error(format!("unknown identifier '{name}'")),
            },
            Expr::Field(a, name) => {
                let (ty, Target::Slots(slots)) = self.target(a)? else {
                    return self.error("this cannot be assigned");
                };
                let v = Value { ty, parts: slots.into_iter().map(Part::Reg).collect() };
                let v = self.field(v, name)?;
                let slots: Option<Vec<Slot>> =
                    v.parts.iter().map(|p| if let Part::Reg(r) = p { Some(*r) } else { None }).collect();
                match slots {
                    Some(s) => Ok((v.ty, Target::Slots(s))),
                    None => self.error("this swizzle cannot be assigned"),
                }
            }
            Expr::Index(a, i) => {
                let (ty, Target::Slots(slots)) = self.target(a)? else {
                    return self.error("this cannot be assigned");
                };
                let (item, count) = self.item_type(&ty)?;
                let size = self.size(&item)?;
                let i = self.expr(i)?.parts[0];
                match i {
                    Part::Const(v) => {
                        let i = v as usize;
                        if v < 0.0 || i >= count {
                            return self.error("index out of range");
                        }
                        Ok((item, Target::Slots(slots[i * size..(i + 1) * size].to_vec())))
                    }
                    index => Ok((item, Target::Dynamic { slots, size, index })),
                }
            }
            _ => self.error("this cannot be assigned"),
        }
    }

    fn write(&mut self, target: Target, parts: Vec<Part>) {
        match target {
            Target::Slots(slots) => self.write_all(&slots, parts, false),
            Target::Dynamic { slots, size, index } => {
                for (k, item) in slots.chunks(size).enumerate() {
                    let here = self.bin(Bin::Equal, index, Part::Const(k as f32));
                    let m = match self.mask {
                        Some(m) => self.bin(Bin::And, m, here),
                        None => here,
                    };
                    let mask = self.slot(m);
                    for (to, p) in item.iter().zip(&parts) {
                        let from = self.slot(*p);
                        self.insns.push(Insn::Masked { to: *to, from, mask });
                    }
                }
            }
        }
    }

    /// The type and the count of what an index chooses from.
    pub(super) fn item_type(&self, ty: &Ty) -> Res<(Ty, usize)> {
        Ok(match ty {
            Ty::Array(t, n) => ((**t).clone(), *n),
            Ty::Mat(n) => (Ty::Float(*n), *n as usize),
            Ty::Bool(n) | Ty::Int(n) | Ty::Float(n) if *n > 1 => (ty.resized(1), *n as usize),
            _ => return self.error("this type has no elements"),
        })
    }

    fn index(&mut self, v: Value, i: Part) -> Res<Value> {
        let (item, count) = self.item_type(&v.ty)?;
        let size = self.size(&item)?;
        if let Part::Const(i) = i {
            if i < 0.0 || i as usize >= count {
                return self.error("index out of range");
            }
            let at = i as usize * size;
            return Ok(Value { ty: item, parts: v.parts[at..at + size].to_vec() });
        }
        let mut parts = v.parts[..size].to_vec();
        for k in 1..count {
            let here = self.bin(Bin::Equal, i, Part::Const(k as f32));
            for (c, p) in parts.iter_mut().enumerate() {
                *p = self.select(here, v.parts[k * size + c], *p);
            }
        }
        Ok(Value { ty: item, parts })
    }

    fn field(&mut self, v: Value, name: &str) -> Res<Value> {
        if let Ty::Struct(i) = v.ty {
            let mut at = 0;
            for (ty, field) in &self.module.structs[i].1 {
                let n = self.size(ty)?;
                if field == name {
                    return Ok(Value { ty: ty.clone(), parts: v.parts[at..at + n].to_vec() });
                }
                at += n;
            }
            return self.error(format!("unknown field '{name}'"));
        }
        let n = match v.ty {
            Ty::Bool(n) | Ty::Int(n) | Ty::Float(n) if name.len() <= 4 => n as usize,
            _ => return self.error(format!("no field '{name}' here")),
        };
        let mut parts = Vec::with_capacity(name.len());
        for c in name.bytes() {
            let i = match c {
                b'0' => {
                    parts.push(Part::Const(0.0));
                    continue;
                }
                b'1' => {
                    parts.push(Part::Const(1.0));
                    continue;
                }
                b'x' | b'r' | b's' | b'L' => 0,
                b'y' | b'g' | b't' | b'T' => 1,
                b'z' | b'b' | b'p' | b'R' => 2,
                b'w' | b'a' | b'q' | b'B' => 3,
                _ => return self.error(format!("unknown swizzle '{name}'")),
            };
            match v.parts.get(i).filter(|_| i < n) {
                Some(p) => parts.push(*p),
                None => return self.error(format!("the swizzle '{name}' is too long for the vector")),
            }
        }
        Ok(Value { ty: v.ty.resized(parts.len() as u8), parts })
    }
}

enum Target {
    Slots(Vec<Slot>),
    Dynamic { slots: Vec<Slot>, size: usize, index: Part },
}

pub(super) fn size_of(module: &Module, ty: &Ty) -> Result<usize, &'static str> {
    Ok(match ty {
        Ty::Array(t, n) => size_of(module, t)? * n,
        Ty::Struct(i) => {
            let mut n = 0;
            for (t, _) in &module.structs[*i].1 {
                n += size_of(module, t)?;
            }
            n
        }
        Ty::Void => 0,
        t => t.width().ok_or("this type cannot be a value")?,
    })
}
