//! A filled path as lines in device space, cut to the area that is drawn.

use crate::geom::{IRect, Matrix, Point};
use crate::path::Path;
use crate::path::flatten::TOLERANCE;

/// A line that runs down. `dir` tells which way it ran in the path.
#[derive(Clone, Copy, Debug)]
pub struct Edge {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub dir: f32,
}

/// Lines of a shape and how they fill it.
#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub edges: Vec<Edge>,
    /// The pixels that can be covered.
    pub bounds: IRect,
    pub even_odd: bool,
    pub inverse: bool,
    pub aa: bool,
    /// For shapes with many edges: which edges touch which rows.
    pub(super) index: Option<Index>,
}

#[derive(Clone, Debug)]
pub(super) struct Index {
    top: i32,
    starts: Vec<u32>,
    edges: Vec<u32>,
}

/// Rows for one entry of the index.
const STEP: i32 = 32;

impl Shape {
    pub fn new(path: &Path, m: &Matrix, clip: IRect, aa: bool) -> Shape {
        let mut s = Shape {
            edges: Vec::with_capacity(path.points().len() * 2),
            bounds: IRect::EMPTY,
            even_odd: path.fill.is_even_odd(),
            inverse: path.fill.is_inverse(),
            aa,
            index: None,
        };
        if clip.is_empty() {
            return s;
        }
        let mut cutter = Cutter { clip: clip.to_rect(), edges: &mut s.edges, low: f32::MAX, high: f32::MIN };
        path.device_lines(m, TOLERANCE, |a, b| cutter.line(a, b));
        let (low, high) = (cutter.low, cutter.high);
        s.finish(clip, low, high);
        s
    }

    fn finish(&mut self, clip: IRect, low: f32, high: f32) {
        if self.inverse {
            self.bounds = clip;
        } else if !self.edges.is_empty() {
            let top = self.edges.iter().fold(f32::MAX, |m, e| m.min(e.y0));
            let bottom = self.edges.iter().fold(f32::MIN, |m, e| m.max(e.y1));
            self.bounds = crate::geom::Rect::new(low, top, high, bottom).round_out().intersect(&clip);
        }
        if self.edges.len() > 96 && self.bounds.height() > STEP * 2 {
            self.index = Some(Index::new(&self.edges, self.bounds));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }

    /// Calls `f` with each edge that touches the rows.
    pub fn edges_in(&self, top: i32, bottom: i32, mut f: impl FnMut(&Edge)) {
        let (a, b) = (top as f32, bottom as f32);
        let mut check = |e: &Edge| {
            if e.y0 < b && e.y1 > a {
                f(e);
            }
        };
        let Some(ix) = &self.index else {
            self.edges.iter().for_each(check);
            return;
        };
        let last = ix.starts.len() as i32 - 2;
        let first = ((top - ix.top).div_euclid(STEP)).clamp(0, last);
        let end = ((bottom - 1 - ix.top).div_euclid(STEP)).clamp(0, last);
        for slot in first..=end {
            let range = ix.starts[slot as usize] as usize..ix.starts[slot as usize + 1] as usize;
            for &i in &ix.edges[range] {
                let e = &self.edges[i as usize];
                // An edge in several slots counts in the first one that is visited.
                let home = ((e.y0.floor() as i32 - ix.top).div_euclid(STEP)).clamp(first, last);
                if home == slot {
                    check(e);
                }
            }
        }
    }
}

impl Index {
    fn new(edges: &[Edge], bounds: IRect) -> Index {
        let slots = (bounds.height() as usize).div_ceil(STEP as usize);
        let range = |e: &Edge| {
            let slot = |y: f32| ((y.floor() as i32 - bounds.top).div_euclid(STEP)).clamp(0, slots as i32 - 1);
            slot(e.y0) as usize..=slot(e.y1) as usize
        };
        let mut starts = vec![0u32; slots + 1];
        for e in edges {
            for s in range(e) {
                starts[s + 1] += 1;
            }
        }
        for i in 0..slots {
            starts[i + 1] += starts[i];
        }
        let mut fill = starts.clone();
        let mut list = vec![0u32; starts[slots] as usize];
        for (i, e) in edges.iter().enumerate() {
            for s in range(e) {
                list[fill[s] as usize] = i as u32;
                fill[s] += 1;
            }
        }
        Index { top: bounds.top, starts, edges: list }
    }
}

/// Cuts lines to the clip. What is left of the clip is moved onto its left side, because it still changes the
/// winding of everything to its right. What is right of it does not matter.
struct Cutter<'a> {
    clip: crate::geom::Rect,
    edges: &'a mut Vec<Edge>,
    low: f32,
    high: f32,
}

impl Cutter<'_> {
    #[inline]
    fn line(&mut self, a: Point, b: Point) {
        if a.y == b.y || !(a.is_finite() && b.is_finite()) {
            return;
        }
        let (p, q, dir) = if a.y < b.y { (a, b, 1.0) } else { (b, a, -1.0) };
        let c = self.clip;
        if q.y <= c.top || p.y >= c.bottom {
            return;
        }
        if p.y >= c.top && q.y <= c.bottom && p.x.min(q.x) >= c.left && p.x.max(q.x) <= c.right {
            self.push(p.x, p.y, q.x, q.y, dir);
            return;
        }
        // In f64, because the ends can be far away.
        let (mut x0, mut y0, mut x1, mut y1) = (p.x as f64, p.y as f64, q.x as f64, q.y as f64);
        let slope = (x1 - x0) / (y1 - y0);
        let (top, bottom) = (c.top as f64, c.bottom as f64);
        if y0 < top {
            x0 += (top - y0) * slope;
            y0 = top;
        }
        if y1 > bottom {
            x1 = x0 + (bottom - y0) * slope;
            y1 = bottom;
        }
        let (left, right) = (c.left as f64, c.right as f64);
        // The parts in the order from top to bottom, divided where the line crosses a side.
        let mut cuts = [y0, y1, y1, y1];
        let mut n = 1;
        for side in if x0 < x1 { [left, right] } else { [right, left] } {
            if (x0 - side) * (x1 - side) < 0.0 {
                cuts[n] = (y0 + (side - x0) / slope).clamp(cuts[n - 1], y1);
                n += 1;
            }
        }
        cuts[n] = y1;
        for w in 0..n {
            let (ya, yb) = (cuts[w], cuts[w + 1]);
            if yb <= ya {
                continue;
            }
            let (xa, xb) = (x0 + (ya - y0) * slope, x0 + (yb - y0) * slope);
            let mid = (xa + xb) * 0.5;
            if mid >= right {
                self.high = c.right;
                continue;
            }
            let k = |x: f64| x.clamp(left, right) as f32;
            if mid <= left {
                self.push(c.left, ya as f32, c.left, yb as f32, dir);
            } else {
                self.push(k(xa), ya as f32, k(xb), yb as f32, dir);
            }
        }
    }

    #[inline]
    fn push(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, dir: f32) {
        if y0 < y1 {
            self.low = self.low.min(x0.min(x1));
            self.high = self.high.max(x0.max(x1));
            self.edges.push(Edge { x0, y0, x1, y1, dir });
        }
    }
}
