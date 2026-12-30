//! Vertices for a graphics card that the processor makes, because the card has no way to do it: those of wide lines, and those
//! of programs with tessellation or a geometry shader.

use std::sync::atomic::Ordering;

use super::Captures;
use super::bind::{Bound, Locks};
use super::pool::Pool;
use super::raster::{Corner, clip, is_inside, is_outside};
use super::vertex::{self, HEAD, Varying};
use crate::device::Draw;
use crate::device::driver::MOST_POINT;
use crate::glsl::lower::passed;

/// Triangles for the card.
pub struct Passed {
    /// Each corner has the four numbers of its place, and then four for each location of [`passed`]. The place is that of
    /// the graphics card: `y` goes down, and the depth starts at 0.
    pub numbers: Vec<f32>,
    /// They stand for triangles of the app, and not for points or lines, which have no back.
    pub are_shapes: bool,
}

/// Writes corners in the form for the card.
struct Writer<'a> {
    /// Where the numbers of each location come from.
    sources: Vec<[Option<usize>; 4]>,
    varyings: &'a [Varying],
    reversed: bool,
    out: Vec<f32>,
}

impl Writer<'_> {
    fn put(&mut self, p: &[f32; 4], numbers: &[f32]) {
        let z = if self.reversed { p[3] - p[2] } else { p[2] + p[3] };
        self.out.extend([p[0], -p[1], z * 0.5, p[3]]);
        for s in &self.sources {
            self.out.extend(s.map(|i| i.map_or(0.0, |i| numbers[i])));
        }
    }

    /// Two triangles between two places that are moved apart.
    fn square(&mut self, [a, b]: [&Corner; 2], by: [f32; 2]) {
        for (c, way) in [(a, -1.0), (b, -1.0), (b, 1.0), (a, -1.0), (b, 1.0), (a, 1.0)] {
            let mut p = c.place;
            (p[0], p[1]) = (p[0] + way * by[0] * p[3], p[1] + way * by[1] * p[3]);
            self.put(&p, &c.numbers);
        }
    }

    fn line(&mut self, ends: [&[f32]; 2], width: f32, size: [f32; 2], guard: f32) {
        let places = ends.map(|v| [v[0], v[1], v[2], v[3]]);
        if is_outside(&places, guard) {
            return;
        }
        let corner = |i: usize| Corner { place: places[i], numbers: ends[i][HEAD..].to_vec() };
        let mut cut = vec![corner(0), corner(1)];
        if !places.iter().all(|p| is_inside(p, guard)) {
            cut = clip(cut, guard);
        }
        let [a, b] = &mut cut[..] else { return };
        // Numbers that are not mixed come from the last corner, whatever was cut.
        for (i, _) in self.varyings.iter().enumerate().filter(|(_, v)| v.flat) {
            (a.numbers[i], b.numbers[i]) = (ends[1][HEAD + i], ends[1][HEAD + i]);
        }
        let (a, b) = (&*a, &*b);
        let across = [0, 1].map(|c| ((b.place[c] / b.place[3] - a.place[c] / a.place[3]) * size[c]).abs());
        // The line becomes wide in the direction in which it is short.
        let by = if across[0] >= across[1] { [0.0, width / size[1]] } else { [width / size[0], 0.0] };
        self.square([a, b], by);
    }

    fn point(&mut self, vertex: &[f32], size: [f32; 2]) {
        let wide = vertex[4].clamp(1.0, MOST_POINT);
        let mut place = [vertex[0], vertex[1], vertex[2], vertex[3]];
        let numbers = vertex[HEAD..].to_vec();
        let half = wide / size[0] * place[3];
        place[0] -= half;
        let left = Corner { place, numbers };
        place[0] += 2.0 * half;
        let right = Corner { place, numbers: left.numbers.clone() };
        self.square([&left, &right], [0.0, wide / size[1]]);
    }
}

impl Captures {
    /// Makes the triangles of a draw. `reversed` turns the depth around. The bytes of all buffers have to be up to date.
    pub fn pass(&self, d: &Draw<'_>, width: f32, reversed: bool) -> Result<Passed, String> {
        let linked = d.resources.program.linked();
        let varyings = vertex::varyings(linked);
        let sources = passed(linked)
            .iter()
            .map(|s| {
                let at = u32::from(s.location) * 4;
                [0, 1, 2, 3].map(|c| varyings.iter().position(|v| v.at == at + c))
            })
            .collect();
        let mut locks = Locks::default();
        let target = Some((d.target, d.viewport, d.depth_range));
        let bound = Bound::new(&mut locks, &d.resources, &self.0.all(), target);
        let fed = vertex::feed(&mut locks, d.attributes, self.0.first());
        let listed = vertex::list(d.topology, &d.vertices, d.restart);
        let stride = HEAD + varyings.len();
        let size = [d.viewport.width.max(1) as f32, d.viewport.height.max(1) as f32];
        let guard = (16000.0 / size[0].max(size[1])).max(1.0);
        let pool = Pool::new(1);
        let mut to = Writer { sources, varyings: &varyings, reversed, out: Vec::new() };
        let mut are_shapes = false;
        for instance in 0..d.instances {
            let made = self.0.run(&pool, &bound, d, &fed, &varyings, &listed, instance)?;
            are_shapes = made.corners == 3;
            if let Some(count) = d.made {
                count.fetch_add((made.order.len() / made.corners) as u64, Ordering::Relaxed);
            }
            for one in made.order.chunks_exact(made.corners) {
                let vertex = |i: usize| &made.shaded[one[i] as usize * stride..][..stride];
                match made.corners {
                    1 => to.point(vertex(0), size),
                    2 => to.line([vertex(0), vertex(1)], width, size, guard),
                    _ => {
                        // The card takes numbers that are not mixed from the first corner, and OpenGL from the last one.
                        for i in [2, 0, 1] {
                            let v = vertex(i);
                            to.put(&[v[0], v[1], v[2], v[3]], &v[HEAD..]);
                        }
                    }
                }
            }
        }
        Ok(Passed { numbers: to.out, are_shapes })
    }
}
