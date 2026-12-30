//! `android.graphics.Camera`: turns in space, seen from a point in front of the screen.

use super::{Matrix, Point, pt};

/// Three rows with a fourth column for the move.
#[derive(Clone, Copy, Debug)]
struct Space([[f32; 4]; 3]);

impl Space {
    const IDENTITY: Space = Space([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]);

    fn concat(&self, o: &Space) -> Space {
        Space(std::array::from_fn(|r| {
            std::array::from_fn(|c| {
                let sum: f32 = (0..3).map(|k| self.0[r][k] * o.0[k][c]).sum();
                if c == 3 { sum + self.0[r][3] } else { sum }
            })
        }))
    }

    fn vector(&self, v: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|r| (0..3).map(|k| self.0[r][k] * v[k]).sum())
    }
}

/// A plane in space and the eye that sees it.
#[derive(Clone, Debug)]
pub struct Camera {
    stack: Vec<Space>,
    /// Where the eye is. The unit of `set_location` is an inch with 72 points.
    eye: [f32; 3],
}

impl Default for Camera {
    fn default() -> Camera {
        Camera { stack: vec![Space::IDENTITY], eye: [0.0, 0.0, -576.0] }
    }
}

const POINTS: f32 = 72.0;

impl Camera {
    pub fn save(&mut self) {
        self.stack.push(*self.stack.last().expect("the first state stays"));
    }

    pub fn restore(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }

    fn apply(&mut self, m: Space) {
        let top = self.stack.last_mut().expect("the first state stays");
        *top = top.concat(&m);
    }

    pub fn translate(&mut self, x: f32, y: f32, z: f32) {
        self.apply(Space([[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]]));
    }

    pub fn rotate_x(&mut self, degrees: f32) {
        let (s, c) = degrees.to_radians().sin_cos();
        self.apply(Space([[1.0, 0.0, 0.0, 0.0], [0.0, c, -s, 0.0], [0.0, s, c, 0.0]]));
    }

    pub fn rotate_y(&mut self, degrees: f32) {
        let (s, c) = degrees.to_radians().sin_cos();
        self.apply(Space([[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0]]));
    }

    pub fn rotate_z(&mut self, degrees: f32) {
        let (s, c) = degrees.to_radians().sin_cos();
        self.apply(Space([[c, -s, 0.0, 0.0], [s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]));
    }

    pub fn set_location(&mut self, x: f32, y: f32, z: f32) {
        self.eye = [x * POINTS, y * POINTS, z * POINTS];
    }

    pub fn location(&self) -> [f32; 3] {
        self.eye.map(|v| v / POINTS)
    }

    /// The image of the plane on the screen.
    pub fn matrix(&self) -> Matrix {
        let m = self.stack.last().expect("the first state stays");
        let (u, v) = (m.vector([1.0, 0.0, 0.0]), m.vector([0.0, -1.0, 0.0]));
        let origin: [f32; 3] = std::array::from_fn(|r| m.0[r][3]);
        let [ex, ey, ez] = self.eye;
        // The rows of the view: right, down and into the screen, with the eye at `eye`.
        let rows = [[-ez, 0.0, ex], [0.0, ez, ey], [0.0, 0.0, 1.0]];
        let d = [origin[0] - ex, origin[1] - ey, origin[2] - ez];
        let k = 1.0 / d[2];
        let dot = |a: &[f32; 3], b: &[f32; 3]| (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) * k;
        let mut out = [0.0; 9];
        for (r, row) in rows.iter().enumerate() {
            out[r * 3] = dot(row, &u);
            out[r * 3 + 1] = dot(row, &v);
            out[r * 3 + 2] = dot(row, &d);
        }
        Matrix(out)
    }

    /// Positive when the front of the plane shows.
    pub fn dot_with_normal(&self, d: [f32; 3]) -> f32 {
        let m = self.stack.last().expect("the first state stays");
        let (u, v) = (m.vector([1.0, 0.0, 0.0]), m.vector([0.0, -1.0, 0.0]));
        // The second number is no part of a normal. Android has always computed it like this.
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[1], u[0] * v[1] - u[1] * v[0]];
        n[0] * d[0] + n[1] * d[1] + n[2] * d[2]
    }

    /// The image of a point of the plane.
    pub fn project(&self, p: Point) -> Point {
        self.matrix().map_point(pt(p.x, p.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Point, b: Point) {
        assert!((a - b).length() < 1e-3, "{a:?} != {b:?}");
    }

    #[test]
    fn without_turns_nothing_changes() {
        near(Camera::default().project(pt(30.0, 40.0)), pt(30.0, 40.0));
    }

    #[test]
    fn turns() {
        let mut c = Camera::default();
        c.save();
        c.rotate_z(90.0);
        // Up is positive in space, so the turn runs against the clock on the screen.
        near(c.project(pt(10.0, 0.0)), pt(0.0, -10.0));
        c.restore();
        c.rotate_y(60.0);
        let right = c.project(pt(100.0, 0.0));
        let left = c.project(pt(-100.0, 0.0));
        assert!(right.x > 0.0 && left.x < 0.0 && right.x != -left.x);
        c.restore();
        let mut c = Camera::default();
        c.translate(0.0, 0.0, 576.0);
        near(c.project(pt(100.0, 50.0)), pt(50.0, 25.0));
        let mut c = Camera::default();
        c.translate(10.0, 20.0, 0.0);
        near(c.project(pt(0.0, 0.0)), pt(10.0, -20.0));
    }
}
