//! Vertices and their order, in the forms that the card takes.

use std::sync::Arc;

use super::Gpu;
use super::formats;
use super::program::{Input, InputBuffer};
use super::work::{Place, Work};
use crate::device::{Attribute, Element, IndexKind, Indices, Number, Source, Topology, Vertices};
use crate::glsl::link::Linked;
use crate::glsl::types::{Scalar, Type};
use crate::pixels::half;

/// Which vertices a draw has, for the card.
pub enum Order {
    Plain { first: u32, count: u32 },
    Indexed { place: Place, wide: bool, count: u32, base: i32 },
}

/// The buffers with attributes of a draw.
#[derive(Default)]
pub struct Buffers {
    pub layout: Vec<InputBuffer>,
    pub places: Vec<Place>,
    /// Attributes that are whole numbers in memory and floats in the shader.
    pub scaled: Vec<(u32, bool)>,
}

/// Turns a list of vertices into lines or triangles that stand alone. `last_first` puts the last corner of each into the
/// first place, because OpenGL takes numbers that are not blended from the last one, and the card from the first one.
pub fn alone(t: Topology, list: &[u32], restart: Option<u32>, last_first: bool) -> Vec<u32> {
    let mut out = Vec::with_capacity(list.len() * 3);
    let mut one = |part: &[u32]| {
        let n = part.len();
        let mut line = |a: u32, b: u32| out.extend(if last_first { [b, a] } else { [a, b] });
        match t {
            Topology::Points => return out.extend(part),
            Topology::Lines => return part.as_chunks::<2>().0.iter().for_each(|l| line(l[0], l[1])),
            Topology::LineStrip => return part.windows(2).for_each(|l| line(l[0], l[1])),
            Topology::LineLoop => {
                part.windows(2).for_each(|l| line(l[0], l[1]));
                if n > 1 {
                    line(part[n - 1], part[0]);
                }
                return;
            }
            _ => {}
        }
        let mut triangle =
            |a: u32, b: u32, c: u32| out.extend(if last_first { [c, a, b] } else { [a, b, c] });
        match t {
            Topology::Triangles => part.as_chunks::<3>().0.iter().for_each(|t| triangle(t[0], t[1], t[2])),
            Topology::TriangleStrip => part.windows(3).enumerate().for_each(|(i, t)| {
                // Every second triangle goes the other way around.
                if i % 2 == 0 { triangle(t[0], t[1], t[2]) } else { triangle(t[1], t[0], t[2]) }
            }),
            Topology::TriangleFan if n > 2 => {
                part[1..].windows(2).for_each(|t| triangle(part[0], t[0], t[1]));
            }
            _ => {}
        }
    };
    match restart {
        Some(stop) => list.split(|i| *i == stop).for_each(&mut one),
        None => one(list),
    }
    out
}

/// The kind of primitives that [`alone`] makes.
pub fn alone_topology(t: Topology) -> wgpu::PrimitiveTopology {
    match t {
        Topology::Points => wgpu::PrimitiveTopology::PointList,
        Topology::Lines | Topology::LineLoop | Topology::LineStrip => wgpu::PrimitiveTopology::LineList,
        _ => wgpu::PrimitiveTopology::TriangleList,
    }
}

/// Reads one number of an attribute as a float.
fn number(e: Element, b: &[u8]) -> f32 {
    let short = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let (value, most) = match e.number {
        Number::I8 => (f64::from(b[0] as i8), 127.0),
        Number::U8 => (f64::from(b[0]), 255.0),
        Number::I16 => (f64::from(short(b) as i16), 32767.0),
        Number::U16 => (f64::from(short(b)), 65535.0),
        Number::I32 => (f64::from(word(b) as i32), 2_147_483_647.0),
        Number::U32 => (f64::from(word(b)), 4_294_967_295.0),
        Number::F16 => return half::to_f32(short(b)),
        Number::Fixed => return (f64::from(word(b) as i32) / 65536.0) as f32,
        _ => return f32::from_bits(word(b)),
    };
    if e.normalized { (value / most).max(-1.0) as f32 } else { value as f32 }
}

/// Reads an attribute of a vertex as four numbers with 32 bits.
pub fn read(e: Element, b: &[u8]) -> [u32; 4] {
    let one = if e.integer { 1 } else { 1.0f32.to_bits() };
    let mut out = [0, 0, 0, one];
    if matches!(e.number, Number::I2101010 | Number::U2101010) {
        let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        for (i, (to, bits)) in out.iter_mut().zip([10u32, 10, 10, 2]).enumerate() {
            let part = v >> (10 * i) & ((1 << bits) - 1);
            let (value, most) = if e.number == Number::I2101010 {
                let shift = 32 - bits;
                (((part << shift) as i32 >> shift) as f32, ((1u32 << (bits - 1)) - 1) as f32)
            } else {
                (part as f32, ((1u32 << bits) - 1) as f32)
            };
            *to = if e.normalized { (value / most).max(-1.0) } else { value }.to_bits();
        }
        return out;
    }
    let size = e.number.bytes(1) as usize;
    for (to, b) in out.iter_mut().zip(b.chunks_exact(size)).take(e.count.into()) {
        *to = if e.integer {
            match e.number {
                Number::I8 => i32::from(b[0] as i8) as u32,
                Number::U8 => b[0].into(),
                Number::I16 => i32::from(u16::from_le_bytes([b[0], b[1]]) as i16) as u32,
                Number::U16 => u16::from_le_bytes([b[0], b[1]]).into(),
                _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            }
        } else {
            number(e, b).to_bits()
        };
    }
    out
}

fn wide_format(scalar: Scalar) -> wgpu::VertexFormat {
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
        let mut out = Buffers::default();
        let scalars = scalars(linked);
        for (location, attribute) in attributes.iter().enumerate() {
            let (Some(a), Some(scalar)) = (attribute, scalars.get(location).copied().flatten()) else {
                continue;
            };
            let location = location as u32;
            if let Source::Constant(bits) = &a.source {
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
            let repeats = instanced && a.divisor > 1 && !span.points;
            let gathers = span.gather.is_some() && !instanced;
            let direct = |offset: u64| {
                let start = offset + u64::from(first) * u64::from(stride);
                stride.is_multiple_of(4)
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
            if let (Source::Memory(..), Some((format, scaled))) = (&a.source, known)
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
            let place = work.stream.put(self, bytemuck::cast_slice(&words), 16);
            let step = if instanced && span.points { 0 } else { 16 };
            let given = if a.element.integer {
                match scalar {
                    Scalar::Int => Scalar::Int,
                    _ => Scalar::Uint,
                }
            } else {
                Scalar::Float
            };
            let format = if given == Scalar::Float && scalar != Scalar::Float { scalar } else { given };
            self.add_input(&mut out, place, step, per_instance, location, wide_format(format));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_are_taken_apart() {
        let list = [0, 1, 2, 3];
        assert_eq!(alone(Topology::TriangleFan, &list, None, false), [0, 1, 2, 0, 2, 3]);
        assert_eq!(alone(Topology::TriangleStrip, &list, None, false), [0, 1, 2, 2, 1, 3]);
        assert_eq!(alone(Topology::TriangleStrip, &list, None, true), [2, 0, 1, 3, 2, 1]);
        assert_eq!(alone(Topology::LineLoop, &list, None, false), [0, 1, 1, 2, 2, 3, 3, 0]);
        assert_eq!(alone(Topology::LineStrip, &[0, 1, 9, 2, 3], Some(9), true), [1, 0, 3, 2]);
        assert_eq!(alone(Topology::Triangles, &[0, 1, 9, 2, 3, 4], Some(9), false), [2, 3, 4]);
    }

    #[test]
    fn attributes_become_numbers() {
        let e = |number, count, normalized, integer| Element { number, count, normalized, integer };
        let floats = |e, b: &[u8]| read(e, b).map(f32::from_bits);
        assert_eq!(floats(e(Number::U8, 3, true, false), &[255, 0, 51]), [1.0, 0.0, 0.2, 1.0]);
        assert_eq!(floats(e(Number::I16, 1, false, false), &(-3i16).to_le_bytes()), [-3.0, 0.0, 0.0, 1.0]);
        assert_eq!(
            floats(e(Number::Fixed, 1, false, false), &0x18000i32.to_le_bytes()),
            [1.5, 0.0, 0.0, 1.0]
        );
        assert_eq!(read(e(Number::I8, 2, false, true), &[255, 7]), [u32::MAX, 7, 0, 1]);
        let v = 511u32 | 0x200 << 10 | 1 << 30;
        assert_eq!(floats(e(Number::I2101010, 4, true, false), &v.to_le_bytes()), [1.0, -1.0, 0.0, 1.0]);
    }
}
