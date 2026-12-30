//! Matrices with their stacks.

/// Column after column.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Matrix(pub [f32; 16]);

impl Default for Matrix {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Matrix {
    pub const IDENTITY: Self =
        Self([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);

    /// `self * other`: the other one works on a vector first.
    pub fn times(&self, other: &Self) -> Self {
        let cell = |c: usize, r: usize| (0..4).map(|i| self.0[i * 4 + r] * other.0[c * 4 + i]).sum();
        Self(std::array::from_fn(|n| cell(n / 4, n % 4)))
    }

    pub fn apply(&self, v: [f32; 4]) -> [f32; 4] {
        std::array::from_fn(|r| (0..4).map(|i| self.0[i * 4 + r] * v[i]).sum())
    }

    pub fn translation(x: f32, y: f32, z: f32) -> Self {
        let mut m = Self::IDENTITY;
        m.0[12..15].copy_from_slice(&[x, y, z]);
        m
    }

    pub fn scale(x: f32, y: f32, z: f32) -> Self {
        let mut m = Self::IDENTITY;
        (m.0[0], m.0[5], m.0[10]) = (x, y, z);
        m
    }

    pub fn rotation(degrees: f32, x: f32, y: f32, z: f32) -> Self {
        let length = (x * x + y * y + z * z).sqrt();
        if length == 0.0 {
            return Self::IDENTITY;
        }
        let (x, y, z) = (x / length, y / length, z / length);
        let (s, c) = degrees.to_radians().sin_cos();
        let k = 1.0 - c;
        let column = |a: f32, b: f32, d: f32| [a, b, d, 0.0];
        let columns = [
            column(x * x * k + c, y * x * k + z * s, x * z * k - y * s),
            column(x * y * k - z * s, y * y * k + c, y * z * k + x * s),
            column(x * z * k + y * s, y * z * k - x * s, z * z * k + c),
            [0.0, 0.0, 0.0, 1.0],
        ];
        Self(std::array::from_fn(|n| columns[n / 4][n % 4]))
    }

    /// The box is left, right, bottom, top, near, far. None when it has no size.
    pub fn frustum([l, r, b, t, n, f]: [f32; 6]) -> Option<Self> {
        if n <= 0.0 || f <= 0.0 || l == r || b == t || n == f {
            return None;
        }
        let mut m = [0.0; 16];
        (m[0], m[5]) = (2.0 * n / (r - l), 2.0 * n / (t - b));
        (m[8], m[9], m[10], m[11]) = ((r + l) / (r - l), (t + b) / (t - b), -(f + n) / (f - n), -1.0);
        m[14] = -2.0 * f * n / (f - n);
        Some(Self(m))
    }

    pub fn orthographic([l, r, b, t, n, f]: [f32; 6]) -> Option<Self> {
        if l == r || b == t || n == f {
            return None;
        }
        let mut m = Self::IDENTITY.0;
        (m[0], m[5], m[10]) = (2.0 / (r - l), 2.0 / (t - b), -2.0 / (f - n));
        (m[12], m[13], m[14]) = (-(r + l) / (r - l), -(t + b) / (t - b), -(f + n) / (f - n));
        Some(Self(m))
    }

    /// The matrix for normals: the upper part, inverted and turned over. Columns with four numbers.
    pub fn normal(&self) -> [[f32; 4]; 3] {
        let at = |c: usize, r: usize| self.0[c * 4 + r];
        let cofactor = |c: usize, r: usize| {
            let (c1, c2, r1, r2) = ((c + 1) % 3, (c + 2) % 3, (r + 1) % 3, (r + 2) % 3);
            at(c1, r1) * at(c2, r2) - at(c1, r2) * at(c2, r1)
        };
        let determinant: f32 = (0..3).map(|r| at(0, r) * cofactor(0, r)).sum();
        let scale = if determinant == 0.0 { 0.0 } else { 1.0 / determinant };
        std::array::from_fn(|c| [cofactor(c, 0) * scale, cofactor(c, 1) * scale, cofactor(c, 2) * scale, 0.0])
    }
}

/// The matrices that `glPushMatrix` keeps. The last one counts.
#[derive(Clone, Debug)]
pub struct Stack {
    list: Vec<Matrix>,
    most: usize,
}

impl Stack {
    pub fn new(most: usize) -> Self {
        Self { list: vec![Matrix::IDENTITY], most }
    }

    pub fn top(&self) -> &Matrix {
        self.list.last().unwrap_or(&Matrix::IDENTITY)
    }

    pub fn set(&mut self, m: Matrix) {
        if let Some(top) = self.list.last_mut() {
            *top = m;
        }
    }

    pub fn depth(&self) -> usize {
        self.list.len()
    }

    /// False when the stack is full.
    pub fn push(&mut self) -> bool {
        let room = self.list.len() < self.most;
        if room {
            self.list.push(*self.top());
        }
        room
    }

    /// False when only one matrix is there.
    pub fn pop(&mut self) -> bool {
        let more = self.list.len() > 1;
        if more {
            self.list.pop();
        }
        more
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    #[test]
    fn matrices_move_points() {
        let m = Matrix::translation(1.0, 2.0, 3.0).times(&Matrix::rotation(90.0, 0.0, 0.0, 1.0));
        assert!(near(m.apply([1.0, 0.0, 0.0, 1.0]), [1.0, 3.0, 3.0, 1.0]));
        let p = Matrix::frustum([-1.0, 1.0, -1.0, 1.0, 1.0, 10.0]).unwrap();
        let v = p.apply([0.0, 0.0, -10.0, 1.0]);
        assert!((v[2] / v[3] - 1.0).abs() < 1e-5);
        let o = Matrix::orthographic([0.0, 100.0, 0.0, 50.0, -1.0, 1.0]).unwrap();
        assert!(near(o.apply([100.0, 25.0, 0.0, 1.0]), [1.0, 0.0, 0.0, 1.0]));
        assert!(Matrix::orthographic([0.0; 6]).is_none());
    }

    #[test]
    fn normals_stay_upright() {
        let n = Matrix::scale(2.0, 1.0, 4.0).normal();
        assert!(near(n[0], [0.5, 0.0, 0.0, 0.0]) && near(n[2], [0.0, 0.0, 0.25, 0.0]));
    }
}
