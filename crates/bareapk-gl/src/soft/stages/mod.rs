//! The stages between the vertices and the pixels: tessellation and geometry shaders.
//!
//! Each stage reads the vertices of the one before from memory. The result has the form that a program without these stages
//! has behind its vertex shader, so everything after them is the same.

mod tessellate;

use std::borrow::Cow;

use tessellate::cut;

use super::bind::Bound;
use super::pool::Pool;
use super::shader::code::{FIRST_BETWEEN, Lanes, TRUE, input, output};
use super::shader::frame::Part;
use super::shader::{Compile, Machine, Shader};
use super::vertex::{Fed, HEAD, Varying};
use crate::device::vertices::groups;
use crate::device::{Draw, Topology};
use crate::glsl::Stage;
use crate::glsl::link::{Linked, Place, own};
use crate::glsl::lower::{self, Between, Options, lower, numbers};
use crate::glsl::tree::{Primitive, Storage, Tessellation};

/// The shaders of a program that has some of these stages.
pub struct Stages {
    vertex: Shader,
    control: Option<Shader>,
    evaluation: Option<Shader>,
    geometry: Option<Shader>,
    /// How the vertices of each stage lie in memory.
    layouts: Layouts,
    /// The places of the varyings in a vertex of the last stage, by their numbers.
    last: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Layouts {
    vertex: Between,
    control: Between,
    evaluation: Between,
    geometry: Between,
}

/// Vertices of primitives that stand alone.
pub struct Made<'a> {
    /// As from [`super::vertex::shade`].
    pub shaded: Vec<f32>,
    pub order: Cow<'a, [u32]>,
    /// Vertices of a primitive.
    pub corners: usize,
}

/// Vertices in memory, and the vertices of each primitive.
struct Vertices {
    words: Vec<u32>,
    /// Words of one vertex.
    stride: usize,
    order: Vec<u32>,
    corners: usize,
}

/// One run of a shader: where its memory starts in the three buffers, its numbers, and its place in the patch.
#[derive(Clone, Copy, Default)]
struct Run {
    starts: [u32; 3],
    /// The invocation, the primitive, and the vertices of the patch.
    ids: [u32; 3],
    place: [f32; 3],
}

/// Buffers that the runs of a shader read and write.
struct Buffers<'a> {
    given: &'a [u32],
    made: &'a mut [u32],
    patch: &'a mut [u32],
}

/// Runs that one thread takes at a time.
const SHARE: usize = 64;

fn part(words: *const u32, count: usize) -> Part {
    Part { at: words.cast_mut().cast(), len: count as u64 * 4 }
}

struct Parts(Box<[Part; super::shader::code::BUFFERS]>);

// SAFETY: shaders use the parts through atomic numbers, or only read them.
unsafe impl Sync for Parts {}

impl Parts {
    fn first(&self) -> *const Part {
        self.0.as_ptr()
    }
}

/// Four runs at once.
struct Four {
    inputs: Box<[Lanes; input::COUNT]>,
    memory: Vec<Lanes>,
    machine: Machine,
}

/// Runs a shader. Those of one group wait for each other at barriers. `more` sets the inputs that only vertex shaders have.
fn run(
    pool: &Pool,
    shader: &Shader,
    bound: &Bound<'_>,
    buffers: Buffers<'_>,
    runs: &[Run],
    group: usize,
    more: &(dyn Fn(&mut [Lanes; input::COUNT], [usize; 4]) + Sync),
) {
    shader.expect(runs.len() as u64 / 4);
    let mut parts = Parts(bound.parts.clone());
    let first = FIRST_BETWEEN as usize;
    parts.0[first + lower::GIVEN as usize] = part(buffers.given.as_ptr(), buffers.given.len());
    parts.0[first + lower::MADE as usize] = part(buffers.made.as_mut_ptr(), buffers.made.len());
    parts.0[first + lower::PATCH as usize] = part(buffers.patch.as_mut_ptr(), buffers.patch.len());
    let parts = &parts;
    let some = |start: usize, runs: &[Run]| {
        let mut all: Vec<Four> = runs
            .chunks(4)
            .enumerate()
            .map(|(four, runs)| {
                let mut inputs = Box::new([[0; 4]; input::COUNT]);
                // The last run also stands for those that are missing.
                let of = |i: usize| i.min(runs.len() - 1);
                for c in 0..3 {
                    let starts = [0, 1, 2, 3].map(|i| runs[of(i)].starts[c]);
                    inputs[input::GROUP as usize + c] = starts;
                    inputs[lower::STARTS as usize * 4 + c] = starts;
                    inputs[input::LOCAL as usize + c] = [0, 1, 2, 3].map(|i| runs[of(i)].ids[c]);
                    inputs[input::GLOBAL as usize + c] = [0, 1, 2, 3].map(|i| runs[of(i)].place[c].to_bits());
                }
                inputs[input::LIVE as usize] = [0, 1, 2, 3].map(|i| if i < runs.len() { TRUE } else { 0 });
                more(&mut inputs, [0, 1, 2, 3].map(|i| start + four * 4 + of(i)));
                let mut machine = Machine::default();
                let memory = vec![[0; 4]; shader.prepare(&mut machine)];
                Four { inputs, memory, machine }
            })
            .collect();
        let mut outputs = Box::new([[0; 4]; output::COUNT]);
        let mut from = 0;
        loop {
            // All of a group come to the same barrier, because it stands outside of every branch.
            let mut next = 0;
            for four in &mut all {
                let (inputs, memory) = (four.inputs.as_ptr(), four.memory.as_mut_ptr());
                let mut frame = bound.frame(shader, inputs, outputs.as_mut_ptr(), memory);
                frame.buffers = parts.first();
                // SAFETY: the frame has the sizes that the shader says, and the parts of uniforms were made long enough.
                next = unsafe { shader.run(&mut four.machine, &frame, from) };
            }
            from = next;
            if from == 0 {
                all.iter().for_each(|f| shader.count(&f.machine));
                return;
            }
        }
    };
    let share = if group > 1 { group } else { SHARE };
    pool.run(runs.len().div_ceil(share), runs.len() / SHARE, &|i| {
        let start = i * share;
        some(start, &runs[start..(start + share).min(runs.len())]);
    });
}

fn no_more(_: &mut [Lanes; input::COUNT], _: [usize; 4]) {}

impl Stages {
    /// None for a program without such stages.
    pub fn new(linked: &Linked, compile: Compile) -> Result<Option<Self>, String> {
        if !lower::has_middle(linked) {
            return Ok(None);
        }
        let make = |stage| {
            let options = Options::default();
            linked.shader(stage).map(|_| Shader::new(&lower(linked, stage, &options)?, compile)).transpose()
        };
        let layout = |stage| linked.shader(stage).map(|s| Between::new(s)).unwrap_or_default();
        let last = linked.last_vertex_stage().and_then(|s| linked.shader(s)).ok_or("no vertices")?;
        let between = Between::new(last);
        let mut places = Vec::new();
        for (id, v) in own(last, Storage::Out) {
            // Only what the fragment shader or a buffer wants has slots.
            let (Some(Place::Slots(slots)), Some(at)) = (linked.place(last.stage, id), between.output(id))
            else {
                continue;
            };
            let mut from = Vec::new();
            numbers(&v.ty, at, &mut from);
            let to = slots.iter().flat_map(|s| {
                (0..s.count).map(move |c| u32::from(s.location) * 4 + u32::from(s.component + c))
            });
            places.extend(to.zip(from));
        }
        Ok(Some(Self {
            vertex: make(Stage::Vertex)?.ok_or("the program has no vertex shader")?,
            control: make(Stage::TessControl)?,
            evaluation: make(Stage::TessEvaluation)?,
            geometry: make(Stage::Geometry)?,
            layouts: Layouts {
                vertex: layout(Stage::Vertex),
                control: layout(Stage::TessControl),
                evaluation: layout(Stage::TessEvaluation),
                geometry: layout(Stage::Geometry),
            },
            last: places,
        }))
    }

    /// The shader that reads the attributes.
    pub fn vertex(&self) -> &Shader {
        &self.vertex
    }

    /// All shaders, for the things that they need.
    pub fn all(&self) -> impl Iterator<Item = &Shader> {
        [Some(&self.vertex), self.control.as_ref(), self.evaluation.as_ref(), self.geometry.as_ref()]
            .into_iter()
            .flatten()
    }

    /// Runs all stages for one instance of a draw. `list` has the vertices in the order of the draw, by their places in
    /// `numbers_of_vertices`.
    #[allow(clippy::too_many_arguments)] // They are the parts of one draw.
    pub fn run(
        &self,
        pool: &Pool,
        bound: &Bound<'_>,
        d: &Draw<'_>,
        fed: &[Fed<'_>],
        varyings: &[Varying],
        numbers_of_vertices: &[u32],
        list: &[u32],
        instance: u32,
    ) -> Result<Made<'static>, String> {
        let linked = d.resources.program.linked();
        let mut v = self.vertices(pool, bound, fed, numbers_of_vertices, instance);
        (v.order, v.corners) = groups(d.topology, list, Some(super::vertex::STOP));
        if let (Some(control), Some(evaluation), Some(c), Some(e)) = (
            &self.control,
            &self.evaluation,
            linked.shader(Stage::TessControl),
            linked.shader(Stage::TessEvaluation),
        ) {
            if !matches!(d.topology, Topology::Patches(_)) {
                return Err("a program with tessellation draws patches only".into());
            }
            let count = c.tessellation.vertices.unwrap_or(1) as usize;
            v = self.patches(pool, bound, [control, evaluation], count, &e.tessellation, &v);
        }
        if let (Some(shader), Some(g)) = (&self.geometry, linked.shader(Stage::Geometry)) {
            let wanted = g.geometry.input.map_or(3, Primitive::corners) as usize;
            if wanted != v.corners {
                return Err("the draw has other primitives than the geometry shader reads".into());
            }
            v = self.primitives(pool, bound, shader, &g.geometry, &v, d.layer);
        }
        Ok(self.finish(v, varyings))
    }

    fn vertices(
        &self,
        pool: &Pool,
        bound: &Bound<'_>,
        fed: &[Fed<'_>],
        all: &[u32],
        instance: u32,
    ) -> Vertices {
        let bytes = self.layouts.vertex.vertex;
        let stride = bytes as usize / 4;
        let mut words = vec![0; stride * all.len()];
        let runs: Vec<Run> =
            (0..all.len() as u32).map(|i| Run { starts: [0, i * bytes, 0], ..Run::default() }).collect();
        let buffers = Buffers { given: &[], made: &mut words, patch: &mut [] };
        run(pool, &self.vertex, bound, buffers, &runs, 1, &|inputs, four| {
            let own = four.map(|i| all[i]);
            fed.iter().for_each(|f| f.give(inputs, own, instance));
            inputs[input::VERTEX as usize] = own;
            inputs[input::INSTANCE as usize] = [instance; 4];
        });
        Vertices { words, stride, order: Vec::new(), corners: 1 }
    }

    /// Runs the shaders of tessellation, and gives the vertices that they make.
    fn patches(
        &self,
        pool: &Pool,
        bound: &Bound<'_>,
        [control, evaluation]: [&Shader; 2],
        count: usize,
        tessellation: &Tessellation,
        v: &Vertices,
    ) -> Vertices {
        let (from, to) = (&self.layouts.control, &self.layouts.evaluation);
        let given = v.gathered();
        let patches = v.order.len() / v.corners;
        let mut made = vec![0; patches * count * from.vertex as usize / 4];
        let mut shared = vec![0; patches * from.patch as usize / 4];
        let given_size = (v.corners * v.stride * 4) as u32;
        let made_size = count as u32 * from.vertex;
        let runs: Vec<Run> = (0..patches as u32)
            .flat_map(|p| {
                (0..count as u32).map(move |i| Run {
                    starts: [p * given_size, p * made_size, p * from.patch],
                    ids: [i, p, v.corners as u32],
                    ..Run::default()
                })
            })
            .collect();
        let buffers = Buffers { given: &given, made: &mut made, patch: &mut shared };
        run(pool, control, bound, buffers, &runs, count, &no_more);
        let (mut runs, mut order, mut corners) = (Vec::new(), Vec::new(), 3);
        for p in 0..patches as u32 {
            let own = &shared[(p * from.patch) as usize / 4..];
            let level = |at: u32, i: usize| f32::from_bits(own[at as usize / 4 + i]);
            let outer = [0, 1, 2, 3].map(|i| level(lower::OUTER, i));
            let inner = [0, 1].map(|i| level(lower::INNER, i));
            let parts = cut(tessellation, outer, inner);
            corners = parts.corners;
            let first = runs.len() as u32;
            order.extend(parts.order.iter().map(|i| first + i));
            runs.extend(parts.places.iter().zip(first..).map(|(place, i)| Run {
                starts: [p * made_size, i * to.vertex, p * from.patch],
                ids: [0, p, count as u32],
                place: *place,
            }));
        }
        let stride = to.vertex as usize / 4;
        let mut words = vec![0; runs.len() * stride];
        let buffers = Buffers { given: &made, made: &mut words, patch: &mut shared };
        run(pool, evaluation, bound, buffers, &runs, 1, &no_more);
        Vertices { words, stride, order, corners }
    }

    fn primitives(
        &self,
        pool: &Pool,
        bound: &Bound<'_>,
        shader: &Shader,
        g: &crate::glsl::tree::Geometry,
        v: &Vertices,
        layer: Option<u32>,
    ) -> Vertices {
        let given = v.gathered();
        let given_size = (v.corners * v.stride * 4) as u32;
        let bytes = self.layouts.geometry.vertex;
        let most = g.max_vertices.unwrap_or(0);
        let size = lower::HEAD + most * bytes;
        let (count, invocations) = ((v.order.len() / v.corners) as u32, g.invocations.max(1));
        let runs: Vec<Run> = (0..count)
            .flat_map(|p| {
                (0..invocations).map(move |i| Run {
                    starts: [p * given_size, (p * invocations + i) * size, 0],
                    ids: [i, p, 0],
                    ..Run::default()
                })
            })
            .collect();
        let mut made = vec![0; runs.len() * size as usize / 4];
        let buffers = Buffers { given: &given, made: &mut made, patch: &mut [] };
        run(pool, shader, bound, buffers, &runs, 1, &no_more);
        let (topology, corners) = match g.output {
            Some(Primitive::Points) => (Topology::Points, 1),
            Some(Primitive::LineStrip) => (Topology::LineStrip, 2),
            _ => (Topology::TriangleStrip, 3),
        };
        let stride = bytes as usize / 4;
        let (mut words, mut order) = (Vec::new(), Vec::new());
        for own in made.chunks_exact(size as usize / 4) {
            let vertices = &own[lower::HEAD as usize / 4..][..own[0].min(most) as usize * stride];
            let first = (words.len() / stride) as u32;
            words.extend(vertices);
            let strip = |v: &[u32]| v[lower::STRIP as usize / 4];
            let all: Vec<&[u32]> = vertices.chunks_exact(stride).collect();
            let mut at = first;
            for part in all.chunk_by(|a, b| strip(a) == strip(b)) {
                let numbers: Vec<u32> = (at..at + part.len() as u32).collect();
                at += part.len() as u32;
                order.extend(groups(topology, &numbers, None).0);
            }
        }
        if let Some(layer) = layer {
            // All corners of a primitive have the same layer, or the app cannot know which one counts.
            let of = |i: u32| words[i as usize * stride + lower::LAYER as usize / 4];
            let own = order.chunks_exact(corners).filter(|one| of(one[0]) == layer);
            order = own.flatten().copied().collect();
        }
        Vertices { words, stride, order, corners }
    }

    /// Brings the vertices into the form that a vertex shader alone gives them.
    fn finish(&self, v: Vertices, varyings: &[Varying]) -> Made<'static> {
        let places: Vec<Option<usize>> = varyings
            .iter()
            .map(|v| self.last.iter().find(|l| l.0 == v.at).map(|l| l.1 as usize / 4))
            .collect();
        let mut shaded = Vec::with_capacity(v.words.len() / v.stride * (HEAD + varyings.len()));
        for vertex in v.words.chunks_exact(v.stride) {
            let number = |at: u32, i: usize| f32::from_bits(vertex[at as usize / 4 + i]);
            shaded.extend([0, 1, 2, 3].map(|i| number(lower::POSITION, i)));
            shaded.push(number(lower::POINT_SIZE, 0));
            shaded.extend(places.iter().map(|p| p.map_or(0.0, |p| f32::from_bits(vertex[p]))));
        }
        Made { shaded, order: v.order.into(), corners: v.corners }
    }
}

impl Vertices {
    /// The vertices of all primitives one after the other.
    fn gathered(&self) -> Vec<u32> {
        let vertex = |i: &u32| &self.words[*i as usize * self.stride..][..self.stride];
        self.order.iter().flat_map(vertex).copied().collect()
    }
}
