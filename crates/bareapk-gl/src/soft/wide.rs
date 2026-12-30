//! Turns wide lines into triangles, for a graphics card that has thin lines only.

use super::Captures;
use super::bind::{Bound, Locks};
use super::pool::Pool;
use super::raster::{Corner, clip, is_inside, is_outside};
use super::vertex::{self, HEAD};
use crate::device::Draw;
use crate::glsl::lower::passed;

impl Captures {
    /// Triangles for the lines of a draw. Each corner has the four numbers of its place, and then four for each location of
    /// [`passed`]. The place is that of the graphics card: `y` goes down, and the depth starts at 0. `reversed` turns the
    /// depth around. The bytes of all buffers have to be up to date.
    pub fn lines(&self, d: &Draw<'_>, width: f32, reversed: bool) -> Vec<f32> {
        let linked = d.resources.program.linked();
        let varyings = vertex::varyings(linked);
        // Where the numbers of each location come from.
        let sources: Vec<[Option<usize>; 4]> = passed(linked)
            .iter()
            .map(|s| {
                let at = u32::from(s.location) * 4;
                [0, 1, 2, 3].map(|c| varyings.iter().position(|v| v.at == at + c))
            })
            .collect();
        let mut locks = Locks::default();
        let target = Some((d.target, d.viewport, d.depth_range));
        let bound = Bound::new(&mut locks, &d.resources, &[&self.0], target);
        let fed = vertex::feed(&mut locks, d.attributes, &self.0);
        let listed = vertex::list(&d.vertices, d.restart);
        let order = vertex::primitives(d.topology, &listed);
        let stride = HEAD + varyings.len();
        let size = [d.viewport.width.max(1) as f32, d.viewport.height.max(1) as f32];
        let guard = (16000.0 / size[0].max(size[1])).max(1.0);
        let pool = Pool::new(1);
        let mut out = Vec::new();
        for instance in 0..d.instances {
            let shaded = vertex::shade(&pool, &self.0, &bound, &fed, &varyings, &listed.numbers, instance);
            for line in order.as_chunks::<2>().0 {
                let ends = line.map(|i| &shaded[i as usize * stride..][..stride]);
                let places = ends.map(|v| [v[0], v[1], v[2], v[3]]);
                if is_outside(&places, guard) {
                    continue;
                }
                let corner = |i: usize| Corner { place: places[i], numbers: ends[i][HEAD..].to_vec() };
                let mut cut = vec![corner(0), corner(1)];
                if !places.iter().all(|p| is_inside(p, guard)) {
                    cut = clip(cut, guard);
                }
                let [a, b] = &mut cut[..] else { continue };
                // Numbers that are not mixed come from the last corner, whatever was cut.
                for (i, _) in varyings.iter().enumerate().filter(|(_, v)| v.flat) {
                    (a.numbers[i], b.numbers[i]) = (ends[1][HEAD + i], ends[1][HEAD + i]);
                }
                let (a, b) = (&*a, &*b);
                let across =
                    [0, 1].map(|c| ((b.place[c] / b.place[3] - a.place[c] / a.place[3]) * size[c]).abs());
                // The line becomes wide in the direction in which it is short.
                let side = usize::from(across[0] >= across[1]);
                let half = width / size[side];
                let mut put = |c: &Corner, by: f32| {
                    let mut p = c.place;
                    p[side] += by * p[3];
                    let z = if reversed { p[3] - p[2] } else { p[2] + p[3] };
                    out.extend([p[0], -p[1], z * 0.5, p[3]]);
                    for s in &sources {
                        out.extend(s.map(|i| i.map_or(0.0, |i| c.numbers[i])));
                    }
                };
                for (c, by) in [(a, -half), (b, -half), (b, half), (a, -half), (b, half), (a, half)] {
                    put(c, by);
                }
            }
        }
        out
    }
}
