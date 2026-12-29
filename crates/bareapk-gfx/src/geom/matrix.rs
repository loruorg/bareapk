//! A 3x3 matrix in the layout of `android.graphics.Matrix`.

use super::{Point, Rect, pt};

/// Rows first: scale x, skew x, move x, skew y, scale y, move y, perspective 0, 1, 2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix(pub [f32; 9]);

/// `Matrix.ScaleToFit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleToFit {
    Fill,
    Start,
    Center,
    End,
}

impl Default for Matrix {
    fn default() -> Self {
        Matrix::IDENTITY
    }
}

/// Points nearer to the eye than this are cut off, because they have no finite image.
const MIN_W: f32 = 1.0 / 16384.0;

impl Matrix {
    pub const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

    pub const fn translate(dx: f32, dy: f32) -> Matrix {
        Matrix([1.0, 0.0, dx, 0.0, 1.0, dy, 0.0, 0.0, 1.0])
    }

    pub const fn scale(sx: f32, sy: f32) -> Matrix {
        Matrix([sx, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 1.0])
    }

    pub const fn skew(kx: f32, ky: f32) -> Matrix {
        Matrix([1.0, kx, 0.0, ky, 1.0, 0.0, 0.0, 0.0, 1.0])
    }

    /// Sine and cosine, exact at multiples of 90 degrees.
    pub const fn sin_cos(sin: f32, cos: f32) -> Matrix {
        Matrix([cos, -sin, 0.0, sin, cos, 0.0, 0.0, 0.0, 1.0])
    }

    pub fn rotate(degrees: f32) -> Matrix {
        let (sin, cos) = snapped_sin_cos(degrees);
        Matrix::sin_cos(sin, cos)
    }

    /// `self`, applied around another origin.
    pub fn around(self, px: f32, py: f32) -> Matrix {
        Matrix::translate(px, py).concat(&self).concat(&Matrix::translate(-px, -py))
    }

    /// The matrix that applies `other` first and then `self`.
    pub fn concat(&self, other: &Matrix) -> Matrix {
        let (a, b) = (&self.0, &other.0);
        if self.is_affine() && other.is_affine() {
            let m = |x: f32, y: f32, z: f32, w: f32| (x as f64 * y as f64 + z as f64 * w as f64) as f32;
            return Matrix([
                m(a[0], b[0], a[1], b[3]),
                m(a[0], b[1], a[1], b[4]),
                (a[0] as f64 * b[2] as f64 + a[1] as f64 * b[5] as f64 + a[2] as f64) as f32,
                m(a[3], b[0], a[4], b[3]),
                m(a[3], b[1], a[4], b[4]),
                (a[3] as f64 * b[2] as f64 + a[4] as f64 * b[5] as f64 + a[5] as f64) as f32,
                0.0,
                0.0,
                1.0,
            ]);
        }
        let mut out = [0.0f32; 9];
        for row in 0..3 {
            for col in 0..3 {
                out[row * 3 + col] =
                    (0..3).map(|k| a[row * 3 + k] as f64 * b[k * 3 + col] as f64).sum::<f64>() as f32;
            }
        }
        // The last element is one wherever that is possible, so that affine products are recognized.
        if out[6] == 0.0 && out[7] == 0.0 && out[8] != 1.0 && out[8] != 0.0 {
            let k = out[8];
            for v in &mut out {
                *v /= k;
            }
            out[8] = 1.0;
        }
        Matrix(out)
    }

    pub fn pre_translate(&self, dx: f32, dy: f32) -> Matrix {
        self.concat(&Matrix::translate(dx, dy))
    }

    pub fn post_translate(&self, dx: f32, dy: f32) -> Matrix {
        Matrix::translate(dx, dy).concat(self)
    }

    #[inline]
    pub fn is_affine(&self) -> bool {
        self.0[6] == 0.0 && self.0[7] == 0.0 && self.0[8] == 1.0
    }

    #[inline]
    pub fn has_perspective(&self) -> bool {
        !self.is_affine()
    }

    pub fn is_identity(&self) -> bool {
        *self == Matrix::IDENTITY
    }

    pub fn is_translate(&self) -> bool {
        self.is_scale_translate() && self.0[0] == 1.0 && self.0[4] == 1.0
    }

    pub fn is_scale_translate(&self) -> bool {
        self.is_affine() && self.0[1] == 0.0 && self.0[3] == 0.0
    }

    /// `Matrix.rectStaysRect`: scale, move and turns by 90 degrees only.
    pub fn rect_stays_rect(&self) -> bool {
        let m = &self.0;
        self.is_affine()
            && ((m[1] == 0.0 && m[3] == 0.0 && m[0] != 0.0 && m[4] != 0.0)
                || (m[0] == 0.0 && m[4] == 0.0 && m[1] != 0.0 && m[3] != 0.0))
    }

    pub fn is_finite(&self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }

    pub fn determinant(&self) -> f64 {
        let m = self.0.map(f64::from);
        m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
            + m[2] * (m[3] * m[7] - m[4] * m[6])
    }

    pub fn invert(&self) -> Option<Matrix> {
        if self.is_scale_translate() {
            let m = &self.0;
            if m[0] == 0.0 || m[4] == 0.0 || !self.is_finite() {
                return None;
            }
            let (ix, iy) = (1.0 / m[0] as f64, 1.0 / m[4] as f64);
            let out = Matrix([
                ix as f32,
                0.0,
                (-(m[2] as f64) * ix) as f32,
                0.0,
                iy as f32,
                (-(m[5] as f64) * iy) as f32,
                0.0,
                0.0,
                1.0,
            ]);
            return out.is_finite().then_some(out);
        }
        let det = self.determinant();
        // The limit of Skia: the cube of 1/4096, so that a product of three small scales still counts.
        if !det.is_finite() || det.abs() < 1.0 / (4096.0f64 * 4096.0 * 4096.0) {
            return None;
        }
        let m = self.0.map(f64::from);
        let k = 1.0 / det;
        let mut out = [
            (m[4] * m[8] - m[5] * m[7]) * k,
            (m[2] * m[7] - m[1] * m[8]) * k,
            (m[1] * m[5] - m[2] * m[4]) * k,
            (m[5] * m[6] - m[3] * m[8]) * k,
            (m[0] * m[8] - m[2] * m[6]) * k,
            (m[2] * m[3] - m[0] * m[5]) * k,
            (m[3] * m[7] - m[4] * m[6]) * k,
            (m[1] * m[6] - m[0] * m[7]) * k,
            (m[0] * m[4] - m[1] * m[3]) * k,
        ];
        if self.is_affine() {
            out[6] = 0.0;
            out[7] = 0.0;
            out[8] = 1.0;
        }
        let out = Matrix(out.map(|v| v as f32));
        out.is_finite().then_some(out)
    }

    /// Homogeneous coordinates of the image of a point.
    #[inline]
    pub fn map_homogeneous(&self, p: Point) -> [f32; 3] {
        let m = &self.0;
        [m[0] * p.x + m[1] * p.y + m[2], m[3] * p.x + m[4] * p.y + m[5], m[6] * p.x + m[7] * p.y + m[8]]
    }

    #[inline]
    pub fn map_point(&self, p: Point) -> Point {
        let [x, y, w] = self.map_homogeneous(p);
        if self.is_affine() {
            pt(x, y)
        } else {
            let k = if w != 0.0 { 1.0 / w } else { 0.0 };
            pt(x * k, y * k)
        }
    }

    pub fn map_points(&self, points: &mut [Point]) {
        if self.is_identity() {
            return;
        }
        for p in points {
            *p = self.map_point(*p);
        }
    }

    /// Maps a difference of two points. With perspective it is seen from the origin, as in Android.
    pub fn map_vector(&self, v: Point) -> Point {
        if self.is_affine() {
            pt(self.0[0] * v.x + self.0[1] * v.y, self.0[3] * v.x + self.0[4] * v.y)
        } else {
            self.map_point(v) - self.map_point(Point::ZERO)
        }
    }

    /// The bounds of the image of a rectangle. Parts behind the eye are left out.
    pub fn map_rect(&self, r: &Rect) -> Rect {
        if self.is_scale_translate() {
            let m = &self.0;
            return Rect::new(
                r.left * m[0] + m[2],
                r.top * m[4] + m[5],
                r.right * m[0] + m[2],
                r.bottom * m[4] + m[5],
            )
            .sorted();
        }
        if self.is_affine() {
            return Rect::around(&r.corners().map(|p| self.map_point(p)));
        }
        let corners = r.corners().map(|p| self.map_homogeneous(p));
        let mut points = Vec::with_capacity(8);
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            if a[2] >= MIN_W {
                points.push(pt(a[0] / a[2], a[1] / a[2]));
            }
            if (a[2] >= MIN_W) != (b[2] >= MIN_W) {
                let t = (MIN_W - a[2]) / (b[2] - a[2]);
                let x = a[0] + (b[0] - a[0]) * t;
                let y = a[1] + (b[1] - a[1]) * t;
                points.push(pt(x / MIN_W, y / MIN_W));
            }
        }
        Rect::around(&points)
    }

    /// `Matrix.mapRadius`: the geometric mean of the images of both axes.
    pub fn map_radius(&self, radius: f32) -> f32 {
        let a = self.map_vector(pt(radius, 0.0)).length();
        let b = self.map_vector(pt(0.0, radius)).length();
        (a * b).sqrt()
    }

    /// The largest factor by which the matrix makes a line longer. Near `at` when it has perspective.
    pub fn max_scale(&self, at: Point) -> f32 {
        let [a, b, c, d] = self.linear_at(at);
        let s = a * a + b * b + c * c + d * d;
        let det = a * d - b * c;
        let root = (s * s - 4.0 * det * det).max(0.0).sqrt();
        ((s + root) * 0.5).max(0.0).sqrt() as f32
    }

    /// The smallest factor by which the matrix makes a line longer. Near `at` when it has perspective.
    pub fn min_scale(&self, at: Point) -> f32 {
        let [a, b, c, d] = self.linear_at(at);
        let s = a * a + b * b + c * c + d * d;
        let det = a * d - b * c;
        let root = (s * s - 4.0 * det * det).max(0.0).sqrt();
        ((s - root) * 0.5).max(0.0).sqrt() as f32
    }

    /// The derivative of the map at a point: dx/dx, dx/dy, dy/dx, dy/dy.
    pub fn linear_at(&self, at: Point) -> [f64; 4] {
        let m = self.0.map(f64::from);
        if self.is_affine() {
            return [m[0], m[1], m[3], m[4]];
        }
        let (px, py) = (at.x as f64, at.y as f64);
        let x = m[0] * px + m[1] * py + m[2];
        let y = m[3] * px + m[4] * py + m[5];
        let w = (m[6] * px + m[7] * py + m[8]).max(MIN_W as f64);
        let k = 1.0 / (w * w);
        [
            (m[0] * w - x * m[6]) * k,
            (m[1] * w - x * m[7]) * k,
            (m[3] * w - y * m[6]) * k,
            (m[4] * w - y * m[7]) * k,
        ]
    }

    pub fn rect_to_rect(src: &Rect, dst: &Rect, fit: ScaleToFit) -> Option<Matrix> {
        if src.is_empty() {
            return None;
        }
        if dst.is_empty() {
            return Some(Matrix([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]));
        }
        let mut sx = dst.width() / src.width();
        let mut sy = dst.height() / src.height();
        let x_larger = sx > sy;
        if fit != ScaleToFit::Fill {
            let s = sx.min(sy);
            sx = s;
            sy = s;
        }
        let mut tx = dst.left - src.left * sx;
        let mut ty = dst.top - src.top * sy;
        if fit == ScaleToFit::Center || fit == ScaleToFit::End {
            let mut diff =
                if x_larger { dst.width() - src.width() * sy } else { dst.height() - src.height() * sy };
            if fit == ScaleToFit::Center {
                diff *= 0.5;
            }
            if x_larger {
                tx += diff;
            } else {
                ty += diff;
            }
        }
        Some(Matrix([sx, 0.0, tx, 0.0, sy, ty, 0.0, 0.0, 1.0]))
    }

    /// `Matrix.setPolyToPoly` for zero to four pairs of points.
    pub fn poly_to_poly(src: &[Point], dst: &[Point]) -> Option<Matrix> {
        if src.len() != dst.len() || src.len() > 4 {
            return None;
        }
        match src.len() {
            0 => Some(Matrix::IDENTITY),
            1 => Some(Matrix::translate(dst[0].x - src[0].x, dst[0].y - src[0].y)),
            _ => {
                let from = unit_to_poly(src)?.invert()?;
                Some(unit_to_poly(dst)?.concat(&from))
            }
        }
    }
}

/// Maps a fixed figure to the points: two points give a similar triangle, four a full projection.
fn unit_to_poly(p: &[Point]) -> Option<Matrix> {
    const NEARLY: f32 = 1.0 / 4096.0;
    match p.len() {
        2 => {
            let d = p[1] - p[0];
            (d.length() > 0.0).then_some(Matrix([-d.y, d.x, p[0].x, d.x, d.y, p[0].y, 0.0, 0.0, 1.0]))
        }
        3 => {
            let (a, b) = (p[2] - p[0], p[1] - p[0]);
            Some(Matrix([a.x, b.x, p[0].x, a.y, b.y, p[0].y, 0.0, 0.0, 1.0]))
        }
        _ => {
            // The unit square to a quadrilateral, solved for the two perspective terms.
            let s = p[0] - p[1] + p[2] - p[3];
            let d1 = p[1] - p[2];
            let d2 = p[3] - p[2];
            let den = d1.x as f64 * d2.y as f64 - d2.x as f64 * d1.y as f64;
            if den.abs() < (NEARLY * NEARLY) as f64 {
                return None;
            }
            let g = ((s.x as f64 * d2.y as f64 - d2.x as f64 * s.y as f64) / den) as f32;
            let h = ((d1.x as f64 * s.y as f64 - s.x as f64 * d1.y as f64) / den) as f32;
            Some(Matrix([
                p[1].x - p[0].x + g * p[1].x,
                p[3].x - p[0].x + h * p[3].x,
                p[0].x,
                p[1].y - p[0].y + g * p[1].y,
                p[3].y - p[0].y + h * p[3].y,
                p[0].y,
                g,
                h,
                1.0,
            ]))
        }
    }
}

/// Sine and cosine of an angle in degrees. Values that are nearly zero are zero, as in Skia.
pub(crate) fn snapped_sin_cos(degrees: f32) -> (f32, f32) {
    let rad = degrees * (std::f32::consts::PI / 180.0);
    let snap = |v: f32| if v.abs() <= 1.0 / 65536.0 { 0.0 } else { v };
    (snap(rad.sin()), snap(rad.cos()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Point, b: Point) {
        assert!((a - b).length() < 1e-3, "{a:?} != {b:?}");
    }

    #[test]
    fn inverse_undoes() {
        let m = Matrix::rotate(33.0).concat(&Matrix::scale(2.0, 0.5)).post_translate(7.0, -3.0);
        let i = m.invert().unwrap();
        near(i.map_point(m.map_point(pt(12.0, 5.0))), pt(12.0, 5.0));
        assert!(Matrix::scale(0.0, 1.0).invert().is_none());
        let p = Matrix([1.0, 0.2, 3.0, 0.1, 1.0, 4.0, 0.001, 0.002, 1.0]);
        near(p.invert().unwrap().map_point(p.map_point(pt(40.0, 50.0))), pt(40.0, 50.0));
    }

    #[test]
    fn poly_maps_each_point() {
        let src = [pt(0.0, 0.0), pt(100.0, 0.0), pt(100.0, 100.0), pt(0.0, 100.0)];
        let dst = [pt(10.0, 5.0), pt(90.0, 12.0), pt(120.0, 95.0), pt(-5.0, 110.0)];
        for n in 1..=4 {
            let m = Matrix::poly_to_poly(&src[..n], &dst[..n]).unwrap();
            for i in 0..n {
                near(m.map_point(src[i]), dst[i]);
            }
        }
    }

    #[test]
    fn rect_to_rect_fits() {
        let (s, d) = (Rect::new(0.0, 0.0, 10.0, 20.0), Rect::new(0.0, 0.0, 100.0, 100.0));
        let m = Matrix::rect_to_rect(&s, &d, ScaleToFit::Center).unwrap();
        assert_eq!(m.map_rect(&s), Rect::new(25.0, 0.0, 75.0, 100.0));
        let m = Matrix::rect_to_rect(&s, &d, ScaleToFit::End).unwrap();
        assert_eq!(m.map_rect(&s), Rect::new(50.0, 0.0, 100.0, 100.0));
        let m = Matrix::rect_to_rect(&s, &d, ScaleToFit::Fill).unwrap();
        assert_eq!(m.map_rect(&s), d);
    }

    #[test]
    fn quarter_turns_are_exact() {
        assert!(Matrix::rotate(90.0).rect_stays_rect());
        assert_eq!(Matrix::rotate(90.0).map_point(pt(1.0, 0.0)), pt(0.0, 1.0));
        assert_eq!(Matrix::scale(2.0, 3.0).max_scale(Point::ZERO), 3.0);
    }

    #[test]
    fn perspective_rect_is_cut_at_the_eye() {
        let m = Matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -0.01, 1.0]);
        let r = m.map_rect(&Rect::new(0.0, 0.0, 10.0, 200.0));
        assert!(r.is_finite() && r.bottom > 1000.0);
    }
}
