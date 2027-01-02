//! Types and global variables of a module.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;

use naga::proc::Layouter;
use naga::{
    AddressSpace, Arena, ArraySize, Expression, Function, GlobalVariable, Handle, ImageClass, ImageDimension,
    Literal, MemoryDecorations, Module, ScalarKind, Span, StorageAccess, StructMember, Type as Ty, TypeInner,
    VectorSize,
};

use super::stages::{Own, Staged};
use super::{Lowered, Options, is_large, texture_binding};
use crate::glsl::Code;
use crate::glsl::builtin::Function as Builtin;
use crate::glsl::link::{Linked, Place};
use crate::glsl::tree::{ExprKind, FunctionId, Shader, Storage, VariableId};
use crate::glsl::types::{Dim, Scalar, Shape, Type};

pub(super) struct Builder<'a> {
    pub linked: &'a Linked,
    pub shader: &'a Shader,
    pub code: &'a Code,
    pub options: &'a Options,
    pub module: Module,
    layouter: Layouter,
    /// Global variables of the shader that are not in a buffer.
    globals: HashMap<VariableId, Handle<GlobalVariable>>,
    /// Buffers by their group and binding.
    buffers: HashMap<(u32, u32), Handle<GlobalVariable>>,
    textures: HashMap<u32, (Handle<GlobalVariable>, Handle<GlobalVariable>)>,
    pub images: HashMap<u32, Handle<GlobalVariable>>,
    /// Functions that are made already, with the samplers that they were made for.
    pub functions: HashMap<(FunctionId, Vec<u32>), Handle<Function>>,
    /// Blocks and shared variables that an atomic function works on.
    pub atomics: HashSet<VariableId>,
    /// The neighbours of a shader that gets its inputs from memory, or puts its outputs there.
    pub staged: Option<Staged>,
    own: HashMap<Own, Handle<GlobalVariable>>,
}

pub(super) fn scalar(s: Scalar) -> naga::Scalar {
    match s {
        Scalar::Float => naga::Scalar::F32,
        Scalar::Int => naga::Scalar::I32,
        Scalar::Uint => naga::Scalar::U32,
        Scalar::Bool => naga::Scalar::BOOL,
    }
}

pub(super) fn size(rows: u8) -> VectorSize {
    match rows {
        2 => VectorSize::Bi,
        3 => VectorSize::Tri,
        _ => VectorSize::Quad,
    }
}

pub(super) fn shape_inner(s: Shape) -> TypeInner {
    let scalar = scalar(s.scalar);
    match (s.columns, s.rows) {
        (1, 1) => TypeInner::Scalar(scalar),
        (1, rows) => TypeInner::Vector { size: size(rows), scalar },
        (columns, rows) => TypeInner::Matrix { columns: size(columns), rows: size(rows), scalar },
    }
}

/// How many samplers, images or counters a type has.
pub(super) fn opaque_count(ty: &Type) -> u32 {
    match ty {
        Type::Sampler(_) | Type::Image(_) | Type::AtomicCounter => 1,
        Type::Array(of, len) => opaque_count(of) * len.unwrap_or(0),
        Type::Struct(s) => s.members.iter().map(|m| opaque_count(&m.ty)).sum(),
        _ => 0,
    }
}

/// Whether a value of the type has numbers, besides samplers.
pub(super) fn has_numbers(ty: &Type) -> bool {
    ty.contains(&|t| matches!(t, Type::Value(_)))
}

impl<'a> Builder<'a> {
    pub fn new(linked: &'a Linked, shader: &'a Shader, code: &'a Code, options: &'a Options) -> Self {
        let mut atomics = HashSet::new();
        for f in code.functions.iter().filter(|f| f.used) {
            for s in f.body.iter().flatten() {
                s.visit(&mut |e| {
                    if let ExprKind::Builtin(Builtin::Atomic(_), args) = &e.kind {
                        atomics.extend(args[0].root());
                    }
                });
            }
        }
        Self {
            linked,
            shader,
            code,
            options,
            module: Module::default(),
            layouter: Layouter::default(),
            globals: HashMap::new(),
            buffers: HashMap::new(),
            textures: HashMap::new(),
            images: HashMap::new(),
            functions: HashMap::new(),
            atomics,
            staged: Staged::new(linked, shader),
            own: HashMap::new(),
        }
    }

    pub fn insert(&mut self, inner: TypeInner) -> Handle<Ty> {
        self.module.types.insert(Ty { name: None, inner }, Span::UNDEFINED)
    }

    /// Bytes of a type in memory of the shader itself, and the alignment.
    fn extent(&mut self, ty: Handle<Ty>) -> (u32, u32) {
        // The types that are there are always complete.
        let _ = self.layouter.update(self.module.to_ctx());
        let layout = &self.layouter[ty];
        (layout.size, layout.alignment.round_up(1))
    }

    pub fn ty(&mut self, ty: &Type) -> Handle<Ty> {
        self.typed(ty, false)
    }

    /// `atomic` makes all single whole numbers atomic.
    fn typed(&mut self, ty: &Type, atomic: bool) -> Handle<Ty> {
        let inner = match ty {
            Type::Value(s) if atomic && s.is_scalar() && matches!(s.scalar, Scalar::Int | Scalar::Uint) => {
                TypeInner::Atomic(scalar(s.scalar))
            }
            Type::Value(s) => shape_inner(*s),
            Type::Array(of, len) => {
                let base = self.typed(of, atomic);
                let (size, align) = self.extent(base);
                let count = NonZeroU32::new(len.unwrap_or(1)).unwrap_or(NonZeroU32::MIN);
                let stride = size.next_multiple_of(align);
                TypeInner::Array { base, size: ArraySize::Constant(count), stride }
            }
            Type::Struct(s) => {
                let (mut members, mut at, mut largest) = (Vec::new(), 0u32, 1);
                for m in s.members.iter().filter(|m| has_numbers(&m.ty)) {
                    let ty = self.typed(&m.ty, atomic);
                    let (size, align) = self.extent(ty);
                    at = at.next_multiple_of(align);
                    largest = largest.max(align);
                    members.push(StructMember { name: None, ty, binding: None, offset: at });
                    at += size;
                }
                TypeInner::Struct { members, span: at.next_multiple_of(largest) }
            }
            // Nothing has a value of these types.
            _ => TypeInner::Scalar(naga::Scalar::U32),
        };
        self.insert(inner)
    }

    fn add_global(
        &mut self,
        space: AddressSpace,
        ty: Handle<Ty>,
        binding: Option<naga::ResourceBinding>,
        init: Option<Handle<Expression>>,
    ) -> Handle<GlobalVariable> {
        let memory_decorations = MemoryDecorations::empty();
        let global = GlobalVariable { name: None, space, binding, ty, init, memory_decorations };
        self.module.global_variables.append(global, Span::UNDEFINED)
    }

    /// The variable of the module for one of the shader.
    pub fn global(&mut self, id: VariableId) -> Handle<GlobalVariable> {
        if let Some(known) = self.globals.get(&id) {
            return *known;
        }
        let v = &self.shader.variables[id as usize];
        let (space, ty) = if v.storage == Storage::Shared {
            (AddressSpace::WorkGroup, self.typed(&v.ty, self.atomics.contains(&id)))
        } else {
            (AddressSpace::Private, self.ty(&v.ty))
        };
        let value = v.value.clone().filter(|_| v.storage == Storage::Const);
        let init = value.map(|value| {
            let mut expressions = std::mem::take(&mut self.module.global_expressions);
            let init = self.constant(&v.ty, &value, &mut expressions);
            self.module.global_expressions = expressions;
            init
        });
        let made = self.add_global(space, ty, None, init);
        self.globals.insert(id, made);
        made
    }

    /// A number that the shader of the app does not know about.
    pub fn own_global(&mut self, which: Own) -> Handle<GlobalVariable> {
        if let Some(known) = self.own.get(&which) {
            return *known;
        }
        let ty = self.ty(&Type::UINT);
        let made = self.add_global(AddressSpace::Private, ty, None, None);
        self.own.insert(which, made);
        made
    }

    /// A buffer without types: `array<vec4<u32>, N>` for uniforms and `array<u32>` for storage. Uniforms that are too many for a
    /// block of a card are in storage that the shader only reads, with the same type.
    pub fn buffer(&mut self, group: u32, binding: u32, bytes: u32, access: Access) -> Handle<GlobalVariable> {
        if let Some(known) = self.buffers.get(&(group, binding)) {
            return *known;
        }
        let u32_ = naga::Scalar::U32;
        let (space, ty) = match access {
            Access::Uniform => {
                let base = self.insert(TypeInner::Vector { size: VectorSize::Quad, scalar: u32_ });
                let count = NonZeroU32::new(bytes.div_ceil(16)).unwrap_or(NonZeroU32::MIN);
                let inner = TypeInner::Array { base, size: ArraySize::Constant(count), stride: 16 };
                let space = if is_large(bytes) {
                    AddressSpace::Storage { access: StorageAccess::LOAD }
                } else {
                    AddressSpace::Uniform
                };
                (space, self.insert(inner))
            }
            Access::Read | Access::Write | Access::Atomic => {
                let atomic = access == Access::Atomic;
                let base = if atomic { TypeInner::Atomic(u32_) } else { TypeInner::Scalar(u32_) };
                let base = self.insert(base);
                let ty = self.insert(TypeInner::Array { base, size: ArraySize::Dynamic, stride: 4 });
                let access = if access == Access::Read {
                    StorageAccess::LOAD
                } else {
                    StorageAccess::LOAD | StorageAccess::STORE
                };
                (AddressSpace::Storage { access }, ty)
            }
        };
        let made = self.add_global(space, ty, Some(super::binding(group, binding)), None);
        self.buffers.insert((group, binding), made);
        made
    }

    /// The picture and the sampler for a slot.
    pub fn texture(&mut self, slot: u32) -> (Handle<GlobalVariable>, Handle<GlobalVariable>) {
        if let Some(known) = self.textures.get(&slot) {
            return *known;
        }
        let s = self.linked.samplers[slot as usize].ty;
        let depth = self.is_depth(slot);
        let whole = s.scalar != Scalar::Float;
        let (dim, arrayed) = match s.dim {
            Dim::D2 => (ImageDimension::D2, s.array),
            Dim::Buffer => (ImageDimension::D2, false),
            Dim::D3 => (ImageDimension::D3, false),
            // Whole numbers of a cube are read as an array with six pictures.
            Dim::Cube if whole => (ImageDimension::D2, true),
            Dim::Cube => (ImageDimension::Cube, s.array),
        };
        let kind = match s.scalar {
            Scalar::Int => ScalarKind::Sint,
            Scalar::Uint => ScalarKind::Uint,
            _ => ScalarKind::Float,
        };
        let multi = s.multisample;
        let class = if depth { ImageClass::Depth { multi } } else { ImageClass::Sampled { kind, multi } };
        let image = self.insert(TypeInner::Image { dim, arrayed, class });
        let sampler = self.insert(TypeInner::Sampler { comparison: s.shadow });
        let (a, b) = texture_binding(slot);
        let made = (
            self.add_global(AddressSpace::Handle, image, Some(a), None),
            self.add_global(AddressSpace::Handle, sampler, Some(b), None),
        );
        self.textures.insert(slot, made);
        made
    }

    pub fn is_depth(&self, slot: u32) -> bool {
        self.linked.samplers[slot as usize].ty.shadow || self.options.depth >> slot & 1 != 0
    }

    pub fn add_image(&mut self, slot: u32, inner: TypeInner) -> Handle<GlobalVariable> {
        let ty = self.insert(inner);
        let made = self.add_global(
            AddressSpace::Handle,
            ty,
            Some(super::binding(super::STORAGE, super::FIRST_IMAGE + slot)),
            None,
        );
        self.images.insert(slot, made);
        made
    }

    /// A value whose numbers are known.
    pub fn constant(&mut self, ty: &Type, value: &[u32], to: &mut Arena<Expression>) -> Handle<Expression> {
        let handle = self.ty(ty);
        let mut add = |e| to.append(e, Span::UNDEFINED);
        if value.iter().all(|v| *v == 0) {
            return add(Expression::ZeroValue(handle));
        }
        match ty {
            Type::Value(s) if s.is_scalar() => match literal(s.scalar, value[0]) {
                Some(l) => add(Expression::Literal(l)),
                None => {
                    // Infinite numbers and those that are none cannot be written down.
                    let bits = add(Expression::Literal(Literal::U32(value[0])));
                    add(Expression::Bitcast { expr: bits, ty: handle })
                }
            },
            Type::Value(s) => {
                let element = Type::Value(s.element());
                let components = value.chunks(s.element().components());
                let components = components.map(|v| self.constant(&element, v, to)).collect();
                to.append(Expression::Compose { ty: handle, components }, Span::UNDEFINED)
            }
            Type::Array(of, _) => {
                let components = value.chunks(of.components().max(1)).map(|v| self.constant(of, v, to));
                let components = components.collect();
                to.append(Expression::Compose { ty: handle, components }, Span::UNDEFINED)
            }
            Type::Struct(s) => {
                let (mut at, mut components) = (0, Vec::new());
                for m in s.members.iter().filter(|m| has_numbers(&m.ty)) {
                    let count = m.ty.components();
                    components.push(self.constant(&m.ty, &value[at..at + count], to));
                    at += count;
                }
                to.append(Expression::Compose { ty: handle, components }, Span::UNDEFINED)
            }
            _ => add(Expression::ZeroValue(handle)),
        }
    }

    pub fn known_global(&self, id: VariableId) -> Option<Handle<GlobalVariable>> {
        self.globals.get(&id).copied()
    }

    pub fn place(&self, id: VariableId) -> Lowered<&'a Place> {
        let missing = || format!("'{}' has no place", self.shader.variables[id as usize].name);
        self.linked.place(self.shader.stage, id).ok_or_else(missing)
    }
}

/// What a shader does with a buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Access {
    Uniform,
    Read,
    Write,
    Atomic,
}

pub(super) fn literal(s: Scalar, bits: u32) -> Option<Literal> {
    Some(match s {
        Scalar::Float => Literal::F32(Some(f32::from_bits(bits)).filter(|v| v.is_finite())?),
        Scalar::Int => Literal::I32(bits as i32),
        Scalar::Uint => Literal::U32(bits),
        Scalar::Bool => Literal::Bool(bits != 0),
    })
}
