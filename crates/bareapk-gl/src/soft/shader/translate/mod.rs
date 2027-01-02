//! Makes the steps of a shader from its module.
//!
//! Every function is put in the place of its call. A value is a list of registers, one for each of its numbers. Variables are
//! registers too, unless the shader counts their elements with a number that it computes.
//!
//! The mask says which of the four run a statement. Those that leave a loop, a function or the shader are noted in registers,
//! and the mask loses them behind the statement around.

mod expression;
mod math;
mod picture;
mod pointer;
mod statement;

use std::collections::{HashMap, HashSet};

use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use naga::{
    AddressSpace, Expression, Function, FunctionResult, GlobalVariable, Handle, Module, ScalarKind,
    ShaderStage, Type, TypeInner,
};

use self::pointer::{Base, Pointer, Root};
use super::code::{Code, FIRST_BETWEEN, FIRST_STORAGE, Label, Reg, Step, TRUE, Two, input, output};
use crate::glsl::lower::{FIRST_IMAGE, STAGES, STORAGE, TEXTURES, UNIFORMS};

/// Why a shader has no steps. It is a text for the log.
type Made<T> = Result<T, String>;
type E = Handle<Expression>;

/// What an expression stands for.
#[derive(Clone, Debug)]
enum Value {
    Numbers(Vec<Reg>),
    Pointer(Pointer),
    /// A texture or its sampler.
    Texture(u32),
    /// A picture that the shader reads and writes by numbers.
    Stored(u32),
}

/// A loop or a `switch`.
struct Scope {
    broken: Reg,
    /// None for a `switch`, which `continue` passes.
    continued: Option<Reg>,
}

/// A function in the place of its call.
struct Activation<'a> {
    function: &'a Function,
    /// None for the start of the shader.
    handle: Option<Handle<Function>>,
    values: HashMap<E, Value>,
    arguments: Vec<Value>,
    locals: HashMap<Handle<naga::LocalVariable>, Base>,
    result: Vec<Reg>,
    returned: Reg,
    scopes: Vec<Scope>,
}

struct Translator<'a> {
    module: &'a Module,
    info: ModuleInfo,
    stage: ShaderStage,
    code: Code,
    /// Numbers that are known, which are set before everything else.
    constants: HashMap<u32, Reg>,
    /// How many numbers a value of each type has.
    sizes: HashMap<Handle<Type>, u32>,
    globals: HashMap<Handle<GlobalVariable>, Base>,
    counted: HashMap<Option<Handle<Function>>, HashSet<Root>>,
    /// None while all of the four run.
    mask: Option<Reg>,
    /// Registers that have noted somebody who left.
    left: Vec<Reg>,
    killed: Reg,
    stack: Vec<Activation<'a>>,
}

/// The steps of the only shader in a module.
pub fn translate(module: &Module) -> Made<Code> {
    let mut validator = Validator::new(ValidationFlags::empty(), Capabilities::all());
    let info = validator.validate(module).map_err(|e| format!("the shader is wrong: {e:?}"))?;
    let entry = module.entry_points.first().ok_or("the module has no shader")?;
    let mut t = Translator {
        module,
        info,
        stage: entry.stage,
        code: Code { local_size: entry.workgroup_size, ..Code::default() },
        constants: HashMap::new(),
        sizes: HashMap::new(),
        globals: HashMap::new(),
        counted: pointer::counted(module),
        mask: None,
        left: Vec::new(),
        killed: 0,
        stack: Vec::new(),
    };
    t.code.early_tests = entry.early_depth_test.is_some();
    t.entry(&entry.function)?;
    let constants = std::mem::take(&mut t.constants);
    let mut known: Vec<_> = constants.into_iter().map(|(bits, to)| Step::Constant { to, bits }).collect();
    known.sort_by_key(|s| if let Step::Constant { to, .. } = s { *to } else { 0 });
    known.append(&mut t.code.steps);
    t.code.steps = known;
    Ok(t.code)
}

impl<'a> Translator<'a> {
    fn register(&mut self) -> Reg {
        self.code.registers += 1;
        self.code.registers - 1
    }

    fn registers(&mut self, count: usize) -> Vec<Reg> {
        (0..count).map(|_| self.register()).collect()
    }

    fn step(&mut self, step: Step) {
        self.code.steps.push(step);
    }

    fn label(&mut self) -> Label {
        self.code.labels += 1;
        self.code.labels - 1
    }

    /// A number that is the same for all.
    fn constant(&mut self, bits: u32) -> Reg {
        if let Some(known) = self.constants.get(&bits) {
            return *known;
        }
        let to = self.register();
        self.constants.insert(bits, to);
        to
    }

    fn float(&mut self, v: f32) -> Reg {
        self.constant(v.to_bits())
    }

    fn one(&mut self, step: super::code::One, a: Reg) -> Reg {
        let to = self.register();
        self.step(Step::One { step, to, a });
        to
    }

    fn two(&mut self, step: Two, a: Reg, b: Reg) -> Reg {
        let to = self.register();
        self.step(Step::Two { step, to, a, b });
        to
    }

    fn select(&mut self, mask: Reg, yes: Reg, no: Reg) -> Reg {
        let to = self.register();
        self.step(Step::Select { to, mask, yes, no });
        to
    }

    /// Changes a register for those that run.
    fn assign(&mut self, to: Reg, from: Reg) {
        self.step(match self.mask {
            None => Step::Copy { to, from },
            Some(mask) => Step::Select { to, mask, yes: from, no: to },
        });
    }

    /// The mask as a register.
    fn mask(&mut self) -> Reg {
        self.mask.unwrap_or_else(|| self.constant(TRUE))
    }

    /// Those that run and count. The others help with slopes, and must change nothing.
    fn live(&mut self) -> Reg {
        let live = self.input(input::LIVE);
        match self.mask {
            Some(mask) => self.two(Two::And, mask, live),
            None => live,
        }
    }

    fn input(&mut self, at: u32) -> Reg {
        self.code.inputs.add(at);
        let to = self.register();
        self.step(Step::Input { to, at });
        to
    }

    fn output(&mut self, at: u32, from: Reg) {
        self.code.outputs.add(at);
        self.step(Step::Output { at, from });
    }

    fn here(&self) -> &Activation<'a> {
        self.stack.last().expect("a function is on the stack while its parts are read")
    }

    fn here_mut(&mut self) -> &mut Activation<'a> {
        self.stack.last_mut().expect("a function is on the stack while its parts are read")
    }

    fn inner(&self, e: E) -> &TypeInner {
        let own = self.here();
        let info = match own.handle {
            Some(handle) => &self.info[handle],
            None => self.info.get_entry_point(0),
        };
        info[e].ty.inner_with(&self.module.types)
    }

    /// The kind of the numbers in a value.
    fn kind(&self, e: E) -> ScalarKind {
        kind_of(self.module, self.inner(e))
    }

    /// How many numbers a value has.
    fn size(&mut self, ty: Handle<Type>) -> u32 {
        if let Some(known) = self.sizes.get(&ty) {
            return *known;
        }
        let module = self.module;
        let size = self.size_of(&module.types[ty].inner);
        self.sizes.insert(ty, size);
        size
    }

    fn size_of(&mut self, inner: &TypeInner) -> u32 {
        match inner {
            TypeInner::Scalar(_) | TypeInner::Atomic(_) => 1,
            TypeInner::Vector { size, .. } => *size as u32,
            TypeInner::Matrix { columns, rows, .. } => *columns as u32 * *rows as u32,
            TypeInner::Array { base, size, .. } => {
                let count = match size {
                    naga::ArraySize::Constant(n) => n.get(),
                    // The place of one element is enough to count from.
                    _ => 1,
                };
                self.size(*base).saturating_mul(count)
            }
            TypeInner::Struct { members, .. } => members.iter().map(|m| self.size(m.ty)).sum(),
            _ => 0,
        }
    }

    /// Where the variables of the module are.
    fn global(&mut self, handle: Handle<GlobalVariable>) -> Made<Value> {
        let v = &self.module.global_variables[handle];
        let place = v.binding.map(|b| (b.group, b.binding));
        let base = match (v.space, place) {
            (AddressSpace::Handle, Some((TEXTURES, n))) => return Ok(Value::Texture(n / 2)),
            (AddressSpace::Handle, Some((STORAGE, n))) => return Ok(Value::Stored(n - FIRST_IMAGE)),
            (AddressSpace::Uniform, Some((_, n))) if n < FIRST_STORAGE => Base::Uniform(n),
            // Uniforms that are too many for a block.
            (AddressSpace::Storage { .. }, Some((UNIFORMS, n))) => Base::Uniform(n),
            (AddressSpace::Storage { .. }, Some((STAGES, n))) => Base::Buffer(FIRST_BETWEEN + n),
            (AddressSpace::Storage { .. }, Some((_, n))) if n + FIRST_STORAGE < FIRST_BETWEEN => {
                Base::Buffer(n + FIRST_STORAGE)
            }
            _ => self.globals.get(&handle).cloned().ok_or("a variable has no place")?,
        };
        let count = self.size(v.ty);
        Ok(Value::Pointer(Pointer { base, offset: 0, index: None, count }))
    }

    /// Gives places to the variables that live as long as the shader.
    fn place_globals(&mut self) -> Made<()> {
        let module = self.module;
        // The start of the shader calls everything else.
        let counted = self.counted.get(&None).cloned().unwrap_or_default();
        for (handle, v) in module.global_variables.iter() {
            let size = self.size(v.ty);
            let base = match v.space {
                AddressSpace::Private if counted.contains(&Root::Global(handle)) => {
                    self.code.memory += size;
                    Base::Memory { first: self.code.memory - size, count: size }
                }
                AddressSpace::Private => Base::Registers(self.registers(size as usize)),
                AddressSpace::WorkGroup => {
                    self.code.shared += size * 4;
                    Base::Shared { first: self.code.shared / 4 - size }
                }
                _ => continue,
            };
            self.globals.insert(handle, base.clone());
            if v.space != AddressSpace::Private {
                continue;
            }
            let start = match v.init {
                Some(init) => self.known(init)?,
                None => vec![self.constant(0); size as usize],
            };
            self.store_all(&Pointer { base, offset: 0, index: None, count: size }, &start);
        }
        Ok(())
    }

    fn entry(&mut self, function: &'a Function) -> Made<()> {
        self.killed = self.register();
        let zero = self.constant(0);
        self.step(Step::Copy { to: self.killed, from: zero });
        self.place_globals()?;
        let arguments = function.arguments.iter().map(|a| self.argument(a)).collect::<Made<Vec<_>>>()?;
        let result = match &function.result {
            Some(r) => self.size(r.ty),
            None => 0,
        };
        let values = self.inline(function, None, arguments, result as usize)?;
        self.mask = None;
        if let Some(r) = &function.result {
            self.give_outputs(r, &values)?;
        }
        if self.code.discards {
            self.output(output::GONE, self.killed);
        }
        Ok(())
    }

    fn argument(&mut self, a: &naga::FunctionArgument) -> Made<Value> {
        let size = self.size(a.ty);
        let binding = a.binding.as_ref().ok_or("an input has no place")?;
        let first = match binding {
            naga::Binding::Location { location, .. } => location * 4,
            naga::Binding::BuiltIn(b) => named_input(*b).ok_or_else(|| format!("no input {b:?}"))?,
        };
        Ok(Value::Numbers((0..size).map(|i| self.input(first + i)).collect()))
    }

    fn give_outputs(&mut self, result: &FunctionResult, values: &[Reg]) -> Made<()> {
        let module = self.module;
        let TypeInner::Struct { members, .. } = &module.types[result.ty].inner else {
            return Err("the outputs are no structure".into());
        };
        let mut at = 0;
        for m in members {
            let size = self.size(m.ty) as usize;
            let first = match m.binding.as_ref().ok_or("an output has no place")? {
                naga::Binding::Location { location, .. } => location * 4,
                naga::Binding::BuiltIn(b) => named_output(*b).ok_or_else(|| format!("no output {b:?}"))?,
            };
            for (i, v) in values[at..at + size].iter().enumerate() {
                self.output(first + i as u32, *v);
            }
            at += size;
        }
        Ok(())
    }
}

fn kind_of(module: &Module, inner: &TypeInner) -> ScalarKind {
    match inner {
        TypeInner::Pointer { base, .. } | TypeInner::Array { base, .. } => {
            kind_of(module, &module.types[*base].inner)
        }
        other => other.scalar_kind().unwrap_or(ScalarKind::Uint),
    }
}

fn named_input(b: naga::BuiltIn) -> Option<u32> {
    use naga::BuiltIn as B;
    Some(match b {
        B::Position { .. } => input::POSITION,
        B::FrontFacing => input::FRONT,
        B::PointCoord => input::POINT,
        B::SampleIndex => input::SAMPLE,
        B::SampleMask => input::COVERAGE,
        B::PrimitiveIndex => input::PRIMITIVE,
        B::VertexIndex => input::VERTEX,
        B::InstanceIndex => input::INSTANCE,
        B::NumWorkGroups => input::GROUPS,
        B::WorkGroupId => input::GROUP,
        B::LocalInvocationId => input::LOCAL,
        B::GlobalInvocationId => input::GLOBAL,
        B::LocalInvocationIndex => input::LOCAL_INDEX,
        _ => return None,
    })
}

fn named_output(b: naga::BuiltIn) -> Option<u32> {
    use naga::BuiltIn as B;
    Some(match b {
        B::Position { .. } => output::POSITION,
        B::PointSize => output::POINT_SIZE,
        B::FragDepth => output::DEPTH,
        B::SampleMask => output::COVERAGE,
        _ => return None,
    })
}
