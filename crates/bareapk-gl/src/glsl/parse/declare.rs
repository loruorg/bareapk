//! Variables, structures, blocks and functions.

use std::sync::Arc;

use super::qualifier::Qualifiers;
use super::{Parsed, Parser, Symbol};
use crate::glsl::Stage;
use crate::glsl::builtin::Variable as Known;
use crate::glsl::tree::{
    Direction, Expr, ExprKind, Function, FunctionId, Interpolation, Layout, Packing, Statement, Storage,
    VariableId,
};
use crate::glsl::types::{Member, Precision, Scalar, Struct, Type};
use crate::limits;

/// An array with more elements is an error of the shader, or an attack.
const LARGEST_ARRAY: u32 = 1 << 20;
const LARGEST_TYPE: usize = 1 << 20;

impl Parser {
    /// Reads one declaration outside of functions.
    pub(super) fn external(&mut self) -> Parsed<()> {
        if self.take(";") {
            return Ok(());
        }
        if self.word() == "precision" {
            return self.precision();
        }
        if (self.word() == "invariant" || (self.word() == "precise" && self.has_precise()))
            && self.redeclares()?
        {
            return Ok(());
        }
        let q = self.qualifiers(false)?;
        if self.take(";") {
            return self.whole_layout(&q);
        }
        let blocks =
            matches!(q.storage, Some(Storage::Uniform | Storage::Buffer | Storage::In | Storage::Out));
        if blocks && self.version >= 300 && self.is_at(1, "{") && !self.word().is_empty() {
            return self.block(q);
        }
        let ty = self.type_specifier(q.precision != Precision::None)?;
        if self.take(";") {
            // The first place of later counters.
            if ty == Type::AtomicCounter && q.has_layout {
                self.check_variable(&ty, q.storage.unwrap_or(Storage::Global), &q, false)?;
                if let (Some(binding), Some(offset)) = (q.layout.binding, q.layout.offset) {
                    self.counters.insert(binding, offset);
                }
            }
            return Ok(());
        }
        if self.is_at(1, "(") {
            return self.function(q, ty);
        }
        self.variables(&q, &ty).map(drop)
    }

    /// `precision mediump float;`
    pub(super) fn precision(&mut self) -> Parsed<()> {
        self.at += 1;
        let precision = Precision::from_word(self.word());
        if precision == Precision::None {
            return self.fail("a precision is missing: highp, mediump or lowp");
        }
        self.at += 1;
        let word = self.word().to_owned();
        let known = match Type::from_word(&word, self.version) {
            Some(ty) => ty == Type::FLOAT || ty == Type::INT || ty.is_opaque(),
            None => false,
        };
        if !known {
            return self.fail(format!("the type '{word}' cannot have a precision"));
        }
        self.at += 1;
        if let Some(own) = self.precisions.last_mut() {
            own.insert(word, precision);
        }
        self.expect(";")
    }

    /// `invariant gl_Position;` and the like, for variables that exist already. All calculations are `precise` as they are.
    fn redeclares(&mut self) -> Parsed<bool> {
        let is_name = self.is_at(2, ";") || self.is_at(2, ",");
        if !is_name {
            return Ok(false);
        }
        let invariant = self.word() == "invariant";
        self.at += 1;
        loop {
            let name = self.word().to_owned();
            let id = match self.find(&name) {
                Some(Symbol::Variable(id)) => Some(*id),
                _ => self.known_variable(&name),
            };
            let Some(id) = id else { return self.fail(format!("'{name}' is not known")) };
            let variable = &mut self.variables[id as usize];
            let fits = variable.storage == Storage::Out
                || (variable.storage == Storage::In && self.version < 300 && self.stage == Stage::Fragment);
            if invariant && !fits {
                return self.fail(format!("'{name}' is no output, so it cannot be invariant"));
            }
            variable.layout.invariant |= invariant;
            self.at += 1;
            if !self.take(",") {
                break;
            }
        }
        self.expect(";")?;
        Ok(true)
    }

    pub(super) fn set_default_order(&mut self, storage: Option<Storage>, row_major: bool) {
        self.defaults[usize::from(storage == Some(Storage::Buffer))].0 = row_major;
    }

    pub(super) fn set_default_packing(&mut self, q: &Qualifiers) {
        if q.layout.packing != Packing::Shared {
            self.defaults[usize::from(q.storage == Some(Storage::Buffer))].1 = q.layout.packing;
        }
    }

    /// Whether a type starts here.
    pub(super) fn starts_type(&self) -> bool {
        let word = self.word();
        word == "struct"
            || Type::from_word(word, self.version).is_some()
            || matches!(self.find(word), Some(Symbol::Struct(_)))
    }

    /// Reads a type with its array sizes. `precise` tells that a precision came before it.
    pub(super) fn type_specifier(&mut self, precise: bool) -> Parsed<Type> {
        let word = self.word().to_owned();
        let ty = if word == "struct" {
            self.at += 1;
            Type::Struct(self.structure()?)
        } else if let Some(ty) = Type::from_word(&word, self.version) {
            self.at += 1;
            if let Type::Sampler(s) = ty
                && s.external
                && !self.extensions.iter().any(|e| e.starts_with("GL_OES_EGL_image_external"))
            {
                return self.fail("samplerExternalOES needs the extension GL_OES_EGL_image_external");
            }
            // Version 3.20 has these types. The extensions that gave them to version 3.10 have to be named.
            let late = [
                ("MSArray", "texture_storage_multisample_2d_array"),
                ("CubeArray", "texture_cube_map_array"),
                ("Buffer", "texture_buffer"),
            ];
            if let Some((_, name)) = late.iter().find(|(part, _)| self.version < 320 && word.contains(part))
                && !self.scope().has_either(name)
            {
                return self.fail(format!("{word} needs the extension GL_EXT_{name} or GL_OES_{name}"));
            }
            if !precise {
                self.check_precision(&ty)?;
            }
            ty
        } else if let Some(Symbol::Struct(s)) = self.find(&word) {
            let ty = Type::Struct(s.clone());
            self.at += 1;
            ty
        } else {
            return self.fail(format!("a type is missing before {}", self.kind()));
        };
        if self.is("[") && self.version < 300 {
            return self.fail("the size of an array stands behind the name in this version");
        }
        self.array_sizes(ty)
    }

    /// Reads `[2][3]` and puts it around a type.
    pub(super) fn array_sizes(&mut self, ty: Type) -> Parsed<Type> {
        let mut sizes = Vec::new();
        while self.take("[") {
            if self.is("]") {
                sizes.push(None);
            } else {
                let size = self.constant_int()?;
                if size == 0 || size > LARGEST_ARRAY {
                    return self.fail("the size of an array is not positive, or it is too large");
                }
                sizes.push(Some(size));
            }
            self.expect("]")?;
        }
        if sizes.is_empty() {
            return Ok(ty);
        }
        if (sizes.len() > 1 || ty.is_array()) && self.version < 310 {
            return self.fail("arrays of arrays need version 3.10");
        }
        if ty == Type::Void {
            return self.fail("an array cannot have elements without a type");
        }
        let ty = sizes.into_iter().rev().fold(ty, |ty, size| Type::Array(Arc::new(ty), size));
        if ty.components() > LARGEST_TYPE {
            return self.fail("a type is too large");
        }
        Ok(ty)
    }

    fn structure(&mut self) -> Parsed<Arc<Struct>> {
        let named = !self.is("{");
        let name: Arc<str> = if named { self.new_name()? } else { "".into() };
        self.refuse_own_names(&name)?;
        self.expect("{")?;
        let members = self.members(None)?;
        self.structs += 1;
        let made = Arc::new(Struct { name: name.clone(), members, id: self.structs });
        if named {
            self.name(&name, Symbol::Struct(made.clone()))?;
        }
        Ok(made)
    }

    /// Reads members up to the bracket at the end. `block` is given for those of an interface block.
    fn members(&mut self, block: Option<(&mut Qualifiers, bool)>) -> Parsed<Vec<Member>> {
        let mut out: Vec<Member> = Vec::new();
        let (mut of_block, row_major) = block.map_or((None, false), |(q, r)| (Some(q), r));
        while !self.take("}") {
            let q = self.qualifiers(false)?;
            if of_block.is_none() && (q.storage.is_some() || q.interpolation || q.has_layout) {
                return self.fail("a member of a structure has only a precision and a type");
            }
            if let Some(of_block) = of_block.as_deref_mut() {
                if let Some((key, _)) = q.others.first() {
                    return self.fail(format!("unknown layout: {key}"));
                }
                if q.has_packing {
                    return self.fail("only a whole block has a rule for the places of its members");
                }
                if q.storage.is_some() && q.storage != of_block.storage {
                    return self.fail("a member lives in another place than its block");
                }
                if q.layout.invariant && of_block.storage != Some(Storage::Out) {
                    return self.fail("only a member of a block of outputs can be invariant");
                }
                let shared = matches!(of_block.storage, Some(Storage::Uniform | Storage::Buffer));
                if shared && q.layout.location.is_some() {
                    return self.fail("a member of a block of uniforms or a storage buffer has no location");
                }
                if q.layout.binding.is_some() {
                    return self.fail("only a whole block has a binding");
                }
                // One block has one kind of access here. A member that says more is the exception.
                of_block.layout.coherent |= q.layout.coherent;
                if q.interpolation {
                    of_block.layout.interpolation = q.layout.interpolation;
                }
                if q.layout.location.is_some() && out.is_empty() && of_block.layout.location.is_none() {
                    of_block.layout.location = q.layout.location;
                }
            }
            if self.is("struct") || self.word() == "struct" {
                return self.fail("a structure cannot be made inside of another one");
            }
            let ty = self.type_specifier(q.precision != Precision::None)?;
            if ty == Type::Void || (of_block.is_some() && ty.is_opaque()) {
                return self.fail(format!("a member cannot have the type {ty}"));
            }
            loop {
                let name = self.word().to_owned();
                let own = name.starts_with("gl_") && of_block.is_some();
                let name: Arc<str> = if own {
                    self.at += 1;
                    name.into()
                } else {
                    let name = self.new_name()?;
                    self.refuse_own_names(&name)?;
                    name
                };
                let ty = self.array_sizes(ty.clone())?;
                if out.iter().any(|m| m.name == name) {
                    return self.fail(format!("two members have the name '{name}'"));
                }
                if out.last().is_some_and(|m| m.ty.is_unsized())
                    || (ty.is_unsized()
                        && of_block.as_ref().is_none_or(|q| q.storage != Some(Storage::Buffer)))
                {
                    return self.fail("only the last member of a storage buffer can have no size");
                }
                let row_major = q.row_major.unwrap_or(row_major);
                let precision = self.precision_of(&ty, q.precision).unwrap_or_default();
                let Layout { offset, location, .. } = q.layout;
                out.push(Member { name, ty, row_major, offset, location, precision });
                if !self.take(",") {
                    break;
                }
            }
            self.expect(";")?;
        }
        if out.is_empty() {
            return self.fail("a structure needs a member");
        }
        Ok(out)
    }

    /// `uniform Name { ... } name[2];`
    fn block(&mut self, mut q: Qualifiers) -> Parsed<()> {
        let io = matches!(q.storage, Some(Storage::In | Storage::Out));
        if io && self.version < 320 && !self.scope().has_either("shader_io_blocks") {
            return self.fail("blocks of inputs and outputs need version 3.20");
        }
        if let Some((key, _)) = q.others.first() {
            return self.fail(format!("unknown layout: {key}"));
        }
        let name = self.word().to_owned();
        if name == "gl_PerVertex" {
            return self.per_vertex();
        }
        let name = self.new_name()?;
        self.refuse_own_names(&name)?;
        self.expect("{")?;
        let defaults = self.defaults[usize::from(q.storage == Some(Storage::Buffer))];
        if q.layout.packing == Packing::Shared {
            q.layout.packing = defaults.1;
        }
        let row_major = q.row_major.unwrap_or(defaults.0);
        let members = self.members(Some((&mut q, row_major)))?;
        self.structs += 1;
        let ty = Type::Struct(Arc::new(Struct { name: name.clone(), members, id: self.structs }));
        let (instance, ty) = if self.is(";") {
            ("".into(), ty)
        } else {
            let instance = self.new_name()?;
            self.refuse_own_names(&instance)?;
            (instance, self.array_sizes(ty)?)
        };
        self.expect(";")?;
        let storage = q.storage.unwrap_or(Storage::Uniform);
        if q.layout.packing == Packing::Std430 && storage != Storage::Buffer {
            return self.fail("only a storage buffer can be std430");
        }
        let again = self
            .variables
            .iter()
            .any(|v| v.storage == storage && v.block.as_ref().is_some_and(|b| *b == name));
        if again {
            return self.fail(format!("two blocks have the name '{name}'"));
        }
        if !io {
            self.name(&name, Symbol::Block)?;
            if q.layout.invariant {
                return self.fail("a block of uniforms cannot be invariant");
            }
        }
        if let Some(first) = q.layout.binding {
            let most = if storage == Storage::Buffer {
                limits::STORAGE_BUFFER_BINDINGS
            } else {
                limits::MOST_UNIFORM_BUFFER_BINDINGS
            };
            if first.saturating_add(ty.innermost().1.max(1) - 1) as usize >= most {
                return self.fail(format!("the binding {first} is too large"));
            }
        }
        self.check_patch(storage, q.layout.patch)?;
        let ty = self.sized_input(ty, storage, q.layout.patch);
        if io {
            self.check_corners(&ty, storage, q.layout.patch)?;
        } else if matches!(&ty, Type::Array(of, _) if of.is_array()) {
            return self.fail("an array of blocks has one size only");
        }
        let id = self.add_variable(instance.clone(), ty.clone(), storage, q.layout);
        self.variables[id as usize].block = Some(name);
        if !instance.is_empty() {
            return self.name(&instance, Symbol::Variable(id));
        }
        if let Type::Struct(s) = &ty {
            for (i, member) in s.members.iter().enumerate() {
                self.name(&member.name, Symbol::Member(id, i as u32))?;
            }
        }
        Ok(())
    }

    /// `out gl_PerVertex { ... };` only says which of the variables are used. They keep their meaning.
    fn per_vertex(&mut self) -> Parsed<()> {
        while !self.ends() && !self.is("}") {
            self.at += 1;
        }
        self.expect("}")?;
        if self.word().starts_with("gl_") {
            self.at += 1;
            if self.take("[") {
                if !self.is("]") {
                    self.constant_int()?;
                }
                self.expect("]")?;
            }
        }
        self.expect(";")
    }

    /// Only the two stages of a patch have values for all of it.
    fn check_patch(&self, storage: Storage, patch: bool) -> Parsed<()> {
        let fits = matches!(
            (self.stage, storage),
            (Stage::TessControl, Storage::Out) | (Stage::TessEvaluation, Storage::In)
        );
        if patch && !fits {
            return self.fail("this stage has no value for a whole patch");
        }
        Ok(())
    }

    /// Inputs of these stages are arrays with one element for each corner, and the array has no size in the text.
    fn sized_input(&self, ty: Type, storage: Storage, patch: bool) -> Type {
        let Type::Array(of, None) = &ty else { return ty };
        let count = match (self.stage, storage) {
            _ if patch => None,
            (Stage::Geometry, Storage::In) => self.geometry.input.map(|p| p.corners()),
            (Stage::TessControl | Stage::TessEvaluation, Storage::In) => {
                Some(crate::limits::PATCH_VERTICES as u32)
            }
            (Stage::TessControl, Storage::Out) => self.tessellation.vertices,
            _ => None,
        };
        Type::Array(of.clone(), count)
    }

    /// The layout of a geometry shader came: inputs from before it get their size.
    pub(super) fn size_inputs(&mut self, count: u32) {
        for v in &mut self.variables {
            if let (Storage::In, Type::Array(of, None)) = (v.storage, &v.ty) {
                v.ty = Type::Array(of.clone(), Some(count));
            }
        }
    }

    /// Reads `name[2] = value, name;`. Returns what a function has to do for them.
    pub(super) fn variables(&mut self, q: &Qualifiers, ty: &Type) -> Parsed<Vec<Statement>> {
        let mut out = Vec::new();
        if let Some((key, _)) = q.others.first() {
            return self.fail(format!("unknown layout: {key}"));
        }
        loop {
            out.extend(self.variable(q, ty)?);
            if !self.take(",") {
                break;
            }
        }
        self.expect(";")?;
        Ok(out)
    }

    fn variable(&mut self, q: &Qualifiers, ty: &Type) -> Parsed<Option<Statement>> {
        let local = !self.is_global();
        let storage = q.storage.unwrap_or(if local { Storage::Local } else { Storage::Global });
        if local && !matches!(storage, Storage::Local | Storage::Const) {
            return self.fail("this variable must stand outside of functions");
        }
        if self.stage == Stage::Compute && matches!(storage, Storage::In | Storage::Out) {
            return self.fail("a compute shader has no inputs and outputs of its own");
        }
        if self.word().starts_with("gl_") && !local {
            if self.stage == Stage::Compute {
                return self.fail(format!("'{}' cannot be declared again", self.word()));
            }
            return self.redeclare(q);
        }
        let name = self.new_name()?;
        let mut ty = self.array_sizes(ty.clone())?;
        self.check_patch(storage, q.layout.patch)?;
        ty = self.sized_input(ty, storage, q.layout.patch);
        // The name is known only after its own value.
        let value = if self.take("=") { Some(self.initializer(&ty)?) } else { None };
        if let Some(value) = &value {
            if matches!(
                storage,
                Storage::Uniform | Storage::In | Storage::Out | Storage::Buffer | Storage::Shared
            ) {
                return self.fail(format!("'{name}' cannot have a value here"));
            }
            if ty.is_unsized() {
                ty = value.ty.clone();
            }
            if ty != value.ty {
                return self.fail(format!("'{name}' has the type {ty}, but its value has {}", value.ty));
            }
        }
        // Version 1.00 wants the word on both sides, and later ones only where the variable is written.
        let reads = storage == Storage::In && self.stage != Stage::Vertex && self.version < 300;
        let varies = storage == Storage::Out || reads;
        if q.layout.invariant && !varies {
            return self.fail(format!("'{name}' goes to no other shader, so it cannot be invariant"));
        }
        self.check_variable(&ty, storage, q, value.is_some())?;
        self.refuse_own_names(&name)?;
        let precision = self.precision_of(&ty, q.precision).unwrap_or_default();
        let mut layout = Layout { precision, ..q.layout.clone() };
        if let ((Type::AtomicCounter, count), Some(binding)) = (ty.innermost(), layout.binding) {
            // A counter without an offset follows the one before.
            let next = self.counters.entry(binding).or_default();
            let offset = layout.offset.unwrap_or(*next);
            *next = offset.saturating_add(4 * count);
            layout.offset = Some(offset);
        }
        let id = self.add_variable(name.clone(), ty, storage, layout);
        self.name(&name, Symbol::Variable(id))?;
        let Some(value) = value else {
            return Ok(local.then_some(Statement::Declare(id, None)));
        };
        let known = self.known(&value);
        if storage == Storage::Const {
            match known {
                Some(v) => {
                    self.variables[id as usize].value = Some(v);
                    return Ok(None);
                }
                None => return self.fail(format!("the value of '{name}' is no constant")),
            }
        }
        if local {
            return Ok(Some(Statement::Declare(id, Some(value))));
        }
        let free =
            self.version < 300 || self.extensions.contains(&"GL_EXT_shader_non_constant_global_initializers");
        if known.is_none() && !free {
            return self.fail(format!("the value of '{name}' is no constant"));
        }
        self.start.push((id, value));
        Ok(None)
    }

    /// A variable of the language can stand in the text again, with more words before it.
    fn redeclare(&mut self, q: &Qualifiers) -> Parsed<Option<Statement>> {
        let name = self.word().to_owned();
        let Some(id) = self.known_variable(&name) else {
            return self.fail(format!("'{name}' starts with gl_, which is reserved"));
        };
        self.at += 1;
        while self.take("[") {
            if !self.is("]") {
                self.constant_int()?;
            }
            self.expect("]")?;
        }
        let v = &mut self.variables[id as usize];
        v.layout.invariant |= q.layout.invariant;
        let same = q.storage.is_none_or(|s| s == v.storage);
        if same { Ok(None) } else { self.fail(format!("'{name}' lives in another place")) }
    }

    fn check_variable(&self, ty: &Type, storage: Storage, q: &Qualifiers, value: bool) -> Parsed<()> {
        let layout = &q.layout;
        if *ty == Type::Void {
            return self.fail("a variable cannot have the type void");
        }
        if ty.is_opaque() && storage != Storage::Uniform {
            return self.fail(format!("a variable of the type {ty} must be uniform"));
        }
        if storage == Storage::Const && !value {
            return self.fail("a constant needs a value");
        }
        if storage == Storage::Buffer {
            return self.fail("a storage buffer needs a block");
        }
        let open_size = matches!(
            (self.stage, storage),
            (Stage::Geometry | Stage::TessControl | Stage::TessEvaluation, Storage::In | Storage::Out)
        );
        if ty.is_unsized() && !open_size {
            return self.fail("the array has no size");
        }
        if q.interpolation && !matches!(storage, Storage::In | Storage::Out) {
            return self.fail("only inputs and outputs have an interpolation");
        }
        if layout.location.is_some() && !matches!(storage, Storage::Uniform | Storage::In | Storage::Out) {
            return self.fail("this variable cannot have a location");
        }
        if *ty.innermost().0 == Type::AtomicCounter {
            if layout.location.is_some() {
                return self.fail("a counter cannot have a location");
            }
            if layout.binding.is_none() {
                return self.fail("a counter needs a binding");
            }
        }
        if layout.location.is_some() && storage == Storage::Uniform && self.version < 310 {
            return self.fail("the location of a uniform needs version 3.10");
        }
        let between = |storage| match storage {
            Storage::In => self.stage != Stage::Vertex && self.stage != Stage::Compute,
            Storage::Out => self.stage != Stage::Fragment,
            _ => false,
        };
        if layout.location.is_some() && between(storage) && self.version < 310 {
            return self.fail("the location of this variable needs version 3.10");
        }
        if let Type::Image(_) = ty.innermost().0
            && layout.format.is_none()
            && !layout.writeonly
        {
            return self.fail("an image needs a format such as layout(rgba8), or writeonly");
        }
        if let Some(first) = layout.binding {
            let (inner, count) = ty.innermost();
            let (last, most) = match inner {
                _ if storage != Storage::Uniform => return self.fail("this variable cannot have a binding"),
                Type::Sampler(_) => (first.saturating_add(count - 1), limits::COMBINED_TEXTURE_UNITS),
                Type::Image(_) => (first.saturating_add(count - 1), limits::IMAGE_UNITS),
                Type::AtomicCounter => (first, limits::ATOMIC_BUFFER_BINDINGS),
                _ => return self.fail("this variable cannot have a binding"),
            };
            if last as usize >= most {
                return self.fail(format!("the binding {last} is too large"));
            }
        }
        if matches!(storage, Storage::In | Storage::Out) {
            self.check_interface(ty, storage, layout)?;
        }
        Ok(())
    }

    /// Between some stages, each variable has one value for each corner of a primitive.
    fn check_corners(&self, ty: &Type, storage: Storage, patch: bool) -> Parsed<()> {
        let corners = match (self.stage, storage) {
            _ if patch => return Ok(()),
            (Stage::Geometry, Storage::In) => self.geometry.input.map(|p| p.corners()),
            (Stage::TessControl | Stage::TessEvaluation, Storage::In) => Some(limits::PATCH_VERTICES as u32),
            (Stage::TessControl, Storage::Out) => self.tessellation.vertices,
            _ => return Ok(()),
        };
        match (ty, corners) {
            (Type::Array(_, Some(own)), Some(corners)) if *own != corners => {
                self.fail(format!("an array with one value for each corner has {corners} elements here"))
            }
            (Type::Array(..), _) => Ok(()),
            _ => self.fail("this variable needs one value for each corner, so it must be an array"),
        }
    }

    fn check_interface(&self, ty: &Type, storage: Storage, layout: &Layout) -> Parsed<()> {
        if storage == Storage::In && self.stage == Stage::Compute {
            return self.fail("a compute shader has no inputs of its own");
        }
        let has = |test: &dyn Fn(&Type) -> bool| ty.contains(test);
        let is = |scalar| move |t: &Type| t.shape().is_some_and(|s| s.scalar == scalar);
        if has(&is(Scalar::Bool)) {
            return self.fail("inputs and outputs cannot be bool");
        }
        self.check_corners(ty, storage, layout.patch)?;
        let whole = has(&is(Scalar::Int)) || has(&is(Scalar::Uint));
        let (inner, _) = ty.innermost();
        let is_matrix = inner.shape().is_some_and(|s| s.is_matrix());
        let outside = (self.stage == Stage::Vertex && storage == Storage::In)
            || (self.stage == Stage::Fragment && storage == Storage::Out);
        if outside {
            if matches!(inner, Type::Struct(_)) {
                return self.fail("this input or output cannot be a structure");
            }
            if storage == Storage::In && ty.is_array() {
                return self.fail("an attribute cannot be an array");
            }
            if storage == Storage::Out && is_matrix {
                return self.fail("a color cannot be a matrix");
            }
            if self.version < 300 && whole {
                return self.fail("an attribute must be a float");
            }
            return Ok(());
        }
        if self.version < 300 {
            if whole || matches!(inner, Type::Struct(_)) {
                return self.fail("a varying must be a float");
            }
            return Ok(());
        }
        if (self.version < 310 || layout.patch)
            && let Type::Struct(s) = inner
            && (ty.is_array() || s.members.iter().any(|m| m.ty.is_array() || matches!(m.ty, Type::Struct(_))))
        {
            return self.fail("a structure between two shaders has only numbers, and no array of it exists");
        }
        let flat = layout.interpolation == Interpolation::Flat;
        if whole && !flat && self.stage == Stage::Fragment && storage == Storage::In {
            return self.fail("an input with whole numbers must be flat");
        }
        if whole && !flat && self.stage == Stage::Vertex && self.version < 310 {
            return self.fail("an output with whole numbers must be flat");
        }
        Ok(())
    }

    fn function(&mut self, q: Qualifiers, result: Type) -> Parsed<()> {
        if q.storage.is_some() || q.has_layout {
            return self.fail("a function has only a type before its name");
        }
        if result.is_opaque() || result.is_unsized() || (result.is_array() && self.version < 300) {
            return self.fail(format!("a function cannot give a {result}"));
        }
        let line = self.line();
        let name = self.new_name()?;
        self.refuse_own_names(&name)?;
        self.expect("(")?;
        self.open_scope();
        let parameters = self.parameters();
        // A prototype ends here, and its names with it.
        let done = parameters.and_then(|p| self.function_rest(name, result, p, line));
        self.close_scope();
        done
    }

    fn function_rest(
        &mut self,
        name: Arc<str>,
        result: Type,
        parameters: Vec<VariableId>,
        line: u32,
    ) -> Parsed<()> {
        if &*name == "main" && (result != Type::Void || !parameters.is_empty()) {
            return self.fail("main has no parameters and no result");
        }
        let id = self.declare_function(&name, &result, parameters, line)?;
        if self.take(";") {
            return Ok(());
        }
        if self.functions[id as usize].body.is_some() {
            return self.fail(format!("the function '{name}' is there twice"));
        }
        self.expect("{")?;
        self.result = result;
        self.may_wait = &*name == "main";
        let body = self.statements()?;
        self.functions[id as usize].body = Some(body);
        Ok(())
    }

    fn parameter_types(&self, id: FunctionId) -> Vec<Type> {
        let parameters = &self.functions[id as usize].parameters;
        parameters.iter().map(|p| self.variables[*p as usize].ty.clone()).collect()
    }

    /// Finds the function that an earlier line has declared, or makes a new one.
    fn declare_function(
        &mut self,
        name: &Arc<str>,
        result: &Type,
        parameters: Vec<VariableId>,
        line: u32,
    ) -> Parsed<FunctionId> {
        let types: Vec<_> = parameters.iter().map(|p| self.variables[*p as usize].ty.clone()).collect();
        let known = match self.scopes[0].get(name) {
            Some(Symbol::Functions(all)) => all.clone(),
            Some(_) => return self.fail(format!("'{name}' has another meaning already")),
            None => Vec::new(),
        };
        if known.is_empty() && self.version >= 300 && crate::glsl::builtin::is_function(name, &self.scope()) {
            return self.fail(format!("'{name}' is a function of the language"));
        }
        for id in &known {
            if self.parameter_types(*id) != types {
                continue;
            }
            let direction = |p: &VariableId| self.variables[*p as usize].storage;
            let old = &self.functions[*id as usize];
            let same = old.result == *result && {
                old.parameters.iter().map(direction).eq(parameters.iter().map(direction))
            };
            if !same {
                return self.fail(format!("the function '{name}' was declared in another way"));
            }
            // The body uses the names of this line.
            self.functions[*id as usize].parameters = parameters;
            return Ok(*id);
        }
        let id = self.functions.len() as FunctionId;
        let (name_, result) = (name.clone(), result.clone());
        self.functions.push(Function { name: name_, result, parameters, body: None, used: false, line });
        match self.scopes[0].entry(name.clone()).or_insert_with(|| Symbol::Functions(Vec::new())) {
            Symbol::Functions(all) => all.push(id),
            _ => return self.fail(format!("'{name}' has another meaning already")),
        }
        Ok(id)
    }

    fn parameters(&mut self) -> Parsed<Vec<VariableId>> {
        let mut out = Vec::new();
        if self.take(")") {
            return Ok(out);
        }
        if self.word() == "void" && self.is_at(1, ")") {
            self.at += 2;
            return Ok(out);
        }
        loop {
            let q = self.qualifiers(true)?;
            if q.storage.is_some() || q.interpolation {
                return self.fail("a parameter has only a direction before its type");
            }
            let ty = self.type_specifier(q.precision != Precision::None)?;
            let named = !self.is(",") && !self.is(")");
            let name: Arc<str> = if named { self.new_name()? } else { "".into() };
            let ty = self.array_sizes(ty)?;
            if ty == Type::Void || ty.is_unsized() {
                return self.fail(format!("a parameter cannot have the type {ty}"));
            }
            let direction = q.direction.unwrap_or(Direction::In);
            if ty.is_opaque() && direction != Direction::In {
                return self.fail(format!("a parameter of the type {ty} can only be read"));
            }
            let direction = if q.is_const { Direction::ConstIn } else { direction };
            let id = self.add_variable(name.clone(), ty, Storage::Parameter(direction), q.layout);
            if named {
                self.name(&name, Symbol::Variable(id))?;
            }
            out.push(id);
            if !self.take(",") {
                break;
            }
        }
        self.expect(")")?;
        Ok(out)
    }

    /// Reads the value after `=`.
    fn initializer(&mut self, ty: &Type) -> Parsed<Expr> {
        if ty.is_opaque() {
            return self.fail(format!("a {ty} cannot have a value"));
        }
        if ty.is_array() && self.version < 300 {
            return self.fail("an array cannot have a value in this version");
        }
        let e = self.assignment()?;
        if let ExprKind::Variable(id) = &e.kind
            && self.variables[*id as usize].known == Some(Known::PerVertexIn)
        {
            return self.fail("gl_in cannot be copied");
        }
        Ok(e)
    }
}
