//! A vertex shader for vertices that are done already: it gives its attributes away as they are.

use naga::{
    Binding, BuiltIn, EntryPoint, Expression, Function, FunctionArgument, FunctionResult, Handle, Module,
    ShaderStage, Span, Statement, StructMember, Type as Ty, TypeInner,
};

use super::entry::{location, plain_location, width};
use super::module::shape_inner;
use crate::glsl::link::{Linked, Slot};
use crate::glsl::types::{Scalar, Shape};

/// The attribute with the place on the screen, behind all others. The others have the locations of their varyings.
pub const PLACE: u32 = 15;

/// The first slot of each location that goes to the fragment shader.
pub fn passed(linked: &Linked) -> Vec<Slot> {
    let mut out: Vec<Slot> = Vec::new();
    for s in &linked.varyings {
        if out.iter().all(|o| o.location != s.location) {
            out.push(*s);
        }
    }
    out.sort_by_key(|s| s.location);
    out
}

pub fn build(linked: &Linked, each_sample: bool) -> Module {
    let (mut module, mut function) = (Module::default(), Function::default());
    let mut members = Vec::new();
    let mut at = 0;
    let place = (Binding::BuiltIn(BuiltIn::Position { invariant: false }), PLACE);
    let four = Shape::vector(Scalar::Float, 4);
    let slots = passed(linked);
    let rest = slots.iter().map(|s| {
        let shape = Shape::vector(s.scalar, width(&linked.varyings, s.location));
        (shape, (location(s, each_sample), u32::from(s.location)))
    });
    let mut components: Vec<Handle<Expression>> = Vec::new();
    for (shape, (output, input)) in [(four, place)].into_iter().chain(rest) {
        let ty = module.types.insert(Ty { name: None, inner: shape_inner(shape) }, Span::UNDEFINED);
        members.push(StructMember { name: None, ty, binding: Some(output), offset: at });
        // Every member has room for four numbers.
        at += 16;
        let index = function.arguments.len() as u32;
        function.arguments.push(FunctionArgument { name: None, ty, binding: Some(plain_location(input)) });
        components.push(function.expressions.append(Expression::FunctionArgument(index), Span::UNDEFINED));
    }
    let inner = TypeInner::Struct { members, span: at };
    let ty = module.types.insert(Ty { name: None, inner }, Span::UNDEFINED);
    function.result = Some(FunctionResult { ty, binding: None });
    let before = function.expressions.len();
    let value = function.expressions.append(Expression::Compose { ty, components }, Span::UNDEFINED);
    function.body.push(Statement::Emit(function.expressions.range_from(before)), Span::UNDEFINED);
    function.body.push(Statement::Return { value: Some(value) }, Span::UNDEFINED);
    module.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Vertex,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        function,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });
    module
}
