//! Runs the vertex shader for the vertices of a draw.

use std::collections::HashMap;
use std::sync::Arc;

use super::bind::{Bound, Locks};
use super::pool::Pool;
use super::shader::code::{Lanes, TRUE, input, output};
use super::shader::{Machine, Shader};
use crate::device::vertices::read;
use crate::device::{self, Attribute, Buffer, Number, Source, Topology, Vertices, vertices::alone};
use crate::glsl::link::{Captured, Linked, Source as Origin};
use crate::glsl::tree::{Interpolation, Sampling};
use crate::glsl::types::Scalar;

/// Numbers in front of those for the next stage: the place and the size of a point.
pub const HEAD: usize = 5;

/// A number that goes from the vertices to the pixels.
#[derive(Clone, Copy, Debug)]
pub struct Varying {
    /// The place in the outputs, and in the inputs of the next shader.
    pub at: u32,
    pub flat: bool,
    /// Each sample of a pixel gets its own number.
    pub each: bool,
}

/// All numbers that a program passes on.
pub fn varyings(linked: &Linked) -> Vec<Varying> {
    let mut out: Vec<Varying> = Vec::new();
    for s in &linked.varyings {
        for c in 0..s.count {
            let at = u32::from(s.location) * 4 + u32::from(s.component + c);
            let flat = s.scalar != Scalar::Float || s.interpolation == Interpolation::Flat;
            let each = s.sampling == Sampling::Sample;
            if out.iter().all(|v| v.at != at) {
                out.push(Varying { at, flat, each });
            }
        }
    }
    out
}

/// The vertices of a draw without repetitions.
pub struct Listed {
    /// Their numbers, with the base.
    pub numbers: Vec<u32>,
    /// The places of the vertices in `numbers`, in the order of the draw.
    pub order: Vec<u32>,
    /// The same with every point, line and triangle on its own.
    pub alone: Vec<u32>,
}

/// Ends a strip in an order.
pub const STOP: u32 = u32::MAX;

pub fn list(topology: Topology, vertices: &Vertices<'_>, restart: bool) -> Listed {
    let (numbers, order) = numbered(vertices, restart);
    let alone = alone(topology, &order, Some(STOP), false);
    Listed { numbers, order, alone }
}

/// The vertices without repetitions, and the order in which the draw has them.
fn numbered(vertices: &Vertices<'_>, restart: bool) -> (Vec<u32>, Vec<u32>) {
    let (given, base, stop) = match vertices {
        Vertices::Plain { first, count } => {
            let numbers = (*first..first.saturating_add(*count)).collect();
            return (numbers, (0..*count).collect());
        }
        Vertices::Indexed { kind, base, .. } => (vertices.list(), *base, restart.then(|| kind.restart())),
    };
    let used = given.iter().filter(|i| Some(**i) != stop);
    let (least, most) = used.clone().fold((u32::MAX, 0), |(l, m), i| (l.min(*i), m.max(*i)));
    let mut numbers = Vec::new();
    let mut add = |i: u32| {
        numbers.push(i.wrapping_add(base as u32));
        numbers.len() as u32 - 1
    };
    let width = most.saturating_sub(least) as usize;
    let order = if width < given.len() * 4 + 64 {
        // A table is faster while it is small.
        let mut known = vec![STOP; width + 1];
        let mut place = |i: u32| {
            if Some(i) == stop {
                return STOP;
            }
            let known = &mut known[(i - least) as usize];
            if *known == STOP {
                *known = add(i);
            }
            *known
        };
        given.iter().map(|i| place(*i)).collect()
    } else {
        let mut known = HashMap::new();
        given
            .iter()
            .map(|i| if Some(*i) == stop { STOP } else { *known.entry(*i).or_insert_with(|| add(*i)) })
            .collect()
    };
    (numbers, order)
}

/// An attribute with its bytes.
pub struct Fed<'a> {
    location: u32,
    attribute: Attribute<'a>,
    bytes: &'a [u8],
}

/// Finds the attributes that a shader reads.
pub fn feed<'a>(
    locks: &mut Locks<'a>,
    attributes: &[Option<Attribute<'a>>],
    shader: &Shader,
) -> Vec<Fed<'a>> {
    let mut out = Vec::new();
    for (location, a) in attributes.iter().enumerate() {
        let location = location as u32;
        let Some(a) = a else { continue };
        if (0..4).all(|c| !shader.code.inputs.has(location * 4 + c)) {
            continue;
        }
        let bytes = match &a.source {
            Source::Constant(_) => &[][..],
            Source::Buffer(buffer, _) => locks.attribute(buffer),
            Source::Memory(bytes, _) => bytes,
        };
        out.push(Fed { location, attribute: a.clone(), bytes });
    }
    out
}

impl Fed<'_> {
    /// Sets the inputs for four vertices.
    pub fn give(&self, inputs: &mut [Lanes; input::COUNT], vertices: [u32; 4], instance: u32) {
        let read = vertices.map(|i| self.read(i, instance));
        let own = &mut inputs[self.location as usize * 4..][..4];
        own.iter_mut().enumerate().for_each(|(c, to)| *to = read.map(|v| v[c]));
    }

    /// The four numbers for a vertex. What lies outside of the memory is zero.
    fn read(&self, vertex: u32, instance: u32) -> [u32; 4] {
        let a = &self.attribute;
        let n = instance.checked_div(a.divisor).unwrap_or(vertex);
        let start = match &a.source {
            Source::Constant(v) => return *v,
            Source::Buffer(_, offset) => *offset as usize,
            Source::Memory(..) => 0,
        };
        let n = if let (Source::Memory(_, first), 0) = (&a.source, a.divisor) {
            n.wrapping_sub(*first)
        } else {
            n
        };
        let size = a.element.number.bytes(a.element.count.into()) as usize;
        let at = (n as usize).checked_mul(a.stride as usize).and_then(|at| at.checked_add(start));
        let Some(b) = at.and_then(|at| self.bytes.get(at..at.checked_add(size)?)) else { return [0; 4] };
        if a.element.number == Number::F32 {
            let mut out = [0, 0, 0, 1.0f32.to_bits()];
            out.iter_mut().zip(b.as_chunks::<4>().0).for_each(|(o, b)| *o = u32::from_le_bytes(*b));
            return out;
        }
        read(a.element, b)
    }
}

/// How many vertices one thread takes at a time.
const SHARE: usize = 256;

/// Runs the shader for all vertices of an instance. The result has [`HEAD`] numbers and then one for each varying, for each
/// vertex.
pub fn shade(
    pool: &Pool,
    shader: &Shader,
    bound: &Bound<'_>,
    fed: &[Fed<'_>],
    varyings: &[Varying],
    numbers: &[u32],
    instance: u32,
) -> Vec<f32> {
    shader.expect(numbers.len() as u64 / 4);
    let stride = HEAD + varyings.len();
    let mut out = vec![0.0f32; stride * numbers.len()];
    let to = Shared(out.as_mut_ptr());
    let share = |part: usize| {
        let from = part * SHARE;
        let mine = &numbers[from..(from + SHARE).min(numbers.len())];
        // SAFETY: each part writes the numbers of its own vertices.
        let to = unsafe { std::slice::from_raw_parts_mut(to.get().add(from * stride), mine.len() * stride) };
        shade_some(shader, bound, fed, varyings, mine, instance, to);
    };
    pool.run(numbers.len().div_ceil(SHARE), numbers.len() / (4 * SHARE), &share);
    out
}

struct Shared(*mut f32);

// SAFETY: the threads write different places.
unsafe impl Sync for Shared {}

impl Shared {
    fn get(&self) -> *mut f32 {
        self.0
    }
}

fn shade_some(
    shader: &Shader,
    bound: &Bound<'_>,
    fed: &[Fed<'_>],
    varyings: &[Varying],
    numbers: &[u32],
    instance: u32,
    to: &mut [f32],
) {
    let stride = HEAD + varyings.len();
    let mut inputs = [[0; 4]; input::COUNT];
    let mut outputs = [[0; 4]; output::COUNT];
    let mut machine = Machine::default();
    let mut memory: Vec<Lanes> = vec![[0; 4]; shader.prepare(&mut machine)];
    let frame = bound.frame(shader, inputs.as_ptr(), outputs.as_mut_ptr(), memory.as_mut_ptr());
    let inputs = &raw mut inputs;
    for (four, to) in numbers.chunks(4).zip(to.chunks_mut(4 * stride)) {
        {
            // SAFETY: the shader does not run while this reference lives.
            let inputs = unsafe { &mut *inputs };
            // The last vertex also stands for those that are missing.
            let number = |i: usize| four[i.min(four.len() - 1)];
            let own = [0, 1, 2, 3].map(number);
            fed.iter().for_each(|f| f.give(inputs, own, instance));
            inputs[input::VERTEX as usize] = own;
            inputs[input::INSTANCE as usize] = [instance; 4];
            inputs[input::LIVE as usize] = [0, 1, 2, 3].map(|i| if i < four.len() { TRUE } else { 0 });
        }
        // SAFETY: the frame has the sizes that the shader says, and the parts of uniforms were made long enough.
        unsafe { shader.run(&mut machine, &frame, 0) };
        // SAFETY: the shader has returned.
        let outputs = unsafe { &*frame.outputs.cast::<[Lanes; output::COUNT]>() };
        for (i, to) in to.chunks_exact_mut(stride).enumerate() {
            let place = output::POSITION as usize;
            (0..4).for_each(|c| to[c] = f32::from_bits(outputs[place + c][i]));
            to[4] = f32::from_bits(outputs[output::POINT_SIZE as usize][i]);
            for (to, v) in to[HEAD..].iter_mut().zip(varyings) {
                *to = f32::from_bits(outputs[v.at as usize][i]);
            }
        }
    }
    shader.count(&machine);
}

/// Bytes that go to a buffer of the app when the draw is done.
pub struct Capture {
    buffer: Arc<Buffer>,
    start: usize,
    /// Where the part of the buffer ends.
    end: usize,
    bytes: Vec<u8>,
}

impl Capture {
    pub fn store(&self) {
        let mut lock = self.buffer.write();
        let end = self.end.min(lock.len()).min(self.start + self.bytes.len());
        if self.start < end {
            let range = self.start..end;
            lock.change(range.clone())[range].copy_from_slice(&self.bytes[..end - self.start]);
        }
    }
}

/// The outputs of vertices for the buffers of the app. `order` has the vertices of whole primitives, and `before` says how
/// many vertices of this draw came earlier.
pub fn captured(
    capture: &device::Capture<'_>,
    captured: &[Captured],
    varyings: &[Varying],
    shaded: &[f32],
    order: &[u32],
    before: u64,
) -> Vec<Capture> {
    let stride = HEAD + varyings.len();
    // The places of the numbers of each output in what the shader has made.
    let places: Vec<Vec<Option<usize>>> = captured
        .iter()
        .map(|c| match &c.source {
            Origin::Position => (0..4).map(Some).collect(),
            Origin::PointSize => vec![Some(4)],
            Origin::Slots(slots) => slots
                .iter()
                .flat_map(|s| {
                    (0..s.count).map(move |n| u32::from(s.location) * 4 + u32::from(s.component + n))
                })
                .map(|at| varyings.iter().position(|v| v.at == at).map(|i| HEAD + i))
                .collect(),
        })
        .collect();
    let first = (capture.written + before) as usize;
    let vertex = |n: u32, places: &[Option<usize>]| -> Vec<u8> {
        let own = &shaded[n as usize * stride..][..stride];
        places.iter().flat_map(|p| p.map_or(0, |p| own[p].to_bits()).to_le_bytes()).collect()
    };
    let lists: Vec<Vec<Option<usize>>> = if capture.together { vec![places.concat()] } else { places };
    let made = capture.buffers.iter().zip(&lists).filter_map(|(range, places)| {
        let size = places.len() * 4;
        Some(Capture {
            buffer: range.buffer.clone()?,
            start: range.offset as usize + first * size,
            end: (range.offset + range.size) as usize,
            bytes: order.iter().flat_map(|n| vertex(*n, places)).collect(),
        })
    });
    made.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{IndexKind, Indices};

    #[test]
    fn vertices_are_listed_once() {
        let bytes: Vec<u8> = [7u16, 8, 7, 0xffff, 9, 8].iter().flat_map(|i| i.to_le_bytes()).collect();
        let indices = Indices::Memory(&bytes);
        let v = Vertices::Indexed { indices, kind: IndexKind::U16, count: 6, base: 100 };
        let l = list(Topology::Points, &v, true);
        assert_eq!((l.numbers, l.order), (vec![107, 108, 109], vec![0, 1, 0, STOP, 2, 1]));
        let far: Vec<u8> = [1u32, 4_000_000, 1].iter().flat_map(|i| i.to_le_bytes()).collect();
        let v = Vertices::Indexed { indices: Indices::Memory(&far), kind: IndexKind::U32, count: 3, base: 0 };
        let l = list(Topology::Points, &v, false);
        assert_eq!((l.numbers, l.order), (vec![1, 4_000_000], vec![0, 1, 0]));
    }
}
