//! What a program tells about itself: attributes, uniforms, blocks and outputs.

use super::program::Executable;
use super::{Context, ShaderOrProgram, fail};
use crate::api::{Gl, Stop};
use crate::gl;
use crate::glsl::Stage;
use crate::glsl::builtin::Variable as Known;
use crate::glsl::link::{Block, Stages, Uniform};
use crate::glsl::types::{Dim, Scalar, Shape, Type};

/// The number of OpenGL for a type.
pub fn type_name(ty: &Type) -> u32 {
    match ty {
        Type::Value(s) => value_name(*s),
        Type::AtomicCounter => gl::UNSIGNED_INT_ATOMIC_COUNTER,
        Type::Sampler(s) if s.external => gl::SAMPLER_EXTERNAL_OES,
        Type::Sampler(s) => {
            let list: &[(Dim, bool, bool, [u32; 4])] = &[
                (
                    Dim::D2,
                    false,
                    false,
                    [gl::SAMPLER_2D, gl::INT_SAMPLER_2D, gl::UNSIGNED_INT_SAMPLER_2D, gl::SAMPLER_2D_SHADOW],
                ),
                (
                    Dim::D2,
                    true,
                    false,
                    [
                        gl::SAMPLER_2D_ARRAY,
                        gl::INT_SAMPLER_2D_ARRAY,
                        gl::UNSIGNED_INT_SAMPLER_2D_ARRAY,
                        gl::SAMPLER_2D_ARRAY_SHADOW,
                    ],
                ),
                (Dim::D3, false, false, [gl::SAMPLER_3D, gl::INT_SAMPLER_3D, gl::UNSIGNED_INT_SAMPLER_3D, 0]),
                (
                    Dim::Cube,
                    false,
                    false,
                    [
                        gl::SAMPLER_CUBE,
                        gl::INT_SAMPLER_CUBE,
                        gl::UNSIGNED_INT_SAMPLER_CUBE,
                        gl::SAMPLER_CUBE_SHADOW,
                    ],
                ),
                (
                    Dim::Cube,
                    true,
                    false,
                    [
                        gl::SAMPLER_CUBE_MAP_ARRAY,
                        gl::INT_SAMPLER_CUBE_MAP_ARRAY,
                        gl::UNSIGNED_INT_SAMPLER_CUBE_MAP_ARRAY,
                        gl::SAMPLER_CUBE_MAP_ARRAY_SHADOW,
                    ],
                ),
                (
                    Dim::D2,
                    false,
                    true,
                    [
                        gl::SAMPLER_2D_MULTISAMPLE,
                        gl::INT_SAMPLER_2D_MULTISAMPLE,
                        gl::UNSIGNED_INT_SAMPLER_2D_MULTISAMPLE,
                        0,
                    ],
                ),
                (
                    Dim::D2,
                    true,
                    true,
                    [
                        gl::SAMPLER_2D_MULTISAMPLE_ARRAY,
                        gl::INT_SAMPLER_2D_MULTISAMPLE_ARRAY,
                        gl::UNSIGNED_INT_SAMPLER_2D_MULTISAMPLE_ARRAY,
                        0,
                    ],
                ),
                (
                    Dim::Buffer,
                    false,
                    false,
                    [gl::SAMPLER_BUFFER, gl::INT_SAMPLER_BUFFER, gl::UNSIGNED_INT_SAMPLER_BUFFER, 0],
                ),
            ];
            let found = list.iter().find(|l| (l.0, l.1, l.2) == (s.dim, s.array, s.multisample));
            found.map_or(0, |l| l.3[if s.shadow { 3 } else { s.scalar as usize }])
        }
        Type::Image(i) => {
            let names = match (i.dim, i.array) {
                (Dim::D2, false) => [gl::IMAGE_2D, gl::INT_IMAGE_2D, gl::UNSIGNED_INT_IMAGE_2D],
                (Dim::D2, true) => {
                    [gl::IMAGE_2D_ARRAY, gl::INT_IMAGE_2D_ARRAY, gl::UNSIGNED_INT_IMAGE_2D_ARRAY]
                }
                (Dim::D3, _) => [gl::IMAGE_3D, gl::INT_IMAGE_3D, gl::UNSIGNED_INT_IMAGE_3D],
                (Dim::Cube, false) => [gl::IMAGE_CUBE, gl::INT_IMAGE_CUBE, gl::UNSIGNED_INT_IMAGE_CUBE],
                (Dim::Cube, true) => [
                    gl::IMAGE_CUBE_MAP_ARRAY,
                    gl::INT_IMAGE_CUBE_MAP_ARRAY,
                    gl::UNSIGNED_INT_IMAGE_CUBE_MAP_ARRAY,
                ],
                (Dim::Buffer, _) => [gl::IMAGE_BUFFER, gl::INT_IMAGE_BUFFER, gl::UNSIGNED_INT_IMAGE_BUFFER],
            };
            names[(i.scalar as usize).min(2)]
        }
        _ => gl::NONE,
    }
}

fn value_name(s: Shape) -> u32 {
    let rows = u32::from(s.rows);
    match (s.columns, s.scalar) {
        (1, Scalar::Float) if rows == 1 => gl::FLOAT,
        (1, Scalar::Int) if rows == 1 => gl::INT,
        (1, Scalar::Uint) if rows == 1 => gl::UNSIGNED_INT,
        (1, Scalar::Bool) if rows == 1 => gl::BOOL,
        (1, Scalar::Float) => gl::FLOAT_VEC2 + rows - 2,
        (1, Scalar::Int) => gl::INT_VEC2 + rows - 2,
        (1, Scalar::Uint) => gl::UNSIGNED_INT_VEC2 + rows - 2,
        (1, Scalar::Bool) => gl::BOOL_VEC2 + rows - 2,
        (2, _) => [gl::FLOAT_MAT2, gl::FLOAT_MAT2x3, gl::FLOAT_MAT2x4][rows as usize - 2],
        (3, _) => [gl::FLOAT_MAT3x2, gl::FLOAT_MAT3, gl::FLOAT_MAT3x4][rows as usize - 2],
        _ => [gl::FLOAT_MAT4x2, gl::FLOAT_MAT4x3, gl::FLOAT_MAT4][rows as usize - 2],
    }
}

/// A thing in one of the lists of `glGetProgramResource...`.
enum Resource<'a> {
    Uniform(&'a Uniform, bool),
    Block(&'a Block, u32),
    /// Name, type, number of elements, location, and the stage that has it.
    Port {
        name: String,
        ty: Type,
        count: u32,
        location: Option<u32>,
        stage: Option<Stage>,
        patch: bool,
    },
    Counters {
        binding: u32,
        size: u32,
        members: Vec<u32>,
        stages: Stages,
    },
}

fn array_name(name: &str, is_array: bool) -> String {
    if is_array { format!("{name}[0]") } else { name.to_owned() }
}

/// Whether the name of a program means a uniform, also without the index at its end.
fn is_named(u: &Uniform, name: &str) -> bool {
    u.name == name || (u.is_array && u.plain_name() == name)
}

/// Splits `name[3]` into the name and the number.
fn split_index(name: &str) -> (&str, u32) {
    let split = name.strip_suffix(']').and_then(|n| n.rsplit_once('['));
    match split.and_then(|(n, i)| Some((n, i.parse().ok()?))) {
        // `a[01]` is no name.
        Some((n, i)) if format!("{n}[{i}]") == name => (n, i),
        _ => (name, 0),
    }
}

/// The location of a uniform, or -1.
pub fn uniform_location(e: &Executable, name: &str) -> i32 {
    let find = |plain: &str, index: u32| {
        let mut all = e.linked.active().iter().filter(|u| u.block.is_none());
        let u = all.find(|u| is_named(u, plain) || (u.is_array && u.name == format!("{plain}[0]")))?;
        let location = u.location?;
        (index < u.count && (index == 0 || u.is_array)).then_some((location + index) as i32)
    };
    if let Some(found) = find(name, 0) {
        return found;
    }
    let (plain, index) = split_index(name);
    if plain == name { -1 } else { find(plain, index).unwrap_or(-1) }
}

impl Context {
    pub(crate) fn uniform_location(&self, program: u32, name: &str) -> Gl<i32> {
        Ok(uniform_location(&*self.executable(program)?, name))
    }

    pub(crate) fn attribute_location(&self, program: u32, name: &str) -> Gl<i32> {
        let e = self.executable(program)?;
        let found = e.linked.attributes.iter().find(|a| a.name == name);
        Ok(found.and_then(|a| a.location).map_or(-1, |l| l as i32))
    }

    pub(crate) fn output_location(&self, program: u32, name: &str) -> Gl<i32> {
        let e = self.executable(program)?;
        let (plain, index) = split_index(name);
        let found = e.linked.outputs.iter().find(|o| o.name == plain && !o.name.starts_with("gl_"));
        Ok(found.filter(|o| index < o.ty.innermost().1).map_or(-1, |o| (o.location + index) as i32))
    }

    pub(crate) fn program_parameter(&self, name: u32, what: u32) -> Gl<Vec<i32>> {
        let v = self.version;
        let one = |v: i32| Ok(vec![v]);
        let count = |n: usize| Ok(vec![n as i32]);
        let length = |text: &str| if text.is_empty() { 0 } else { text.len() as i32 + 1 };
        let longest =
            |names: &mut dyn Iterator<Item = usize>| Ok(vec![names.max().map_or(0, |n| n as i32 + 1)]);
        let active = self.with_program(name, |p| Ok(p.active.clone().filter(|_| p.linked)))?;
        let own = self.with_program(name, |p| {
            Ok(match what {
                gl::DELETE_STATUS => Some(p.deleted.into()),
                gl::LINK_STATUS => Some(p.linked.into()),
                gl::COMPLETION_STATUS_KHR => Some(1),
                gl::VALIDATE_STATUS => Some(p.valid.into()),
                gl::INFO_LOG_LENGTH => Some(length(&p.log)),
                gl::ATTACHED_SHADERS => Some(p.shaders.len() as i32),
                gl::TRANSFORM_FEEDBACK_BUFFER_MODE if v >= 30 => {
                    let apart = !p.together && !p.wishes.captured.is_empty();
                    let mode = if apart { gl::SEPARATE_ATTRIBS } else { gl::INTERLEAVED_ATTRIBS };
                    Some(mode as i32)
                }
                gl::PROGRAM_BINARY_RETRIEVABLE_HINT if v >= 30 => Some(p.retrievable.into()),
                gl::PROGRAM_SEPARABLE if v >= 31 => Some(p.separable.into()),
                gl::PROGRAM_BINARY_LENGTH if v >= 30 => Some(0),
                _ => None,
            })
        })?;
        if let Some(value) = own {
            return one(value);
        }
        let linked = active.as_ref().map(|a| a.linked.clone()).unwrap_or_default();
        let shader = |stage| linked.shader(stage).cloned().ok_or(Stop::Error(gl::INVALID_OPERATION));
        match what {
            gl::ACTIVE_ATTRIBUTES => count(linked.attributes.len()),
            gl::ACTIVE_ATTRIBUTE_MAX_LENGTH => longest(&mut linked.attributes.iter().map(|a| a.name.len())),
            gl::ACTIVE_UNIFORMS => count(linked.active().len()),
            gl::ACTIVE_UNIFORM_MAX_LENGTH => longest(&mut linked.active().iter().map(|u| u.name.len())),
            gl::ACTIVE_UNIFORM_BLOCKS if v >= 30 => count(linked.blocks.len()),
            gl::ACTIVE_UNIFORM_BLOCK_MAX_NAME_LENGTH if v >= 30 => {
                longest(&mut linked.blocks.iter().map(|b| b.name.len()))
            }
            gl::TRANSFORM_FEEDBACK_VARYINGS if v >= 30 => count(linked.captured.len()),
            gl::TRANSFORM_FEEDBACK_VARYING_MAX_LENGTH if v >= 30 => {
                longest(&mut linked.captured.iter().map(|c| c.name.len()))
            }
            gl::ACTIVE_ATOMIC_COUNTER_BUFFERS if v >= 31 => count(usize::from(!linked.counters.is_empty())),
            gl::COMPUTE_WORK_GROUP_SIZE if v >= 31 => {
                Ok(shader(Stage::Compute)?.local_size.map(|s| s as i32).to_vec())
            }
            gl::GEOMETRY_LINKED_VERTICES_OUT_EXT if v >= 32 => {
                one(shader(Stage::Geometry)?.geometry.max_vertices.unwrap_or(0) as i32)
            }
            gl::GEOMETRY_SHADER_INVOCATIONS if v >= 32 => {
                one(shader(Stage::Geometry)?.geometry.invocations as i32)
            }
            gl::GEOMETRY_LINKED_INPUT_TYPE_EXT if v >= 32 => {
                use crate::glsl::tree::Primitive as P;
                one(match shader(Stage::Geometry)?.geometry.input {
                    Some(P::Points) => gl::POINTS,
                    Some(P::Lines) => gl::LINES,
                    Some(P::LinesAdjacency) => gl::LINES_ADJACENCY,
                    Some(P::TrianglesAdjacency) => gl::TRIANGLES_ADJACENCY,
                    _ => gl::TRIANGLES,
                } as i32)
            }
            gl::GEOMETRY_LINKED_OUTPUT_TYPE_EXT if v >= 32 => {
                use crate::glsl::tree::Primitive as P;
                one(match shader(Stage::Geometry)?.geometry.output {
                    Some(P::Points) => gl::POINTS,
                    Some(P::LineStrip) => gl::LINE_STRIP,
                    _ => gl::TRIANGLE_STRIP,
                } as i32)
            }
            gl::TESS_CONTROL_OUTPUT_VERTICES if v >= 32 => {
                one(shader(Stage::TessControl)?.tessellation.vertices.unwrap_or(0) as i32)
            }
            gl::TESS_GEN_MODE
            | gl::TESS_GEN_SPACING
            | gl::TESS_GEN_VERTEX_ORDER
            | gl::TESS_GEN_POINT_MODE
                if v >= 32 =>
            {
                use crate::glsl::tree::Primitive as P;
                let shader = shader(Stage::TessEvaluation)?;
                let t = &shader.tessellation;
                one(match what {
                    gl::TESS_GEN_MODE => match t.primitive {
                        Some(P::Quads) => gl::QUADS,
                        Some(P::Isolines) => gl::ISOLINES,
                        _ => gl::TRIANGLES,
                    },
                    gl::TESS_GEN_SPACING => {
                        [gl::EQUAL, gl::FRACTIONAL_EVEN, gl::FRACTIONAL_ODD][t.spacing.unwrap_or(0) as usize]
                    }
                    gl::TESS_GEN_VERTEX_ORDER => {
                        if t.clockwise == Some(true) {
                            gl::CW
                        } else {
                            gl::CCW
                        }
                    }
                    _ => t.point_mode.into(),
                } as i32)
            }
            _ => fail(gl::INVALID_ENUM),
        }
    }

    pub(crate) fn program_log(&self, name: u32) -> Gl<String> {
        self.with_program(name, |p| Ok(p.log.clone()))
    }

    pub(crate) fn attached_shaders(&self, name: u32) -> Gl<Vec<u32>> {
        self.with_program(name, |p| Ok(p.shaders.iter().map(|s| s.0).collect()))
    }

    /// Name, number of elements and type of an attribute.
    pub(crate) fn active_attribute(&self, program: u32, index: u32) -> Gl<(String, i32, u32)> {
        let active = self.with_program(program, |p| Ok(p.active.clone()))?;
        let found = active.as_ref().and_then(|e| e.linked.attributes.get(index as usize));
        let a = found.ok_or(Stop::Error(gl::INVALID_VALUE))?;
        Ok((a.name.clone(), 1, type_name(&a.ty)))
    }

    pub(crate) fn active_uniform(&self, program: u32, index: u32) -> Gl<(String, i32, u32)> {
        let active = self.with_program(program, |p| Ok(p.active.clone()))?;
        let found = active.as_ref().and_then(|e| e.linked.active().get(index as usize));
        let u = found.ok_or(Stop::Error(gl::INVALID_VALUE))?;
        Ok((u.name.clone(), u.count as i32, type_name(&u.ty)))
    }

    pub(crate) fn captured_output(&self, program: u32, index: u32) -> Gl<(String, i32, u32)> {
        let e = self.executable(program)?;
        let c = e.linked.captured.get(index as usize).ok_or(Stop::Error(gl::INVALID_VALUE))?;
        Ok((c.name.clone(), c.count as i32, type_name(&c.ty)))
    }

    /// `glGetUniformIndices`
    pub(crate) fn uniform_indices(&self, program: u32, names: &[String]) -> Gl<Vec<u32>> {
        let e = self.executable(program)?;
        let find = |name: &String| e.linked.active().iter().position(|u| is_named(u, name));
        Ok(names.iter().map(|n| find(n).map_or(gl::INVALID_INDEX, |i| i as u32)).collect())
    }

    /// `glGetActiveUniformsiv`
    pub(crate) fn uniform_numbers(&self, program: u32, indices: &[u32], what: u32) -> Gl<Vec<i32>> {
        let e = self.executable(program)?;
        let one = |i: &u32| {
            let u = e.linked.active().get(*i as usize).ok_or(Stop::Error(gl::INVALID_VALUE))?;
            let in_block = |v: u32| if u.block.is_some() { v as i32 } else { -1 };
            Ok(match what {
                gl::UNIFORM_TYPE => type_name(&u.ty) as i32,
                gl::UNIFORM_SIZE => u.count as i32,
                gl::UNIFORM_NAME_LENGTH => u.name.len() as i32 + 1,
                gl::UNIFORM_BLOCK_INDEX => u.block.map_or(-1, |b| b as i32),
                gl::UNIFORM_OFFSET => in_block(u.offset),
                gl::UNIFORM_ARRAY_STRIDE => in_block(u.array_stride),
                gl::UNIFORM_MATRIX_STRIDE => in_block(u.matrix_stride),
                gl::UNIFORM_IS_ROW_MAJOR => u.row_major.into(),
                _ => return fail(gl::INVALID_ENUM),
            })
        };
        indices.iter().map(one).collect()
    }

    pub(crate) fn block_index(&self, program: u32, name: &str) -> Gl<u32> {
        let e = self.executable(program)?;
        let first = format!("{name}[0]");
        let found = e.linked.blocks.iter().position(|b| b.name == name || b.name == first);
        Ok(found.map_or(gl::INVALID_INDEX, |i| i as u32))
    }

    pub(crate) fn block_numbers(&self, program: u32, index: u32, what: u32) -> Gl<Vec<i32>> {
        let e = self.executable(program)?;
        let b = e.linked.blocks.get(index as usize).ok_or(Stop::Error(gl::INVALID_VALUE))?;
        Ok(match what {
            gl::UNIFORM_BLOCK_BINDING => vec![e.values.lock().blocks[index as usize] as i32],
            gl::UNIFORM_BLOCK_DATA_SIZE => vec![b.size as i32],
            gl::UNIFORM_BLOCK_NAME_LENGTH => vec![b.name.len() as i32 + 1],
            gl::UNIFORM_BLOCK_ACTIVE_UNIFORMS => vec![b.members.len() as i32],
            gl::UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES => b.members.iter().map(|m| *m as i32).collect(),
            gl::UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER => vec![b.stages.has(Stage::Vertex).into()],
            gl::UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER => vec![b.stages.has(Stage::Fragment).into()],
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    pub(crate) fn block_name(&self, program: u32, index: u32) -> Gl<String> {
        let e = self.executable(program)?;
        e.linked.blocks.get(index as usize).map(|b| b.name.clone()).ok_or(Stop::Error(gl::INVALID_VALUE))
    }

    pub(crate) fn bind_block(&mut self, program: u32, index: u32, binding: u32) -> Gl<()> {
        let active = self.with_program(program, |p| Ok(p.active.clone()))?;
        let Some(e) = active else { return fail(gl::INVALID_VALUE) };
        if i64::from(binding) >= self.names.limit_of(gl::MAX_UNIFORM_BUFFER_BINDINGS) {
            return fail(gl::INVALID_VALUE);
        }
        let mut values = e.values.lock();
        let own = values.blocks.get_mut(index as usize).ok_or(Stop::Error(gl::INVALID_VALUE))?;
        *own = binding;
        Ok(())
    }

    fn resources<'a>(&self, e: &'a Executable, interface: u32) -> Gl<Vec<Resource<'a>>> {
        let l = &e.linked;
        let stages = |list: Option<&std::sync::Arc<crate::glsl::Shader>>| list.map(|s| s.stage);
        Ok(match interface {
            gl::UNIFORM => l.active().iter().map(|u| Resource::Uniform(u, false)).collect(),
            gl::BUFFER_VARIABLE => l.buffer_variables.iter().map(|u| Resource::Uniform(u, true)).collect(),
            gl::UNIFORM_BLOCK => {
                let values = e.values.lock();
                l.blocks.iter().zip(&values.blocks).map(|(b, i)| Resource::Block(b, *i)).collect()
            }
            gl::SHADER_STORAGE_BLOCK => {
                let values = e.values.lock();
                let own = l.storage.iter().zip(&values.storage).filter(|(b, _)| b.image.is_none());
                own.map(|(b, i)| Resource::Block(b, *i)).collect()
            }
            gl::PROGRAM_INPUT => {
                let first = l.shaders.first();
                let stage = stages(first);
                if stage == Some(Stage::Vertex) {
                    let port = |a: &crate::glsl::link::Attribute| Resource::Port {
                        name: a.name.clone(),
                        ty: a.ty.clone(),
                        count: 1,
                        location: a.location,
                        stage,
                        patch: false,
                    };
                    l.attributes.iter().map(port).collect()
                } else {
                    ports(first, crate::glsl::tree::Storage::In)
                }
            }
            gl::PROGRAM_OUTPUT => {
                let last = l.shaders.last();
                let stage = stages(last);
                if stage == Some(Stage::Fragment) {
                    let port = |o: &crate::glsl::link::Output| {
                        let (inner, count) = o.ty.innermost();
                        let is_array = o.ty.is_array();
                        Resource::Port {
                            name: array_name(&o.name, is_array),
                            ty: inner.clone(),
                            count,
                            location: (!o.name.starts_with("gl_")).then_some(o.location),
                            stage,
                            patch: false,
                        }
                    };
                    l.outputs.iter().map(port).collect()
                } else {
                    ports(last, crate::glsl::tree::Storage::Out)
                }
            }
            gl::TRANSFORM_FEEDBACK_VARYING => {
                let port = |c: &crate::glsl::link::Captured| Resource::Port {
                    name: c.name.clone(),
                    ty: c.ty.clone(),
                    count: c.count,
                    location: None,
                    stage: None,
                    patch: false,
                };
                l.captured.iter().map(port).collect()
            }
            gl::ATOMIC_COUNTER_BUFFER => {
                let mut bindings: Vec<u32> = l.counters.iter().map(|c| c.binding).collect();
                bindings.dedup();
                let one = |binding: u32| {
                    let own = l.counters.iter().filter(|c| c.binding == binding);
                    let size = own.clone().map(|c| c.offset + 4).max().unwrap_or(0);
                    let mut stages = Stages::default();
                    own.for_each(|c| stages.0 |= c.stages.0);
                    let is = |u: &Uniform| u.ty == Type::AtomicCounter;
                    let members =
                        l.active().iter().enumerate().filter(|(_, u)| is(u)).map(|(i, _)| i as u32).collect();
                    Resource::Counters { binding, size, members, stages }
                };
                bindings.into_iter().map(one).collect()
            }
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    pub(crate) fn interface_number(&self, program: u32, interface: u32, what: u32) -> Gl<i32> {
        let active = self.with_program(program, |p| Ok(p.active.clone()))?;
        let Some(e) = active else { return Ok(0) };
        let list = self.resources(&e, interface)?;
        let named = interface != gl::ATOMIC_COUNTER_BUFFER;
        let blocks =
            matches!(interface, gl::UNIFORM_BLOCK | gl::SHADER_STORAGE_BLOCK | gl::ATOMIC_COUNTER_BUFFER);
        Ok(match what {
            gl::ACTIVE_RESOURCES => list.len() as i32,
            gl::MAX_NAME_LENGTH if named => list.iter().map(|r| r.name().len() as i32 + 1).max().unwrap_or(0),
            gl::MAX_NUM_ACTIVE_VARIABLES if blocks => {
                list.iter().map(|r| r.members().len() as i32).max().unwrap_or(0)
            }
            gl::MAX_NAME_LENGTH | gl::MAX_NUM_ACTIVE_VARIABLES => return fail(gl::INVALID_OPERATION),
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    pub(crate) fn resource_index(&self, program: u32, interface: u32, name: &str) -> Gl<u32> {
        let active = self.with_program(program, |p| Ok(p.active.clone()))?;
        if interface == gl::ATOMIC_COUNTER_BUFFER {
            return fail(gl::INVALID_ENUM);
        }
        let Some(e) = active else { return Ok(gl::INVALID_INDEX) };
        let first = format!("{name}[0]");
        let list = self.resources(&e, interface)?;
        let found = list.iter().position(|r| r.name() == name || r.name() == first);
        Ok(found.map_or(gl::INVALID_INDEX, |i| i as u32))
    }

    pub(crate) fn resource_name(&self, program: u32, interface: u32, index: u32) -> Gl<String> {
        let e = self.executable(program)?;
        if interface == gl::ATOMIC_COUNTER_BUFFER {
            return fail(gl::INVALID_ENUM);
        }
        let list = self.resources(&e, interface)?;
        list.get(index as usize).map(|r| r.name().to_owned()).ok_or(Stop::Error(gl::INVALID_VALUE))
    }

    pub(crate) fn resource_location(&self, program: u32, interface: u32, name: &str) -> Gl<i32> {
        let e = self.executable(program)?;
        let first = e.linked.shaders.first().map(|s| s.stage);
        let last = e.linked.shaders.last().map(|s| s.stage);
        match interface {
            gl::UNIFORM => self.uniform_location(program, name),
            gl::PROGRAM_INPUT if first == Some(Stage::Vertex) => self.attribute_location(program, name),
            gl::PROGRAM_OUTPUT if last == Some(Stage::Fragment) => self.output_location(program, name),
            gl::PROGRAM_INPUT | gl::PROGRAM_OUTPUT => {
                let (plain, index) = split_index(name);
                let whole = format!("{plain}[0]");
                let list = self.resources(&e, interface)?;
                let found = list.iter().find_map(|r| match r {
                    Resource::Port { name: own, ty, count, location, .. }
                        if (own == name && index == 0) || (*own == whole && index < *count) =>
                    {
                        let columns = ty.shape().map_or(1, |s| u32::from(s.columns));
                        Some(location.map_or(-1, |l| (l + index * columns) as i32))
                    }
                    _ => None,
                });
                Ok(found.unwrap_or(-1))
            }
            _ => fail(gl::INVALID_ENUM),
        }
    }

    pub(crate) fn resource_numbers(
        &self,
        program: u32,
        interface: u32,
        index: u32,
        wanted: &[u32],
    ) -> Gl<Vec<i32>> {
        let e = self.executable(program)?;
        let list = self.resources(&e, interface)?;
        let r = list.get(index as usize).ok_or(Stop::Error(gl::INVALID_VALUE))?;
        let mut out = Vec::new();
        for what in wanted {
            r.numbers(*what, &mut out)?;
        }
        Ok(out)
    }

    pub(crate) fn is_program(&self, name: u32) -> bool {
        self.shared.programs.lock().get(name).is_some_and(|o| o.program().is_some())
    }

    pub(crate) fn is_shader(&self, name: u32) -> bool {
        self.shared.programs.lock().get(name).is_some_and(|o| matches!(*o, ShaderOrProgram::Shader(_)))
    }
}

/// Inputs or outputs of a stage whose other side is in another program.
fn ports<'a>(
    shader: Option<&std::sync::Arc<crate::glsl::Shader>>,
    storage: crate::glsl::tree::Storage,
) -> Vec<Resource<'a>> {
    let Some(shader) = shader else { return Vec::new() };
    let own = shader.variables.iter().filter(|v| v.storage == storage && (v.used || v.known.is_none()));
    let mut out = Vec::new();
    for v in own {
        let mut at = v.layout.location;
        let whole =
            matches!(v.known, Some(Known::TessLevelOuter | Known::TessLevelInner | Known::BoundingBox));
        let mut add = |name: String, ty: &Type, own: Option<u32>| {
            at = own.or(at);
            spread_port(name, ty, (shader.stage, whole || v.layout.patch), &mut at, &mut out);
        };
        match (&v.block, v.ty.innermost().0) {
            // The program knows the members by the name of the block, and not by that of the variable.
            (Some(block), Type::Struct(s)) => {
                let prefix = if v.name.is_empty() { String::new() } else { format!("{block}.") };
                s.members.iter().for_each(|m| add(format!("{prefix}{}", m.name), &m.ty, m.location));
            }
            // The blocks behind `gl_in` and `gl_out`.
            (None, Type::Struct(s)) if v.known.is_some() => {
                s.members.iter().for_each(|m| add(format!("{}.{}", s.name, m.name), &m.ty, None));
            }
            _ => add(v.name.to_string(), &v.ty, None),
        }
    }
    out
}

/// Adds an input or output with all its parts. `at` is the next location, if the shader says one.
fn spread_port(
    name: String,
    ty: &Type,
    from: (Stage, bool),
    at: &mut Option<u32>,
    out: &mut Vec<Resource<'_>>,
) {
    let (stage, patch) = from;
    match ty {
        Type::Struct(s) => {
            s.members.iter().for_each(|m| spread_port(format!("{name}.{}", m.name), &m.ty, from, at, out));
        }
        Type::Array(of, Some(len)) if matches!(**of, Type::Struct(_) | Type::Array(..)) => {
            (0..*len).for_each(|i| spread_port(format!("{name}[{i}]"), of, from, at, out));
        }
        _ => {
            let (inner, count) = ty.innermost();
            let columns = inner.shape().map_or(1, |s| s.columns.into());
            let port = Resource::Port {
                name: array_name(&name, ty.is_array()),
                ty: inner.clone(),
                count,
                location: *at,
                stage: Some(stage),
                patch,
            };
            *at = at.map(|at| at + columns * count.max(1));
            out.push(port);
        }
    }
}

impl Resource<'_> {
    fn name(&self) -> &str {
        match self {
            Self::Uniform(u, _) => &u.name,
            Self::Block(b, _) => &b.name,
            Self::Port { name, .. } => name,
            Self::Counters { .. } => "",
        }
    }

    fn members(&self) -> &[u32] {
        match self {
            Self::Block(b, _) => &b.members,
            Self::Counters { members, .. } => members,
            _ => &[],
        }
    }

    fn stages(&self) -> Stages {
        match self {
            Self::Uniform(u, _) => u.stages,
            Self::Block(b, _) => b.stages,
            Self::Port { stage, .. } => {
                let mut own = Stages::default();
                stage.iter().for_each(|s| own.add(*s));
                own
            }
            Self::Counters { stages, .. } => *stages,
        }
    }

    fn numbers(&self, what: u32, out: &mut Vec<i32>) -> Gl<()> {
        let stage = match what {
            gl::REFERENCED_BY_VERTEX_SHADER => Some(Stage::Vertex),
            gl::REFERENCED_BY_FRAGMENT_SHADER => Some(Stage::Fragment),
            gl::REFERENCED_BY_COMPUTE_SHADER => Some(Stage::Compute),
            gl::REFERENCED_BY_GEOMETRY_SHADER => Some(Stage::Geometry),
            gl::REFERENCED_BY_TESS_CONTROL_SHADER => Some(Stage::TessControl),
            gl::REFERENCED_BY_TESS_EVALUATION_SHADER => Some(Stage::TessEvaluation),
            _ => None,
        };
        if let Some(stage) = stage {
            out.push(self.stages().has(stage).into());
            return Ok(());
        }
        let signed = |v: Option<u32>| v.map_or(-1, |v| v as i32);
        out.push(match (self, what) {
            (Self::Uniform(..) | Self::Block(..) | Self::Port { .. }, gl::NAME_LENGTH) => {
                self.name().len() as i32 + 1
            }
            (Self::Uniform(u, _), gl::TYPE) => type_name(&u.ty) as i32,
            (Self::Uniform(u, _), gl::ARRAY_SIZE) => u.count as i32,
            (Self::Uniform(u, buffer), gl::OFFSET) => {
                if u.block.is_some() || *buffer || u.ty == Type::AtomicCounter { u.offset as i32 } else { -1 }
            }
            (Self::Uniform(u, _), gl::BLOCK_INDEX) => signed(u.block),
            (Self::Uniform(u, _), gl::ARRAY_STRIDE) => {
                if u.block.is_some() {
                    u.array_stride as i32
                } else {
                    -1
                }
            }
            (Self::Uniform(u, _), gl::MATRIX_STRIDE) => {
                if u.block.is_some() {
                    u.matrix_stride as i32
                } else {
                    -1
                }
            }
            (Self::Uniform(u, _), gl::IS_ROW_MAJOR) => u.row_major.into(),
            (Self::Uniform(u, false), gl::ATOMIC_COUNTER_BUFFER_INDEX) => {
                if u.ty == Type::AtomicCounter {
                    0
                } else {
                    -1
                }
            }
            (Self::Uniform(u, false), gl::LOCATION) => signed(u.location),
            (Self::Uniform(u, true), gl::TOP_LEVEL_ARRAY_SIZE) => u.outer.0 as i32,
            (Self::Uniform(u, true), gl::TOP_LEVEL_ARRAY_STRIDE) => u.outer.1 as i32,
            (Self::Block(_, binding), gl::BUFFER_BINDING) => *binding as i32,
            (Self::Block(b, _), gl::BUFFER_DATA_SIZE) => b.size as i32,
            (Self::Counters { binding, .. }, gl::BUFFER_BINDING) => *binding as i32,
            (Self::Counters { size, .. }, gl::BUFFER_DATA_SIZE) => *size as i32,
            (Self::Block(..) | Self::Counters { .. }, gl::NUM_ACTIVE_VARIABLES) => {
                self.members().len() as i32
            }
            (Self::Block(..) | Self::Counters { .. }, gl::ACTIVE_VARIABLES) => {
                out.extend(self.members().iter().map(|m| *m as i32));
                return Ok(());
            }
            (Self::Port { ty, .. }, gl::TYPE) => type_name(ty) as i32,
            (Self::Port { count, .. }, gl::ARRAY_SIZE) => *count as i32,
            (Self::Port { location, stage: Some(_), .. }, gl::LOCATION) => signed(*location),
            (Self::Port { stage: Some(_), patch, .. }, gl::IS_PER_PATCH) => (*patch).into(),
            _ => return fail(gl::INVALID_OPERATION),
        });
        Ok(())
    }
}
