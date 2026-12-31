//! `StrictMath`. Its results are those of version 5.3 of the FDLIBM library to the last bit. The `libm` crate has a later
//! relative of it, which is what `Math` uses on Android. Here are the functions that give other results there. Sine and
//! cosine of numbers above 823549 still come from the later one.

use std::f64::consts::FRAC_PI_4;

/// The high half of a number.
fn high(x: f64) -> i32 {
    (x.to_bits() >> 32) as i32
}

fn from_halves(high: i32, low: u32) -> f64 {
    f64::from_bits(u64::from(high as u32) << 32 | u64::from(low))
}

/// Cosine between -pi/4 and pi/4. `y` is the part of the argument that does not fit into `x`.
fn kernel_cos(x: f64, y: f64) -> f64 {
    const C: [f64; 6] = [
        0.041_666_666_666_666_6,
        -0.001_388_888_888_887_411,
        2.480_158_728_947_673e-5,
        -2.755_731_435_139_066_3e-7,
        2.087_572_321_298_175e-9,
        -1.135_964_755_778_819_5e-11,
    ];
    let ix = high(x) & 0x7fff_ffff;
    if ix < 0x3e40_0000 {
        return 1.0;
    }
    let z = x * x;
    let r = z * (C[0] + z * (C[1] + z * (C[2] + z * (C[3] + z * (C[4] + z * C[5])))));
    if ix < 0x3fd3_3333 {
        return 1.0 - (0.5 * z - (z * r - x * y));
    }
    let q = if ix > 0x3fe9_0000 { 0.28125 } else { from_halves(ix - 0x0020_0000, 0) };
    let half = 0.5 * z - q;
    (1.0 - q) - (half - (z * r - x * y))
}

/// Takes multiples of pi/2 away, for arguments below 2^19 of them. Gives the number modulo 4 and the rest in two parts.
fn reduce(x: f64) -> (i32, f64, f64) {
    const STEPS: [(f64, f64); 3] = [
        (1.570_796_326_734_125_6, 6.077_100_506_506_192e-11),
        (6.077_100_506_303_966e-11, 2.022_266_248_795_950_6e-21),
        (2.022_266_248_711_166_5e-21, 8.478_427_660_368_9e-32),
    ];
    let t = x.abs();
    let n = (t * std::f64::consts::FRAC_2_PI + 0.5) as i32;
    let f = f64::from(n);
    let mut r = t - f * STEPS[0].0;
    let mut w = f * STEPS[0].1;
    let exponent = high(x) >> 20 & 0x7ff;
    let mut y = r - w;
    // Each step is only needed when the one before lost too many bits.
    if exponent - (high(y) >> 20 & 0x7ff) > 16 {
        let before = r;
        w = f * STEPS[1].0;
        r = before - w;
        w = f * STEPS[1].1 - ((before - r) - w);
        y = r - w;
        if exponent - (high(y) >> 20 & 0x7ff) > 49 {
            let before = r;
            w = f * STEPS[2].0;
            r = before - w;
            w = f * STEPS[2].1 - ((before - r) - w);
            y = r - w;
        }
    }
    let tail = (r - y) - w;
    if x < 0.0 { (-n & 3, -y, -tail) } else { (n & 3, y, tail) }
}

/// Sine between -pi/4 and pi/4. Without a second part of the argument it is computed in another order.
fn kernel_sin(x: f64, y: Option<f64>) -> f64 {
    const S: [f64; 6] = [
        -0.166_666_666_666_666_32,
        0.008_333_333_333_322_49,
        -0.000_198_412_698_298_579_5,
        2.755_731_370_707_006_8e-6,
        -2.505_076_025_340_686_3e-8,
        1.589_690_995_211_55e-10,
    ];
    if high(x) & 0x7fff_ffff < 0x3e40_0000 {
        return x;
    }
    let z = x * x;
    let v = z * x;
    let r = S[1] + z * (S[2] + z * (S[3] + z * (S[4] + z * S[5])));
    match y {
        Some(y) => x - ((z * (0.5 * y - v * r) - y) - v * S[0]),
        None => x + v * (S[0] + z * r),
    }
}

pub(super) fn cos(x: f64) -> f64 {
    if x.abs() <= FRAC_PI_4 {
        return kernel_cos(x, 0.0);
    }
    if x.is_nan() || x.abs() >= 823_549.0 {
        return libm::cos(x);
    }
    let (n, a, b) = reduce(x);
    match n {
        0 => kernel_cos(a, b),
        1 => -kernel_sin(a, Some(b)),
        2 => -kernel_cos(a, b),
        _ => kernel_sin(a, Some(b)),
    }
}

pub(super) fn sin(x: f64) -> f64 {
    if x.abs() <= FRAC_PI_4 {
        return kernel_sin(x, None);
    }
    if x.is_nan() || x.abs() >= 823_549.0 {
        return libm::sin(x);
    }
    let (n, a, b) = reduce(x);
    match n {
        0 => kernel_sin(a, Some(b)),
        1 => kernel_cos(a, b),
        2 => -kernel_sin(a, Some(b)),
        _ => -kernel_cos(a, b),
    }
}

pub(super) fn cbrt(x: f64) -> f64 {
    const B1: i32 = 715_094_163;
    const B2: i32 = 696_219_795;
    const C: f64 = 0.542_857_142_857_142_8;
    const D: f64 = -0.705_306_122_448_979_6;
    const E: f64 = 1.414_285_714_285_714_4;
    const F: f64 = 1.607_142_857_142_857_2;
    const G: f64 = 0.357_142_857_142_857_15;
    let h = high(x) & 0x7fff_ffff;
    if h >= 0x7ff0_0000 {
        return x + x;
    }
    if x == 0.0 {
        return x;
    }
    let a = x.abs();
    // About five bits come from a division of the exponent by three.
    let mut t = if h < 0x0010_0000 {
        from_halves(high(from_halves(0x4350_0000, 0) * a) / 3 + B2, 0)
    } else {
        from_halves(h / 3 + B1, 0)
    };
    // The next step gives 23 bits, of which 20 stay, rounded up.
    let r = t * t / a;
    let s = C + r * t;
    t *= G + F / (s + E + D / s);
    t = from_halves(high(t) + 1, 0);
    let s = t * t;
    let r = a / s;
    let w = t + t;
    let r = (r - t) / (w + r);
    t += t * r;
    if x < 0.0 { -t } else { t }
}

const LN2_HIGH: f64 = 0.693_147_180_369_123_8;
const LN2_LOW: f64 = 1.908_214_929_270_587_7e-10;
const LOG: [f64; 7] = [
    0.666_666_666_666_673_5,
    0.399_999_999_994_094_2,
    0.285_714_287_436_623_9,
    0.222_221_984_321_497_84,
    0.181_835_721_616_180_5,
    0.153_138_376_992_093_73,
    0.147_981_986_051_165_86,
];
const TWO54: f64 = 1.801_439_850_948_198_4e16;

pub(super) fn log(mut x: f64) -> f64 {
    let mut h = high(x);
    let mut k = 0;
    if h < 0x0010_0000 {
        if x == 0.0 {
            return f64::NEG_INFINITY;
        }
        if x < 0.0 {
            return f64::NAN;
        }
        k = -54;
        x *= TWO54;
        h = high(x);
    }
    if h >= 0x7ff0_0000 {
        return x + x;
    }
    k += (h >> 20) - 1023;
    h &= 0x000f_ffff;
    let i = (h + 0x95f64) & 0x0010_0000;
    let x = from_halves(h | (i ^ 0x3ff0_0000), x.to_bits() as u32);
    k += i >> 20;
    let dk = f64::from(k);
    let f = x - 1.0;
    if 0x000f_ffff & (2 + h) < 3 {
        if f == 0.0 {
            return if k == 0 { 0.0 } else { dk * LN2_HIGH + dk * LN2_LOW };
        }
        let r = f * f * (0.5 - 0.333_333_333_333_333_3 * f);
        return if k == 0 { f - r } else { dk * LN2_HIGH - ((r - dk * LN2_LOW) - f) };
    }
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let even = w * (LOG[1] + w * (LOG[3] + w * LOG[5]));
    let odd = z * (LOG[0] + w * (LOG[2] + w * (LOG[4] + w * LOG[6])));
    let r = odd + even;
    if (h - 0x6147a) | (0x6b851 - h) > 0 {
        let half = 0.5 * f * f;
        if k == 0 {
            f - (half - s * (half + r))
        } else {
            dk * LN2_HIGH - ((half - (s * (half + r) + dk * LN2_LOW)) - f)
        }
    } else if k == 0 {
        f - s * (f - r)
    } else {
        dk * LN2_HIGH - ((s * (f - r) - dk * LN2_LOW) - f)
    }
}

/// Java and C differ for a base of 1 or -1.
pub(super) fn pow(a: f64, b: f64) -> f64 {
    if b.is_nan() || (a.abs() == 1.0 && b.is_infinite()) { f64::NAN } else { libm::pow(a, b) }
}

/// The original takes no shortcut when `x` is negative and tiny compared with `y`, so it is one unit away from half of pi.
pub(super) fn atan2(y: f64, x: f64) -> f64 {
    const PI_LOW: f64 = 1.224_646_799_147_353_2e-16;
    let size = |v: f64| high(v) & 0x7fff_ffff;
    if x < 0.0 && x.is_finite() && y.is_finite() && (size(y) - size(x)) >> 20 > 60 {
        let half = std::f64::consts::FRAC_PI_2 + 0.5 * PI_LOW;
        return (std::f64::consts::PI - (half - PI_LOW)).copysign(y);
    }
    libm::atan2(y, x)
}

pub(super) fn log10(mut x: f64) -> f64 {
    let mut h = high(x);
    let mut k = 0;
    if h < 0x0010_0000 {
        if x == 0.0 {
            return f64::NEG_INFINITY;
        }
        if x < 0.0 {
            return f64::NAN;
        }
        k = -54;
        x *= TWO54;
        h = high(x);
    }
    if h >= 0x7ff0_0000 {
        return x + x;
    }
    k += (h >> 20) - 1023;
    let i = i32::from(k < 0);
    let y = f64::from(k + i);
    let x = from_halves((h & 0x000f_ffff) | ((0x3ff - i) << 20), x.to_bits() as u32);
    let z = y * 3.694_239_077_158_931e-13 + std::f64::consts::LOG10_E * log(x);
    z + y * 0.301_029_995_663_611_77
}

pub(super) fn log1p(x: f64) -> f64 {
    let h = high(x);
    let a = h & 0x7fff_ffff;
    // `u` is 1 + x with the exponent taken away, and `c` is what the sum lost.
    let (mut k, mut f, mut hu, mut c) = (1, 0.0, 1, 0.0);
    if h < 0x3fda_827a {
        if a >= 0x3ff0_0000 {
            return if x == -1.0 { f64::NEG_INFINITY } else { f64::NAN };
        }
        if a < 0x3e20_0000 {
            return if a < 0x3c90_0000 { x } else { x - x * x * 0.5 };
        }
        if h > 0 || h <= 0xbfd2_bec3_u32 as i32 {
            (k, f) = (0, x);
        }
    }
    if h >= 0x7ff0_0000 {
        return x + x;
    }
    if k != 0 {
        let mut u = x;
        if h < 0x4340_0000 {
            u = 1.0 + x;
            k = (high(u) >> 20) - 1023;
            c = if k > 0 { 1.0 - (u - x) } else { x - (u - 1.0) } / u;
        } else {
            k = (high(u) >> 20) - 1023;
        }
        hu = high(u) & 0x000f_ffff;
        let low = u.to_bits() as u32;
        if hu < 0x6a09e {
            u = from_halves(hu | 0x3ff0_0000, low);
        } else {
            k += 1;
            u = from_halves(hu | 0x3fe0_0000, low);
            hu = (0x0010_0000 - hu) >> 2;
        }
        f = u - 1.0;
    }
    let dk = f64::from(k);
    let half = 0.5 * f * f;
    if hu == 0 {
        if f == 0.0 {
            return if k == 0 { 0.0 } else { dk * LN2_HIGH + (c + dk * LN2_LOW) };
        }
        let r = half * (1.0 - 0.666_666_666_666_666_6 * f);
        return if k == 0 { f - r } else { dk * LN2_HIGH - ((r - (dk * LN2_LOW + c)) - f) };
    }
    let s = f / (2.0 + f);
    let z = s * s;
    let r = z * LOG.iter().rev().fold(0.0, |r, l| if r == 0.0 { *l } else { l + z * r });
    if k == 0 {
        f - (half - s * (half + r))
    } else {
        dk * LN2_HIGH - ((half - (s * (half + r) + (dk * LN2_LOW + c))) - f)
    }
}

/// The exponential function for arguments whose result is close to the largest number: `factor * e^x`.
fn large_exp(x: f64, factor: f64) -> f64 {
    let w = libm::exp(0.5 * x);
    factor * w * w
}

/// Above this the result of the hyperbolic functions is infinite.
const MOST: f64 = f64::from_bits(0x4086_33ce_8fb9_f87d);

pub(super) fn sinh(x: f64) -> f64 {
    let (a, h) = (x.abs(), if x < 0.0 { -0.5 } else { 0.5 });
    if !x.is_finite() || a < f64::from_bits(0x3e30_0000 << 32) {
        return x;
    }
    if a < 22.0 {
        let t = libm::expm1(a);
        return if a < 1.0 { h * (2.0 * t - t * t / (t + 1.0)) } else { h * (t + t / (t + 1.0)) };
    }
    if high(a) < 0x4086_2e42 {
        return h * libm::exp(a);
    }
    if a <= MOST { large_exp(a, h) } else { x * 1.0e307 }
}

pub(super) fn cosh(x: f64) -> f64 {
    let a = x.abs();
    if !x.is_finite() {
        return x * x;
    }
    if high(a) < 0x3fd6_2e43 {
        let t = libm::expm1(a);
        let w = 1.0 + t;
        return if high(a) < 0x3c80_0000 { w } else { 1.0 + (t * t) / (w + w) };
    }
    if a < 22.0 {
        let t = libm::exp(a);
        return 0.5 * t + 0.5 / t;
    }
    if high(a) < 0x4086_2e42 {
        return 0.5 * libm::exp(a);
    }
    if a <= MOST { large_exp(a, 0.5) } else { f64::INFINITY }
}

pub(super) fn tanh(x: f64) -> f64 {
    let a = x.abs();
    if x.is_nan() {
        return x;
    }
    let z = if a >= 22.0 {
        1.0
    } else if high(a) < 0x3c80_0000 {
        return x * (1.0 + x);
    } else if a >= 1.0 {
        1.0 - 2.0 / (libm::expm1(2.0 * a) + 2.0)
    } else {
        let t = libm::expm1(-2.0 * a);
        -t / (t + 2.0)
    };
    if x < 0.0 { -z } else { z }
}

pub(super) fn hypot(x: f64, y: f64) -> f64 {
    let (x, y) = (x.abs(), y.abs());
    if x.is_infinite() || y.is_infinite() {
        return f64::INFINITY;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    let (mut a, mut b) = if high(y) > high(x) { (y, x) } else { (x, y) };
    if high(a) - high(b) > 0x03c0_0000 {
        return a + b;
    }
    let scale = |by: i32| f64::from_bits(((1023 + by) as u64) << 52);
    let mut k = 0;
    if high(a) > 0x5f30_0000 {
        (a, b, k) = (a * scale(-600), b * scale(-600), 600);
    }
    if high(b) < 0x20b0_0000 {
        if b == 0.0 {
            return a;
        }
        let by = if high(b) <= 0x000f_ffff { 1022 } else { 600 };
        (a, b, k) = (a * scale(by), b * scale(by), k - by);
    }
    let w = a - b;
    let root = if w > b {
        let first = from_halves(high(a), 0);
        let rest = a - first;
        (first * first - (b * -b - rest * (a + first))).sqrt()
    } else {
        let twice = a + a;
        let first = from_halves(high(b), 0);
        let rest = b - first;
        let one = from_halves(high(a) + 0x0010_0000, 0);
        let two = twice - one;
        (one * first - (w * -w - (one * rest + two * b))).sqrt()
    };
    if k == 0 { root } else { scale(k) * root }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_bits() {
        assert_eq!(cos(0.1).to_bits(), 0x3fef_d712_f9a8_17c0);
        assert_eq!(cbrt(-3.7).to_bits(), 0xbff8_bf33_eb6b_7487);
        for i in -2000..2000 {
            let x = f64::from(i) * 0.37;
            assert!((cos(x) - libm::cos(x)).abs() < 1e-15 && (sin(x) - libm::sin(x)).abs() < 1e-15, "{x}");
            assert!((cbrt(x) - libm::cbrt(x)).abs() <= 1e-15 * x.abs().max(1.0), "{x}");
        }
        assert!(cos(f64::INFINITY).is_nan() && cos(f64::NAN).is_nan() && sin(f64::NAN).is_nan());
        assert_eq!((cbrt(27.0), cbrt(5e-324) > 0.0), (3.0, true));
        for i in 1..3000 {
            let x = f64::from(i) * 0.013;
            let close = |a: f64, b: f64| (a - b).abs() <= 1e-15 * b.abs().max(1.0) * 4.0;
            assert!(close(log(x), libm::log(x)) && close(log10(x), libm::log10(x)), "{x}");
            assert!(
                close(log1p(x), libm::log1p(x)) && close(log1p(-x / 40.0), libm::log1p(-x / 40.0)),
                "{x}"
            );
            assert!(close(sinh(-x), libm::sinh(-x)) && close(cosh(x), libm::cosh(x)), "{x}");
            assert!(close(tanh(x), libm::tanh(x)) && close(hypot(x, 2.0), libm::hypot(x, 2.0)), "{x}");
        }
        assert_eq!(
            (log(0.0), log1p(-1.0), sinh(800.0)),
            (f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY)
        );
        assert!(pow(1.0, f64::NAN).is_nan() && pow(-1.0, f64::INFINITY).is_nan() && pow(2.0, 3.0) == 8.0);
        let steep = [atan2(1e200, -1e-200), atan2(-1e200, -1e-200), atan2(1e200, 1e-200), atan2(1.0, -1.0)];
        let want =
            [0x3ff9_21fb_5444_2d19, 0xbff9_21fb_5444_2d19, 0x3ff9_21fb_5444_2d18, 0x4002_d97c_7f33_21d2];
        assert_eq!(steep.map(f64::to_bits), want);
        // The first value is not 5e200, and the JVM gives the same.
        assert_eq!((hypot(3e200, 4e200), hypot(3e-200, 4e-200)), (4.999_999_999_999_999_5e200, 5e-200));
        assert_eq!((hypot(3e-320, 0.0), hypot(f64::NAN, f64::INFINITY)), (3e-320, f64::INFINITY));
        assert!(
            log(-1.0).is_nan() && log10(f64::NAN).is_nan() && log1p(-2.0).is_nan() && tanh(f64::NAN).is_nan()
        );
    }
}
