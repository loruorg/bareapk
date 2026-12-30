//! Decides what each call of a method becomes, before any machine code is made.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use bareapk_dex::Insn;
use bareapk_vm::compiled::helper::call;
use bareapk_vm::compiled::{Path, Source, is_exact};
use bareapk_vm::{Method, Vm};

use crate::Refused;
use crate::facts::Facts;
use crate::flow::{Flow, is_call};
use crate::known::Op;
use crate::loops::{self, Counted};
use crate::names::Names;
use crate::objects::{Known, Site, Use, Walk, escape};
use crate::operands::{Bank, signature};
use crate::profile::Feedback;
use crate::shape::Shape;

/// A method with everything that the translation needs to know.
pub struct Body {
    pub source: Source,
    pub flow: Flow,
    pub facts: Facts,
    /// How many registers the method has.
    pub registers: u16,
    /// Those of the arguments, and their letters.
    pub args: Vec<(u16, u8)>,
    pub calls: HashMap<usize, Call>,
    /// What instructions do with objects whose class is certain.
    pub known: HashMap<usize, Use>,
    /// Loops with a main part whose counter has a limit.
    pub counted: Vec<Counted>,
    /// Nothing is called on the normal way through the method.
    pub is_quiet: bool,
}

#[derive(Clone)]
pub struct Call {
    pub how: u32,
    pub shape: Shape,
    /// The registers of the arguments, and their letters.
    pub args: Vec<(u16, u8)>,
    pub result: u8,
    pub target: Target,
}

impl Call {
    /// What is known about the object that the method is called on, for calls that have one.
    fn object(&self, state: &[Option<Known>]) -> Option<Known> {
        state[usize::from(self.args.first()?.0)]
    }
}

#[derive(Clone)]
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
    /// The methods that objects of some classes have, by the numbers of the classes, and the declared method for all others.
    /// The code has seen only these classes so far.
    Seen(Vec<(u32, Target)>, &'static Method),
    /// A constructor of `String`, and the method that makes the string if it is known.
    String(Option<&'static Method>),
}

/// Instructions in a method at most. Larger ones take the compiler too long.
const LARGEST: usize = 12_000;
/// How much of other methods becomes a part of the code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Extent {
    /// For code that is needed soon.
    Little,
    Usual,
    /// For code that is made out of what earlier code has seen. Such code runs all the time.
    Much,
}

impl Extent {
    /// Instructions in a method that is inlined at most, and in all of them together.
    const fn limits(self) -> (usize, usize) {
        match self {
            Extent::Little => (14, 200),
            Extent::Usual => (32, 600),
            Extent::Much => (100, 800),
        }
    }

    /// Units of code that a method can have to be inlined.
    pub const fn units(self) -> usize {
        // An instruction has three units on average, at most.
        self.limits().0 * 3
    }
}
/// Methods inside of each other.
pub const DEEPEST: usize = 7;
/// A method can be a part of itself this often.
const AGAIN: usize = 1;

pub struct Planner<'a> {
    vm: &'a Vm,
    names: &'a Names<'a>,
    /// What earlier code of a method has seen, by the number of the method.
    seen: &'a dyn Fn(u32) -> Option<Arc<Feedback>>,
    /// Calls that better code can do without: their target depends on the object, or the method is a little too large.
    pub open_calls: usize,
    /// The code runs all the time, so it may be larger if that makes it faster.
    is_hot: bool,
    /// Instructions that may still be inlined, in one method and in all.
    small: usize,
    left: usize,
    /// The instructions that make objects, in this method and in all that are a part of it.
    pub sites: Vec<Site>,
    /// The methods around the current one and that one, each with the position of the current call.
    chain: Path,
}

/// Instructions that call nothing on their normal way, if everything that they name is known.
fn is_quiet(names: &Names, source: &Source, i: &Insn) -> bool {
    match i.code {
        0x00..=0x19 | 0x21 | 0x28..=0x4c | 0x4e..=0x51 | 0x7b..=0xe2 => true,
        0x52..=0x58 => names.field(source, i.index, false, false).is_some(),
        0x59..=0x5f => names.field(source, i.index, false, true).is_some(),
        0x60..=0x66 => names.field(source, i.index, true, false).is_some_and(|f| f.start.is_none()),
        0x67..=0x6d => names.field(source, i.index, true, true).is_some_and(|f| f.start.is_none()),
        _ => false,
    }
}

/// The same objects, but they are in memory.
fn only_classes(all: &[Option<Known>]) -> Vec<Option<Known>> {
    all.iter().map(|k| k.map(|k| Known { site: None, ..k })).collect()
}

impl<'a> Planner<'a> {
    pub fn new(
        vm: &'a Vm,
        names: &'a Names<'a>,
        is_hot: bool,
        extent: Extent,
        seen: &'a dyn Fn(u32) -> Option<Arc<Feedback>>,
    ) -> Planner<'a> {
        let (small, left) = extent.limits();
        Planner { vm, names, seen, open_calls: 0, is_hot, small, left, sites: Vec::new(), chain: Vec::new() }
    }

    /// Plans a method, or the rest of it from a loop on.
    pub fn method(&mut self, source: Source, loop_at: Option<u32>) -> Result<Body, Refused> {
        let (body, result) = self.body(source, loop_at, LARGEST, &[])?;
        escape(&mut self.sites, result);
        Ok(body)
    }

    /// Plans a method that is called with these objects. The result has the object that it returns, if that is certain.
    fn body(
        &mut self,
        source: Source,
        loop_at: Option<u32>,
        limit: usize,
        given: &[Option<Known>],
    ) -> Result<(Body, Option<Known>), Refused> {
        self.names.look_ahead(source.method);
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
        let mut facts = Facts::new(source.dex(), &flow, code.registers, result, known, object)?;
        self.chain.push((source.method.number(), 0));
        let (mut calls, mut known, mut returned) = (HashMap::new(), HashMap::new(), Vec::new());
        let mut start = vec![None; code.registers.into()];
        args.iter().zip(given).for_each(|((r, _), k)| start[usize::from(*r)] = *k);
        let mut walk = Walk::new(&flow, start);
        for b in flow.order() {
            let block = &flow.blocks[b];
            let mut state = walk.enter(b, &flow, &facts, &mut self.sites);
            // The object that the last call has returned.
            let mut result = None;
            for n in block.insns.clone() {
                let i = &flow.insns[n].insn;
                if let Some(here) = self.chain.last_mut() {
                    here.1 = flow.insns[n].pc;
                }
                if let Some(c) = flow.insns[n].catches {
                    flow.catches[c].iter().for_each(|to| walk.go(*to, &state, &facts, &mut self.sites));
                }
                match i.code {
                    0x0c => state[usize::from(i.a)] = result.take(),
                    0x11 => returned.push(state[usize::from(i.a)]),
                    code if is_call(code) && code < 0xfa => {
                        let makes_string = facts.makes_string.contains_key(&n);
                        let call = self.call(&source, i, makes_string, block.is_cold, &state)?;
                        facts.not_null[n] |= call.0.how != call::STATIC && call.0.object(&state).is_some();
                        calls.insert(n, call.0);
                        result = call.1;
                    }
                    _ => {
                        let used = self.follow(&source, &mut facts, n, i, &mut state);
                        used.into_iter().for_each(|u| _ = known.insert(n, u));
                    }
                }
            }
            block.next.iter().for_each(|to| walk.go(*to, &state, &facts, &mut self.sites));
        }
        self.chain.pop();
        let result = self.one_of(&returned);
        let is_quiet = flow.insns.iter().enumerate().all(|(n, s)| {
            s.catches.is_none()
                && match calls.get(&n).map(|c| &c.target) {
                    None => is_quiet(self.names, &source, &s.insn),
                    Some(Target::Inline { method, exact, body }) => {
                        *exact && body.is_quiet && self.names.needs_start(method).is_none()
                    }
                    Some(Target::Op(_, op)) => op.is_quiet(),
                    Some(_) => false,
                }
        });
        let is_quiet = is_quiet && loop_at.is_none();
        let mut body = Body { source, flow, facts, registers: code.registers, args, calls, known, counted: Vec::new(), is_quiet };
        if self.is_hot {
            loops::copy(&mut body);
        }
        Ok((body, result))
    }

    /// The object that a method returns, if it has this one at each of its ends.
    fn one_of(&mut self, all: &[Option<Known>]) -> Option<Known> {
        let first = *all.iter().flatten().next()?;
        if all.iter().all(|k| *k == Some(first)) {
            return Some(first);
        }
        all.iter().for_each(|k| escape(&mut self.sites, *k));
        let is_same = |k: &Option<Known>| k.is_some_and(|k| k.class.number() == first.class.number());
        all.iter().all(is_same).then_some(Known { class: first.class, site: None })
    }

    /// What an instruction that is no call does with the known objects in registers.
    fn follow(
        &mut self,
        source: &Source,
        about: &mut Facts,
        n: usize,
        i: &Insn,
        state: &mut [Option<Known>],
    ) -> Option<Use> {
        let (a, b) = (usize::from(i.a), usize::from(i.b));
        // Instructions with one register have no second one.
        let second = state.get(b).copied().flatten();
        let used = match i.code {
            0x07..=0x09 => {
                state[a] = second;
                return None;
            }
            0x22 => {
                let made = self.names.class(source, i.index).map(|class| {
                    let about = self.names.facts(class);
                    let site = (about.ready && about.quick_size != 0).then(|| {
                        self.sites.push(Site::default());
                        self.sites.len() - 1
                    });
                    Known { class, site }
                });
                state[a] = made;
                return made?.site.map(Use::Site);
            }
            0x1d | 0x1e => return state[a]?.site.map(Use::Site),
            // Tests for null. The way is certain.
            0x38 | 0x39 => return None,
            0x1f => {
                let fits = self.names.class(source, i.index).zip(state[a]).is_some_and(|(c, k)| k.class.is_subclass_of(c));
                if fits {
                    return Some(Use::Is(true));
                }
                None
            }
            0x20 => self.names.class(source, i.index).zip(second).map(|(c, k)| Use::Is(k.class.is_subclass_of(c))),
            0x52..=0x5f => {
                let field = self.names.field(source, i.index, false, i.code >= 0x59);
                about.not_null[n] |= second.is_some();
                second.and_then(|k| k.site).zip(field).map(|(site, field)| {
                    self.sites[site].fields.insert(field.offset, field.letter);
                    Use::Site(site)
                })
            }
            _ => None,
        };
        for r in &about.reads[n] {
            // The object of a use that is known stays where it is. A reference that is stored somewhere does not.
            if used.is_none() || *r != i.b || (0x59..=0x5f).contains(&i.code) && i.a == i.b {
                escape(&mut self.sites, state[usize::from(*r)]);
            }
        }
        about.written(n).for_each(|r| state[usize::from(r)] = None);
        used
    }

    /// Plans a call. The result has the object that it returns, if that is certain.
    fn call(
        &mut self,
        source: &Source,
        i: &Insn,
        makes_string: bool,
        is_cold: bool,
        state: &[Option<Known>],
    ) -> Result<(Call, Option<Known>), Refused> {
        let how = match i.code {
            0x6e | 0x74 => call::VIRTUAL,
            0x6f | 0x75 => call::SUPER,
            0x70 | 0x76 => call::DIRECT,
            0x71 | 0x77 => call::STATIC,
            _ => call::INTERFACE,
        };
        let s = signature(source.dex(), i)?;
        let shape = Shape::new(s.args.iter().map(|a| a.1), s.result);
        let given: Vec<_> = s.args.iter().map(|(r, l)| state[usize::from(*r)].filter(|_| *l == b'L')).collect();
        let target = source.target(i.index, how).and_then(|m| self.names.method(m));
        let mut result = None;
        let target = if makes_string {
            Target::String(target.and_then(|init| self.vm.string_factory(init)))
        } else {
            match target.filter(|m| Shape::of(m) == shape) {
                None => Target::Unknown,
                Some(m) => {
                    let object = given.first().copied().flatten();
                    let object = object.filter(|_| matches!(how, call::VIRTUAL | call::INTERFACE));
                    let found = object.and_then(|k| self.vm.implementation(k.class, m));
                    let found = found.and_then(|m| self.names.method(m));
                    let how = if found.is_some() { call::DIRECT } else { how };
                    let planned = self.target(found.unwrap_or(m), how, is_cold, &given)?;
                    result = planned.1;
                    planned.0
                }
            }
        };
        if !matches!(target, Target::Inline { exact: true, .. }) {
            given.iter().for_each(|k| escape(&mut self.sites, *k));
        }
        Ok((Call { how, shape, args: s.args, result: s.result, target }, result))
    }

    /// Decides about a call of a method with these objects. The result has the object that it returns, if that is certain.
    fn target(
        &mut self,
        method: &'static Method,
        how: u32,
        is_cold: bool,
        given: &[Option<Known>],
    ) -> Result<(Target, Option<Known>), Refused> {
        let exact = matches!(how, call::SUPER | call::DIRECT | call::STATIC) || is_exact(method);
        if exact && let Some(op) = Op::of(method) {
            return Ok((Target::Op(method, op), None));
        }
        if exact && method.is_plain_native() {
            return Ok((Target::Native(method), None));
        }
        let plain = Target::Method { method, exact };
        if !exact
            && !is_cold
            && let Some(seen) = self.seen(method, given)?
        {
            return Ok((seen, None));
        }
        // An object of another class has another method in the table, so one look tells. Interfaces have no such place.
        let certain = exact || !method.is_of_interface() && method.is_only();
        let again = self.chain.iter().filter(|m| m.0 == method.number()).count();
        if !certain && !is_cold {
            self.open_calls += 1;
        }
        if is_cold || !certain || self.chain.len() > DEEPEST || again > AGAIN {
            return Ok((plain, None));
        }
        let Some(source) = Source::new(method) else { return Ok((plain, None)) };
        let units = source.code().map_or(usize::MAX, |c| c.insns.len());
        let limit = self.small.min(self.left);
        if units > limit * 3 {
            self.open_calls += usize::from(units <= Extent::Much.units());
            return Ok((plain, None));
        }
        // Next to the code there can be a call, and that needs objects in memory.
        let classes;
        let given = if exact {
            given
        } else {
            classes = only_classes(given);
            &classes
        };
        let (before, depth) = (self.left, self.chain.len());
        match self.body(source, None, limit, given) {
            Ok((body, result)) => {
                self.left = self.left.saturating_sub(body.flow.insns.len());
                let result = if exact {
                    result
                } else {
                    escape(&mut self.sites, result);
                    None
                };
                Ok((Target::Inline { method, exact, body: Rc::new(body) }, result))
            }
            // Too large to be a part, or damaged. A call shows what is wrong with it.
            Err(e) => {
                self.open_calls += usize::from(matches!(e, Refused::Large));
                self.chain.truncate(depth);
                self.left = before;
                Ok((plain, None))
            }
        }
    }

    /// The targets for the classes that earlier code has seen at the current call, if they are few.
    fn seen(
        &mut self,
        method: &'static Method,
        given: &[Option<Known>],
    ) -> Result<Option<Target>, Refused> {
        /// More tests cost more than the calls that they save.
        const FEW: usize = 2;
        // The code of this method knows best. If it had a call here, the code of the method that it called knows more.
        let known = (0..self.chain.len()).find_map(|from| {
            let chain = &self.chain[from..];
            (self.seen)(chain[0].0)?.get(chain).cloned()
        });
        let Some(classes) = known else { return Ok(None) };
        if classes.is_empty() || classes.len() > FEW {
            return Ok(None);
        }
        let (mut targets, given) = (Vec::new(), only_classes(given));
        for class in classes {
            let found = self.vm.implementation(class, method).and_then(|m| self.names.method(m));
            let Some(found) = found.filter(|_| self.names.may_use(class)) else { return Ok(None) };
            let (target, result) = self.target(found, call::DIRECT, false, &given)?;
            escape(&mut self.sites, result);
            targets.push((class.number(), target));
        }
        Ok(Some(Target::Seen(targets, method)))
    }
}
