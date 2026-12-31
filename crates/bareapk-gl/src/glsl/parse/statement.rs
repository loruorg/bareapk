//! Statements inside of functions.

use super::{Parsed, Parser};
use crate::glsl::Stage;
use crate::glsl::tree::{Case, Expr, Loop, Statement};
use crate::glsl::types::{Precision, Type};

impl Parser {
    /// Reads statements up to the bracket that closes the block.
    pub(super) fn statements(&mut self) -> Parsed<Vec<Statement>> {
        let mut out = Vec::new();
        while !self.take("}") {
            if self.ends() {
                return self.fail("'}' is missing at the end");
            }
            self.statement(&mut out)?;
        }
        Ok(out)
    }

    /// A statement with names of its own.
    fn scoped(&mut self) -> Parsed<Vec<Statement>> {
        self.open_scope();
        let mut out = Vec::new();
        let done = self.statement(&mut out);
        self.close_scope();
        done.map(|()| out)
    }

    fn statement(&mut self, out: &mut Vec<Statement>) -> Parsed<()> {
        self.deeper(|p| p.any_statement(out))
    }

    fn any_statement(&mut self, out: &mut Vec<Statement>) -> Parsed<()> {
        if self.take(";") {
            return Ok(());
        }
        if self.take("{") {
            self.open_scope();
            let inner = self.statements();
            self.close_scope();
            out.push(Statement::Block(inner?));
            return Ok(());
        }
        let word = self.word().to_owned();
        match &*word {
            "if" | "for" | "while" | "do" | "switch" if word != "switch" || self.version >= 300 => {
                self.branches += 1;
                let done = match &*word {
                    "if" => self.branch(out),
                    "switch" => self.switch(out),
                    _ => self.any_loop(out, &word),
                };
                self.branches -= 1;
                return done;
            }
            "precision" => return self.precision(),
            "return" => {
                self.at += 1;
                self.may_wait = false;
                let value = if self.is(";") { None } else { Some(self.expression()?) };
                let given = value.as_ref().map_or(Type::Void, |v| v.ty.clone());
                if given != self.result || (value.is_some() && given == Type::Void) {
                    return self.fail(format!("the function gives {}, not {given}", self.result));
                }
                out.push(Statement::Return(value));
            }
            "break" | "continue" => {
                let known = self.loops > 0 || (&*word == "break" && self.switches > 0);
                if !known {
                    return self.fail(format!("'{word}' stands outside of a loop"));
                }
                self.at += 1;
                out.push(if &*word == "break" { Statement::Break } else { Statement::Continue });
            }
            "discard" => {
                if self.stage != Stage::Fragment {
                    return self.fail("only a fragment shader can discard");
                }
                self.at += 1;
                out.push(Statement::Discard);
            }
            _ => return self.declaration_or_expression(out),
        }
        self.expect(";")
    }

    fn declaration_or_expression(&mut self, out: &mut Vec<Statement>) -> Parsed<()> {
        // Some of these words are names in older versions.
        let qualified = matches!(
            self.word(),
            "const"
                | "highp"
                | "mediump"
                | "lowp"
                | "uniform"
                | "in"
                | "out"
                | "attribute"
                | "varying"
                | "flat"
                | "smooth"
                | "centroid"
                | "invariant"
                | "layout"
                | "buffer"
                | "shared"
                | "precise"
        ) && self.find(self.word()).is_none();
        // A type with a bracket behind it is a value, as in `vec4(1.0)`.
        let constructs = self.starts_type() && self.word() != "struct" && {
            let mut ahead = 1;
            while self.is_at(ahead, "[") {
                while !self.is_at(ahead, "]") && self.at + ahead < self.tokens.len() {
                    ahead += 1;
                }
                ahead += 1;
            }
            self.is_at(ahead, "(")
        };
        if qualified || (self.starts_type() && !constructs) {
            let q = self.qualifiers(false)?;
            let ty = self.type_specifier(q.precision != Precision::None)?;
            if self.take(";") {
                return Ok(());
            }
            if self.is_at(1, "(") {
                return self.fail("a function cannot stand inside of another one");
            }
            out.extend(self.variables(&q, &ty)?);
            return Ok(());
        }
        let e = self.expression()?;
        self.expect(";")?;
        if e.constant().is_none() {
            out.push(Statement::Expr(e));
        }
        Ok(())
    }

    fn condition(&mut self) -> Parsed<Expr> {
        let e = self.expression()?;
        if e.ty == Type::BOOL { Ok(e) } else { self.fail(format!("a condition must be bool, not {}", e.ty)) }
    }

    fn branch(&mut self, out: &mut Vec<Statement>) -> Parsed<()> {
        self.at += 1;
        self.expect("(")?;
        let condition = self.condition()?;
        self.expect(")")?;
        let yes = self.scoped()?;
        let no = if self.take_word("else") { self.scoped()? } else { Vec::new() };
        match condition.constant() {
            // The other part has been checked, too.
            Some([0]) => out.push(Statement::Block(no)),
            Some(_) => out.push(Statement::Block(yes)),
            None => out.push(Statement::If(condition, yes, no)),
        }
        Ok(())
    }

    fn any_loop(&mut self, out: &mut Vec<Statement>, word: &str) -> Parsed<()> {
        self.at += 1;
        self.open_scope();
        let done = match word {
            "for" => self.for_loop(),
            "while" => self.while_loop(),
            _ => self.do_loop(),
        };
        self.close_scope();
        out.push(Statement::Block(done?));
        Ok(())
    }

    fn body(&mut self) -> Parsed<Vec<Statement>> {
        self.loops += 1;
        let body = self.scoped();
        self.loops -= 1;
        body
    }

    fn for_loop(&mut self) -> Parsed<Vec<Statement>> {
        self.expect("(")?;
        let mut out = Vec::new();
        if !self.take(";") {
            self.declaration_or_expression(&mut out)?;
        }
        let (condition, declares) = if self.is(";") { (None, None) } else { self.loop_condition()? };
        self.expect(";")?;
        let step = if self.is(")") { None } else { Some(self.expression()?) };
        self.expect(")")?;
        let body = self.body()?;
        out.push(looped(condition, declares, body, step));
        Ok(out)
    }

    /// `while (bool more = next())` makes a variable for each round.
    fn loop_condition(&mut self) -> Parsed<(Option<Expr>, Option<Statement>)> {
        if !self.starts_type() || self.is_at(1, "(") {
            return self.condition().map(|c| (Some(c), None));
        }
        let ty = self.type_specifier(false)?;
        let name = self.new_name()?;
        self.expect("=")?;
        let value = self.assignment()?;
        if ty != Type::BOOL || value.ty != ty {
            return self.fail("a condition must be bool");
        }
        let id = self.add_variable(
            name.clone(),
            ty.clone(),
            crate::glsl::tree::Storage::Local,
            crate::glsl::tree::Layout::default(),
        );
        self.name(&name, super::Symbol::Variable(id))?;
        let read = Expr::new(crate::glsl::tree::ExprKind::Variable(id), ty, self.line());
        Ok((Some(read), Some(Statement::Declare(id, Some(value)))))
    }

    fn while_loop(&mut self) -> Parsed<Vec<Statement>> {
        self.expect("(")?;
        let (condition, declares) = self.loop_condition()?;
        self.expect(")")?;
        let body = self.body()?;
        Ok(vec![looped(condition, declares, body, None)])
    }

    fn do_loop(&mut self) -> Parsed<Vec<Statement>> {
        let body = self.body()?;
        if !self.take_word("while") {
            return self.fail("'while' is missing after the body of a loop");
        }
        self.expect("(")?;
        let condition = self.condition()?;
        self.expect(")")?;
        self.expect(";")?;
        let whole = Loop { condition: Some(condition), late: true, body, step: None };
        Ok(vec![Statement::Loop(Box::new(whole))])
    }

    fn switch(&mut self, out: &mut Vec<Statement>) -> Parsed<()> {
        self.at += 1;
        self.expect("(")?;
        let value = self.expression()?;
        if value.ty != Type::INT && value.ty != Type::UINT {
            return self.fail("a switch needs a whole number");
        }
        self.expect(")")?;
        self.expect("{")?;
        self.open_scope();
        self.switches += 1;
        let cases = self.cases(&value.ty);
        self.switches -= 1;
        self.close_scope();
        let cases = cases?;
        if !cases.is_empty() {
            out.push(Statement::Switch(value, cases));
        } else if !value.is_pure() {
            out.push(Statement::Expr(value));
        }
        Ok(())
    }

    fn cases(&mut self, ty: &Type) -> Parsed<Vec<Case>> {
        let mut cases: Vec<Case> = Vec::new();
        while !self.take("}") {
            if self.ends() {
                return self.fail("'}' is missing at the end of a switch");
            }
            let label = if self.take_word("default") {
                Some(None)
            } else if self.take_word("case") {
                let e = self.expression()?;
                match self.known(&e) {
                    Some(v) if e.ty == *ty => Some(Some(v[0] as i32)),
                    Some(_) => return self.fail(format!("the case must have the type {ty}")),
                    None => return self.fail("a case needs a constant"),
                }
            } else {
                None
            };
            if let Some(label) = label {
                self.expect(":")?;
                if cases.iter().any(|c| c.label == label) {
                    return self.fail("a case is there twice");
                }
                cases.push(Case { label, body: Vec::new() });
                if self.is("}") {
                    return self.fail("the last case has no statement");
                }
                continue;
            }
            let mut body = Vec::new();
            self.statement(&mut body)?;
            match cases.last_mut() {
                Some(last) => last.body.extend(body),
                None => return self.fail("a statement stands before the first case"),
            }
        }
        Ok(cases)
    }
}

/// A loop whose condition can need a variable that is made in each round.
fn looped(
    condition: Option<Expr>,
    declares: Option<Statement>,
    mut body: Vec<Statement>,
    step: Option<Expr>,
) -> Statement {
    let mut condition = condition;
    if let (Some(declares), Some(test)) = (declares, condition.clone()) {
        body.splice(0..0, [declares, Statement::If(test, Vec::new(), vec![Statement::Break])]);
        condition = None;
    }
    Statement::Loop(Box::new(Loop { condition, late: false, body, step }))
}
