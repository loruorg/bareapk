//! Decides what each call of a method becomes, before any machine code is made.

use std::collections::HashMap;
use std::rc::Rc;

use bareapk_dex::Insn;
use bareapk_vm::compiled::helper::call;
use bareapk_vm::compiled::{Source, is_exact};
use bareapk_vm::{Method, Vm};

use crate::Refused;
use crate::facts::Facts;
use crate::flow::{Flow, is_call};
use crate::known::Op;
use crate::operands::{Bank, signature};
use crate::shape::Shape;

/// A method with everything that the translation needs to know.
pub struct Body {
    pub source: Source,
    pub flow: Flow,
    pub facts: Facts,
    /// The registers of the arguments, and their letters.
    pub args: Vec<(u16, u8)>,
    pub calls: HashMap<usize, Call>,
    /// Nothing is called on the normal way through the method.
    pub is_quiet: bool,
}

pub struct Call {
    pub how: u32,
    pub shape: Shape,
    /// The registers of the arguments, and their letters.
    pub args: Vec<(u16, u8)>,
    pub result: u8,
    pub target: Target,
}

pub enum Target {
    /// No code has made this call yet, so the runtime must look for the method.
    Unknown,
    /// Exactly this one, or the one that the object has in its place.
    Method { method: &'static Method, exact: bool },
    /// The code of the method becomes a part of the caller. If it is not exact, the object can have another method.
    Inline { method: &'static Method, exact: bool, body: Rc<Body> },
    /// Exactly this native method.
    Native(&'static Method),
    Op(&'static Method, Op),
    /// A constructor of `String`, and the method that makes the string if it is known.
    String(Option<&'static Method>),
}

/// Instructions in a method at most. Larger ones take the compiler too long.
const LARGEST: usize = 12_000;
/// Instructions in a method that is inlined at most, and in all of them together.
const SMALL: usize = 32;
const TOGETHER: usize = 600;
/// Units of code that a method can have to be inlined.
pub const SMALL_UNITS: usize = SMALL * 3;
/// Methods inside of each other.
pub const DEEPEST: usize = 7;
/// A method can be a part of itself this often.
const AGAIN: usize = 1;

pub struct Planner<'a> {
    pub vm: &'a Vm,
    /// Instructions that may still be inlined.
    left: usize,
    /// The methods around the current one.
    chain: Vec<u32>,
}

/// Instructions that call nothing on their normal way, if everything that they name is known.
fn is_quiet(source: &Source, i: &Insn) -> bool {
    match i.code {
        0x00..=0x19 | 0x21 | 0x28..=0x4c | 0x4e..=0x51 | 0x7b..=0xe2 => true,
        0x52..=0x58 => source.field(i.index, false, false).is_some(),
        0x59..=0x5f => source.field(i.index, false, true).is_some(),
        0x60..=0x66 => source.field(i.index, true, false).is_some_and(|f| f.start.is_none()),
        0x67..=0x6d => source.field(i.index, true, true).is_some_and(|f| f.start.is_none()),
        _ => false,
    }
}

impl<'a> Planner<'a> {
    pub fn new(vm: &'a Vm) -> Planner<'a> {
        Planner { vm, left: TOGETHER, chain: Vec::new() }
    }

    /// Plans a method, or the rest of it from a loop on.
    pub fn method(&mut self, source: Source, loop_at: Option<u32>) -> Result<Body, Refused> {
        self.body(source, loop_at, LARGEST)
    }

    fn body(&mut self, source: Source, loop_at: Option<u32>, limit: usize) -> Result<Body, Refused> {
        let code = source.code().ok_or(Refused::Damaged)?;
        let flow = Flow::new(&code, loop_at.unwrap_or(0), limit)?;
        let shape = Shape::of(source.method);
        let mut args = Vec::new();
        let mut register = code.registers.checked_sub(source.words()).ok_or(Refused::Damaged)?;
        for letter in &shape.args {
            args.push((register, *letter));
            register += 1 + u16::from(Bank::of(*letter).is_wide());
        }
        let object = (!source.method.is_static() && loop_at.is_none()).then(|| args[0].0);
        let known: &[_] = if loop_at.is_none() { &args } else { &[] };
        let result = source.method.shorty()[0];
        let facts = Facts::new(source.dex(), &flow, code.registers, result, known, object)?;
        self.chain.push(source.method.number());
        let mut calls = HashMap::new();
        for block in &flow.blocks {
            for n in block.insns.clone() {
                let i = &flow.insns[n].insn;
                if is_call(i.code) && i.code < 0xfa {
                    let makes_string = facts.makes_string.contains_key(&n);
                    calls.insert(n, self.call(&source, i, makes_string, block.is_cold)?);
                }
            }
        }
        self.chain.pop();
        let is_quiet = flow.insns.iter().enumerate().all(|(n, s)| {
            s.catches.is_none()
                && match calls.get(&n).map(|c| &c.target) {
                    None => is_quiet(&source, &s.insn),
                    Some(Target::Inline { method, exact, body }) => {
                        *exact && body.is_quiet && method.needs_start().is_none()
                    }
                    Some(Target::Op(_, op)) => op.is_quiet(),
                    Some(_) => false,
                }
        });
        Ok(Body { source, flow, facts, args, calls, is_quiet: is_quiet && loop_at.is_none() })
    }

    fn call(&mut self, source: &Source, i: &Insn, makes_string: bool, is_cold: bool) -> Result<Call, Refused> {
        let how = match i.code {
            0x6e | 0x74 => call::VIRTUAL,
            0x6f | 0x75 => call::SUPER,
            0x70 | 0x76 => call::DIRECT,
            0x71 | 0x77 => call::STATIC,
            _ => call::INTERFACE,
        };
        let s = signature(source.dex(), i)?;
        let shape = Shape::new(s.args.iter().map(|a| a.1), s.result);
        let target = source.target(i.index, how);
        let target = if makes_string {
            Target::String(target.and_then(|init| self.vm.string_factory(init)))
        } else {
            match target.filter(|m| Shape::of(m) == shape) {
                None => Target::Unknown,
                Some(m) => self.target(m, how, is_cold)?,
            }
        };
        Ok(Call { how, shape, args: s.args, result: s.result, target })
    }

    fn target(&mut self, method: &'static Method, how: u32, is_cold: bool) -> Result<Target, Refused> {
        let exact = matches!(how, call::SUPER | call::DIRECT | call::STATIC) || is_exact(method);
        if exact && let Some(op) = Op::of(method) {
            return Ok(Target::Op(method, op));
        }
        if exact && method.is_plain_native() {
            return Ok(Target::Native(method));
        }
        let plain = Target::Method { method, exact };
        // An object of another class has another method in the table, so one look tells. Interfaces have no such place.
        let certain = exact || !method.is_of_interface() && method.is_only();
        let again = self.chain.iter().filter(|m| **m == method.number()).count();
        if is_cold || !certain || self.chain.len() > DEEPEST || again > AGAIN {
            return Ok(plain);
        }
        let Some(source) = Source::new(method) else { return Ok(plain) };
        let limit = SMALL.min(self.left);
        if source.code().is_none_or(|c| c.insns.len() > SMALL_UNITS.min(limit * 3)) {
            return Ok(plain);
        }
        let before = self.left;
        match self.body(source, None, limit) {
            Ok(body) => {
                self.left = self.left.saturating_sub(body.flow.insns.len());
                Ok(Target::Inline { method, exact, body: Rc::new(body) })
            }
            // Too large to be a part, or damaged. A call shows what is wrong with it.
            Err(_) => {
                self.left = before;
                Ok(plain)
            }
        }
    }
}
