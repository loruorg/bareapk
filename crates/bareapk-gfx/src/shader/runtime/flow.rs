//! Statements, branches and loops. Pixels that take different ways run one after the other, with a mask that tells
//! which of them a step may change.

use std::collections::HashMap;

use super::analyze::{contains_return, counted, indexes, leaves, leaves_loop};
use super::ast::{Expr, Stmt, Ty};
use super::compile::{Compiler, MAX_INSNS, Part, Place, Res, Value, Variable};
use super::vm::{Bin, Insn, Slot, Un};

impl Compiler<'_> {
    pub(super) fn statement(&mut self, s: &Stmt) -> Res<()> {
        if self.insns.len() > MAX_INSNS {
            return self.error("the program is too large");
        }
        match s {
            Stmt::Block(list) => {
                self.scopes.push(HashMap::new());
                let (mark, mask) = (self.next, self.mask);
                let result = list.iter().try_for_each(|s| {
                    self.statement(s)?;
                    if leaves(s) {
                        self.refresh_mask(mask);
                    }
                    Ok(())
                });
                self.mask = mask;
                self.scopes.pop();
                self.next = mark;
                result
            }
            Stmt::Declare(list, line) => {
                self.line = *line;
                list.iter().try_for_each(|d| self.declare(d))
            }
            Stmt::Expr(e, line) => {
                self.line = *line;
                let mark = self.next;
                self.fresh = mark;
                self.expr(e)?;
                self.next = mark;
                Ok(())
            }
            Stmt::If(cond, yes, no, line) => {
                self.line = *line;
                let mark = self.next;
                let c = self.condition(cond)?;
                if let Part::Const(v) = c {
                    self.next = mark;
                    return match (v != 0.0, no) {
                        (true, _) => self.statement(yes),
                        (false, Some(no)) => self.statement(no),
                        (false, None) => Ok(()),
                    };
                }
                let outer = self.mask;
                // The condition may name a variable that the branch changes.
                let c = match c {
                    Part::Reg(r) if (r as usize) < mark => {
                        self.copied(Value { ty: Ty::Bool(1), parts: vec![c] }).parts[0]
                    }
                    c => c,
                };
                self.branch(c, outer, yes)?;
                if let Some(no) = no {
                    let not = self.un(Un::Not, c);
                    self.branch(not, outer, no)?;
                }
                self.mask = outer;
                self.next = mark;
                Ok(())
            }
            Stmt::Loop { init, cond, step, body, check_last, line } => {
                self.line = *line;
                self.scopes.push(HashMap::new());
                let mark = self.next;
                let outer = self.mask;
                let r = self.a_loop(init.as_deref(), cond.as_ref(), step.as_ref(), body, *check_last);
                self.mask = outer;
                self.next = mark;
                self.scopes.pop();
                r
            }
            Stmt::Return(value, line) => {
                self.line = *line;
                let mark = self.next;
                self.fresh = mark;
                if let Some(e) = value {
                    let v = self.expr(e)?;
                    let ty = self.frames.last().expect("inside of a function").result_ty.clone();
                    let v = self.coerce(v, &ty)?;
                    let to = self.frames.last().expect("inside of a function").result.clone();
                    self.write_all(&to, v.parts, false);
                }
                if let Some(alive) = self.frames.last().expect("inside of a function").alive {
                    self.assign(alive, Part::Const(0.0));
                }
                self.next = mark;
                Ok(())
            }
            Stmt::Break => match self.loops.last() {
                Some((Some(r), _)) => {
                    let r = *r;
                    self.assign(r, Part::Const(0.0));
                    Ok(())
                }
                _ => self.error("'break' outside of a loop"),
            },
            Stmt::Continue => match self.loops.last() {
                Some((_, Some(r))) => {
                    let r = *r;
                    self.assign(r, Part::Const(0.0));
                    Ok(())
                }
                _ => self.error("'continue' outside of a loop"),
            },
        }
    }

    fn branch(&mut self, c: Part, outer: Option<Part>, body: &Stmt) -> Res<()> {
        let m = match outer {
            Some(o) => self.bin(Bin::And, o, c),
            None => c,
        };
        self.mask = Some(m);
        let slot = self.slot(m);
        let jump = self.insns.len();
        self.insns.push(Insn::JumpIfNone(slot, 0));
        self.statement(body)?;
        if self.insns.len() - jump > 3 {
            let end = self.insns.len() as u32;
            self.insns[jump] = Insn::JumpIfNone(slot, end);
        } else {
            // Shorter than the check itself.
            let end = jump as u32 + 1;
            self.insns[jump] = Insn::JumpIfNone(slot, end);
        }
        Ok(())
    }

    /// After a statement that can leave a function or a loop, only the pixels that stay go on.
    fn refresh_mask(&mut self, entry: Option<Part>) {
        let mut m = entry;
        let mut flags = Vec::new();
        flags.extend(self.frames.last().and_then(|f| f.alive));
        if let Some((b, c)) = self.loops.last() {
            flags.extend(b.iter().chain(c));
        }
        for f in flags {
            m = Some(match m {
                Some(m) => self.bin(Bin::And, m, Part::Reg(f)),
                None => {
                    // A copy, because the flag changes again while the mask is in use.
                    self.copied(Value { ty: Ty::Bool(1), parts: vec![Part::Reg(f)] }).parts[0]
                }
            });
        }
        self.mask = m;
    }

    fn a_loop(
        &mut self,
        init: Option<&Stmt>,
        cond: Option<&Expr>,
        step: Option<&Expr>,
        body: &Stmt,
        check_last: bool,
    ) -> Res<()> {
        let exits = leaves_loop(body);
        let returns = contains_return(body);
        let outer = self.mask;
        if let Some((name, values)) = counted(self, init, cond, step, body) {
            let long = values.len() > 16 && !indexes(body, &name);
            if !long || values.len() <= 4 {
                let kill = (exits.0.then(|| self.flag(1.0)), exits.1.then(|| self.flag(1.0)));
                self.loops.push(kill);
                for v in values {
                    if let Some(c) = kill.1 {
                        self.store(c, Part::Const(1.0));
                    }
                    if exits.0 || exits.1 || returns {
                        self.refresh_mask(outer);
                    }
                    self.scopes.push(HashMap::new());
                    let ty = if v.1 { Ty::Int(1) } else { Ty::Float(1) };
                    self.bind(&name, Variable { ty, place: Place::Fixed(vec![Part::Const(v.0)]) });
                    let mark = self.next;
                    self.statement(body)?;
                    self.next = mark;
                    self.scopes.pop();
                }
                self.loops.pop();
                return Ok(());
            }
            if !exits.0 && !exits.1 && !returns {
                // The same count for every pixel.
                if let Some(s) = init {
                    self.statement(s)?;
                }
                let counter = self.counters_used as u16;
                self.counters_used += 1;
                self.counters = self.counters.max(self.counters_used);
                self.insns.push(Insn::SetCounter(counter, values.len() as u32));
                let start = self.insns.len() as u32;
                self.statement(body)?;
                if let Some(e) = step {
                    let mark = self.next;
                    self.expr(e)?;
                    self.next = mark;
                }
                self.insns.push(Insn::Repeat(counter, start));
                self.counters_used -= 1;
                return Ok(());
            }
        }
        if let Some(s) = init {
            self.statement(s)?;
        }
        let running = self.flag(1.0);
        let going = exits.1.then(|| self.flag(1.0));
        self.loops.push((Some(running), going));
        let start = self.insns.len() as u32;
        self.refresh_mask(outer);
        let test = |c: &mut Self| -> Res<()> {
            let Some(e) = cond else { return Ok(()) };
            let v = c.condition(e)?;
            let not = c.un(Un::Not, v);
            let both = match c.mask {
                Some(m) => c.bin(Bin::And, m, not),
                None => not,
            };
            let stays = c.un(Un::Not, both);
            let left = c.bin(Bin::And, Part::Reg(running), stays);
            let from = c.slot(left);
            c.insns.push(Insn::Un(Un::Move, running, from));
            c.refresh_mask(outer);
            Ok(())
        };
        if !check_last {
            test(self)?;
        }
        let m = self.mask.unwrap_or(Part::Const(1.0));
        let slot = self.slot(m);
        let jump = self.insns.len();
        self.insns.push(Insn::JumpIfNone(slot, 0));
        self.statement(body)?;
        if let Some(c) = going {
            self.store(c, Part::Const(1.0));
        }
        if exits.0 || exits.1 || returns {
            self.refresh_mask(outer);
        }
        if let Some(e) = step {
            self.expr(e)?;
        }
        if check_last {
            test(self)?;
        }
        self.insns.push(Insn::Jump(start));
        let end = self.insns.len() as u32;
        self.insns[jump] = Insn::JumpIfNone(slot, end);
        self.loops.pop();
        Ok(())
    }

    pub(super) fn flag(&mut self, v: f32) -> Slot {
        let r = self.alloc(1);
        let from = self.slot(Part::Const(v));
        self.insns.push(Insn::Un(Un::Move, r, from));
        r
    }

    pub(super) fn condition(&mut self, e: &Expr) -> Res<Part> {
        let v = self.expr(e)?;
        if v.ty != Ty::Bool(1) {
            return self.error("a condition must be a bool");
        }
        Ok(v.parts[0])
    }
}
