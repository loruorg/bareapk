//! Functions of floats without branches, so that loops over them become vector code. The errors are a few units
//! in the last place in the range that pictures use.

use super::simd::to_int;

/// Splits a positive number into its exponent and a mantissa from sqrt(1/2) to sqrt(2).
#[inline(always)]
fn split(x: f32) -> (f32, f32) {
    let bits = x.to_bits().wrapping_sub(0x3f35_04f3) as i32;
    let e = bits >> 23;
    let m = f32::from_bits((bits & 0x007f_ffff).wrapping_add(0x3f35_04f3) as u32);
    (e as f32, m)
}

#[inline(always)]
pub fn log2(x: f32) -> f32 {
    let (e, m) = split(x);
    // atanh series on (m - 1) / (m + 1), which is at most 0.172.
    let s = (m - 1.0) / (m + 1.0);
    let z = s * s;
    let p = 0.412_198_57 + z * 0.320_598_57;
    let p = 0.577_078_04 + z * p;
    let p = 0.961_796_7 + z * p;
    let v = e + s * (2.885_39 + z * p);
    let v = if x == 0.0 { f32::NEG_INFINITY } else { v };
    if x >= 0.0 { v } else { f32::NAN }
}

#[inline(always)]
pub fn exp2(x: f32) -> f32 {
    let c = if x < -126.0 { -126.0 } else { x };
    let c = if c > 127.999 { 127.999 } else { c };
    let i = (c + 0.5).floor();
    let f = (c - i) * std::f32::consts::LN_2;
    let p = 1.0 / 120.0 + f * (1.0 / 720.0);
    let p = 1.0 / 24.0 + f * p;
    let p = 1.0 / 6.0 + f * p;
    let p = 0.5 + f * p;
    let p = 1.0 + f * p;
    let p = 1.0 + f * p;
    // Two factors, because the exponent can be 128.
    let whole = to_int(i);
    let half = whole >> 1;
    let a = f32::from_bits(((half + 127) << 23) as u32);
    let b = f32::from_bits(((whole - half + 127) << 23) as u32);
    let v = p * a * b;
    let v = if x < -126.0 { 0.0 } else { v };
    let v = if x >= 128.0 { f32::INFINITY } else { v };
    if x.is_nan() { x } else { v }
}

/// `x` to the power of `y` for `x >= 0`.
#[inline(always)]
pub fn pow(x: f32, y: f32) -> f32 {
    let v = exp2(log2(x) * y);
    let v = if x == 0.0 { if y > 0.0 { 0.0 } else { f32::INFINITY } } else { v };
    let v = if x == 1.0 { 1.0 } else { v };
    if y == 0.0 { 1.0 } else { v }
}

/// The sine of `x` plus a number of quarter turns.
#[inline(always)]
fn quarter_sin(x: f32, turns: i32) -> f32 {
    let q = (x * std::f32::consts::FRAC_2_PI + 0.5).floor();
    // Three parts of pi / 2, so that the difference keeps its bits.
    let r = x - q * 1.570_312_5;
    let r = r - q * 4.837_513e-4;
    let r = r - q * 7.549_79e-8;
    let z = r * r;
    let s = -1.951_529_6e-4 * z + 8.332_161e-3;
    let s = s * z - 1.666_665_5e-1;
    let s = s * z * r + r;
    let c = 2.443_315_7e-5 * z - 1.388_731_6e-3;
    let c = c * z + 4.166_664_6e-2;
    let c = c * z * z - 0.5 * z + 1.0;
    let k = to_int(q).wrapping_add(turns);
    let v = if k & 1 == 0 { s } else { c };
    if k & 2 == 0 { v } else { -v }
}

#[inline(always)]
pub fn sin(x: f32) -> f32 {
    quarter_sin(x, 0)
}

#[inline(always)]
pub fn cos(x: f32) -> f32 {
    quarter_sin(x, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_the_library_functions() {
        for i in -4000..4000 {
            let x = i as f32 * 0.013;
            assert!((sin(x) - x.sin()).abs() < 3e-7, "sin {x}");
            assert!((cos(x) - x.cos()).abs() < 3e-7, "cos {x}");
            let e = x.exp2();
            assert!((exp2(x) - e).abs() <= e * 4e-7, "exp2 {x}: {} {e}", exp2(x));
        }
        for i in 1..4000 {
            let x = i as f32 * 0.01;
            assert!((log2(x) - x.log2()).abs() < 1e-6 * x.log2().abs().max(0.5), "log2 {x}");
            assert!((pow(x, 2.4) - x.powf(2.4)).abs() <= x.powf(2.4) * 4e-6, "pow {x}");
        }
        assert_eq!(pow(0.0, 2.0), 0.0);
        assert_eq!(pow(0.0, 0.0), 1.0);
        assert!(pow(-1.0, 2.0).is_nan());
        assert_eq!(exp2(-200.0), 0.0);
        assert_eq!(exp2(200.0), f32::INFINITY);
    }
}
