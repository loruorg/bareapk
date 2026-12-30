//! Colour spaces: a transfer function and a matrix to CIE XYZ with the white point D50.

use super::Color;
use crate::raster::lanes::Quad;

/// `y = (a x + b)^g + e` for `x >= d`, else `y = c x + f`. Mirrored for negative values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transfer {
    pub g: f32,
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Transfer {
    pub const LINEAR: Transfer = Transfer { g: 1.0, a: 1.0, b: 0.0, c: 0.0, d: 0.0, e: 0.0, f: 0.0 };
    pub const SRGB: Transfer =
        Transfer { g: 2.4, a: 1.0 / 1.055, b: 0.055 / 1.055, c: 1.0 / 12.92, d: 0.04045, e: 0.0, f: 0.0 };
    /// Marks of `android.graphics.ColorSpace` for curves whose other numbers have another meaning.
    const PQ: f32 = -2.0;
    const HLG: f32 = -3.0;

    pub const fn gamma(g: f32) -> Transfer {
        Transfer { g, a: 1.0, b: 0.0, c: 0.0, d: 0.0, e: 0.0, f: 0.0 }
    }

    /// SMPTE ST 2084, scaled so that 203 cd/m2 is one.
    pub const PQ_CURVE: Transfer = Transfer {
        g: Transfer::PQ,
        a: -1.555_223,
        b: 1.860_454,
        c: 32.0 / 2523.0,
        d: 2413.0 / 128.0,
        e: -2392.0 / 128.0,
        f: 8192.0 / 1305.0,
    };
    /// Hybrid log-gamma, scaled so that the encoded value 0.75 is one.
    pub const HLG_CURVE: Transfer = Transfer {
        g: Transfer::HLG,
        a: 2.0,
        b: 2.0,
        c: 1.0 / 0.178_832_77,
        d: 0.284_668_92,
        e: 0.559_910_7,
        f: -0.685_490_16,
    };

    fn numbers(&self) -> [f32; 7] {
        [self.g, self.a, self.b, self.c, self.d, self.e, self.f]
    }

    fn is_linear(&self) -> bool {
        self.g == 1.0 && self.a == 1.0 && self.b == 0.0 && self.e == 0.0 && self.d <= 0.0
    }

    /// Encoded to linear light.
    pub fn to_linear(&self, x: f32) -> f32 {
        let s = x.abs();
        let y = if self.g == Transfer::PQ {
            let p = s.powf(self.c);
            ((self.a + self.b * p).max(0.0) / (self.d + self.e * p)).powf(self.f)
        } else if self.g == Transfer::HLG {
            let v = if s * self.a <= 1.0 {
                (s * self.a).powf(self.b)
            } else {
                ((s - self.e) * self.c).exp() + self.d
            };
            v * (self.f + 1.0)
        } else if s >= self.d {
            (self.a * s + self.b).max(0.0).powf(self.g) + self.e
        } else {
            self.c * s + self.f
        };
        y.copysign(x)
    }

    /// Linear light to encoded.
    pub fn from_linear(&self, y: f32) -> f32 {
        let s = y.abs();
        let x = if self.g == Transfer::PQ {
            let p = s.powf(1.0 / self.f);
            ((p * self.d - self.a).max(0.0) / (self.b - p * self.e)).powf(1.0 / self.c)
        } else if self.g == Transfer::HLG {
            let v = s / (self.f + 1.0);
            if v <= 1.0 { v.powf(1.0 / self.b) / self.a } else { (v - self.d).ln() / self.c + self.e }
        } else if s >= self.c * self.d + self.f {
            ((s - self.e).max(0.0).powf(1.0 / self.g) - self.b) / self.a
        } else {
            (s - self.f) / self.c
        };
        x.copysign(y)
    }
}

/// An RGB colour space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorSpace {
    pub transfer: Transfer,
    /// Rows first, linear RGB to XYZ (D50).
    pub to_xyz: [f32; 9],
}

impl ColorSpace {
    pub const SRGB: ColorSpace = ColorSpace {
        transfer: Transfer::SRGB,
        to_xyz: [
            0.436_065_67,
            0.385_147_1,
            0.143_066_4,
            0.222_488_4,
            0.716_873_17,
            0.060_607_91,
            0.013_916_016,
            0.097_076_42,
            0.714_096_1,
        ],
    };
    pub const LINEAR_SRGB: ColorSpace =
        ColorSpace { transfer: Transfer::LINEAR, to_xyz: ColorSpace::SRGB.to_xyz };
    pub const DISPLAY_P3: ColorSpace = ColorSpace {
        transfer: Transfer::SRGB,
        to_xyz: [
            0.515_102,
            0.291_965,
            0.157_153,
            0.241_182,
            0.692_236,
            0.066_581_9,
            -0.001_049_41,
            0.041_881_8,
            0.784_378,
        ],
    };
    pub const ADOBE_RGB: ColorSpace = ColorSpace {
        transfer: Transfer::gamma(2.2),
        to_xyz: [0.609_74, 0.205_28, 0.149_19, 0.311_11, 0.625_67, 0.063_22, 0.019_47, 0.060_87, 0.744_57],
    };
    pub const BT2020: ColorSpace = ColorSpace {
        transfer: Transfer {
            g: 1.0 / 0.45,
            a: 1.0 / 1.0993,
            b: 0.0993 / 1.0993,
            c: 1.0 / 4.5,
            d: 0.08145,
            e: 0.0,
            f: 0.0,
        },
        to_xyz: [
            0.673_459,
            0.165_661,
            0.125_1,
            0.279_033,
            0.675_338,
            0.045_628_8,
            -0.001_931_4,
            0.029_979_4,
            0.797_162,
        ],
    };

    /// From the primaries and the white point (CIE xy), adapted to D50 with the Bradford method.
    pub fn from_primaries(transfer: Transfer, primaries: [f32; 6], white: [f32; 2]) -> Option<ColorSpace> {
        let xyz = |x: f32, y: f32| [x / y, 1.0, (1.0 - x - y) / y];
        let [r, g, b] = [0, 2, 4].map(|i| xyz(primaries[i], primaries[i + 1]));
        let w = xyz(white[0], white[1]);
        let m = [r[0], g[0], b[0], r[1], g[1], b[1], r[2], g[2], b[2]];
        let s = mul_vec(&invert3(&m)?, w);
        let scaled: [f32; 9] = std::array::from_fn(|i| m[i] * s[i % 3]);
        const BRADFORD: [f32; 9] =
            [0.8951, 0.2664, -0.1614, -0.7502, 1.7135, 0.0367, 0.0389, -0.0685, 1.0296];
        let from = mul_vec(&BRADFORD, w);
        let to = mul_vec(&BRADFORD, [0.964_22, 1.0, 0.825_21]);
        let k = [to[0] / from[0], to[1] / from[1], to[2] / from[2]];
        let gain: [f32; 9] = std::array::from_fn(|i| BRADFORD[i] * k[i / 3]);
        let adapt = mul3(&invert3(&BRADFORD)?, &gain);
        let to_xyz = mul3(&adapt, &scaled);
        to_xyz.iter().all(|v| v.is_finite()).then_some(ColorSpace { transfer, to_xyz })
    }

    pub fn is_srgb(&self) -> bool {
        *self == ColorSpace::SRGB || self.nearly(&ColorSpace::SRGB)
    }

    /// How many times brighter than white the brightest light of the space is.
    pub(crate) fn headroom(&self) -> f32 {
        /// Light of white in cd/m2.
        const WHITE: f32 = 203.0;
        if self.transfer.g == Transfer::PQ {
            10_000.0 / WHITE
        } else if self.transfer.g == Transfer::HLG {
            1000.0 / WHITE
        } else {
            1.0
        }
    }

    /// Equal but for rounding in the tables of the platform.
    pub fn nearly(&self, o: &ColorSpace) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.002;
        self.transfer.numbers().iter().zip(o.transfer.numbers()).all(|(a, b)| near(*a, b))
            && self.to_xyz.iter().zip(o.to_xyz).all(|(a, b)| near(*a, b))
    }

    /// A space from the numbers of H.273 for its primaries and its curve. `None` for rare ones.
    pub fn from_code_points(primaries: u16, transfer: u16) -> Option<ColorSpace> {
        let transfer = match transfer {
            8 => Transfer::LINEAR,
            13 => Transfer::SRGB,
            16 => Transfer::PQ_CURVE,
            18 => Transfer::HLG_CURVE,
            1 | 6 | 14 | 15 => ColorSpace::BT2020.transfer,
            _ => return None,
        };
        let gamut = match primaries {
            1 => ColorSpace::SRGB,
            9 => ColorSpace::BT2020,
            12 => ColorSpace::DISPLAY_P3,
            _ => return None,
        };
        Some(ColorSpace { transfer, ..gamut })
    }

    /// The exact numbers of sRGB, linear sRGB and their curves for a space that has them nearly. Tables of the
    /// platform and profiles in files are rounded, and tests for equality must not see that.
    pub fn settled(self) -> ColorSpace {
        let near = |a: [f32; 7], b: [f32; 7]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.001);
        let known = [Transfer::SRGB, Transfer::gamma(2.2), Transfer::LINEAR];
        let numbers = self.transfer.numbers();
        let transfer = known.into_iter().find(|k| near(numbers, k.numbers())).unwrap_or(self.transfer);
        let srgb = self.to_xyz.iter().zip(ColorSpace::SRGB.to_xyz).all(|(a, b)| (a - b).abs() < 0.01);
        let to_xyz = if srgb { ColorSpace::SRGB.to_xyz } else { self.to_xyz };
        ColorSpace { transfer, to_xyz }
    }

    /// The same primaries with linear light.
    pub fn linear(&self) -> ColorSpace {
        ColorSpace { transfer: Transfer::LINEAR, to_xyz: self.to_xyz }
    }
}

/// The way from one colour space to another. Works on colours without premultiplied alpha.
#[derive(Clone, Copy, Debug)]
pub struct Xform {
    pub(crate) decode: Option<Transfer>,
    pub(crate) matrix: Option<[f32; 9]>,
    pub(crate) encode: Option<Transfer>,
}

impl Xform {
    pub const NONE: Xform = Xform { decode: None, matrix: None, encode: None };

    pub fn new(from: &ColorSpace, to: &ColorSpace) -> Xform {
        if from.nearly(to) {
            return Xform::NONE;
        }
        let same_gamut = from.to_xyz.iter().zip(to.to_xyz).all(|(a, b)| (a - b).abs() < 0.002);
        let matrix = if same_gamut { None } else { invert3(&to.to_xyz).map(|m| mul3(&m, &from.to_xyz)) };
        let curve = |t: Transfer| if t.is_linear() { None } else { Some(t) };
        Xform { decode: curve(from.transfer), matrix, encode: curve(to.transfer) }
    }

    pub fn is_none(&self) -> bool {
        self.decode.is_none() && self.matrix.is_none() && self.encode.is_none()
    }

    pub fn color(&self, c: Color) -> Color {
        let mut v = [c.r, c.g, c.b];
        if let Some(t) = &self.decode {
            v = v.map(|x| t.to_linear(x));
        }
        if let Some(m) = &self.matrix {
            v = mul_vec(m, v);
        }
        if let Some(t) = &self.encode {
            v = v.map(|x| t.from_linear(x));
        }
        Color::new(v[0], v[1], v[2], c.a)
    }

    /// Converts premultiplied colours in place.
    pub(crate) fn premultiplied(&self, q: &mut Quad, n: usize) {
        if self.is_none() {
            return;
        }
        q.unpremultiply(n);
        self.apply(q, n);
        q.premultiply(n);
    }

    pub(crate) fn apply(&self, q: &mut Quad, n: usize) {
        if let Some(t) = &self.decode {
            for ch in [&mut q.r, &mut q.g, &mut q.b] {
                for v in &mut ch.0[..n] {
                    *v = t.to_linear(*v);
                }
            }
        }
        if let Some(m) = &self.matrix {
            for i in 0..n {
                let v = mul_vec(m, [q.r.0[i], q.g.0[i], q.b.0[i]]);
                q.r.0[i] = v[0];
                q.g.0[i] = v[1];
                q.b.0[i] = v[2];
            }
        }
        if let Some(t) = &self.encode {
            for ch in [&mut q.r, &mut q.g, &mut q.b] {
                for v in &mut ch.0[..n] {
                    *v = t.from_linear(*v);
                }
            }
        }
    }
}

fn mul_vec(m: &[f32; 9], v: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|r| m[r * 3] * v[0] + m[r * 3 + 1] * v[1] + m[r * 3 + 2] * v[2])
}

fn mul3(a: &[f32; 9], b: &[f32; 9]) -> [f32; 9] {
    std::array::from_fn(|i| (0..3).map(|k| a[i / 3 * 3 + k] * b[k * 3 + i % 3]).sum())
}

fn invert3(m: &[f32; 9]) -> Option<[f32; 9]> {
    let m = m.map(f64::from);
    let det = m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
        + m[2] * (m[3] * m[7] - m[4] * m[6]);
    if det.abs() < 1e-12 {
        return None;
    }
    let k = 1.0 / det;
    Some(
        [
            (m[4] * m[8] - m[5] * m[7]) * k,
            (m[2] * m[7] - m[1] * m[8]) * k,
            (m[1] * m[5] - m[2] * m[4]) * k,
            (m[5] * m[6] - m[3] * m[8]) * k,
            (m[0] * m[8] - m[2] * m[6]) * k,
            (m[2] * m[3] - m[0] * m[5]) * k,
            (m[3] * m[7] - m[4] * m[6]) * k,
            (m[1] * m[6] - m[0] * m[7]) * k,
            (m[0] * m[4] - m[1] * m[3]) * k,
        ]
        .map(|v| v as f32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_have_inverses() {
        for t in [Transfer::SRGB, ColorSpace::BT2020.transfer, Transfer::PQ_CURVE, Transfer::HLG_CURVE] {
            for i in 0..=20 {
                let x = i as f32 / 20.0;
                assert!((t.from_linear(t.to_linear(x)) - x).abs() < 1e-3, "{t:?} at {x}");
            }
        }
    }

    #[test]
    fn primaries_give_the_known_matrix() {
        let s = ColorSpace::from_primaries(
            Transfer::SRGB,
            [0.640, 0.330, 0.300, 0.600, 0.150, 0.060],
            [0.3127, 0.3290],
        )
        .unwrap();
        assert!(s.is_srgb(), "{s:?}");
    }

    #[test]
    fn p3_red_is_outside_of_srgb() {
        let x = Xform::new(&ColorSpace::DISPLAY_P3, &ColorSpace::SRGB);
        let c = x.color(Color::new(1.0, 0.0, 0.0, 1.0));
        assert!((c.r - 1.093).abs() < 0.005 && (c.g + 0.227).abs() < 0.005, "{c:?}");
        let w = x.color(Color::WHITE);
        assert!((w.r - 1.0).abs() < 0.002 && (w.b - 1.0).abs() < 0.002);
    }

    #[test]
    fn white_in_curves_for_bright_screens() {
        assert!((Transfer::HLG_CURVE.to_linear(0.75) - 1.0).abs() < 1e-4);
        let white = Transfer::PQ_CURVE.from_linear(1.0);
        assert!((white - 0.58).abs() < 2e-3, "{white}");
        assert!((Transfer::PQ_CURVE.to_linear(1.0) - 10000.0 / 203.0).abs() < 0.1);
    }
}
