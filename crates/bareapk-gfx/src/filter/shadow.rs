//! Shadows of raised shapes: a soft one from light everywhere and a sharper one from a lamp above.

use std::sync::{Arc, Mutex, PoisonError};

use crate::geom::{IRect, Matrix, Point, RRect, Rect, pt};
use crate::path::Path;
use crate::raster::coverage::{Accumulator, Cov};
use crate::raster::scene::Mask;
use crate::raster::shape::Shape;

/// The lamp and the strength of both shadows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub center: [f32; 3],
    pub radius: f32,
    /// From 0 to 1.
    pub ambient_alpha: f32,
    pub spot_alpha: f32,
}

impl Default for Light {
    /// The light of the default theme on a screen that is 1080 pixels wide with 420 dots per inch.
    fn default() -> Light {
        Light { center: [540.0, 0.0, 1575.0], radius: 2100.0, ambient_alpha: 0.039, spot_alpha: 0.19 }
    }
}

/// One of the two shadows in device space: the shape grows by `outset`, and from there the shadow gets dark
/// within `width`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Falloff {
    pub outset: f32,
    pub width: f32,
    /// Scale and move of the shape.
    pub scale: f32,
    pub offset: Point,
}

pub(crate) fn ambient(z: f32) -> Falloff {
    let outset = (z * 0.5).min(300.0);
    Falloff { outset, width: outset * (1.0 + (z / 128.0).max(0.0)), scale: 1.0, offset: Point::ZERO }
}

pub(crate) fn spot(z: f32, light: &Light) -> Falloff {
    let [x, y, lz] = light.center;
    let ratio = (z / (lz - z)).clamp(0.0, 0.95);
    let blur = light.radius * ratio;
    let scale = (lz / (lz - z)).clamp(1.0, 1.95);
    Falloff { outset: blur, width: 2.0 * blur, scale, offset: pt(-ratio * x, -ratio * y) }
}

/// How dark the shadow is at a part of the way in: zero at the border, one inside.
fn darkness(inside: f32) -> f32 {
    let f = 1.0 - inside.clamp(0.0, 1.0);
    ((-4.0 * f * f).exp() - 0.018).max(0.0)
}

struct Curve([u8; 257]);

impl Curve {
    fn new() -> Curve {
        Curve(std::array::from_fn(|i| (darkness(i as f32 / 256.0) * 255.0 + 0.5) as u8))
    }

    #[inline(always)]
    fn at(&self, inside: f32) -> u8 {
        self.0[(inside.clamp(0.0, 1.0) * 256.0) as usize]
    }
}

/// Rectangles start at parts of a pixel that are multiples of this, so that shadows of things that move can be used
/// again. Nobody sees the difference in a soft edge.
const GRID: f32 = 8.0;

/// What a mask of a rounded rectangle depends on.
type Key = [u32; 8];

/// Masks of the last shadows. Cards of a list all have the same one.
static KNOWN: Mutex<Vec<(Key, Arc<Mask>)>> = Mutex::new(Vec::new());

/// Forgets all shadows.
pub fn clear_shadows() {
    *KNOWN.lock().unwrap_or_else(PoisonError::into_inner) = Vec::new();
}
const MOST: usize = 96;

/// The shadow of a rounded rectangle: a mask whose middle is repeated, and the pixels that it fills.
pub(crate) fn of_rrect(r: &RRect, f: &Falloff) -> Option<(Arc<Mask>, IRect)> {
    let radius = r.uniform_radius()? * f.scale + f.outset;
    let b = &r.rect;
    let k = |x: f32, y: f32| pt(x * f.scale + f.offset.x, y * f.scale + f.offset.y);
    let (a, c) = (k(b.left, b.top), k(b.right, b.bottom));
    let rect = Rect::new(a.x, a.y, c.x, c.y).outset(f.outset, f.outset);
    if !rect.is_finite() || f.width <= 0.0 {
        return None;
    }
    let snap = |v: f32| (v * GRID).round() / GRID;
    let rect = Rect::new(snap(rect.left), snap(rect.top), snap(rect.right), snap(rect.bottom));
    let to = rect.round_out();
    if to.is_empty() {
        return None;
    }
    let radius = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    // Behind this distance from the border nothing changes any more.
    let side = radius.max(f.width).ceil() as i32 + 1;
    let (w, h) = (to.width().min(2 * side + 1), to.height().min(2 * side + 1));
    let edges = [
        rect.left - to.left as f32,
        rect.top - to.top as f32,
        to.right as f32 - rect.right,
        to.bottom as f32 - rect.bottom,
    ];
    let key: Key = [
        radius.to_bits(),
        f.width.to_bits(),
        w as u32,
        h as u32,
        edges[0].to_bits(),
        edges[1].to_bits(),
        edges[2].to_bits(),
        edges[3].to_bits(),
    ];
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, m)) = known().iter().find(|m| m.0 == key) {
        return Some((m.clone(), to));
    }
    let mask = Arc::new(rounded(w, h, radius, f.width, edges));
    let mut list = known();
    if list.len() >= MOST {
        list.drain(..MOST / 2);
    }
    list.push((key, mask.clone()));
    Some((mask, to))
}

/// The mask of a rounded rectangle whose edges have these distances from the sides of the mask.
fn rounded(w: i32, h: i32, radius: f32, width: f32, [left, top, right, bottom]: [f32; 4]) -> Mask {
    let curve = Curve::new();
    // The distance of a pixel to the nearer side.
    let near = |i: i32, size: i32, first: f32, last: f32| {
        (i as f32 + 0.5 - first).min((size - i) as f32 - 0.5 - last)
    };
    let xs: Vec<f32> = (0..w).map(|i| near(i, w, left, right)).collect();
    let k = 1.0 / width;
    let mut m = Mask::new(w, h);
    for (y, row) in m.data.chunks_exact_mut(w as usize).enumerate() {
        let dy = near(y as i32, h, top, bottom);
        let v = radius - dy;
        for (o, dx) in row.iter_mut().zip(&xs) {
            let u = radius - dx;
            let d = if u > 0.0 && v > 0.0 { radius - (u * u + v * v).sqrt() } else { dx.min(dy) };
            *o = curve.at(d * k);
        }
    }
    m
}

/// The shadow of any shape. `m` leads to device space, `clip` is what can be seen.
pub(crate) fn of_path(path: &Path, m: &Matrix, f: &Falloff, clip: IRect) -> Option<(Mask, IRect)> {
    let m = Matrix([f.scale, 0.0, f.offset.x, 0.0, f.scale, f.offset.y, 0.0, 0.0, 1.0]).concat(m);
    // A wide shadow is smooth, so a small picture of it is enough.
    let mut shrink = 1;
    while f.width / shrink as f32 > 12.0 && shrink < 32 {
        shrink *= 2;
    }
    let k = 1.0 / shrink as f32;
    let reach = f.outset.max(f.width).ceil() as i32 + 2 * shrink;
    let wide = m.map_rect(&path.bounds()).round_out().outset(reach, reach);
    let out = wide.intersect(&clip);
    // Parts behind the edge of the screen matter as far as the shadow reaches.
    let seen = wide.intersect(&clip.outset(reach, reach));
    if out.is_empty() || f.width <= 0.0 {
        return None;
    }
    let small = Matrix::scale(k, k).concat(&m.post_translate(-seen.left as f32, -seen.top as f32));
    let size = IRect::new(0, 0, (seen.width() + shrink - 1) / shrink, (seen.height() + shrink - 1) / shrink);
    let shape = Shape::new(path, &small, size, true);
    let (w, h) = (size.width() as usize, size.height() as usize);
    let mut cover = vec![0u8; w * h];
    Accumulator::default().run(&shape, 0, h as i32, |y, x, len, c| {
        let row = &mut cover[y as usize * w + x as usize..][..len];
        match c {
            Cov::Full => row.fill(255),
            Cov::Const(c) => row.fill(c),
            Cov::Mask(m) => row.copy_from_slice(m),
        }
    });
    let inside = distance(&cover, w, h, false);
    let outside = distance(&cover, w, h, true);
    let curve = Curve::new();
    // The edge lies half a pixel before the centre of the first pixel on the other side.
    let signed: Vec<f32> = inside
        .iter()
        .zip(&outside)
        .map(|(i, o)| if *o > 0.0 { o.sqrt() - 0.5 } else { 0.5 - i.sqrt() })
        .map(|d| d * shrink as f32)
        .collect();
    let mut mask = Mask::new(out.width(), out.height());
    for (y, row) in mask.data.chunks_exact_mut(out.width() as usize).enumerate() {
        let v = ((out.top - seen.top) as f32 + y as f32 + 0.5) * k - 0.5;
        let y0 = (v.floor().max(0.0) as usize).min(h - 1);
        let y1 = (y0 + 1).min(h - 1);
        let fy = (v - y0 as f32).clamp(0.0, 1.0);
        for (x, o) in row.iter_mut().enumerate() {
            let u = ((out.left - seen.left) as f32 + x as f32 + 0.5) * k - 0.5;
            let x0 = (u.floor().max(0.0) as usize).min(w - 1);
            let x1 = (x0 + 1).min(w - 1);
            let fx = (u - x0 as f32).clamp(0.0, 1.0);
            let line = |y: usize| signed[y * w + x0] + (signed[y * w + x1] - signed[y * w + x0]) * fx;
            let d = line(y0) + (line(y1) - line(y0)) * fy;
            *o = curve.at((d + f.outset) / f.width);
        }
    }
    Some((mask, out))
}

/// The square of the distance from each pixel to the nearest one that is covered (or not, with `empty`).
fn distance(cover: &[u8], w: usize, h: usize, empty: bool) -> Vec<f32> {
    const FAR: f32 = 1e12;
    let mut d: Vec<f32> = cover.iter().map(|c| if (*c < 128) == empty { 0.0 } else { FAR }).collect();
    let mut line = vec![0.0f32; w.max(h)];
    let mut hull = vec![(0usize, 0.0f32); w.max(h) + 1];
    for x in 0..w {
        for y in 0..h {
            line[y] = d[y * w + x];
        }
        lower_parabolas(&mut line[..h], &mut hull);
        for y in 0..h {
            d[y * w + x] = line[y];
        }
    }
    for row in d.chunks_exact_mut(w) {
        lower_parabolas(row, &mut hull);
    }
    d
}

/// Replaces `f` by the minimum of `f(q) + (p - q)^2` over all `q`.
fn lower_parabolas(f: &mut [f32], hull: &mut [(usize, f32)]) {
    let src = f.to_vec();
    let mut k = 0;
    hull[0] = (0, f32::MIN);
    for q in 1..src.len() {
        loop {
            let (v, from) = hull[k];
            let s = ((src[q] + (q * q) as f32) - (src[v] + (v * v) as f32)) / (2 * (q - v)) as f32;
            if s <= from && k > 0 {
                k -= 1;
                continue;
            }
            k += 1;
            hull[k] = (q, s.max(from));
            break;
        }
    }
    let last = k;
    k = 0;
    for (p, o) in f.iter_mut().enumerate() {
        while k < last && hull[k + 1].1 < p as f32 {
            k += 1;
        }
        let v = hull[k].0;
        let d = p as f32 - v as f32;
        *o = d * d + src[v];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_are_exact() {
        let (w, h) = (23, 17);
        let cover: Vec<u8> = (0..w * h).map(|i| if i * 7919 % 31 == 0 { 255 } else { 0 }).collect();
        let d = distance(&cover, w, h, false);
        for y in 0..h {
            for x in 0..w {
                let best = (0..w * h)
                    .filter(|i| cover[*i] == 255)
                    .map(|i| (i % w).abs_diff(x).pow(2) + (i / w).abs_diff(y).pow(2))
                    .min()
                    .unwrap();
                assert_eq!(d[y * w + x], best as f32);
            }
        }
    }

    #[test]
    fn both_ways_agree() {
        let r = RRect::new(Rect::new(60.0, 60.0, 160.0, 140.0), 12.0, 12.0);
        let light = Light { center: [100.0, 0.0, 600.0], radius: 800.0, ..Light::default() };
        for f in [ambient(20.0), spot(12.0, &light)] {
            let (a, ra) = of_rrect(&r, &f).unwrap();
            let clip = IRect::new(0, 0, 300, 300);
            let (b, rb) = of_path(&Path::from_rrect(&r), &Matrix::IDENTITY, &f, clip).unwrap();
            let stretch = |i: i32, size: i32, full: i32| {
                if i < size / 2 {
                    i
                } else if full - i < size - size / 2 {
                    size - (full - i)
                } else {
                    size / 2
                }
            };
            let mut worst = 0;
            for y in 0..300 {
                for x in 0..300 {
                    let p = if ra.contains_point(x, y) {
                        let u = stretch(x - ra.left, a.width, ra.width());
                        a.row(stretch(y - ra.top, a.height, ra.height()))[u as usize]
                    } else {
                        0
                    };
                    let inside = rb.contains_point(x, y);
                    let q = if inside { b.row(y - rb.top)[(x - rb.left) as usize] } else { 0 };
                    worst = worst.max(p.abs_diff(q));
                }
            }
            assert!(worst <= 20, "{f:?}: {worst}");
        }
    }
}
