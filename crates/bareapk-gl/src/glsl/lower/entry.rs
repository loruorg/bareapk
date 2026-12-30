//! The start of a shader: brings its inputs to the variables, runs `main`, and gives the outputs away.

use naga::{
    BinaryOperator as Op, Binding, BuiltIn, EntryPoint, Expression, FunctionArgument, FunctionResult, Handle,
    Module, ShaderStage, Statement, StructMember, Type as Ty, TypeInner,
};

use super::function::{H, Writer};
use super::memory::{Memory, Spot};
use super::module::{Builder, scalar, size};
use super::{Lowered, POINT_LOCATION, driver};
use crate::glsl::Stage;
use crate::glsl::builtin::Variable as Known;
use crate::glsl::link::{Place, Slot};
use crate::glsl::tree::{Interpolation, Sampling, Storage, VariableId};
use crate::glsl::types::{Scalar, Shape, Type};
use crate::limits;

/// The result of a shader, one member after the other.
#[derive(Default)]
struct Outputs {
    members: Vec<StructMember>,
    values: Vec<H>,
}

/// `each` puts numbers that are mixed at the place of the sample, whatever the shader says.
pub(super) fn location(slot: &Slot, each: bool) -> Binding {
    let interpolation = match slot.interpolation {
        Interpolation::Smooth => naga::Interpolation::Perspective,
        Interpolation::Flat => naga::Interpolation::Flat,
    };
    let sampling = match (slot.interpolation, slot.sampling) {
        (Interpolation::Flat, _) => naga::Sampling::First,
        _ if each => naga::Sampling::Sample,
        (_, Sampling::Center) => naga::Sampling::Center,
        (_, Sampling::Centroid) => naga::Sampling::Centroid,
        (_, Sampling::Sample) => naga::Sampling::Sample,
    };
    Binding::Location {
        location: slot.location.into(),
        interpolation: Some(interpolation),
        sampling: Some(sampling),
        blend_src: None,
        per_primitive: false,
    }
}

pub(super) fn plain_location(location: u32) -> Binding {
    Binding::Location { location, interpolation: None, sampling: None, blend_src: None, per_primitive: false }
}

impl<'a> Builder<'a> {
    pub fn build(mut self) -> Lowered<Module> {
        let stage = match self.shader.stage {
            Stage::Vertex => ShaderStage::Vertex,
            // The shader is a function over memory, as a compute shader is.
            _ if self.staged.is_some() => ShaderStage::Compute,
            Stage::Fragment => ShaderStage::Fragment,
            Stage::Compute => ShaderStage::Compute,
            other => return Err(format!("shaders of the stage {other:?} are not written")),
        };
        let main = self.function(self.shader.main, Vec::new())?;
        let shader = self.shader;
        let mut w = Writer::new(&mut self);
        w.inputs()?;
        let code = w.m.code;
        for (id, value) in &code.start {
            let value = w.value(value)?;
            let global = w.m.global(*id);
            let pointer = w.push(Expression::GlobalVariable(global));
            w.store(pointer, value);
        }
        w.statement(Statement::Call { function: main, arguments: Vec::new(), result: None });
        match (w.m.staged.is_some(), stage) {
            (false, _) => w.outputs()?,
            // Every vertex shader has to give a place, and nobody reads this one.
            (true, ShaderStage::Vertex) => w.no_place()?,
            _ => {}
        }
        let function = w.finish();
        let workgroup_size = if stage == ShaderStage::Compute { shader.local_size } else { [0; 3] };
        self.module.entry_points.push(EntryPoint {
            name: "main".into(),
            stage,
            early_depth_test: (shader.early_tests && !self.options.no_early_tests)
                .then_some(naga::EarlyDepthTest::Force),
            workgroup_size,
            workgroup_size_overrides: None,
            function,
            mesh_info: None,
            task_payload: None,
            incoming_ray_payload: None,
        });
        Ok(self.module)
    }
}

impl Writer<'_, '_> {
    pub(super) fn argument(&mut self, ty: Handle<Ty>, binding: Binding) -> H {
        let index = self.function.arguments.len() as u32;
        self.function.arguments.push(FunctionArgument { name: None, ty, binding: Some(binding) });
        self.push(Expression::FunctionArgument(index))
    }

    pub(super) fn builtin_argument(&mut self, builtin: BuiltIn, shape: Shape) -> H {
        // An entry point can have each of them only once.
        let known = self.function.arguments.iter().position(|a| a.binding == Some(Binding::BuiltIn(builtin)));
        let is_known =
            |e: &Expression| matches!(e, Expression::FunctionArgument(n) if known == Some(*n as usize));
        if let Some((handle, _)) = self.function.expressions.iter().find(|(_, e)| is_known(e)) {
            return handle;
        }
        let ty = self.m.ty(&Type::Value(shape));
        self.argument(ty, Binding::BuiltIn(builtin))
    }

    fn inputs(&mut self) -> Lowered<()> {
        let shader = self.m.shader;
        if self.m.options.each_sample && shader.stage == Stage::Fragment {
            // Who asks for the number of the sample gets a run for each one.
            self.builtin_argument(BuiltIn::SampleIndex, Shape::vector(Scalar::Uint, 1));
        }
        // Several inputs can share a location.
        let mut arguments: Vec<Option<H>> = vec![None; 64];
        let all = shader.variables.iter().enumerate().filter(|(_, v)| v.used && v.storage == Storage::In);
        let all: Vec<_> = all.map(|(i, _)| i as VariableId).collect();
        // All arguments come before the first store.
        let mut stores = Vec::new();
        let is_staged = self.m.staged.is_some();
        for id in all {
            let v = &shader.variables[id as usize];
            let value = match v.known {
                Some(known) if is_staged && shader.stage != Stage::Vertex => {
                    match self.staged_input(known)? {
                        Some(value) => value,
                        None => continue,
                    }
                }
                Some(known) => self.known_input(known)?,
                None if is_staged && shader.stage != Stage::Vertex => continue,
                None => match self.m.place(id)? {
                    Place::Location(at) => self.attribute(*at, &v.ty)?,
                    Place::Slots(slots) => {
                        let varyings = self.m.linked.varyings.clone();
                        for slot in slots {
                            let at = slot.location as usize;
                            if arguments[at].is_none() {
                                let rows = width(&varyings, slot.location);
                                let ty = self.m.ty(&Type::vector(slot.scalar, rows));
                                arguments[at] =
                                    Some(self.argument(ty, location(slot, self.m.options.each_sample)));
                            }
                        }
                        self.gather_slots(&v.ty, &mut slots.iter(), &varyings, &arguments)?
                    }
                    _ => return Err(format!("the input '{}' has no place", v.name)),
                },
            };
            stores.push((id, value));
        }
        if is_staged {
            self.staged_inputs();
        }
        for (id, value) in stores {
            let global = self.m.global(id);
            let pointer = self.push(Expression::GlobalVariable(global));
            self.store(pointer, value);
        }
        Ok(())
    }

    fn attribute(&mut self, at: u32, ty: &Type) -> Lowered<H> {
        let shape = ty.shape().ok_or("an attribute must be a number, a vector or a matrix")?;
        if !shape.is_matrix() {
            return Ok(self.attribute_column(at, shape));
        }
        let columns = (0..u32::from(shape.columns)).map(|i| self.attribute_column(at + i, shape.element()));
        let columns = columns.collect();
        Ok(self.compose(shape, columns))
    }

    fn attribute_column(&mut self, at: u32, shape: Shape) -> H {
        let scaled = self.m.options.scaled.iter().find(|s| s.0 == at).map(|s| s.1);
        let given = match scaled {
            Some(true) => shape.with_scalar(Scalar::Int),
            Some(false) => shape.with_scalar(Scalar::Uint),
            None => shape,
        };
        let ty = self.m.ty(&Type::Value(given));
        let value = self.argument(ty, plain_location(at));
        self.with_scalar(value, given, shape.scalar)
    }

    /// Puts a value together from the columns that came from the stage before.
    fn gather_slots(
        &mut self,
        ty: &Type,
        slots: &mut std::slice::Iter<'_, Slot>,
        all: &[Slot],
        arguments: &[Option<H>],
    ) -> Lowered<H> {
        let components = match ty {
            Type::Value(s) => {
                let mut columns = Vec::new();
                for _ in 0..s.columns {
                    let slot = slots.next().ok_or("an input has too few parts")?;
                    let whole = arguments[slot.location as usize].ok_or("an input is missing")?;
                    let rows = width(all, slot.location);
                    columns.push(if rows == 1 {
                        whole
                    } else {
                        self.components(whole, slot.component.into(), slot.count, rows)
                    });
                }
                return Ok(if s.is_matrix() { self.compose(*s, columns) } else { columns[0] });
            }
            Type::Array(of, len) => (0..len.unwrap_or(0))
                .map(|_| self.gather_slots(of, slots, all, arguments))
                .collect::<Lowered<_>>()?,
            Type::Struct(s) => s
                .members
                .iter()
                .map(|m| self.gather_slots(&m.ty, slots, all, arguments))
                .collect::<Lowered<_>>()?,
            other => return Err(format!("an input cannot be a {other}")),
        };
        let ty = self.m.ty(ty);
        Ok(self.push(Expression::Compose { ty, components }))
    }

    fn known_input(&mut self, known: Known) -> Lowered<H> {
        let one = |scalar| Shape::vector(scalar, 1);
        let uint3 = Shape::vector(Scalar::Uint, 3);
        let points = self.m.options.points;
        let gpu = self.m.options.gpu;
        let builtin = match known {
            // Each point is an instance, and its corners are the vertices.
            Known::VertexId if points => BuiltIn::InstanceIndex,
            Known::VertexId => BuiltIn::VertexIndex,
            Known::InstanceId if points => {
                let number = Memory::driver(driver::INSTANCE, Type::INT);
                return self.load_spot(&Spot::Memory(number), &Type::INT);
            }
            Known::InstanceId => BuiltIn::InstanceIndex,
            Known::SampleId => BuiltIn::SampleIndex,
            Known::PrimitiveId => BuiltIn::PrimitiveIndex,
            Known::FragCoord => {
                return Ok(self.builtin_argument(
                    BuiltIn::Position { invariant: false },
                    Shape::vector(Scalar::Float, 4),
                ));
            }
            Known::FrontFacing => return Ok(self.builtin_argument(BuiltIn::FrontFacing, one(Scalar::Bool))),
            Known::PointCoord => {
                let shape = Shape::vector(Scalar::Float, 2);
                if !gpu {
                    return Ok(self.builtin_argument(BuiltIn::PointCoord, shape));
                }
                if !points {
                    return Ok(self.constant(&Type::Value(shape), &[0.5f32.to_bits(); 2]));
                }
                let ty = self.m.ty(&Type::Value(shape));
                return Ok(self.argument(ty, location(&point_slot(), self.m.options.each_sample)));
            }
            Known::NumWorkGroups => return Ok(self.builtin_argument(BuiltIn::NumWorkGroups, uint3)),
            Known::WorkGroupId => return Ok(self.builtin_argument(BuiltIn::WorkGroupId, uint3)),
            Known::LocalInvocationId => return Ok(self.builtin_argument(BuiltIn::LocalInvocationId, uint3)),
            Known::GlobalInvocationId => return Ok(self.builtin_argument(BuiltIn::GlobalInvocationId, uint3)),
            Known::LocalInvocationIndex => {
                return Ok(self.builtin_argument(BuiltIn::LocalInvocationIndex, one(Scalar::Uint)));
            }
            Known::HelperInvocation => return Ok(self.constant(&Type::BOOL, &[0])),
            Known::SamplePosition => {
                let index = self.builtin_argument(BuiltIn::SampleIndex, one(Scalar::Uint));
                let index = self.convert(index, naga::Scalar::I32);
                return self.place_of_sample(index);
            }
            Known::Layer => {
                let number = Memory::driver(driver::LAYER, Type::INT);
                return self.load_spot(&Spot::Memory(number), &Type::INT);
            }
            Known::SampleMaskIn => {
                let mask = self.builtin_argument(BuiltIn::SampleMask, one(Scalar::Uint));
                let mask = self.convert(mask, naga::Scalar::I32);
                let ty = self.m.ty(&Type::array(Type::INT, 1));
                return Ok(self.push(Expression::Compose { ty, components: vec![mask] }));
            }
            other => return Err(format!("the input {other:?} is not written")),
        };
        let value = self.builtin_argument(builtin, one(Scalar::Uint));
        Ok(self.convert(value, naga::Scalar::I32))
    }

    fn global_value(&mut self, id: VariableId) -> H {
        let global = self.m.global(id);
        let pointer = self.push(Expression::GlobalVariable(global));
        self.load(pointer)
    }

    fn find_known(&self, known: Known) -> Option<VariableId> {
        let mut all = self.m.shader.variables.iter();
        all.position(|v| v.used && v.known == Some(known)).map(|i| i as VariableId)
    }

    fn add_output(&mut self, to: &mut Outputs, ty: &Type, value: H, binding: Binding) {
        let ty = self.m.ty(ty);
        to.members.push(StructMember { name: None, ty, binding: Some(binding), offset: 0 });
        to.values.push(value);
    }

    fn outputs(&mut self) -> Lowered<()> {
        let mut out = Outputs::default();
        match self.m.shader.stage {
            Stage::Vertex => self.vertex_outputs(&mut out)?,
            Stage::Fragment => self.colors(&mut out)?,
            _ => {}
        }
        self.give(out)
    }

    /// Gives a place that means nothing.
    fn no_place(&mut self) -> Lowered<()> {
        let (mut out, four) = (Outputs::default(), Type::vector(Scalar::Float, 4));
        let place = self.constant(&four, &[0; 4]);
        self.add_output(&mut out, &four, place, Binding::BuiltIn(BuiltIn::Position { invariant: false }));
        self.give(out)
    }

    /// Puts the outputs into a structure and ends the shader.
    fn give(&mut self, mut out: Outputs) -> Lowered<()> {
        if out.values.is_empty() {
            return Ok(());
        }
        let mut at = 0u32;
        for m in &mut out.members {
            let (align, bytes) = match &self.m.module.types[m.ty].inner {
                TypeInner::Vector { size, .. } => (if *size as u32 == 2 { 8 } else { 16 }, 4 * *size as u32),
                _ => (4, 4),
            };
            m.offset = at.next_multiple_of(align);
            at = m.offset + bytes;
        }
        let ty = self.m.insert(TypeInner::Struct { members: out.members, span: at.next_multiple_of(16) });
        self.function.result = Some(FunctionResult { ty, binding: None });
        let value = self.push(Expression::Compose { ty, components: out.values });
        self.statement(Statement::Return { value: Some(value) });
        Ok(())
    }

    fn vertex_outputs(&mut self, out: &mut Outputs) -> Lowered<()> {
        let four = Type::vector(Scalar::Float, 4);
        let id = self.find_known(Known::Position);
        let mut position = match id {
            Some(id) => self.global_value(id),
            None => self.constant(&four, &[0, 0, 0, 1.0f32.to_bits()]),
        };
        let invariant = id.is_some_and(|id| self.m.shader.variables[id as usize].layout.invariant);
        let size = match self.find_known(Known::PointSize) {
            Some(id) => self.global_value(id),
            None => self.float(1.0),
        };
        let mut corner = None;
        if self.m.options.points {
            let (moved, at) = self.spread_point(position, size)?;
            (position, corner) = (moved, Some(at));
        }
        if self.m.options.gpu {
            // The first row of a picture is the lowest one for OpenGL, and the highest one for these systems. Depth goes
            // from -1 to 1 for OpenGL, and from 0 to 1 here.
            let part = |w: &mut Self, i| w.push(Expression::AccessIndex { base: position, index: i });
            let [x, y, z, last] = [0, 1, 2, 3].map(|i| part(self, i));
            let y = self.push(Expression::Unary { op: naga::UnaryOperator::Negate, expr: y });
            let z = if self.m.options.reversed {
                self.binary(Op::Subtract, last, z)
            } else {
                self.binary(Op::Add, z, last)
            };
            let half = self.float(0.5);
            let z = self.binary(Op::Multiply, z, half);
            position = self.compose(Shape::vector(Scalar::Float, 4), vec![x, y, z, last]);
        } else {
            self.add_output(out, &Type::FLOAT, size, Binding::BuiltIn(BuiltIn::PointSize));
        }
        self.add_output(out, &four, position, Binding::BuiltIn(BuiltIn::Position { invariant }));
        self.varying_outputs(out)?;
        if let Some(corner) = corner {
            let slot = point_slot();
            self.add_output(
                out,
                &Type::vector(Scalar::Float, 2),
                corner,
                location(&slot, self.m.options.each_sample),
            );
        }
        Ok(())
    }

    /// The position of a corner of the square for a point, and the place of the corner in it.
    fn spread_point(&mut self, position: H, point_size: H) -> Lowered<(H, H)> {
        let index = self.builtin_argument(BuiltIn::VertexIndex, Shape::vector(Scalar::Uint, 1));
        // Two triangles: 0 1 2, 2 1 3. The first bit goes to the right, the second one down.
        let three = self.uint(3);
        let one = self.uint(1);
        let late = self.binary(Op::GreaterEqual, index, three);
        let two = self.uint(2);
        let other = self.binary(Op::Subtract, index, two);
        // 3 is corner 2, 4 is corner 1, and 5 is corner 3.
        let four = self.uint(4);
        let is_three = self.binary(Op::Equal, index, three);
        let is_four = self.binary(Op::Equal, index, four);
        let second = self.push(Expression::Select { condition: is_four, accept: one, reject: other });
        let second = self.push(Expression::Select { condition: is_three, accept: two, reject: second });
        let corner = self.push(Expression::Select { condition: late, accept: second, reject: index });
        let right = self.binary(Op::And, corner, one);
        let down = self.binary(Op::ShiftRight, corner, one);
        let pair = Shape::vector(Scalar::Float, 2);
        let (right, down) = (self.convert(right, naga::Scalar::F32), self.convert(down, naga::Scalar::F32));
        let at = self.compose(pair, vec![right, down]);
        let numbers = Type::vector(Scalar::Float, 4);
        let numbers =
            self.load_spot(&Spot::Memory(Memory::driver(driver::POINT, numbers.clone())), &numbers)?;
        let part = |w: &mut Self, base, i| w.push(Expression::AccessIndex { base, index: i });
        let most = part(self, numbers, 2);
        let least = self.float(1.0);
        let point_size = self.math(naga::MathFunction::Clamp, &[point_size, least, most]);
        let half = self.float(0.5);
        let parts: Vec<_> = [(right, 0, false), (down, 1, true)]
            .into_iter()
            .map(|(side, i, flip)| {
                let from_middle = self.binary(Op::Subtract, side, half);
                let scale = part(self, numbers, i);
                let way = self.binary(Op::Multiply, from_middle, scale);
                let way = self.binary(Op::Multiply, way, point_size);
                let last = part(self, position, 3);
                let way = self.binary(Op::Multiply, way, last);
                let own = part(self, position, i);
                self.binary(if flip { Op::Subtract } else { Op::Add }, own, way)
            })
            .collect();
        let (z, last) = (part(self, position, 2), part(self, position, 3));
        let moved = self.compose(Shape::vector(Scalar::Float, 4), vec![parts[0], parts[1], z, last]);
        Ok((moved, at))
    }

    fn varying_outputs(&mut self, out: &mut Outputs) -> Lowered<()> {
        let shader = self.m.shader;
        let varyings = self.m.linked.varyings.clone();
        let count = varyings.iter().map(|s| s.location as usize + 1).max().unwrap_or(0);
        // The numbers of each location, and what is known about it.
        let mut parts: Vec<Vec<Option<H>>> = vec![vec![None; 4]; count];
        for (id, v) in shader.variables.iter().enumerate() {
            if v.storage != Storage::Out || v.known.is_some() {
                continue;
            }
            let Ok(Place::Slots(slots)) = self.m.place(id as u32) else { continue };
            let value = self.global_value(id as u32);
            self.spread_slots(&v.ty, value, &mut slots.iter(), &mut parts);
        }
        for (at, numbers) in parts.into_iter().enumerate() {
            let Some(slot) = varyings.iter().find(|s| s.location as usize == at) else { continue };
            let rows = width(&varyings, slot.location);
            let shape = Shape::vector(slot.scalar, rows);
            let mut all = Vec::new();
            for n in &numbers[..rows as usize] {
                all.push(match n {
                    Some(n) => *n,
                    None => self.constant(&Type::Value(shape.element()), &[0]),
                });
            }
            let value = self.compose(shape, all);
            self.add_output(out, &Type::Value(shape), value, location(slot, self.m.options.each_sample));
        }
        Ok(())
    }

    fn spread_slots(
        &mut self,
        ty: &Type,
        value: H,
        slots: &mut std::slice::Iter<'_, Slot>,
        parts: &mut [Vec<Option<H>>],
    ) {
        match ty {
            Type::Value(s) => {
                for c in 0..s.columns {
                    let Some(slot) = slots.next() else { return };
                    let column = if s.is_matrix() {
                        self.push(Expression::AccessIndex { base: value, index: c.into() })
                    } else {
                        value
                    };
                    for r in 0..s.rows {
                        let number = if s.rows == 1 {
                            column
                        } else {
                            self.push(Expression::AccessIndex { base: column, index: r.into() })
                        };
                        if let Some(to) = parts.get_mut(slot.location as usize) {
                            to[(slot.component + r) as usize & 3] = Some(number);
                        }
                    }
                }
            }
            Type::Array(of, len) => (0..len.unwrap_or(0)).for_each(|i| {
                let part = self.push(Expression::AccessIndex { base: value, index: i });
                self.spread_slots(of, part, slots, parts);
            }),
            Type::Struct(s) => s.members.iter().enumerate().for_each(|(i, m)| {
                let part = self.push(Expression::AccessIndex { base: value, index: i as u32 });
                self.spread_slots(&m.ty, part, slots, parts);
            }),
            _ => {}
        }
    }

    fn colors(&mut self, out: &mut Outputs) -> Lowered<()> {
        let shader = self.m.shader;
        for (id, v) in shader.variables.iter().enumerate() {
            if v.storage != Storage::Out || !v.used {
                continue;
            }
            match v.known {
                Some(Known::FragDepth) => {
                    let value = self.global_value(id as u32);
                    self.add_output(out, &Type::FLOAT, value, Binding::BuiltIn(BuiltIn::FragDepth));
                    continue;
                }
                Some(Known::SampleMask) => {
                    let value = self.global_value(id as u32);
                    let value = self.push(Expression::AccessIndex { base: value, index: 0 });
                    let value = self.convert(value, naga::Scalar::U32);
                    self.add_output(out, &Type::UINT, value, Binding::BuiltIn(BuiltIn::SampleMask));
                    continue;
                }
                None | Some(Known::FragColor | Known::FragData) => {}
                Some(_) => continue,
            }
            let Place::Location(first) = *self.m.place(id as u32)? else { continue };
            let value = self.global_value(id as u32);
            let (ty, count) = match &v.ty {
                Type::Array(of, len) => ((**of).clone(), len.unwrap_or(1)),
                ty => (ty.clone(), 0),
            };
            let shape = ty.shape().ok_or("a color must be a number or a vector")?;
            for i in 0..count.max(1) {
                let at = first + i;
                if at as usize >= limits::DRAW_BUFFERS || self.m.options.dropped >> at & 1 != 0 {
                    continue;
                }
                let value = if count == 0 {
                    value
                } else {
                    self.push(Expression::AccessIndex { base: value, index: i })
                };
                let mut value = self.wide_color(value, shape);
                if self.m.options.tinted >> at & 1 != 0 && shape.scalar == Scalar::Float {
                    value = self.tint(value)?;
                }
                let ty = Type::vector(shape.scalar, 4);
                self.add_output(out, &ty, value, plain_location(at));
            }
        }
        Ok(())
    }

    fn tint(&mut self, color: H) -> Lowered<H> {
        let four = Type::vector(Scalar::Float, 4);
        let zero = self.constant(&four, &[0; 4]);
        let one = self.constant(&four, &[1.0f32.to_bits(); 4]);
        let color = self.math(naga::MathFunction::Clamp, &[color, zero, one]);
        let by = self.load_spot(&Spot::Memory(Memory::driver(driver::TINT, four.clone())), &four)?;
        Ok(self.binary(Op::Multiply, color, by))
    }

    /// A color with four numbers. The systems below want as many as the format has.
    fn wide_color(&mut self, value: H, shape: Shape) -> H {
        if shape.rows == 4 {
            return value;
        }
        let zero = self.constant(&Type::Value(shape.element()), &[0]);
        let mut components = vec![value];
        components.extend((shape.rows..4).map(|_| zero));
        let ty = self.m.insert(TypeInner::Vector { size: size(4), scalar: scalar(shape.scalar) });
        self.push(Expression::Compose { ty, components })
    }
}

/// How many numbers a location has.
pub(super) fn width(all: &[Slot], location: u8) -> u8 {
    all.iter().filter(|s| s.location == location).map(|s| s.component + s.count).max().unwrap_or(4)
}

fn point_slot() -> Slot {
    Slot {
        location: POINT_LOCATION as u8,
        component: 0,
        count: 2,
        scalar: Scalar::Float,
        interpolation: Interpolation::Smooth,
        sampling: Sampling::Center,
    }
}
