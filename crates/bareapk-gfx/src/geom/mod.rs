//! Points, rectangles and 3x3 matrices with the rules of `android.graphics.Matrix`.

mod camera;
mod matrix;
mod rect;

pub use camera::Camera;
pub(crate) use matrix::snapped_sin_cos;
pub use matrix::{Matrix, ScaleToFit};
pub use rect::{IRect, RRect, Rect};

/// A point or a vector.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// Shorthand for [`Point`].
#[inline(always)]
pub const fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

impl Point {
    pub const ZERO: Point = pt(0.0, 0.0);

    #[inline]
    pub fn dot(self, o: Point) -> f32 {
        self.x * o.x + self.y * o.y
    }

    #[inline]
    pub fn cross(self, o: Point) -> f32 {
        self.x * o.y - self.y * o.x
    }

    #[inline]
    pub fn length(self) -> f32 {
        // Through f64, so that large coordinates do not overflow.
        let (x, y) = (self.x as f64, self.y as f64);
        (x * x + y * y).sqrt() as f32
    }

    #[inline]
    pub fn distance(self, o: Point) -> f32 {
        (self - o).length()
    }

    /// The vector with length one, or `None` when it has no direction.
    pub fn normalized(self) -> Option<Point> {
        let l = self.length();
        (l > 0.0 && l.is_finite()).then(|| pt(self.x / l, self.y / l))
    }

    #[inline]
    pub fn lerp(self, o: Point, t: f32) -> Point {
        pt(self.x + (o.x - self.x) * t, self.y + (o.y - self.y) * t)
    }

    /// Turned by 90 degrees clockwise on a screen with y down.
    #[inline]
    pub fn turned(self) -> Point {
        pt(-self.y, self.x)
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl std::ops::Add for Point {
    type Output = Point;
    #[inline]
    fn add(self, o: Point) -> Point {
        pt(self.x + o.x, self.y + o.y)
    }
}

impl std::ops::Sub for Point {
    type Output = Point;
    #[inline]
    fn sub(self, o: Point) -> Point {
        pt(self.x - o.x, self.y - o.y)
    }
}

impl std::ops::Mul<f32> for Point {
    type Output = Point;
    #[inline]
    fn mul(self, k: f32) -> Point {
        pt(self.x * k, self.y * k)
    }
}

impl std::ops::Neg for Point {
    type Output = Point;
    #[inline]
    fn neg(self) -> Point {
        pt(-self.x, -self.y)
    }
}
