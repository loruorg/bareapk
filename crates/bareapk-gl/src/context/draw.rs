//! `glDrawArrays` and its relatives.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use super::buffer::{BufferObject, indexed};
use super::compute::Counted;
use super::program::Executable;
use super::stand_in::StandIn;
use super::{Context, convert, fail, positive};
use crate::api::{Args, Gl, Stop};
use crate::device::{
    self, Attribute, Capture, Draw, Element, IndexKind, Indices, Number, Range, Rect, Resources, Sampled,
    Source, Stored, Topology, Vertices,
};
use crate::gl;
use crate::glsl::Stage;
use crate::glsl::builtin::Variable as Known;
use crate::glsl::link::Linked;
use crate::glsl::tree::Primitive;
use crate::glsl::types::Type;

/// Which vertices a call draws.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    pub mode: u32,
    pub first: i32,
    pub count: i32,
    /// The type of the indices, and the argument with their address.
    pub indices: Option<(u32, usize)>,
    /// Added to each index.
    pub base: i32,
    pub instances: i32,
}

/// Lists that a draw refers to.
pub(crate) struct Lists {
    pub blocks: Vec<Range>,
    pub storage: Vec<Range>,
    pub counters: Vec<Range>,
    pub samplers: Vec<Sampled>,
    pub images: Vec<Stored>,
    /// Images that are buffers during the draw.
    pub counted: Vec<Counted>,
    /// Images with another format than their texture.
    pub stand_ins: Vec<StandIn>,
}

/// Where an attribute comes from, before the memory is read.
enum Origin {
    Constant([u32; 4]),
    Buffer(Arc<device::Buffer>, u64),
    /// An address, and the bytes behind it.
    Client(u64, usize),
}

struct Wanted {
    location: usize,
    origin: Origin,
    element: Element,
    stride: u32,
    divisor: u32,
}

impl Context {
    pub(crate) fn lists(&self, e: &Executable) -> Lists {
        let values = e.values.lock();
        let ranges = |bindings: &[u32], list: &[super::buffer::Indexed]| -> Vec<Range> {
            bindings.iter().map(|b| indexed(list, *b as usize).range()).collect()
        };
        let image = |unit: &u32| {
            let Some(unit) = self.textures.images.get(*unit as usize) else {
                return Stored { texture: None, level: 0, layer: None, texels: 0 };
            };
            let object = unit.texture.object.as_ref();
            let texture = object.and_then(|t| self.prepare_stored(t));
            let texels = object.map_or(0, |t| t.content.lock().buffer.as_ref().map_or(0, |b| b.texels()));
            Stored { texture, level: unit.level, layer: (!unit.layered).then_some(unit.layer), texels }
        };
        let images: Vec<Stored> = values.images.iter().map(image).collect();
        let mut counted = Vec::new();
        let blocks = e.linked.storage.iter().zip(&values.storage);
        let storage = blocks
            .map(|(block, binding)| match block.image {
                Some(i) => Counted::take(&images[i as usize], &mut counted),
                None => indexed(&self.buffers.storages, *binding as usize).range(),
            })
            .collect();
        let mut stand_ins = Vec::new();
        let slots = e.linked.images.iter().zip(&values.images);
        let images = slots.zip(images).map(|((slot, unit), image)| {
            if slot.block.is_some() {
                return image;
            }
            let bound = self.textures.images.get(*unit as usize).map_or(0, |u| u.format);
            let format = if slot.format == 0 { bound } else { slot.format };
            self.with_format(image, format, !slot.readonly, &mut stand_ins)
        });
        let images = images.collect();
        let samplers = e.linked.samplers.iter().zip(&values.units);
        Lists {
            blocks: ranges(&values.blocks, &self.buffers.uniforms),
            storage,
            counters: if e.linked.counters.is_empty() {
                Vec::new()
            } else {
                vec![indexed(&self.buffers.counters, 0).range()]
            },
            samplers: samplers.map(|(s, unit)| self.sampled(s.ty, *unit as usize)).collect(),
            images,
            counted,
            stand_ins,
        }
    }

    pub(crate) fn draw(&mut self, a: &Args<'_>, call: Call) -> Gl<()> {
        let topology = convert::topology(call.mode, self.state.patch_vertices as u8)?;
        let later = matches!(
            topology,
            Topology::Patches(_)
                | Topology::LinesAdjacency
                | Topology::LineStripAdjacency
                | Topology::TrianglesAdjacency
                | Topology::TriangleStripAdjacency
        );
        if later && self.version < 32 {
            return fail(gl::INVALID_ENUM);
        }
        let first = positive(call.first)?;
        let count = positive(call.count)?;
        let instances = positive(call.instances)?;
        let kind = match call.indices.map(|i| i.0) {
            None => None,
            Some(gl::UNSIGNED_BYTE) => Some(IndexKind::U8),
            Some(gl::UNSIGNED_SHORT) => Some(IndexKind::U16),
            Some(gl::UNSIGNED_INT) => Some(IndexKind::U32),
            Some(_) => return fail(gl::INVALID_ENUM),
        };
        let target = self.draw_target()?;
        let executable = if self.es1.is_some() {
            Some(self.fixed_executable(topology)?)
        } else {
            self.current_executable()?
        };
        // Without a program the result has no meaning, and it is no error.
        let Some(executable) = executable else { return Ok(()) };
        let Some(program) = executable.program.clone() else { return fail(gl::INVALID_OPERATION) };
        if program.linked().shader(Stage::Compute).is_some() {
            return fail(gl::INVALID_OPERATION);
        }
        let made = made_by(program.linked(), topology)?;
        let advanced = self.advanced_equation(&target, program.linked())?;
        self.feedback.check_draw(made.unwrap_or(topology), kind.is_some(), self.version)?;
        let elements = self.elements();
        let index_bytes = match (kind, &elements) {
            (Some(kind), None) => {
                Some(a.bytes(call.indices.map_or(0, |i| i.1), count as usize * kind.bytes())?)
            }
            _ => None,
        };
        let index_offset = call.indices.map_or(0, |i| a.address(i.1));
        if let Some(b) = &elements
            && kind.is_some()
        {
            if b.info.lock().mapped.is_some() {
                return fail(gl::INVALID_OPERATION);
            }
            self.bring_back(&b.data);
        }
        if count == 0 || instances == 0 {
            return Ok(());
        }
        let vertices = match kind {
            None => Vertices::Plain { first, count },
            Some(kind) => {
                let indices = match (&elements, index_bytes) {
                    (Some(b), _) => Indices::Buffer(&b.data, index_offset),
                    (None, bytes) => Indices::Memory(bytes.unwrap_or_default()),
                };
                Vertices::Indexed { indices, kind, count, base: call.base }
            }
        };
        let restart = self.state.primitive_restart && kind.is_some();
        let wanted = self.wanted_attributes(&executable)?;
        let Some(attributes) = self.read_attributes(a, &wanted, &vertices, restart, instances)? else {
            // Some vertices lie behind the end of a buffer.
            return Ok(());
        };
        let mut lists = self.lists(&executable);
        let area = self.drawn_area(&target);
        let last_colors = self.give_last_colors(&executable, &target, area, &mut lists.samplers)?;
        let (uniforms, uniforms_number) = {
            let values = executable.values.lock();
            (values.bytes.clone(), values.number)
        };
        let capture_buffers = self.feedback.ranges(&executable);
        let written = self.feedback.written();
        let capture = capture_buffers.as_ref().map(|buffers| Capture {
            buffers,
            together: executable.together,
            written,
        });
        let counter = self.running_counter();
        let s = &self.state;
        let (own_target, own_raster);
        let (to, raster) = if advanced.is_some() {
            let made = self.shared.advanced.begin(&*self.device, &target, area);
            own_target = made.map_err(|_| Stop::Error(gl::OUT_OF_MEMORY))?;
            let mut raster = s.raster.clone();
            (raster.blend[0], raster.color_mask[0]) = (None, 15);
            own_raster = raster;
            (&own_target, &own_raster)
        } else {
            (&*target, &s.raster)
        };
        let captures = capture.is_some();
        let made_count = AtomicU64::new(0);
        let draw = Draw {
            target: to,
            resources: Resources {
                program: &program,
                uniforms: &uniforms,
                uniforms_number,
                blocks: &lists.blocks,
                storage: &lists.storage,
                counters: &lists.counters,
                samplers: &lists.samplers,
                images: &lists.images,
            },
            attributes: &attributes,
            topology,
            vertices,
            restart,
            instances,
            raster,
            viewport: near(s.viewport),
            depth_range: s.depth_range,
            scissor: area,
            blend_color: s.blend_color,
            stencil_reference: s.stencil_reference.map(|v| v as u8),
            line_width: s.line_width,
            layer: None,
            capture,
            made: made.map(|_| &made_count),
            counter: counter.as_ref(),
        };
        let done = match layers_of(&target, program.linked()).filter(|_| advanced.is_none()) {
            Some(layers) => draw_layers(&*self.device, &draw, layers),
            None => self.device.draw(&draw),
        };
        self.give_images_back(&executable, &lists);
        self.take_last_colors(last_colors);
        let s = &self.state;
        if let Some(equation) = advanced {
            let mask = s.raster.color_mask[0];
            self.shared.advanced.finish(&*self.device, &target, equation.into(), mask, area);
        }
        let primitives = match made {
            Some(_) => made_count.into_inner(),
            None => primitives(topology, count) * u64::from(instances),
        };
        if captures {
            self.feedback.add(primitives, corners(made.unwrap_or(topology)));
            self.queries.add_written(primitives);
        }
        self.queries.add_generated(primitives);
        if let Err(text) = done {
            self.tell(format!("a draw failed: {text}"));
        }
        Ok(())
    }

    /// The equation of a draw that needs a step of its own. The fragment shader must name it, and there is one color.
    fn advanced_equation(&self, target: &device::Target, linked: &Linked) -> Gl<Option<u8>> {
        let s = &self.state;
        let drawn = (0..target.colors.len().min(s.advanced.len())).filter(|i| target.colors[*i].is_some());
        let mut on = drawn.filter(|i| s.raster.blend[*i].is_some());
        let Some(own) = on.find_map(|i| s.advanced[i]) else { return Ok(None) };
        let colors = target.colors.iter().flatten().count();
        let named = linked.shader(Stage::Fragment).is_some_and(|f| f.blends >> own & 1 != 0);
        if colors > 1 || !named {
            return fail(gl::INVALID_OPERATION);
        }
        Ok((target.colors.first().is_some_and(Option::is_some) && !s.raster.discard).then_some(own))
    }

    /// Finds out where each attribute of a program comes from.
    fn wanted_attributes(&mut self, e: &Executable) -> Gl<Vec<Wanted>> {
        let mut out = Vec::new();
        let constants = self.vertices.constants;
        let bound = self.vertices.bound;
        let array = self.vertices.current();
        for a in &e.linked.attributes {
            let (Some(first), Type::Value(shape)) = (a.location, &a.ty) else { continue };
            for i in 0..usize::from(shape.columns) {
                let location = first as usize + i;
                let own = &array.attributes[location];
                let binding = &array.bindings[own.binding];
                let origin = if !own.enabled {
                    let c = constants[location];
                    let element = Element {
                        number: Number::F32,
                        count: 4,
                        normalized: false,
                        integer: c.scalar != crate::glsl::types::Scalar::Float,
                    };
                    let origin = Origin::Constant(c.bits);
                    out.push(Wanted { location, origin, element, stride: 0, divisor: 0 });
                    continue;
                } else if let Some(b) = &binding.buffer.object {
                    if b.info.lock().mapped.is_some() {
                        return fail(gl::INVALID_OPERATION);
                    }
                    Origin::Buffer(b.data.clone(), binding.offset + u64::from(own.relative_offset))
                } else if bound != 0 {
                    return fail(gl::INVALID_OPERATION);
                } else {
                    Origin::Client(own.pointer, own.room)
                };
                out.push(Wanted {
                    location,
                    origin,
                    element: own.element,
                    stride: binding.stride,
                    divisor: binding.divisor,
                });
            }
        }
        Ok(out)
    }

    /// Reads the memory of the app, and checks that all vertices are there. None when some are not.
    fn read_attributes<'w>(
        &self,
        a: &Args<'w>,
        wanted: &'w [Wanted],
        vertices: &Vertices<'_>,
        restart: bool,
        instances: u32,
    ) -> Gl<Option<Vec<Option<Attribute<'w>>>>> {
        let clients = wanted.iter().any(|w| matches!(w.origin, Origin::Client(..)));
        // The lowest and the highest vertex. Indices are read only when somebody needs them.
        let (lowest, highest) = match vertices {
            Vertices::Plain { first, count } => (*first, first.saturating_add(count - 1)),
            Vertices::Indexed { kind, base, .. } if clients => {
                let skip = restart.then(|| kind.restart());
                let list = vertices.list();
                let used = list.iter().copied().filter(|i| Some(*i) != skip);
                let (low, high) = used.fold((u32::MAX, 0), |(l, h), i| (l.min(i), h.max(i)));
                if low > high {
                    return Ok(None);
                }
                (low.saturating_add_signed(*base), high.saturating_add_signed(*base))
            }
            Vertices::Indexed { .. } => (0, 0),
        };
        let plain = matches!(vertices, Vertices::Plain { .. });
        let mut out: Vec<Option<Attribute<'w>>> = vec![None; crate::limits::VERTEX_ATTRIBS];
        for w in wanted {
            let size = w.element.number.bytes(w.element.count.into()) as usize;
            let stride = w.stride as usize;
            let source = match &w.origin {
                Origin::Constant(bits) => Source::Constant(*bits),
                Origin::Buffer(buffer, offset) => {
                    self.bring_back(buffer);
                    let last = (instances - 1).checked_div(w.divisor).unwrap_or(highest) as u64;
                    let end = offset + last * stride as u64 + size as u64;
                    if (plain || w.divisor > 0) && end > buffer.read().len() as u64 {
                        return Ok(None);
                    }
                    Source::Buffer(buffer, *offset)
                }
                Origin::Client(at, room) => {
                    let (low, high) =
                        (instances - 1).checked_div(w.divisor).map_or((lowest, highest), |last| (0, last));
                    let start = low as usize * stride;
                    let len = (high - low) as usize * stride + size;
                    let fault = Stop::Fault { argument: usize::MAX, needed: start + len };
                    if *at == 0 || start + len > *room {
                        return Err(fault);
                    }
                    let bytes = a.memory().read(at + start as u64, len).ok_or(fault)?;
                    Source::Memory(bytes, low)
                }
            };
            let (element, stride, divisor) = (w.element, w.stride, w.divisor);
            out[w.location] = Some(Attribute { source, element, stride, divisor });
        }
        Ok(Some(out))
    }

    /// `glDrawArraysIndirect` and `glDrawElementsIndirect`: the numbers are in a buffer.
    pub(crate) fn draw_indirect(
        &mut self,
        a: &Args<'_>,
        mode: u32,
        indices: Option<u32>,
        at: usize,
    ) -> Gl<()> {
        convert::topology(mode, 3)?;
        let offset = a.address(at);
        if self.vertices.bound == 0 {
            return fail(gl::INVALID_OPERATION);
        }
        let Some(buffer) = self.buffers.draw.object.clone() else { return fail(gl::INVALID_OPERATION) };
        if offset % 4 != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let words = self.command(&buffer, offset, if indices.is_some() { 5 } else { 4 })?;
        let Some(ty) = indices else {
            let call = Call {
                mode,
                first: words[2] as i32,
                count: words[0] as i32,
                indices: None,
                base: 0,
                instances: words[1] as i32,
            };
            return self.draw(a, call);
        };
        let kind = match ty {
            gl::UNSIGNED_BYTE => IndexKind::U8,
            gl::UNSIGNED_SHORT => IndexKind::U16,
            gl::UNSIGNED_INT => IndexKind::U32,
            _ => return fail(gl::INVALID_ENUM),
        };
        if self.elements().is_none() {
            return fail(gl::INVALID_OPERATION);
        }
        let start = [u64::from(words[2]) * kind.bytes() as u64];
        let own = Args::new(&start, &[], a.memory());
        let call = Call {
            mode,
            first: 0,
            count: words[0] as i32,
            indices: Some((ty, 0)),
            base: words[3] as i32,
            instances: words[1] as i32,
        };
        self.draw(&own, call)
    }

    /// Reads numbers for an indirect call.
    pub(super) fn command(&self, buffer: &BufferObject, offset: u64, count: usize) -> Gl<Vec<u32>> {
        if buffer.info.lock().mapped.is_some() {
            return fail(gl::INVALID_OPERATION);
        }
        self.bring_back(&buffer.data);
        let own = buffer.data.read();
        let start = offset as usize;
        let bytes = start.checked_add(count * 4).and_then(|end| own.bytes().get(start..end));
        let bytes = bytes.ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        Ok(bytes.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect())
    }
}

/// The viewport at a place that every card knows. Outside of these numbers, no target has a pixel.
fn near(view: Rect) -> Rect {
    const MOST: i32 = 2 * crate::limits::MOST_TEXTURE_SIZE as i32;
    let place = |at: i32, size: i32| at.clamp(-MOST, MOST - 1 - size);
    Rect { x: place(view.x, view.width), y: place(view.y, view.height), ..view }
}

/// The number of layers when a geometry shader chooses one for each primitive.
fn layers_of(target: &device::Target, linked: &Linked) -> Option<u32> {
    let chooses = linked.shader(Stage::Geometry)?.variables.iter().any(|v| v.known == Some(Known::Layer));
    Some(target.layers()).filter(|layers| *layers > 1 && chooses)
}

/// Draws once for each layer.
fn draw_layers(device: &dyn device::Device, draw: &Draw<'_>, layers: u32) -> Result<(), String> {
    let mut made = draw.made;
    if draw.capture.is_some() {
        // The buffers get the primitives of all layers, once.
        let raster = device::Raster { discard: true, ..draw.raster.clone() };
        device.draw(&Draw { raster: &raster, counter: None, ..draw.clone() })?;
        made = None;
    }
    (0..layers).try_for_each(|layer| {
        let target = draw.target.layer(layer);
        device.draw(&Draw { target: &target, layer: Some(layer), capture: None, made, ..draw.clone() })
    })
}

/// The kind of primitives that the last stage in front of the pixels makes. None when that is the vertex shader, and an error
/// when a draw of this kind does not fit the program.
fn made_by(linked: &Linked, topology: Topology) -> Gl<Option<Topology>> {
    let patches = matches!(topology, Topology::Patches(_));
    let tessellation = linked.shader(Stage::TessEvaluation).map(|s| &s.tessellation);
    if patches != tessellation.is_some() {
        return fail(gl::INVALID_OPERATION);
    }
    let cut = tessellation.map(|t| match t.primitive {
        _ if t.point_mode => Topology::Points,
        Some(Primitive::Isolines) => Topology::Lines,
        _ => Topology::Triangles,
    });
    let Some(geometry) = linked.shader(Stage::Geometry).map(|s| &s.geometry) else { return Ok(cut) };
    let given = match cut.unwrap_or(topology) {
        Topology::Points => Primitive::Points,
        Topology::Lines | Topology::LineLoop | Topology::LineStrip => Primitive::Lines,
        Topology::LinesAdjacency | Topology::LineStripAdjacency => Primitive::LinesAdjacency,
        Topology::TrianglesAdjacency | Topology::TriangleStripAdjacency => Primitive::TrianglesAdjacency,
        _ => Primitive::Triangles,
    };
    if geometry.input != Some(given) {
        return fail(gl::INVALID_OPERATION);
    }
    Ok(Some(match geometry.output {
        Some(Primitive::Points) => Topology::Points,
        Some(Primitive::LineStrip) => Topology::Lines,
        _ => Topology::Triangles,
    }))
}

/// How many vertices a primitive has when it stands alone.
pub fn corners(t: Topology) -> u32 {
    match t {
        Topology::Points => 1,
        Topology::Lines | Topology::LineLoop | Topology::LineStrip => 2,
        Topology::Triangles | Topology::TriangleStrip | Topology::TriangleFan => 3,
        Topology::LinesAdjacency | Topology::LineStripAdjacency => 4,
        Topology::TrianglesAdjacency | Topology::TriangleStripAdjacency => 6,
        Topology::Patches(n) => n.into(),
    }
}

/// How many primitives a number of vertices makes.
pub fn primitives(t: Topology, count: u32) -> u64 {
    let count = u64::from(count);
    match t {
        Topology::Points => count,
        Topology::Lines => count / 2,
        Topology::LineLoop if count > 1 => count,
        Topology::LineLoop => 0,
        Topology::LineStrip => count.saturating_sub(1),
        Topology::Triangles => count / 3,
        Topology::TriangleStrip | Topology::TriangleFan => count.saturating_sub(2),
        Topology::LinesAdjacency => count / 4,
        Topology::LineStripAdjacency => count.saturating_sub(3),
        Topology::TrianglesAdjacency => count / 6,
        Topology::TriangleStripAdjacency => (count.saturating_sub(4)) / 2,
        Topology::Patches(n) => count / u64::from(n.max(1)),
    }
}
