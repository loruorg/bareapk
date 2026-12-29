//! Rectangles with float and integer edges, and rounded rectangles.

use super::{Point, pt};

/// A rectangle with float edges. It is empty when `left >= right` or `top >= bottom`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub const EMPTY: Rect = Rect::new(0.0, 0.0, 0.0, 0.0);

    #[inline]
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Rect {
        Rect { left, top, right, bottom }
    }

    pub const fn from_size(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(x, y, x + w, y + h)
    }

    #[inline]
    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    #[inline]
    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }

    pub fn center(&self) -> Point {
        pt((self.left + self.right) * 0.5, (self.top + self.bottom) * 0.5)
    }

    /// True also when an edge is not a number.
    #[inline]
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    pub fn is_empty(&self) -> bool {
        !(self.left < self.right && self.top < self.bottom)
    }

    pub fn is_finite(&self) -> bool {
        self.left.is_finite() && self.top.is_finite() && self.right.is_finite() && self.bottom.is_finite()
    }

    pub fn sorted(&self) -> Rect {
        Rect::new(
            self.left.min(self.right),
            self.top.min(self.bottom),
            self.left.max(self.right),
            self.top.max(self.bottom),
        )
    }

    /// The common part. It may be empty.
    #[inline]
    pub fn intersect(&self, o: &Rect) -> Rect {
        Rect::new(
            self.left.max(o.left),
            self.top.max(o.top),
            self.right.min(o.right),
            self.bottom.min(o.bottom),
        )
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        !self.intersect(o).is_empty()
    }

    /// The smallest rectangle around both. An empty one does not count.
    pub fn union(&self, o: &Rect) -> Rect {
        if o.is_empty() {
            *self
        } else if self.is_empty() {
            *o
        } else {
            self.join(o)
        }
    }

    /// The smallest rectangle around both, also for rectangles without area.
    pub fn join(&self, o: &Rect) -> Rect {
        Rect::new(
            self.left.min(o.left),
            self.top.min(o.top),
            self.right.max(o.right),
            self.bottom.max(o.bottom),
        )
    }

    pub fn contains(&self, o: &Rect) -> bool {
        !o.is_empty()
            && !self.is_empty()
            && self.left <= o.left
            && self.top <= o.top
            && self.right >= o.right
            && self.bottom >= o.bottom
    }

    pub fn contains_point(&self, p: Point) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }

    pub fn outset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.left - dx, self.top - dy, self.right + dx, self.bottom + dy)
    }

    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.left + dx, self.top + dy, self.right + dx, self.bottom + dy)
    }

    /// The corners, clockwise from the top left.
    pub fn corners(&self) -> [Point; 4] {
        [
            pt(self.left, self.top),
            pt(self.right, self.top),
            pt(self.right, self.bottom),
            pt(self.left, self.bottom),
        ]
    }

    /// The bounds of some points. Empty at the origin when there is none or one is not finite.
    pub fn around(points: &[Point]) -> Rect {
        let Some(first) = points.first() else { return Rect::EMPTY };
        let mut r = Rect::new(first.x, first.y, first.x, first.y);
        let mut finite = 0.0f32;
        for p in points {
            r.left = r.left.min(p.x);
            r.top = r.top.min(p.y);
            r.right = r.right.max(p.x);
            r.bottom = r.bottom.max(p.y);
            finite = finite * p.x * p.y * 0.0;
        }
        if finite.is_nan() || !r.is_finite() { Rect::EMPTY } else { r }
    }

    /// Every pixel that the rectangle touches.
    pub fn round_out(&self) -> IRect {
        IRect::new(
            clamp_i32(self.left.floor()),
            clamp_i32(self.top.floor()),
            clamp_i32(self.right.ceil()),
            clamp_i32(self.bottom.ceil()),
        )
    }

    /// Each edge moved to the nearest pixel edge.
    pub fn round(&self) -> IRect {
        IRect::new(
            clamp_i32((self.left + 0.5).floor()),
            clamp_i32((self.top + 0.5).floor()),
            clamp_i32((self.right + 0.5).floor()),
            clamp_i32((self.bottom + 0.5).floor()),
        )
    }

    /// True when every edge lies on a pixel edge.
    pub fn is_integral(&self) -> bool {
        self.left == self.left.floor()
            && self.top == self.top.floor()
            && self.right == self.right.floor()
            && self.bottom == self.bottom.floor()
    }
}

/// Far outside of every surface, but far from overflow in sums of a few of them.
const LIMIT: f32 = (1 << 28) as f32;

fn clamp_i32(v: f32) -> i32 {
    v.clamp(-LIMIT, LIMIT) as i32
}

/// A rectangle of pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct IRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IRect {
    pub const EMPTY: IRect = IRect::new(0, 0, 0, 0);

    #[inline]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> IRect {
        IRect { left, top, right, bottom }
    }

    #[inline]
    pub fn width(&self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    #[inline]
    pub fn height(&self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    #[inline]
    pub fn intersect(&self, o: &IRect) -> IRect {
        IRect::new(
            self.left.max(o.left),
            self.top.max(o.top),
            self.right.min(o.right),
            self.bottom.min(o.bottom),
        )
    }

    pub fn intersects(&self, o: &IRect) -> bool {
        !self.intersect(o).is_empty()
    }

    pub fn union(&self, o: &IRect) -> IRect {
        if o.is_empty() {
            *self
        } else if self.is_empty() {
            *o
        } else {
            IRect::new(
                self.left.min(o.left),
                self.top.min(o.top),
                self.right.max(o.right),
                self.bottom.max(o.bottom),
            )
        }
    }

    pub fn contains(&self, o: &IRect) -> bool {
        !o.is_empty()
            && self.left <= o.left
            && self.top <= o.top
            && self.right >= o.right
            && self.bottom >= o.bottom
    }

    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn outset(&self, dx: i32, dy: i32) -> IRect {
        IRect::new(
            self.left.saturating_sub(dx),
            self.top.saturating_sub(dy),
            self.right.saturating_add(dx),
            self.bottom.saturating_add(dy),
        )
    }

    pub fn offset(&self, dx: i32, dy: i32) -> IRect {
        IRect::new(
            self.left.saturating_add(dx),
            self.top.saturating_add(dy),
            self.right.saturating_add(dx),
            self.bottom.saturating_add(dy),
        )
    }

    pub fn to_rect(&self) -> Rect {
        Rect::new(self.left as f32, self.top as f32, self.right as f32, self.bottom as f32)
    }
}

/// A rectangle with an elliptic radius for each corner: top left, top right, bottom right, bottom left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RRect {
    pub rect: Rect,
    pub radii: [Point; 4],
}

impl RRect {
    pub fn new(rect: Rect, rx: f32, ry: f32) -> RRect {
        RRect::with_radii(rect, [pt(rx, ry); 4])
    }

    /// Radii that are too large for the rectangle are all scaled by the same factor, as in CSS.
    pub fn with_radii(rect: Rect, mut radii: [Point; 4]) -> RRect {
        let rect = rect.sorted();
        for r in &mut radii {
            if !(r.x > 0.0 && r.y > 0.0) {
                *r = Point::ZERO;
            }
        }
        let (w, h) = (rect.width() as f64, rect.height() as f64);
        let mut scale = 1.0f64;
        let mut fit = |a: f32, b: f32, limit: f64| {
            let sum = a as f64 + b as f64;
            if sum > limit {
                scale = scale.min(limit / sum);
            }
        };
        fit(radii[0].x, radii[1].x, w);
        fit(radii[3].x, radii[2].x, w);
        fit(radii[0].y, radii[3].y, h);
        fit(radii[1].y, radii[2].y, h);
        if scale < 1.0 {
            for r in &mut radii {
                *r = pt((r.x as f64 * scale) as f32, (r.y as f64 * scale) as f32);
            }
        }
        RRect { rect, radii }
    }

    pub fn oval(rect: Rect) -> RRect {
        let rect = rect.sorted();
        RRect::new(rect, rect.width() * 0.5, rect.height() * 0.5)
    }

    pub fn is_rect(&self) -> bool {
        self.radii.iter().all(|r| r.x <= 0.0 || r.y <= 0.0)
    }

    pub fn is_oval(&self) -> bool {
        let (w, h) = (self.rect.width() * 0.5, self.rect.height() * 0.5);
        self.radii.iter().all(|r| r.x >= w && r.y >= h)
    }

    /// The same radius on both axes and all corners.
    pub fn uniform_radius(&self) -> Option<f32> {
        let r = self.radii[0];
        (r.x == r.y && self.radii.iter().all(|q| *q == r)).then_some(r.x)
    }

    pub fn offset(&self, dx: f32, dy: f32) -> RRect {
        RRect { rect: self.rect.offset(dx, dy), radii: self.radii }
    }

    /// Moves each side outwards (or inwards for negative values), with radii that change by the same amount.
    pub fn outset(&self, dx: f32, dy: f32) -> RRect {
        let radii = self
            .radii
            .map(|r| if r.x <= 0.0 || r.y <= 0.0 { r } else { pt((r.x + dx).max(0.0), (r.y + dy).max(0.0)) });
        let rect = self.rect.outset(dx, dy);
        if rect.is_empty() {
            return RRect { rect: Rect::EMPTY, radii: [Point::ZERO; 4] };
        }
        RRect::with_radii(rect, radii)
    }

    /// The largest rectangle that surely lies inside.
    pub fn inner_rect(&self) -> Rect {
        // An ellipse touches its inscribed corner at 1 - 1/sqrt(2) of the radius.
        const K: f32 = 0.292_893_23;
        let r = &self.radii;
        Rect::new(
            self.rect.left + r[0].x.max(r[3].x) * K,
            self.rect.top + r[0].y.max(r[1].y) * K,
            self.rect.right - r[1].x.max(r[2].x) * K,
            self.rect.bottom - r[2].y.max(r[3].y) * K,
        )
    }

    pub fn contains_point(&self, p: Point) -> bool {
        if !self.rect.contains_point(p) {
            return false;
        }
        let r = &self.rect;
        let corner = [
            (r.left + self.radii[0].x - p.x, r.top + self.radii[0].y - p.y, self.radii[0]),
            (p.x - r.right + self.radii[1].x, r.top + self.radii[1].y - p.y, self.radii[1]),
            (p.x - r.right + self.radii[2].x, p.y - r.bottom + self.radii[2].y, self.radii[2]),
            (r.left + self.radii[3].x - p.x, p.y - r.bottom + self.radii[3].y, self.radii[3]),
        ];
        corner.iter().all(|&(dx, dy, rad)| {
            dx <= 0.0 || dy <= 0.0 || {
                let (u, v) = (dx / rad.x, dy / rad.y);
                u * u + v * v <= 1.0
            }
        })
    }
}
