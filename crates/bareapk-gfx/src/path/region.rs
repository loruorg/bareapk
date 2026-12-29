//! `Region`: a set of pixels, kept as rows of spans.

use super::{Direction, FillType, Path};
use crate::geom::{IRect, Matrix, Rect, pt};

/// `Region.Op`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionOp {
    Difference,
    Intersect,
    Union,
    Xor,
    ReverseDifference,
    Replace,
}

impl RegionOp {
    fn keeps(self, a: bool, b: bool) -> bool {
        match self {
            RegionOp::Difference => a && !b,
            RegionOp::Intersect => a && b,
            RegionOp::Union => a || b,
            RegionOp::Xor => a != b,
            RegionOp::ReverseDifference => b && !a,
            RegionOp::Replace => b,
        }
    }
}

/// Rows with the same spans.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Band {
    top: i32,
    bottom: i32,
    /// Left and right edges in turn, increasing.
    edges: Vec<i32>,
}

/// A set of pixels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    bands: Vec<Band>,
}

impl From<IRect> for Region {
    fn from(r: IRect) -> Region {
        if r.is_empty() {
            return Region::default();
        }
        Region { bands: vec![Band { top: r.top, bottom: r.bottom, edges: vec![r.left, r.right] }] }
    }
}

impl Region {
    pub fn is_empty(&self) -> bool {
        self.bands.is_empty()
    }

    pub fn is_rect(&self) -> bool {
        matches!(&self.bands[..], [b] if b.edges.len() == 2)
    }

    /// More than one rectangle.
    pub fn is_complex(&self) -> bool {
        !self.is_empty() && !self.is_rect()
    }

    pub fn bounds(&self) -> IRect {
        let (Some(first), Some(last)) = (self.bands.first(), self.bands.last()) else {
            return IRect::EMPTY;
        };
        let left = self.bands.iter().map(|b| b.edges[0]).min().unwrap_or(0);
        let right = self.bands.iter().map(|b| b.edges[b.edges.len() - 1]).max().unwrap_or(0);
        IRect::new(left, first.top, right, last.bottom)
    }

    /// The rectangles, from top to bottom and from left to right.
    pub fn rects(&self) -> impl Iterator<Item = IRect> + '_ {
        self.bands
            .iter()
            .flat_map(|b| b.edges.as_chunks::<2>().0.iter().map(|e| IRect::new(e[0], b.top, e[1], b.bottom)))
    }

    fn band_at(&self, y: i32) -> Option<&Band> {
        let i = self.bands.partition_point(|b| b.bottom <= y);
        self.bands.get(i).filter(|b| b.top <= y)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.band_at(y).is_some_and(|b| b.edges.partition_point(|e| *e <= x) % 2 == 1)
    }

    /// True only for a region of one rectangle that contains the other one.
    pub fn quick_contains(&self, r: &IRect) -> bool {
        self.is_rect() && self.bounds().contains(r)
    }

    /// True when both surely have nothing in common.
    pub fn quick_reject(&self, r: &IRect) -> bool {
        self.is_empty() || r.is_empty() || !self.bounds().intersects(r)
    }

    pub fn intersects(&self, r: &IRect) -> bool {
        self.rects().any(|q| q.intersects(r))
    }

    pub fn translate(&mut self, dx: i32, dy: i32) {
        for b in &mut self.bands {
            b.top = b.top.saturating_add(dy);
            b.bottom = b.bottom.saturating_add(dy);
            for e in &mut b.edges {
                *e = e.saturating_add(dx);
            }
        }
        self.bands.retain(|b| b.top < b.bottom);
    }

    pub fn scaled(&self, scale: f32) -> Region {
        let k = |v: i32| (v as f32 * scale + 0.5).floor() as i32;
        let mut out = Region::default();
        for r in self.rects() {
            let r = IRect::new(k(r.left), k(r.top), k(r.right), k(r.bottom));
            out = out.op(&Region::from(r), RegionOp::Union);
        }
        out
    }

    pub fn op_rect(&self, r: IRect, op: RegionOp) -> Region {
        self.op(&Region::from(r), op)
    }

    pub fn op(&self, other: &Region, op: RegionOp) -> Region {
        let mut rows: Vec<i32> =
            self.bands.iter().chain(&other.bands).flat_map(|b| [b.top, b.bottom]).collect();
        rows.sort_unstable();
        rows.dedup();
        let mut out = Region::default();
        for w in rows.windows(2) {
            let a = self.band_at(w[0]).map_or(&[][..], |b| &b.edges);
            let b = other.band_at(w[0]).map_or(&[][..], |b| &b.edges);
            out.push(w[0], w[1], combine(a, b, op));
        }
        out
    }

    /// Adds rows below the others, joined with the last band when that has the same spans.
    fn push(&mut self, top: i32, bottom: i32, edges: Vec<i32>) {
        if edges.is_empty() {
            return;
        }
        if let Some(last) = self.bands.last_mut()
            && last.bottom == top
            && last.edges == edges
        {
            last.bottom = bottom;
            return;
        }
        self.bands.push(Band { top, bottom, edges });
    }

    /// The pixels whose centres are in the path and in `clip`.
    pub fn from_path(path: &Path, clip: &Region) -> Region {
        let bounds = clip.bounds();
        let mut area = bounds;
        if !path.fill.is_inverse() {
            area = area.intersect(&path.bounds().round_out());
        }
        if area.is_empty() {
            return Region::default();
        }
        let mut crossings: Vec<Vec<(i32, i32)>> = vec![Vec::new(); area.height() as usize];
        path.device_lines(&Matrix::IDENTITY, 0.1, |a, b| {
            let (p, q, dir) = if a.y <= b.y { (a, b, 1) } else { (b, a, -1) };
            let first = ((p.y - 0.5).ceil().max(area.top as f32)) as i32;
            let last = ((q.y - 0.5).ceil().min(area.bottom as f32)) as i32;
            for y in first..last {
                let t = (y as f32 + 0.5 - p.y) / (q.y - p.y);
                let x = p.x + (q.x - p.x) * t;
                crossings[(y - area.top) as usize].push(((x - 0.5).ceil() as i32, dir));
            }
        });
        let mut out = Region::default();
        for (i, row) in crossings.iter_mut().enumerate() {
            row.sort_unstable();
            let mut edges = Vec::new();
            let mut winding = 0;
            let filled = |w: i32| {
                let inside = if path.fill.is_even_odd() { w & 1 != 0 } else { w != 0 };
                inside != path.fill.is_inverse()
            };
            if filled(0) {
                edges.push(i32::MIN);
            }
            for &(x, dir) in row.iter() {
                let before = filled(winding);
                winding += dir;
                if filled(winding) != before {
                    if edges.last() == Some(&x) {
                        edges.pop();
                    } else {
                        edges.push(x);
                    }
                }
            }
            if edges.len() % 2 == 1 {
                edges.push(i32::MAX);
            }
            let y = area.top + i as i32;
            out.push(y, y + 1, edges);
        }
        out.op(clip, RegionOp::Intersect)
    }

    /// The outline of the region as closed contours.
    pub fn boundary_path(&self) -> Path {
        let mut path = Path::new();
        if self.is_rect() {
            path.add_rect(self.bounds().to_rect(), Direction::Clockwise);
            return path;
        }
        // Rectangles that share an edge would show it when stroked, so only outer edges are followed.
        let mut edges: Vec<((i32, i32), (i32, i32))> = Vec::new();
        for r in self.rects() {
            edges.push(((r.left, r.bottom), (r.left, r.top)));
            edges.push(((r.right, r.top), (r.right, r.bottom)));
        }
        let mut rows: Vec<i32> = self.bands.iter().flat_map(|b| [b.top, b.bottom]).collect();
        rows.sort_unstable();
        rows.dedup();
        for y in rows {
            let above = self.band_at(y - 1).map_or(&[][..], |b| &b.edges);
            let below = self.band_at(y).map_or(&[][..], |b| &b.edges);
            for e in combine(below, above, RegionOp::Difference).as_chunks::<2>().0 {
                edges.push(((e[0], y), (e[1], y)));
            }
            for e in combine(above, below, RegionOp::Difference).as_chunks::<2>().0 {
                edges.push(((e[1], y), (e[0], y)));
            }
        }
        edges.sort_unstable();
        let mut used = vec![false; edges.len()];
        for first in 0..edges.len() {
            if used[first] {
                continue;
            }
            used[first] = true;
            let start = edges[first].0;
            let mut ring = vec![start];
            let mut at = edges[first].1;
            while at != start {
                ring.push(at);
                // Vertical edges can end between the ends of horizontal ones of other bands.
                let from = edges.partition_point(|e| e.0 < at);
                let next = (from..edges.len()).take_while(|i| edges[*i].0 == at).find(|i| !used[*i]);
                let Some(next) = next else { break };
                used[next] = true;
                at = edges[next].1;
            }
            let p = |(x, y): (i32, i32)| pt(x as f32, y as f32);
            let n = ring.len();
            let corners: Vec<_> = (0..n)
                .filter(|&i| {
                    let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
                    !((a.0 == b.0 && b.0 == c.0) || (a.1 == b.1 && b.1 == c.1))
                })
                .map(|i| p(ring[i]))
                .collect();
            if let Some((first, rest)) = corners.split_first() {
                path.move_to(*first);
                for q in rest {
                    path.line_to(*q);
                }
                path.close();
            }
        }
        path
    }

    /// A path that covers the region, for use as a clip.
    pub fn to_path(&self) -> Path {
        let mut path = Path { fill: FillType::Winding, ..Path::default() };
        for r in self.rects() {
            path.add_rect(r.to_rect(), Direction::Clockwise);
        }
        path
    }

    /// The bounds as floats, for quick tests.
    pub fn bounds_f(&self) -> Rect {
        self.bounds().to_rect()
    }
}

fn combine(a: &[i32], b: &[i32], op: RegionOp) -> Vec<i32> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut on = false;
    while i < a.len() || j < b.len() {
        let x = match (a.get(i), b.get(j)) {
            (Some(p), Some(q)) => *p.min(q),
            (Some(p), None) => *p,
            (None, Some(q)) => *q,
            (None, None) => break,
        };
        while a.get(i) == Some(&x) {
            i += 1;
        }
        while b.get(j) == Some(&x) {
            j += 1;
        }
        let now = op.keeps(i % 2 == 1, j % 2 == 1);
        if now != on {
            out.push(x);
            on = now;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPS: [RegionOp; 6] = [
        RegionOp::Difference,
        RegionOp::Intersect,
        RegionOp::Union,
        RegionOp::Xor,
        RegionOp::ReverseDifference,
        RegionOp::Replace,
    ];

    #[test]
    fn ops_agree_with_single_pixels() {
        let mut a = Region::from(IRect::new(2, 2, 9, 8));
        a = a.op_rect(IRect::new(4, 5, 6, 12), RegionOp::Xor);
        let mut b = Region::from(IRect::new(0, 4, 5, 10));
        b = b.op_rect(IRect::new(7, 1, 12, 6), RegionOp::Union);
        for op in OPS {
            let c = a.op(&b, op);
            for y in -1..14 {
                for x in -1..14 {
                    assert_eq!(c.contains(x, y), op.keeps(a.contains(x, y), b.contains(x, y)), "{op:?}");
                }
            }
        }
    }

    #[test]
    fn a_path_region_has_the_pixels_whose_centres_are_inside() {
        let mut p = Path::new();
        p.add_circle(pt(10.0, 10.0), 7.3, Direction::Clockwise);
        let r = Region::from_path(&p, &Region::from(IRect::new(0, 0, 14, 20)));
        for y in 0..20 {
            for x in 0..20 {
                let d = pt(x as f32 + 0.5, y as f32 + 0.5).distance(pt(10.0, 10.0));
                if (d - 7.3).abs() > 0.1 {
                    assert_eq!(r.contains(x, y), d < 7.3 && x < 14, "{x} {y}");
                }
            }
        }
    }

    #[test]
    fn the_outline_covers_the_same_pixels() {
        let r = Region::from(IRect::new(0, 0, 10, 10))
            .op_rect(IRect::new(3, 3, 6, 6), RegionOp::Difference)
            .op_rect(IRect::new(10, 10, 14, 15), RegionOp::Union);
        let p = r.boundary_path();
        let all = Region::from(IRect::new(-5, -5, 30, 30));
        assert_eq!(Region::from_path(&p, &all), r);
        let simple = Region::from(IRect::new(1, 2, 3, 4));
        assert!(simple.is_rect() && simple.quick_contains(&IRect::new(1, 2, 2, 3)));
    }
}
