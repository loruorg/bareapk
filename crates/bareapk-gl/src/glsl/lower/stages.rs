//! The memory between the stages of a program with tessellation or a geometry shader.
//!
//! No system below has these stages in the way of OpenGL, so the processor runs all shaders before the pixels, one stage
//! after the other. Each stage writes its vertices into a buffer that the next one reads.

use std::collections::HashMap;

use naga::{BinaryOperator as Op, BuiltIn, Expression, Statement};

use super::Lowered;
use super::entry::plain_location;
use super::function::{H, Writer};
use super::memory::{Memory, Spot};
use crate::glsl::Stage;
use crate::glsl::builtin::Variable as Known;
use crate::glsl::layout::Rules;
use crate::glsl::link::{Linked, for_one_corner, key, own};
use crate::glsl::tree::{Shader, Storage, VariableId};
use crate::glsl::types::{Scalar, Shape, Type};

/// The group of the buffers between the stages, and their bindings: what the stage reads, what it writes, and the patch.
pub const STAGES: u32 = 3;
pub const GIVEN: u32 = 0;
pub const MADE: u32 = 1;
pub const PATCH: u32 = 2;

/// The attribute of a vertex shader that says where its memory starts in the three buffers, behind all of the app.
pub const STARTS: u32 = 31;

/// Places in a vertex. The variables of the shader come behind them.
pub const POSITION: u32 = 0;
pub const POINT_SIZE: u32 = 16;
/// Only from geometry shaders: the number of the primitive, the layer, and the number of the strip.
pub const PRIMITIVE: u32 = 20;
pub const LAYER: u32 = 24;
pub const STRIP: u32 = 28;
const FIRST: u32 = 32;

/// Bytes in front of the vertices of a geometry shader. They start with the number of vertices.
pub const HEAD: u32 = 16;

/// Places in a patch: the levels of the four sides, and the two for the inside.
pub const OUTER: u32 = 0;
pub const INNER: u32 = 16;

const RULES: Rules = Rules::Std430;

/// How the outputs of a stage lie in memory.
#[derive(Clone, Debug, Default)]
pub struct Between {
    /// Bytes of a vertex, and of what all vertices of a patch share.
    pub vertex: u32,
    pub patch: u32,
    /// Outputs of the vertex and of the patch by the name that both stages know, with the variable that writes them.
    places: HashMap<(bool, String), (u32, VariableId)>,
}

/// The type of an output in the memory of one vertex.
fn stored(v: &crate::glsl::tree::Variable, stage: Stage) -> Type {
    if v.layout.patch { v.ty.clone() } else { for_one_corner(v, stage) }
}

impl Between {
    pub fn new(shader: &Shader) -> Self {
        let mut out = Self { vertex: FIRST, patch: FIRST, places: HashMap::new() };
        for (id, v) in own(shader, Storage::Out) {
            let extent = RULES.extent(&stored(v, shader.stage), false);
            let end = if v.layout.patch { &mut out.patch } else { &mut out.vertex };
            let at = end.next_multiple_of(extent.align.max(4));
            *end = at + extent.size;
            out.places.insert((v.layout.patch, key(v)), (at, id));
        }
        out.vertex = out.vertex.next_multiple_of(16);
        out.patch = out.patch.next_multiple_of(16);
        out
    }

    /// The place of an output, by the variable of the stage that writes it.
    pub fn output(&self, id: VariableId) -> Option<u32> {
        self.places.values().find(|p| p.1 == id).map(|p| p.0)
    }
}

/// The places of all numbers of a value, in the order in which the slots between two stages count them.
pub fn numbers(ty: &Type, at: u32, out: &mut Vec<u32>) {
    match ty {
        Type::Value(s) => {
            let stride = if s.is_matrix() { RULES.matrix_stride(*s, false) } else { 0 };
            for c in 0..u32::from(s.columns) {
                out.extend((0..u32::from(s.rows)).map(|r| at + c * stride + r * 4));
            }
        }
        Type::Array(of, len) => {
            let stride = RULES.array_stride(of, false);
            (0..len.unwrap_or(0)).for_each(|i| numbers(of, at + i * stride, out));
        }
        Type::Struct(s) => {
            let (offsets, _) = RULES.offsets(s, false);
            s.members.iter().zip(offsets).for_each(|(m, offset)| numbers(&m.ty, at + offset, out));
        }
        _ => {}
    }
}

/// Whether a program has stages between the vertices and the pixels.
pub fn has_middle(linked: &Linked) -> bool {
    linked
        .shaders
        .iter()
        .any(|s| matches!(s.stage, Stage::TessControl | Stage::TessEvaluation | Stage::Geometry))
}

/// What a shader that runs in this way knows about its neighbours.
pub(super) struct Staged {
    before: Option<Between>,
    after: Between,
}

impl Staged {
    pub fn new(linked: &Linked, shader: &Shader) -> Option<Self> {
        if !has_middle(linked) || matches!(shader.stage, Stage::Fragment | Stage::Compute) {
            return None;
        }
        let before = linked.shaders.iter().rfind(|s| s.stage < shader.stage).map(|s| Between::new(s));
        Some(Self { before, after: Between::new(shader) })
    }
}

/// Variables of our own, one for each run of the shader.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Own {
    /// Where the memory of this run starts in a buffer.
    Start(u32),
    /// Vertices that a geometry shader has made, and strips that it has ended.
    Vertices,
    Strips,
}

impl Writer<'_, '_> {
    fn own(&mut self, which: Own) -> H {
        let global = self.m.own_global(which);
        self.push(Expression::GlobalVariable(global))
    }

    fn own_value(&mut self, which: Own) -> H {
        let pointer = self.own(which);
        self.load(pointer)
    }

    /// The numbers that the driver gives to each run.
    pub fn staged_inputs(&mut self) {
        let three = Shape::vector(Scalar::Uint, 3);
        let starts = if self.m.shader.stage == Stage::Vertex {
            // A vertex shader has no groups.
            let ty = self.m.ty(&Type::Value(three));
            self.argument(ty, plain_location(STARTS))
        } else {
            self.builtin_argument(BuiltIn::WorkGroupId, three)
        };
        for i in [GIVEN, MADE, PATCH] {
            let start = self.push(Expression::AccessIndex { base: starts, index: i });
            let to = self.own(Own::Start(i));
            self.store(to, start);
        }
    }

    /// An input of these stages that is no variable of the stage before. None for one that is in memory.
    pub fn staged_input(&mut self, known: Known) -> Lowered<Option<H>> {
        let ids = |w: &mut Self, i: u32| {
            let all = w.builtin_argument(BuiltIn::LocalInvocationId, Shape::vector(Scalar::Uint, 3));
            let one = w.push(Expression::AccessIndex { base: all, index: i });
            Some(w.convert(one, naga::Scalar::I32))
        };
        Ok(match known {
            Known::InvocationId => ids(self, 0),
            Known::PrimitiveId => ids(self, 1),
            Known::PatchVerticesIn => ids(self, 2),
            Known::TessCoord => {
                let shape = Shape::vector(Scalar::Float, 3);
                let bits =
                    self.builtin_argument(BuiltIn::GlobalInvocationId, shape.with_scalar(Scalar::Uint));
                let ty = self.m.ty(&Type::Value(shape));
                Some(self.push(Expression::Bitcast { expr: bits, ty }))
            }
            Known::PerVertexIn | Known::TessLevelOuter | Known::TessLevelInner => None,
            other => return Err(format!("the input {other:?} is not written")),
        })
    }

    /// The memory of a variable that goes from one stage to the next. None for all others.
    pub fn staged(&mut self, id: VariableId) -> Option<Spot> {
        let shader = self.m.shader;
        let v = &shader.variables[id as usize];
        let staged = self.m.staged.as_ref()?;
        let geometry = shader.stage == Stage::Geometry;
        let (binding, offset, corner) = match (v.storage, v.known) {
            // A geometry shader keeps them until it gives the vertex away.
            (Storage::Out, _) if geometry => return None,
            (Storage::In, Some(Known::PerVertexIn)) => {
                (GIVEN, POSITION, Some(staged.before.as_ref()?.vertex))
            }
            (Storage::Out, Some(Known::PerVertexOut)) => (MADE, POSITION, Some(staged.after.vertex)),
            (Storage::Out, Some(Known::Position)) => (MADE, POSITION, None),
            (Storage::Out, Some(Known::PointSize)) => (MADE, POINT_SIZE, None),
            (_, Some(Known::TessLevelOuter)) => (PATCH, OUTER, None),
            (_, Some(Known::TessLevelInner)) => (PATCH, INNER, None),
            (_, Some(_)) => return None,
            (Storage::In, None) => {
                let before = staged.before.as_ref()?;
                let (at, _) = *before.places.get(&(v.layout.patch, key(v)))?;
                if v.layout.patch { (PATCH, at, None) } else { (GIVEN, at, Some(before.vertex)) }
            }
            (Storage::Out, None) => {
                let (at, _) = *staged.after.places.get(&(v.layout.patch, key(v)))?;
                let many = shader.stage == Stage::TessControl;
                if v.layout.patch {
                    (PATCH, at, None)
                } else {
                    (MADE, at, many.then_some(staged.after.vertex))
                }
            }
            _ => return None,
        };
        let start = self.own_value(Own::Start(binding));
        Some(Spot::Memory(Memory::between(binding, offset, corner, start, v.ty.clone())))
    }

    /// `EmitVertex`: writes all outputs behind the vertices that are there.
    pub fn emit_vertex(&mut self) -> Lowered<()> {
        let shader = self.m.shader;
        let Some(after) = self.m.staged.as_ref().map(|s| s.after.clone()) else {
            return Err("only a geometry shader can make vertices".into());
        };
        let most = shader.geometry.max_vertices.unwrap_or(0);
        let count = self.own_value(Own::Vertices);
        let most = self.uint(most);
        let condition = self.binary(Op::Less, count, most);
        let accept = self.inner(|w| {
            let start = w.own_value(Own::Start(MADE));
            let (stride, head) = (w.uint(after.vertex), w.uint(HEAD));
            let skip = w.binary(Op::Multiply, count, stride);
            let first = w.binary(Op::Add, start, head);
            let at = w.binary(Op::Add, first, skip);
            let all = shader.variables.iter().enumerate().filter(|(_, v)| v.storage == Storage::Out);
            for (id, v) in all {
                let place = match v.known {
                    Some(Known::Position) => Some(POSITION),
                    Some(Known::PointSize) => Some(POINT_SIZE),
                    Some(Known::PrimitiveId) => Some(PRIMITIVE),
                    Some(Known::Layer) => Some(LAYER),
                    Some(_) => None,
                    None => after.output(id as VariableId),
                };
                let Some(place) = place else { continue };
                let global = w.m.global(id as VariableId);
                let from = w.push(Expression::GlobalVariable(global));
                let value = w.load(from);
                let to = Memory::between(MADE, place, None, at, v.ty.clone());
                w.store_spot(&Spot::Memory(to), &v.ty, value)?;
            }
            let strip = w.own_value(Own::Strips);
            let to = Memory::between(MADE, STRIP, None, at, Type::UINT);
            w.store_spot(&Spot::Memory(to), &Type::UINT, strip)?;
            let one = w.uint(1);
            let more = w.binary(Op::Add, count, one);
            let counter = w.own(Own::Vertices);
            w.store(counter, more);
            let to = Memory::between(MADE, 0, None, start, Type::UINT);
            w.store_spot(&Spot::Memory(to), &Type::UINT, more)
        })?;
        let reject = self.inner(|_| Ok(()))?;
        self.statement(Statement::If { condition, accept, reject });
        Ok(())
    }

    /// `EndPrimitive`: the next vertex starts a new strip.
    pub fn end_primitive(&mut self) {
        let (strips, one) = (self.own_value(Own::Strips), self.uint(1));
        let more = self.binary(Op::Add, strips, one);
        let to = self.own(Own::Strips);
        self.store(to, more);
    }
}
