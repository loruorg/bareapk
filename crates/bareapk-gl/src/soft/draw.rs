//! Draws: vertices, shapes, pixels.

use std::sync::atomic::{AtomicU64, Ordering};

use super::bind::{Bound, Locks};
use super::pool::Pool;
use super::raster::pixel::{Floats, Paint, Surface, Tests};
use super::raster::{
    Corner, Coverage, FOUR_SAMPLES, ONE_SAMPLE, Plane, Shape, clip, cover, is_empty, is_inside, is_outside,
    line, point, triangle,
};
use super::rows::Rows;
use super::sample::has_wide;
use super::shader::code::{Lanes, TRUE, input, output};
use super::shader::frame::Frame;
use super::shader::{Compile, Machine, Shader};
use super::stages::{Made, Stages};
use super::vertex::{self, Capture, Fed, HEAD, Listed, Varying};
use crate::device::driver::MOST_POINT;
use crate::device::{Compare, Culled, Draw, Rect};
use crate::glsl::Stage;
use crate::glsl::link::Linked;
use crate::glsl::lower::{Options, lower};
use crate::limits::LINE_WIDTH;
use crate::pixels::format::Format;

/// The shaders of a draw. Without the second one only the depth is drawn.
pub struct Shaders<'a> {
    pub vertices: &'a Vertices,
    pub fragment: Option<&'a Shader>,
}

/// What makes the vertices of a program.
pub enum Vertices {
    Shader(Box<Shader>),
    Stages(Box<Stages>),
}

impl Vertices {
    pub fn new(linked: &Linked, compile: Compile) -> Result<Self, String> {
        if let Some(stages) = Stages::new(linked, compile)? {
            return Ok(Self::Stages(Box::new(stages)));
        }
        let module = lower(linked, Stage::Vertex, &Options::default())?;
        Ok(Self::Shader(Box::new(Shader::new(&module, compile)?)))
    }

    /// The shader that reads the attributes.
    pub fn first(&self) -> &Shader {
        match self {
            Self::Shader(shader) => shader,
            Self::Stages(stages) => stages.vertex(),
        }
    }

    pub fn all(&self) -> Vec<&Shader> {
        match self {
            Self::Shader(shader) => vec![shader],
            Self::Stages(stages) => stages.all().collect(),
        }
    }

    /// Runs for one instance of a draw.
    #[allow(clippy::too_many_arguments)] // They are the parts of one draw.
    pub fn run<'a>(
        &self,
        pool: &Pool,
        bound: &Bound<'_>,
        d: &Draw<'_>,
        fed: &[Fed<'_>],
        varyings: &[Varying],
        listed: &'a Listed,
        instance: u32,
    ) -> Result<Made<'a>, String> {
        match self {
            Self::Shader(shader) => Ok(Made {
                shaded: vertex::shade(pool, shader, bound, fed, varyings, &listed.numbers, instance),
                order: listed.alone.as_slice().into(),
                corners: d.topology.corners(),
            }),
            Self::Stages(s) => s.run(pool, bound, d, fed, varyings, &listed.numbers, &listed.order, instance),
        }
    }
}

/// Pixels that are worth one more thread.
const LARGE: i64 = 1 << 15;
/// Shapes that are collected before they are drawn.
const BATCH: usize = 1 << 12;

/// Draws, and says how many samples have passed.
pub fn draw(pool: &Pool, d: &Draw<'_>, shaders: &Shaders<'_>, counts: bool) -> Result<u64, String> {
    let linked = d.resources.program.linked().clone();
    let varyings = vertex::varyings(&linked);
    let mut written = Vec::new();
    let passed = AtomicU64::new(0);
    {
        let mut locks = Locks::default();
        let mut paints: [Option<Paint>; 8] = Default::default();
        let (mut depth, mut stencil) = (None, None);
        if !d.raster.discard {
            for (i, a) in d.target.colors.iter().enumerate().take(8) {
                let mask = d.raster.color_mask[i];
                let Some(a) = a.as_ref().filter(|_| mask != 0) else { continue };
                paints[i] = locks.surface(a).map(|surface| Paint::new(surface, d.raster.blend[i], mask));
            }
            depth = d.target.depth.as_ref().and_then(|a| locks.surface(a));
            stencil = d.target.stencil.as_ref().and_then(|a| locks.surface(a));
        }
        let mut all = shaders.vertices.all();
        all.extend(shaders.fragment);
        let bound = Bound::new(&mut locks, &d.resources, &all, Some(d));
        let fed = vertex::feed(&mut locks, d.attributes, shaders.vertices.first());
        let listed = vertex::list(d.topology, &d.vertices, d.restart);
        let flat: Vec<bool> = varyings.iter().map(|v| v.flat).collect();
        // Some engines switch the tests on for every draw, also where nothing can fail or change.
        let deep = d.raster.depth.filter(|test| *test != Compare::Always || d.raster.depth_write);
        let side = |i: usize| Tests {
            depth: depth.zip(deep),
            depth_write: d.raster.depth_write,
            stencil: stencil
                .zip(d.raster.stencil)
                .map(|(s, sides)| (s, sides[i], d.stencil_reference[i]))
                .filter(|(_, side, _)| !side.is_idle()),
        };
        let mut scene = Scene {
            pool,
            d,
            shader: shaders.fragment,
            bound: &bound,
            varyings: &varyings,
            flat: &flat,
            paints,
            tests: [side(0), side(1)],
            corners: 3,
            shapes: Vec::new(),
            planes: Vec::new(),
            counts,
            passed: &passed,
            wide: has_wide() && !all.iter().any(|s| s.compile == Compile::Never),
        };
        let mut captured_before = 0;
        for instance in 0..d.instances {
            let Made { shaded, order, corners } =
                shaders.vertices.run(pool, &bound, d, &fed, &varyings, &listed, instance)?;
            if let Some(capture) = &d.capture {
                let before = captured_before;
                captured_before += order.len() as u64;
                written.extend(vertex::captured(
                    capture,
                    &linked.captured,
                    &varyings,
                    &shaded,
                    &order,
                    before,
                ));
            }
            if !d.raster.discard {
                scene.corners = corners;
                scene.shapes(&shaded, &order);
            }
            if let Some(made) = d.made {
                made.fetch_add((order.len() / corners) as u64, Ordering::Relaxed);
            }
        }
        scene.paint();
    }
    // The buffers are free only now.
    written.iter().for_each(Capture::store);
    Ok(passed.into_inner())
}

/// Everything that threads share while they draw.
struct Scene<'a> {
    pool: &'a Pool,
    d: &'a Draw<'a>,
    shader: Option<&'a Shader>,
    bound: &'a Bound<'a>,
    varyings: &'a [Varying],
    flat: &'a [bool],
    paints: [Option<Paint>; 8],
    /// For the front and the back.
    tests: [Tests; 2],
    /// Vertices of a primitive.
    corners: usize,
    shapes: Vec<Shape>,
    planes: Vec<Plane>,
    counts: bool,
    passed: &'a AtomicU64,
    /// The processor has the instructions of the second copy of `band`.
    #[cfg_attr(not(target_arch = "x86_64"), expect(dead_code))]
    wide: bool,
}

impl Scene<'_> {
    /// The place on the screen, the depth, and one divided by the distance.
    fn on_screen(&self, p: &[f32; 4]) -> [f32; 4] {
        let (v, (near, far)) = (self.d.viewport, self.d.depth_range);
        let w = 1.0 / p[3];
        let half = |c: f32, start: i32, size: i32| (c * w * 0.5 + 0.5) * size as f32 + start as f32;
        [half(p[0], v.x, v.width), half(p[1], v.y, v.height), near + (p[2] * w * 0.5 + 0.5) * (far - near), w]
    }

    /// Makes shapes from the vertices of whole primitives.
    fn shapes(&mut self, shaded: &[f32], order: &[u32]) {
        let stride = HEAD + self.varyings.len();
        let vertex = |i: u32| &shaded[i as usize * stride..][..stride];
        let place = |v: &[f32]| [v[0], v[1], v[2], v[3]];
        let view = self.d.viewport;
        let corners = self.corners;
        // Triangles end at the edge of the viewport by themselves. Lines have to be cut there.
        let guard =
            if corners == 2 { 1.0 } else { (16000.0 / view.width.max(view.height).max(1) as f32).max(1.0) };
        for (number, one) in order.chunks_exact(corners).enumerate() {
            if self.shapes.len() >= BATCH {
                self.paint();
            }
            let places = [0, 1, 2].map(|i| place(vertex(one[i.min(corners - 1)])));
            if is_outside(&places[..corners], if corners == 1 { 1.0 } else { guard }) {
                continue;
            }
            let numbers = [0, 1, 2].map(|i| &vertex(one[i.min(corners - 1)])[HEAD..]);
            let first = self.shapes.len();
            if corners == 1 {
                let size = vertex(one[0])[4].clamp(1.0, MOST_POINT);
                let at = self.on_screen(&places[0]);
                self.shapes.push(point(at, numbers[0], self.flat, size, &mut self.planes));
            } else if places[..corners].iter().all(|p| is_inside(p, guard)) {
                self.add(&places[..corners], &numbers[..corners]);
            } else {
                self.cut(&places[..corners], &numbers[..corners], guard);
            }
            self.shapes[first..].iter_mut().for_each(|s| s.primitive = number as u32);
        }
    }

    fn cut(&mut self, places: &[[f32; 4]], numbers: &[&[f32]], guard: f32) {
        let whole = places.iter().zip(numbers);
        let whole = whole.map(|(p, n)| Corner { place: *p, numbers: n.to_vec() }).collect();
        let mut cut = clip(whole, guard);
        // Numbers that are not mixed come from the last corner, whatever was cut.
        let last = numbers[numbers.len() - 1];
        for c in &mut cut {
            for (i, _) in self.flat.iter().enumerate().filter(|(_, f)| **f) {
                c.numbers[i] = last[i];
            }
        }
        if places.len() == 2 {
            if let [a, b] = &cut[..] {
                self.add(&[a.place, b.place], &[&a.numbers, &b.numbers]);
            }
            return;
        }
        for i in 1..cut.len().saturating_sub(1) {
            let three = [&cut[0], &cut[i], &cut[i + 1]];
            self.add(&three.map(|c| c.place), &three.map(|c| &c.numbers[..]));
        }
    }

    /// Adds a line or a triangle that lies in front of the eye.
    fn add(&mut self, places: &[[f32; 4]], numbers: &[&[f32]]) {
        let raster = self.d.raster;
        if let ([a, b], [na, nb]) = (places, numbers) {
            let ends = [self.on_screen(a), self.on_screen(b)];
            self.shapes.extend(line(
                ends,
                [na, nb],
                self.flat,
                self.d.line_width.min(LINE_WIDTH),
                &mut self.planes,
            ));
            return;
        }
        let corners = [0, 1, 2].map(|i| self.on_screen(&places[i]));
        let before = self.planes.len();
        let made = triangle(corners, [0, 1, 2].map(|i| numbers[i]), self.flat, &mut self.planes);
        let Some(mut shape) = made else { return };
        shape.front ^= raster.clockwise;
        let culled = match raster.cull {
            None => false,
            Some(Culled::Front) => shape.front,
            Some(Culled::Back) => !shape.front,
            Some(Culled::Both) => true,
        };
        if culled {
            self.planes.truncate(before);
            return;
        }
        if let Some([factor, units, most]) = raster.offset {
            let is_short = self.tests[0].depth.is_some_and(|(s, _)| s.format == Format::Depth16);
            let unit = if is_short { 1.0 / 65536.0 } else { 1.0 / 16_777_216.0 };
            let slope = shape.z[1].abs().max(shape.z[2].abs());
            let offset = slope * f32::from_bits(factor) + unit * f32::from_bits(units);
            let most = f32::from_bits(most);
            shape.z[0] += match most {
                _ if most > 0.0 => offset.min(most),
                _ if most < 0.0 => offset.max(most),
                _ => offset,
            };
        }
        self.shapes.push(shape);
    }

    /// Draws the shapes that were collected.
    fn paint(&mut self) {
        let d = self.d;
        let mut area = Rect::new(0, 0, d.target.width as i32, d.target.height as i32).intersect(&d.scissor);
        if self.corners == 3 {
            area = area.intersect(&d.viewport);
        }
        if !area.is_empty() && !self.shapes.is_empty() {
            let pixels = |s: &Shape| {
                let r = s.bounds.intersect(&area);
                i64::from(r.width) * i64::from(r.height)
            };
            let count: i64 = self.shapes.iter().map(pixels).sum();
            let least = self.shapes.iter().map(|s| s.bounds.y).min().unwrap_or(0).max(area.y);
            let most = self.shapes.iter().map(|s| s.bounds.y + s.bounds.height).max().unwrap_or(0);
            let most = most.min(area.y + area.height);
            let used = Rect::new(area.x, least, area.width, most - least);
            if let Some(shader) = self.shader {
                let rows = self.rows().is_some();
                let shaded = self.shapes.iter().filter(|s| !rows || !Rows::is_flat(s));
                shader.expect(shaded.map(pixels).sum::<i64>() as u64 / 4);
            }
            let helpers = (count / LARGE) as usize;
            if helpers == 0 || self.pool.threads() == 1 {
                self.band(&used);
            } else {
                // Each thread takes some rows. All of them see the shapes in their order.
                const ROWS: i32 = 16;
                let first = used.y.div_euclid(ROWS);
                let bands = (used.y + used.height - 1).div_euclid(ROWS) - first + 1;
                self.pool.run(bands.max(0) as usize, helpers, &|i| {
                    let band = Rect::new(used.x, (first + i as i32) * ROWS, used.width, ROWS);
                    self.band(&band.intersect(&used));
                });
            }
        }
        self.shapes.clear();
        self.planes.clear();
    }

    fn band(&self, area: &Rect) {
        #[cfg(target_arch = "x86_64")]
        if self.wide {
            // SAFETY: the processor has the instructions.
            return unsafe { self.wide_band(area) };
        }
        self.any_band(area);
    }

    /// The same, compiled with wider vectors.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn wide_band(&self, area: &Rect) {
        self.any_band(area);
    }

    #[inline(always)]
    fn any_band(&self, area: &Rect) {
        let four = self.d.target.samples > 1;
        let samples: &[(i64, i64)] = if four { &FOUR_SAMPLES } else { &ONE_SAMPLE };
        let rows = self.rows();
        let mut painter = None;
        for shape in &self.shapes {
            if shape.bounds.intersect(area).is_empty() {
                continue;
            }
            let mut started = false;
            let mut rest = |area: &Rect| {
                let painter = painter.get_or_insert_with(|| Painter::new(self, samples));
                if !std::mem::replace(&mut started, true) {
                    painter.start(shape);
                }
                cover(shape, area, samples, |x, y, c| painter.pixels(shape, x, y, c));
            };
            let done = rows.as_ref().is_some_and(|r| {
                if four {
                    r.draw_groups(&self.planes, shape, area, &mut rest)
                } else {
                    r.draw(&self.planes, shape, area)
                }
            });
            if !done {
                rest(area);
            }
        }
        if let Some(painter) = painter {
            self.passed.fetch_add(painter.passed, Ordering::Relaxed);
            self.shader.into_iter().for_each(|s| s.count(&painter.machine));
        }
    }

    /// The short way for draws that only put colors into one picture.
    fn rows(&self) -> Option<Rows<'_>> {
        let (d, plain) = (self.d, self.shader?.plain.as_ref()?);
        let raster = d.raster;
        // All samples of a pixel must have the same fate.
        let alike = if d.target.samples > 1 {
            let each = raster.each_sample || self.varyings.iter().any(|v| v.each);
            raster.sample_mask & 15 == 15 && !raster.alpha_to_coverage && !each
        } else {
            raster.sample_mask & 1 != 0
        };
        let has_stencil = self.tests.iter().any(|t| t.stencil.is_some());
        if has_stencil || !alike || self.counts || self.paints[1..].iter().any(Option::is_some) {
            return None;
        }
        let paint = self.paints[0].as_ref()?;
        let [front, _] = &self.tests;
        let depth = front.depth.map(|(surface, test)| (surface, front.depth_write, test));
        Rows::new(plain, &self.bound.pictures, paint, depth, &self.bound.parts[..], self.varyings)
    }
}

/// What a thread needs to draw pixels.
struct Painter<'a> {
    scene: &'a Scene<'a>,
    samples: &'a [(i64, i64)],
    inputs: Vec<Lanes>,
    outputs: Vec<Lanes>,
    #[expect(dead_code, reason = "only the frame knows where it is")]
    memory: Vec<Lanes>,
    /// Points to the three lists above, which stay where they are. None without a shader.
    frame: Option<Frame>,
    machine: Machine,
    /// The numbers that the shader reads, with their place among the planes.
    read: Vec<(usize, Varying)>,
    /// The tests come before the shader.
    early: bool,
    /// The shader gives the depth, so nobody knows it before.
    own_depth: bool,
    /// The shader reads its place, the place in a point, and which samples it has.
    reads: [bool; 3],
    /// The shader runs for each sample of a pixel.
    each: bool,
    /// The pictures with several samples that are drawn into.
    marked: Vec<Surface>,
    /// Nothing that belongs to the draw, or to the shape, tells the samples of a pixel apart.
    alike: [bool; 2],
    /// Samples for each one that is drawn.
    weight: u64,
    passed: u64,
}

#[inline(always)]
fn at(plane: &Plane, x: &Floats, y: &Floats) -> Floats {
    std::array::from_fn(|i| plane[0] + plane[1] * x[i] + plane[2] * y[i])
}

impl<'a> Painter<'a> {
    fn new(scene: &'a Scene<'a>, samples: &'a [(i64, i64)]) -> Self {
        let (mut read, mut memory, mut early, mut machine) = (Vec::new(), 0, true, Machine::default());
        let own_depth = scene.shader.is_some_and(|s| s.code.outputs.has(output::DEPTH));
        if let Some(s) = scene.shader {
            let c = &s.code;
            read = scene.varyings.iter().copied().enumerate().filter(|(_, v)| c.inputs.has(v.at)).collect();
            let decides = c.discards
                || own_depth
                || c.outputs.has(output::COVERAGE)
                || scene.d.raster.alpha_to_coverage
                || s.acts;
            early = c.early_tests || !decides;
            memory = s.prepare(&mut machine);
        }
        let reads = [input::POSITION, input::POINT, input::COVERAGE].map(|first| {
            let count = if first == input::POSITION { 4 } else { 2 };
            scene.shader.is_some_and(|s| (first..first + count).any(|i| s.code.inputs.has(i)))
        });
        let raster = scene.d.raster;
        let own_mask = scene.shader.is_some_and(|s| s.code.outputs.has(output::COVERAGE));
        let has_own = scene.shader.is_some_and(|s| s.code.inputs.has(input::SAMPLE));
        let wanted = has_own || raster.each_sample || read.iter().any(|(_, v)| v.each);
        let each = samples.len() > 1 && wanted;
        let alike =
            raster.sample_mask & 15 == 15 && !(raster.alpha_to_coverage || own_mask || each || reads[2]);
        let mut marked: Vec<Surface> = Vec::new();
        let tested = scene.tests.iter().flat_map(|t| [t.depth.map(|d| d.0), t.stencil.map(|s| s.0)]);
        let painted = scene.paints.iter().flatten().map(|p| *p.surface());
        for surface in painted.chain(tested.flatten()).filter(|s| s.marks.is_some()) {
            // Depth and stencil share a picture.
            if marked.iter().all(|m| m.at != surface.at) {
                marked.push(surface);
            }
        }
        let mut inputs = vec![[0; 4]; input::COUNT];
        let mut outputs = vec![[0; 4]; output::COUNT];
        let mut memory = vec![[0; 4]; memory];
        let lists = (inputs.as_mut_ptr(), outputs.as_mut_ptr(), memory.as_mut_ptr());
        let frame = scene.shader.map(|s| scene.bound.frame(s, lists.0, lists.1, lists.2));
        Self {
            scene,
            samples,
            inputs,
            outputs,
            memory,
            frame,
            machine,
            read,
            early,
            own_depth,
            reads,
            each,
            marked,
            alike: [alike; 2],
            weight: 1,
            passed: 0,
        }
    }

    /// Sets the inputs that are the same for a whole shape.
    fn start(&mut self, shape: &Shape) {
        for (i, v) in self.read.iter().filter(|(_, v)| v.flat) {
            self.inputs[v.at as usize] = [self.scene.planes[shape.planes + i][0].to_bits(); 4];
        }
        self.inputs[input::FRONT as usize] = [if shape.front { TRUE } else { 0 }; 4];
        self.inputs[input::PRIMITIVE as usize] = [shape.primitive; 4];
        let is_even = shape.z[1] == 0.0 && shape.z[2] == 0.0;
        self.alike[1] = is_even || self.own_depth || self.scene.tests[0].depth.is_none();
    }

    #[inline(always)]
    fn pixels(&mut self, shape: &Shape, x: i32, y: i32, coverage: &Coverage) {
        let scene = self.scene;
        let mut coverage = *coverage;
        let count = self.samples.len();
        let (dx, dy) = ((x - shape.origin.0) as f32, (y - shape.origin.1) as f32);
        let (px, py) = ([dx, dx + 1.0, dx, dx + 1.0], [dy, dy, dy + 1.0, dy + 1.0]);
        let clamped = |z: Floats| z.map(|z| z.clamp(0.0, 1.0));
        let mut z = [clamped(at(&shape.z, &px, &py)); 4];
        let mut one = count == 1;
        if count > 1 {
            // Most groups lie in the middle of a shape and have only seen shapes like it. One sample stands for all of them.
            one = self.alike == [true; 2]
                && coverage[1..].iter().all(|c| *c == coverage[0])
                && !self.marked.iter().any(|s| s.is_split(x, y));
            if !one {
                self.marked.iter().for_each(|s| s.split(x, y));
            }
            self.weight = if one { count as u64 } else { 1 };
        }
        if one {
            coverage[1..].fill([0; 4]);
        } else {
            for (z, (sx, sy)) in z.iter_mut().zip(self.samples) {
                let (sx, sy) = ((*sx as f32 - 128.0) / 256.0, (*sy as f32 - 128.0) / 256.0);
                *z = clamped(at(&shape.z, &px.map(|x| x + sx), &py.map(|y| y + sy)));
            }
        }
        for (s, cover) in coverage.iter_mut().enumerate().take(count) {
            if scene.d.raster.sample_mask >> s & 1 == 0 {
                *cover = [0; 4];
            }
        }
        let tests = &scene.tests[usize::from(!shape.front)];
        // Pixels that fail before the shader do not need it. Those that the shader decides about get the real test later.
        if self.early || !self.own_depth {
            tests.run(x, y, &mut coverage, &z, self.early);
        }
        if is_empty(&coverage) {
            return;
        }
        let Some(shader) = scene.shader else {
            self.count(&coverage);
            return;
        };
        for s in 0..if self.each { count } else { 1 } {
            let (mut own, mut shift) = (coverage, (0.0, 0.0));
            if self.each {
                if own[s] == [0; 4] {
                    continue;
                }
                (0..4).filter(|i| *i != s).for_each(|i| own[i] = [0; 4]);
                let (sx, sy) = self.samples[s];
                shift = ((sx as f32 - 128.0) / 256.0, (sy as f32 - 128.0) / 256.0);
                self.inputs[input::SAMPLE as usize] = [s as u32; 4];
            }
            let places = [px.map(|v| v + shift.0), py.map(|v| v + shift.1)];
            self.shade(shader, shape, tests, (x, y), &places, own, z);
        }
    }

    /// Runs the shader for four pixels. `places` is where in the shape they are.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)] // All of them differ from call to call.
    fn shade(
        &mut self,
        shader: &Shader,
        shape: &Shape,
        tests: &Tests,
        (x, y): (i32, i32),
        [px, py]: &[Floats; 2],
        coverage: Coverage,
        z: [Floats; 4],
    ) {
        let scene = self.scene;
        let live: Lanes = std::array::from_fn(|i| coverage.iter().fold(0, |all, c| all | c[i]));
        let near = at(&shape.w, px, py);
        let w = near.map(|v| 1.0 / v);
        for (i, v) in self.read.iter().filter(|(_, v)| !v.flat) {
            let n = at(&scene.planes[shape.planes + i], px, py);
            self.inputs[v.at as usize] = std::array::from_fn(|i| (n[i] * w[i]).to_bits());
        }
        let [place, point, mask] = self.reads;
        if place {
            let place = input::POSITION as usize;
            let (left, low) = (shape.origin.0 as f32 + 0.5, shape.origin.1 as f32 + 0.5);
            self.inputs[place] = px.map(|v| (v + left).to_bits());
            self.inputs[place + 1] = py.map(|v| (v + low).to_bits());
            let first = coverage.iter().position(|c| *c != [0; 4]).unwrap_or(0);
            self.inputs[place + 2] = z[first].map(f32::to_bits);
            self.inputs[place + 3] = near.map(f32::to_bits);
        }
        if let (true, Some([s, t])) = (point, &shape.sprite) {
            self.inputs[input::POINT as usize] = at(s, px, py).map(f32::to_bits);
            self.inputs[input::POINT as usize + 1] = at(t, px, py).map(f32::to_bits);
        }
        self.inputs[input::LIVE as usize] = live;
        if mask {
            let mask = |i: usize| coverage.iter().enumerate().fold(0, |all, (s, c)| all | (c[i] & 1) << s);
            self.inputs[input::COVERAGE as usize] = [0, 1, 2, 3].map(mask);
        }
        if let Some(frame) = &self.frame {
            // SAFETY: the frame has the sizes that the shader says, and the parts of uniforms were made long enough.
            unsafe { shader.run(&mut self.machine, frame, 0) };
        }
        self.finish(shader, tests, x, y, coverage, z);
    }

    /// Everything behind the shader.
    #[inline(always)]
    fn finish(
        &mut self,
        shader: &Shader,
        tests: &Tests,
        x: i32,
        y: i32,
        mut coverage: Coverage,
        mut z: [Floats; 4],
    ) {
        let (scene, out, code) = (self.scene, &self.outputs, &shader.code);
        if code.discards {
            let gone = out[output::GONE as usize];
            coverage.iter_mut().for_each(|c| c.iter_mut().zip(gone).for_each(|(c, g)| *c &= !g));
        }
        if code.outputs.has(output::COVERAGE) {
            let given = out[output::COVERAGE as usize];
            for (s, c) in coverage.iter_mut().enumerate() {
                c.iter_mut().zip(given).filter(|(_, g)| g >> s & 1 == 0).for_each(|(c, _)| *c = 0);
            }
        }
        if scene.d.raster.alpha_to_coverage && self.samples.len() > 1 {
            let alpha = out[3].map(|a| (f32::from_bits(a).clamp(0.0, 1.0) * 4.0).round() as usize);
            for (s, c) in coverage.iter_mut().enumerate() {
                c.iter_mut().zip(alpha).filter(|(_, a)| s >= *a).for_each(|(c, _)| *c = 0);
            }
        }
        if !self.early {
            if code.outputs.has(output::DEPTH) {
                z = [out[output::DEPTH as usize].map(|v| f32::from_bits(v).clamp(0.0, 1.0)); 4];
            }
            tests.run(x, y, &mut coverage, &z, true);
        }
        if is_empty(&coverage) {
            return;
        }
        self.count(&coverage);
        for (i, paint) in scene.paints.iter().enumerate() {
            let Some(paint) = paint.as_ref().filter(|_| code.outputs.has(i as u32 * 4)) else { continue };
            let colors = [0, 1, 2, 3].map(|c| self.outputs[i * 4 + c]);
            paint.store(x, y, &coverage[..self.samples.len()], &colors, &scene.d.blend_color);
        }
    }

    fn count(&mut self, coverage: &Coverage) {
        if self.scene.counts {
            self.passed += coverage.iter().flatten().filter(|c| **c != 0).count() as u64 * self.weight;
        }
    }
}
