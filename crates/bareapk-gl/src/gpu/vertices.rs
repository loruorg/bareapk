//! Vertices and their order, in the forms that the card takes.

use std::sync::Arc;

use super::Gpu;
use super::formats;
use super::program::{Input, InputBuffer};
use super::work::{Place, Work};
use crate::device::vertices::{alone, read};
use crate::device::{Attribute, IndexKind, Indices, Number, Source, Topology, Vertices};
use crate::glsl::Stage;
use crate::glsl::link::Linked;
use crate::glsl::types::{Scalar, Type};

/// Which vertices a draw has, for the card.
pub enum Order {
    Plain {
        first: u32,
        count: u32,
    },
    /// Points, each with the number that it has for the shader.
    Numbers(Vec<u32>),
    Indexed {
        place: Place,
        wide: bool,
        count: u32,
        base: i32,
    },
}

/// The buffers with attributes of a draw.
#[derive(Default)]
pub struct Buffers {
    pub layout: Vec<InputBuffer>,
    pub places: Vec<Place>,
    /// Attributes that are whole numbers in memory and floats in the shader.
    pub scaled: Vec<(u32, bool)>,
    /// The vertices are done, and the vertex shader of the app has run already.
    pub passed: bool,
}

/// Attributes that lie in few buffers together: a location, its format, and four words for each element.
#[derive(Default)]
struct Shared {
    /// The same for all vertices of a draw.
    constant: Vec<(u32, wgpu::VertexFormat, Vec<u32>)>,
    of_vertex: Vec<(u32, wgpu::VertexFormat, Vec<u32>)>,
    of_instance: Vec<(u32, wgpu::VertexFormat, Vec<u32>)>,
}

/// The kind of primitives that [`alone`] makes.
pub fn alone_topology(t: Topology) -> wgpu::PrimitiveTopology {
    match t {
        Topology::Points => wgpu::PrimitiveTopology::PointList,
        _ if t.corners() == 2 => wgpu::PrimitiveTopology::LineList,
        _ => wgpu::PrimitiveTopology::TriangleList,
    }
}

pub fn wide_format(scalar: Scalar) -> wgpu::VertexFormat {
    match scalar {
        Scalar::Int => wgpu::VertexFormat::Sint32x4,
        Scalar::Uint => wgpu::VertexFormat::Uint32x4,
        _ => wgpu::VertexFormat::Float32x4,
    }
}

/// The type that the shader has for each location.
fn scalars(linked: &Linked) -> [Option<Scalar>; 16] {
    let mut out = [None; 16];
    for a in &linked.attributes {
        let (Some(first), Type::Value(shape)) = (a.location, &a.ty) else { continue };
        for i in 0..usize::from(shape.columns) {
            if let Some(own) = out.get_mut(first as usize + i) {
                *own = Some(shape.scalar);
            }
        }
    }
    out
}

/// Which vertices the attributes must cover, and how the draw moves them.
pub struct Span {
    /// The vertex that the first element of each buffer is for.
    pub shift: u32,
    /// Vertices after `shift`.
    pub count: u32,
    pub instances: u32,
    /// The order of the vertices, for points with indices. Their attributes are copied in this order.
    pub gather: Option<Vec<u32>>,
    /// The same for a shader that reads the numbers of the vertices. Nothing is copied, and each point is drawn by its number.
    pub numbers: Option<Vec<u32>>,
    /// Each vertex is an instance, because a point becomes a square.
    pub points: bool,
    /// The instance of the program, for points that are drawn one instance after the other.
    pub instance: u32,
}

impl Gpu {
    /// Brings all attributes to the card.
    pub fn inputs(
        &self,
        work: &mut Work,
        linked: &Arc<Linked>,
        attributes: &[Option<Attribute<'_>>],
        span: &Span,
    ) -> Option<Buffers> {
        let apart = self.inputs_of(work, linked, attributes, span, None)?;
        let room = crate::limits::STAGE_BUFFERS.saturating_sub(linked.buffers(Stage::Vertex));
        if apart.layout.len() <= room {
            return Some(apart);
        }
        // The blocks of the shader have left too few places, so the attributes share buffers.
        let mut shared = Shared::default();
        let mut out = self.inputs_of(work, linked, attributes, span, Some(&mut shared))?;
        for (per_instance, moves, list) in [
            (false, false, shared.constant),
            (false, true, shared.of_vertex),
            (true, true, shared.of_instance),
        ] {
            let Some(rows) = list.iter().map(|(_, _, words)| words.len() / 4).max() else { continue };
            let mut all = vec![0u32; rows * list.len() * 4];
            let mut inputs = Vec::new();
            for (i, (location, format, words)) in list.iter().enumerate() {
                let rows = all.chunks_exact_mut(list.len() * 4);
                let words = words.as_chunks::<4>().0;
                rows.zip(words).for_each(|(row, own)| row[i * 4..][..4].copy_from_slice(own));
                inputs.push(Input { location: *location, format: *format, offset: i as u32 * 16 });
            }
            let stride = if moves { list.len() as u32 * 16 } else { 0 };
            out.layout.push(InputBuffer { stride, per_instance, inputs });
            out.places.push(work.stream.put(self, bytemuck::cast_slice(&all), 16));
        }
        Some(out)
    }

    /// With `shared`, all attributes go there, and the result has no buffers yet.
    fn inputs_of(
        &self,
        work: &mut Work,
        linked: &Arc<Linked>,
        attributes: &[Option<Attribute<'_>>],
        span: &Span,
        mut shared: Option<&mut Shared>,
    ) -> Option<Buffers> {
        let mut out = Buffers::default();
        let scalars = scalars(linked);
        for (location, attribute) in attributes.iter().enumerate() {
            let (Some(a), Some(scalar)) = (attribute, scalars.get(location).copied().flatten()) else {
                continue;
            };
            let location = location as u32;
            if let Source::Constant(bits) = &a.source {
                if let Some(shared) = &mut shared {
                    shared.constant.push((location, wide_format(scalar), bits.to_vec()));
                    continue;
                }
                let place = work.stream.put(self, bytemuck::cast_slice(bits), 16);
                let inputs = vec![Input { location, format: wide_format(scalar), offset: 0 }];
                out.layout.push(InputBuffer { stride: 0, per_instance: false, inputs });
                out.places.push(place);
                continue;
            }
            let instanced = a.divisor > 0;
            // Which elements are read, and in which order if not one after the other.
            let (first, count) = if !instanced {
                (span.shift, span.count)
            } else if span.points {
                (span.instance / a.divisor, 1)
            } else {
                (0, (span.instances.max(1) - 1) / a.divisor + 1)
            };
            let stride = a.stride;
            let known = formats::vertex(a.element);
            let fits_class = known.is_some_and(|(_, scaled)| {
                if a.element.integer { scalar != Scalar::Float } else { scalar == Scalar::Float || !scaled }
            }) && (a.element.integer == (scalar != Scalar::Float));
            // A divisor that is not 1 has no equal here, so the elements are repeated.
            let repeats = instanced && (a.divisor > 1 || shared.is_some()) && !span.points;
            let gathers = span.gather.is_some() && !instanced;
            let direct = |offset: u64| {
                let start = offset + u64::from(first) * u64::from(stride);
                shared.is_none()
                    && stride.is_multiple_of(4)
                    && stride > 0
                    && start.is_multiple_of(4)
                    && !repeats
                    && !gathers
                    && fits_class
            };
            let per_instance = instanced || span.points;
            let step = if instanced && span.points { 0 } else { stride };
            if let (Source::Buffer(buffer, offset), Some((format, scaled))) = (&a.source, known)
                && direct(*offset)
                // Indices can name vertices that are not there. The card reads zeros then, but its buffer must begin.
                && offset + u64::from(first) * u64::from(stride) + format.size() <= buffer.read().len() as u64
            {
                let mut place = self.place(work, buffer, false)?;
                place.offset += offset + u64::from(first) * u64::from(stride);
                self.add_input(&mut out, place, step, per_instance, location, format);
                if scaled {
                    out.scaled
                        .push((location, matches!(a.element.number, Number::I8 | Number::I16 | Number::I32)));
                }
                continue;
            }
            let size = a.element.number.bytes(a.element.count.into()) as usize;
            let guard;
            // The bytes, and the place of the element with number 0 in them.
            let (bytes, start): (&[u8], i64) = match &a.source {
                Source::Buffer(buffer, offset) => {
                    guard = buffer.read();
                    (guard.bytes(), *offset as i64)
                }
                Source::Memory(bytes, low) => (bytes, -(i64::from(*low) * i64::from(stride))),
                Source::Constant(_) => continue,
            };
            if let (Source::Memory(_, low), Some((format, scaled))) = (&a.source, known)
                && first >= *low
                && direct(0)
            {
                let from = (start + i64::from(first) * i64::from(stride)) as usize;
                let len = (count as usize - 1) * stride as usize + size;
                let place = work.stream.put(self, bytes.get(from..from + len)?, 4);
                self.add_input(&mut out, place, step, per_instance, location, format);
                if scaled {
                    out.scaled
                        .push((location, matches!(a.element.number, Number::I8 | Number::I16 | Number::I32)));
                }
                continue;
            }
            // Everything else becomes numbers with 32 bits.
            let element = |i: u32| {
                let from = start + i64::from(i) * i64::from(stride);
                let from = usize::try_from(from).ok()?;
                bytes.get(from..from + size)
            };
            let total = match &span.gather {
                Some(list) if gathers => list.len() as u32,
                _ if repeats => span.instances,
                _ => count,
            };
            let mut words = Vec::with_capacity(total as usize * 4);
            for i in 0..total {
                let at = match &span.gather {
                    Some(list) if gathers => list[i as usize],
                    _ if repeats => i / a.divisor,
                    _ => first + i,
                };
                words.extend(element(at).map_or([0; 4], |b| read(a.element, b)));
            }
            let given = if a.element.integer {
                match scalar {
                    Scalar::Int => Scalar::Int,
                    _ => Scalar::Uint,
                }
            } else {
                Scalar::Float
            };
            let format = if given == Scalar::Float && scalar != Scalar::Float { scalar } else { given };
            let (format, alone) = (wide_format(format), instanced && span.points);
            if let Some(shared) = &mut shared {
                let list = match (alone, per_instance) {
                    (true, _) => &mut shared.constant,
                    (_, true) => &mut shared.of_instance,
                    _ => &mut shared.of_vertex,
                };
                list.push((location, format, words));
                continue;
            }
            let place = work.stream.put(self, bytemuck::cast_slice(&words), 16);
            self.add_input(&mut out, place, if alone { 0 } else { 16 }, per_instance, location, format);
        }
        Some(out)
    }

    /// Adds an attribute, to a buffer that has others of the same vertex if that is possible.
    fn add_input(
        &self,
        out: &mut Buffers,
        place: Place,
        stride: u32,
        per_instance: bool,
        location: u32,
        format: wgpu::VertexFormat,
    ) {
        let size = format.size();
        for (layout, own) in out.layout.iter_mut().zip(&mut out.places) {
            let same =
                layout.stride == stride && layout.per_instance == per_instance && own.number == place.number;
            if !same || stride == 0 {
                continue;
            }
            // The lowest attribute is the start of the buffer.
            let start = own.offset.min(place.offset);
            let (move_by, offset) = ((own.offset - start) as u32, place.offset - start);
            let ends = layout.inputs.iter().map(|i| u64::from(i.offset + move_by) + i.format.size());
            if ends.chain([offset + size]).max().unwrap_or(0) <= u64::from(stride) {
                layout.inputs.iter_mut().for_each(|i| i.offset += move_by);
                layout.inputs.push(Input { location, format, offset: offset as u32 });
                own.offset = start;
                return;
            }
        }
        let inputs = vec![Input { location, format, offset: 0 }];
        out.layout.push(InputBuffer { stride, per_instance, inputs });
        out.places.push(place);
    }

    /// Brings the order of the vertices to the card. `alone` tells that the primitives must be taken apart.
    pub fn order(
        &self,
        work: &mut Work,
        t: Topology,
        vertices: &Vertices<'_>,
        restart: bool,
        apart: bool,
        last_first: bool,
        shift: u32,
    ) -> Option<Order> {
        let (indices, kind, count, base) = match vertices {
            Vertices::Plain { first, count } if !apart => {
                return Some(Order::Plain { first: first - shift, count: *count });
            }
            Vertices::Plain { first, count } => {
                let list: Vec<u32> = (first - shift..first - shift + count).collect();
                return self.put_list(work, &alone(t, &list, None, last_first), 0);
            }
            Vertices::Indexed { indices, kind, count, base } => {
                (indices, *kind, *count, *base - shift as i32)
            }
        };
        if apart {
            let list = vertices.list();
            let stop = restart.then(|| kind.restart());
            return self.put_list(work, &alone(t, &list, stop, last_first), base);
        }
        let wide = kind == IndexKind::U32;
        let size = kind.bytes() as u64;
        match indices {
            Indices::Buffer(buffer, offset) if kind != IndexKind::U8 && offset.is_multiple_of(size) => {
                let len = u64::from(count) * size;
                if offset + len > buffer.read().len() as u64 {
                    return None;
                }
                let mut place = self.place(work, buffer, false)?;
                place.offset += offset;
                Some(Order::Indexed { place, wide, count, base })
            }
            Indices::Memory(bytes) if kind != IndexKind::U8 => {
                let place = work.stream.put(self, bytes, 4);
                Some(Order::Indexed { place, wide, count, base })
            }
            _ => {
                // Bytes become numbers with 16 bits, and so does the one that starts a new strip.
                let list = vertices.list();
                if list.len() < count as usize {
                    return None;
                }
                let short = |i: u32| if restart && i == kind.restart() { 0xffff } else { i as u16 };
                if wide {
                    return self.put_list(work, &list, base);
                }
                let list: Vec<u16> = list.into_iter().map(short).collect();
                let place = work.stream.put(self, bytemuck::cast_slice(&list), 4);
                Some(Order::Indexed { place, wide: false, count, base })
            }
        }
    }

    fn put_list(&self, work: &mut Work, list: &[u32], base: i32) -> Option<Order> {
        if list.is_empty() {
            return None;
        }
        let place = work.stream.put(self, bytemuck::cast_slice(list), 4);
        Some(Order::Indexed { place, wide: true, count: list.len() as u32, base })
    }
}
