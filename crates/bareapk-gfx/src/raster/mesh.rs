//! Triangles with colours and texture positions at their corners.

use super::blend::{BlendMode, blend};
use super::lanes::{Lanes, N, Quad};
use crate::geom::{IRect, Matrix, Point, Rect};
use crate::shader::runtime::PreparedPixels;
use crate::shader::{Coords, Prepared};

/// Triangles in device space.
#[derive(Debug)]
pub(crate) struct Mesh {
    pub points: Vec<Point>,
    /// Where each corner reads the shader, in the space of the shader. Empty when the shader follows the device.
    pub texture: Vec<Point>,
    /// Premultiplied, in the colour space of the target. May be empty.
    pub colors: Vec<[f32; 4]>,
    /// Three for each triangle.
    pub indices: Vec<u32>,
    pub shader: Option<Prepared>,
    /// Mixes the shader (as source) with the colours (as destination).
    pub mode: BlendMode,
    /// The colour of a mesh without colours and shader.
    pub color: [f32; 4],
    /// The program of the app for each pixel, the numbers for it at each corner, and whether its colour counts.
    pub program: Option<(PreparedPixels, Vec<f32>, bool)>,
}

impl Mesh {
    pub fn bounds(&self) -> Rect {
        Rect::around(&self.points)
    }

    /// Calls `f` with runs of pixels and their colours. A pixel belongs to a triangle when its centre is inside.
    /// A centre on an edge that two triangles share belongs to one of them.
    pub fn spans(&self, r: IRect, mut f: impl FnMut(i32, i32, usize, &mut Quad)) {
        for t in self.indices.as_chunks::<3>().0 {
            let ids = t.map(|i| i as usize);
            let p = ids.map(|i| self.points[i]);
            let area = (p[1] - p[0]).cross(p[2] - p[0]);
            if area == 0.0 || !area.is_finite() {
                continue;
            }
            let low = p[0].y.min(p[1].y).min(p[2].y);
            let high = p[0].y.max(p[1].y).max(p[2].y);
            let top = ((low - 0.5).ceil().max(r.top as f32)) as i32;
            let bottom = ((high - 0.5).ceil().min(r.bottom as f32)) as i32;
            for y in top..bottom {
                let cy = y as f32 + 0.5;
                let (mut left, mut right) = (f32::MAX, f32::MIN);
                for i in 0..3 {
                    let (a, b) = (p[i], p[(i + 1) % 3]);
                    // From the upper end down, so that both triangles of an edge compute the same crossing.
                    let (a, b) = if a.y <= b.y { (a, b) } else { (b, a) };
                    if a.y <= cy && cy < b.y {
                        let x = a.x + (b.x - a.x) * ((cy - a.y) / (b.y - a.y));
                        left = left.min(x);
                        right = right.max(x);
                    }
                }
                if left > right {
                    continue;
                }
                let first = ((left - 0.5).ceil().max(r.left as f32)) as i32;
                let last = ((right - 0.5).ceil().min(r.right as f32)) as i32;
                let mut x = first;
                while x < last {
                    let n = ((last - x) as usize).min(N);
                    let mut q = self.colors_at(&ids, &p, area, x, y, n);
                    f(x, y, n, &mut q);
                    x += n as i32;
                }
            }
        }
    }

    fn colors_at(&self, ids: &[usize; 3], p: &[Point; 3], area: f32, x: i32, y: i32, n: usize) -> Quad {
        let mut at = Coords::default();
        at.pixels(x, y);
        // The weights of the second and the third corner change by a fixed step along the row.
        let k = 1.0 / area;
        let from = at.point(0) - p[0];
        let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
        let (w1, d1) = (from.cross(e2) * k, e2.y * k);
        let (w2, d2) = (e1.cross(from) * k, -e1.y * k);
        let weights = |i: usize| (w1 + d1 * i as f32, w2 + d2 * i as f32);
        let mut shaded = Quad::splat(self.color);
        if let Some((program, values, has_color)) = &self.program {
            let width = program.width();
            let mut lanes = vec![Lanes::default(); width];
            for (k, lane) in lanes.iter_mut().enumerate() {
                let v = ids.map(|i| values[i * width + k]);
                for i in 0..n {
                    let (a, b) = weights(i);
                    lane.0[i] = v[0] + (v[1] - v[0]) * a + (v[2] - v[0]) * b;
                }
            }
            let (at, color) = program.eval(&lanes, n);
            if let Some(s) = &self.shader {
                s.eval(&at, n, &mut shaded);
            }
            if *has_color {
                blend(self.mode, &mut shaded, &color, n);
            }
            return shaded;
        }
        if let Some(s) = &self.shader {
            if self.texture.is_empty() {
                s.eval(&at, n, &mut shaded);
            } else {
                let t = ids.map(|i| self.texture[i]);
                for i in 0..n {
                    let (a, b) = weights(i);
                    let v = t[0] + (t[1] - t[0]) * a + (t[2] - t[0]) * b;
                    at.x.0[i] = v.x;
                    at.y.0[i] = v.y;
                }
                s.eval(&at, n, &mut shaded);
            }
        }
        if self.colors.is_empty() {
            return shaded;
        }
        let c = ids.map(|i| self.colors[i]);
        let mut mixed = Quad::default();
        for i in 0..n {
            let (a, b) = weights(i);
            mixed
                .set(i, std::array::from_fn(|k| c[0][k] + (c[1][k] - c[0][k]) * a + (c[2][k] - c[0][k]) * b));
        }
        if self.shader.is_none() {
            return mixed;
        }
        blend(self.mode, &mut shaded, &mixed, n);
        shaded
    }
}

/// The positions of corners that a matrix moves.
pub(crate) fn moved(points: &[Point], m: &Matrix) -> Vec<Point> {
    points.iter().map(|p| m.map_point(*p)).collect()
}
