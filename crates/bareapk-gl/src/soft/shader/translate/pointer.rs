//! Places in memory, and what is loaded from them and stored there.

use std::collections::{HashMap, HashSet};

use naga::{Expression, Function, GlobalVariable, Handle, LocalVariable, Module, TypeInner};

use super::statement::all_calls;
use super::{E, Made, Translator, Value};
use crate::soft::shader::code::{Reg, SHARED, Step, Two};

/// Where a variable is.
#[derive(Clone, Debug)]
pub(super) enum Base {
    Registers(Vec<Reg>),
    /// Memory of the four alone.
    Memory {
        first: u32,
        count: u32,
    },
    /// Memory of the group, from this number on.
    Shared {
        first: u32,
    },
    Uniform(u32),
    Buffer(u32),
}

/// A part of a variable. Everything counts numbers of 32 bits.
#[derive(Clone, Debug)]
pub(super) struct Pointer {
    pub base: Base,
    pub offset: u32,
    /// A part of the place that the shader has computed.
    pub index: Option<Reg>,
    /// How many numbers are there.
    pub count: u32,
}

/// The variable that a pointer starts from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Root {
    Local(Handle<LocalVariable>),
    Global(Handle<GlobalVariable>),
    Argument(u32),
}

fn root(f: &Function, mut e: E) -> Option<Root> {
    while let Expression::Access { base, .. } | Expression::AccessIndex { base, .. } = f.expressions[e] {
        e = base;
    }
    match f.expressions[e] {
        Expression::LocalVariable(v) => Some(Root::Local(v)),
        Expression::GlobalVariable(v) => Some(Root::Global(v)),
        Expression::FunctionArgument(n) => Some(Root::Argument(n)),
        _ => None,
    }
}

/// Whether the index of an element is written in the shader.
fn is_known(f: &Function, index: E) -> bool {
    matches!(
        f.expressions[index],
        Expression::Literal(_) | Expression::Constant(_) | Expression::ZeroValue(_)
    )
}

/// For each function, and for the start of the shader, the variables whose elements are counted by a number that the shader
/// computes, there or in a function that gets the address.
pub(super) fn counted(module: &Module) -> HashMap<Option<Handle<Function>>, HashSet<Root>> {
    let mut all: HashMap<Option<Handle<Function>>, HashSet<Root>> = HashMap::new();
    // A function calls only those before it.
    let functions = module.functions.iter().map(|(h, f)| (Some(h), f));
    for (handle, f) in functions.chain(module.entry_points.iter().map(|e| (None, &e.function))) {
        let mut own = HashSet::new();
        for (_, e) in f.expressions.iter() {
            if let Expression::Access { base, index } = e
                && !is_known(f, *index)
            {
                own.extend(root(f, *base));
            }
        }
        for (callee, arguments) in all_calls(&f.body) {
            let Some(there) = all.get(&Some(callee)) else { continue };
            let counted =
                arguments.iter().enumerate().filter(|(i, _)| there.contains(&Root::Argument(*i as u32)));
            own.extend(counted.filter_map(|(_, a)| root(f, *a)));
            own.extend(there.iter().filter(|r| matches!(r, Root::Global(_))).copied());
        }
        all.insert(handle, own);
    }
    all
}

/// The parts of a type.
pub(super) enum Parts {
    /// All have the same size. The number of them is 0 when only the buffer knows it.
    Same { size: u32, count: u32 },
    /// The members of a structure, each with its size.
    Members(Vec<u32>),
}

impl Translator<'_> {
    /// The parts of a value, or of what a pointer points at.
    pub(super) fn parts(&mut self, e: E) -> Made<Parts> {
        let module = self.module;
        let inner = match self.inner(e) {
            TypeInner::Pointer { base, .. } => module.types[*base].inner.clone(),
            TypeInner::ValuePointer { size, .. } => {
                return Ok(Parts::Same { size: 1, count: size.map_or(1, |s| s as u32) });
            }
            other => other.clone(),
        };
        Ok(match inner {
            TypeInner::Vector { size, .. } => Parts::Same { size: 1, count: size as u32 },
            TypeInner::Matrix { columns, rows, .. } => {
                Parts::Same { size: rows as u32, count: columns as u32 }
            }
            TypeInner::Array { base, size, .. } => {
                let count = if let naga::ArraySize::Constant(n) = size { n.get() } else { 0 };
                Parts::Same { size: self.size(base), count }
            }
            TypeInner::Struct { members, .. } => {
                Parts::Members(members.iter().map(|m| self.size(m.ty)).collect())
            }
            other => return Err(format!("{other:?} has no parts")),
        })
    }

    /// The part with a number that is known.
    pub(super) fn part(&mut self, base: E, index: u32) -> Made<Value> {
        let (skip, size) = match self.parts(base)? {
            Parts::Same { size, .. } => (size * index, size),
            Parts::Members(sizes) => {
                let size = *sizes.get(index as usize).ok_or("a structure has too few members")?;
                (sizes[..index as usize].iter().sum(), size)
            }
        };
        Ok(match self.value(base)? {
            Value::Numbers(all) => {
                let range = skip as usize..(skip + size) as usize;
                Value::Numbers(all.get(range).ok_or("a value has too few parts")?.to_vec())
            }
            Value::Pointer(p) => Value::Pointer(Pointer { offset: p.offset + skip, count: size, ..p }),
            _ => return Err("a texture has no parts".into()),
        })
    }

    /// The part with a number that the shader has computed.
    pub(super) fn counted_part(&mut self, base: E, index: E) -> Made<Value> {
        let Parts::Same { size, count } = self.parts(base)? else {
            return Err("the members of a structure cannot be counted".into());
        };
        let index = self.numbers(index)?[0];
        // A number outside of the array gives any element, but no other memory.
        let index = if count > 0 {
            let last = self.constant(count - 1);
            self.two(Two::UMin, index, last)
        } else {
            index
        };
        match self.value(base)? {
            Value::Numbers(all) => {
                // The first part, unless another one has the number.
                let mut out = all[..size as usize].to_vec();
                for i in 1..count {
                    let number = self.constant(i);
                    let is_it = self.two(Two::IEqual, index, number);
                    for (n, o) in out.iter_mut().enumerate() {
                        *o = self.select(is_it, all[(i * size) as usize + n], *o);
                    }
                }
                Ok(Value::Numbers(out))
            }
            Value::Pointer(p) => {
                let step = self.constant(size);
                let own = if size == 1 { index } else { self.two(Two::IMul, index, step) };
                let index = match p.index {
                    Some(before) => self.two(Two::IAdd, before, own),
                    None => own,
                };
                Ok(Value::Pointer(Pointer { index: Some(index), count: size, ..p }))
            }
            _ => Err("a texture has no parts".into()),
        }
    }

    /// The buffer and the place in bytes of the numbers of a pointer, for memory that several can use.
    pub(super) fn bytes(&mut self, p: &Pointer) -> Option<(u32, Vec<Reg>)> {
        let (buffer, first) = match p.base {
            Base::Uniform(n) | Base::Buffer(n) => (n, 0),
            Base::Shared { first } => (SHARED, first),
            _ => return None,
        };
        let moved = p.index.map(|index| {
            let to = self.register();
            self.step(Step::Shift { step: Two::ShiftLeft, to, a: index, by: 2 });
            to
        });
        let places = (0..p.count).map(|i| {
            let fixed = (first + p.offset + i) * 4;
            let number = self.constant(fixed);
            match moved {
                Some(moved) if fixed == 0 => moved,
                Some(moved) => self.two(Two::IAdd, moved, number),
                None => number,
            }
        });
        Some((buffer, places.collect()))
    }

    pub(super) fn load(&mut self, p: &Pointer) -> Vec<Reg> {
        if let (Base::Uniform(buffer), None) = (&p.base, p.index) {
            let (buffer, end) = (*buffer, (p.offset + p.count) * 4);
            let known = &mut self.code.uniforms;
            if known.len() <= buffer as usize {
                known.resize(buffer as usize + 1, 0);
            }
            known[buffer as usize] = known[buffer as usize].max(end);
            let all = (0..p.count).map(|i| {
                let to = self.register();
                self.step(Step::Uniform { to, buffer, at: (p.offset + i) * 4 });
                to
            });
            return all.collect();
        }
        if let Some((buffer, places)) = self.bytes(p) {
            let all = places.into_iter().map(|at| {
                let to = self.register();
                self.step(Step::LoadBuffer { to, buffer, at });
                to
            });
            return all.collect();
        }
        let all = (p.offset..p.offset + p.count).map(|at| {
            let to = self.register();
            self.step(match (&p.base, p.index) {
                (Base::Memory { first, count }, Some(index)) => {
                    Step::LoadAt { to, first: first + at, index, count: count - at }
                }
                (Base::Memory { first, .. }, None) => Step::Load { to, at: first + at },
                (Base::Registers(all), _) => Step::Copy { to, from: all[at as usize] },
                _ => Step::Constant { to, bits: 0 },
            });
            to
        });
        all.collect()
    }

    /// Stores numbers for those that run.
    pub(super) fn store(&mut self, p: &Pointer, values: &[Reg]) {
        if let Some((buffer, places)) = self.bytes(p) {
            let mask = self.live();
            for (at, from) in places.into_iter().zip(values) {
                self.step(Step::StoreBuffer { buffer, at, from: *from, mask });
            }
            return;
        }
        for (at, from) in (p.offset..).zip(values) {
            let mask = self.mask;
            match (&p.base, p.index) {
                (Base::Memory { first, count }, Some(index)) => self.step(Step::StoreAt {
                    first: first + at,
                    index,
                    count: count - at,
                    from: *from,
                    mask,
                }),
                (Base::Memory { first, .. }, None) => {
                    self.step(Step::Store { at: first + at, from: *from, mask });
                }
                (Base::Registers(all), _) => {
                    let to = all[at as usize];
                    self.assign(to, *from);
                }
                _ => {}
            }
        }
    }

    /// Stores the first value of a variable, also for those that do not run.
    pub(super) fn store_all(&mut self, p: &Pointer, values: &[Reg]) {
        let mask = self.mask.take();
        self.store(p, values);
        self.mask = mask;
    }
}
