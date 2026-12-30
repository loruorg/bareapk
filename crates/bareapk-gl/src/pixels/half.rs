//! Floating point numbers with 16, 11 and 10 bits.

pub fn to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    f32::from_bits(sign | small_to_f32(bits & 0x7fff, 10).to_bits())
}

/// A number without a sign: 5 bits of exponent above `mantissa` bits.
pub fn small_to_f32(bits: u16, mantissa: u32) -> f32 {
    let (exponent, fraction) = (u32::from(bits) >> mantissa, u32::from(bits) & ((1 << mantissa) - 1));
    match exponent {
        0 => fraction as f32 / (1u32 << (14 + mantissa)) as f32,
        31 => f32::from_bits(0x7f80_0000 | fraction << (23 - mantissa)),
        _ => f32::from_bits((exponent + 112) << 23 | fraction << (23 - mantissa)),
    }
}

/// The nearest number. Large ones become infinite.
pub fn from_f32(v: f32) -> u16 {
    (v.to_bits() >> 16) as u16 & 0x8000 | small_from_f32(v.abs(), 10, true)
}

/// The nearest number without a sign. Negative ones become zero.
pub fn small_from_f32(v: f32, mantissa: u32, round: bool) -> u16 {
    let infinite = 31u32 << mantissa;
    if v.is_nan() {
        return (infinite | 1 << (mantissa - 1)) as u16;
    }
    if v <= 0.0 {
        return 0;
    }
    if v == f32::INFINITY {
        return infinite as u16;
    }
    let bits = v.to_bits();
    let exponent = (bits >> 23) as i32 - 112;
    let (value, drop) = if exponent <= 0 {
        // Too small for a leading one.
        let drop = 24 - mantissa as i32 - exponent;
        if drop > 25 {
            return 0;
        }
        (bits & 0x7f_ffff | 0x80_0000, drop as u32)
    } else {
        ((exponent as u32) << 23 | bits & 0x7f_ffff, 23 - mantissa)
    };
    let kept = value >> drop;
    let rest = value & ((1 << drop) - 1);
    let half = 1u32 << (drop - 1);
    let up = round && (rest > half || (rest == half && kept & 1 == 1));
    let most = if round { infinite } else { infinite - 1 };
    (kept + u32::from(up)).min(most) as u16
}

/// Three numbers with 11, 11 and 10 bits.
pub fn unpack_11_11_10(v: u32) -> [f32; 3] {
    [
        small_to_f32((v & 0x7ff) as u16, 6),
        small_to_f32((v >> 11 & 0x7ff) as u16, 6),
        small_to_f32((v >> 22) as u16, 5),
    ]
}

pub fn pack_11_11_10([r, g, b]: [f32; 3]) -> u32 {
    let small = |v, bits| u32::from(small_from_f32(v, bits, true));
    small(r, 6) | small(g, 6) << 11 | small(b, 5) << 22
}

/// Three numbers with 9 bits that share an exponent.
pub fn unpack_9_9_9_5(v: u32) -> [f32; 3] {
    let scale = 2.0f32.powi((v >> 27) as i32 - 24);
    [v & 0x1ff, v >> 9 & 0x1ff, v >> 18 & 0x1ff].map(|c| c as f32 * scale)
}

pub fn pack_9_9_9_5(color: [f32; 3]) -> u32 {
    const MOST: f32 = 65408.0;
    let color = color.map(|c| if c > 0.0 { c.min(MOST) } else { 0.0 });
    let largest = color[0].max(color[1]).max(color[2]);
    let exponent = if largest > 0.0 { largest.log2().floor().max(-16.0) as i32 + 16 } else { 0 };
    let round = |c: f32, exponent: i32| (c / 2.0f32.powi(exponent - 24) + 0.5).floor() as u32;
    let exponent = if round(largest, exponent) == 512 { exponent + 1 } else { exponent };
    let [r, g, b] = color.map(|c| round(c, exponent));
    r | g << 9 | b << 18 | (exponent as u32) << 27
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_half_comes_back() {
        for bits in 0..=u16::MAX {
            let v = to_f32(bits);
            if !v.is_nan() {
                assert_eq!(from_f32(v), bits, "{v}");
            }
        }
        assert_eq!((from_f32(1e9), from_f32(65504.0), from_f32(1.0 / 3.0)), (0x7c00, 0x7bff, 0x3555));
        assert!(to_f32(from_f32(f32::NAN)).is_nan());
    }

    #[test]
    fn packed_colors_are_near() {
        for color in [[0.0, 0.5, 1.0], [3.25, 100.0, 0.001], [60000.0, 1.0, 0.0]] {
            for (back, step) in
                [(unpack_11_11_10(pack_11_11_10(color)), 0.02), (unpack_9_9_9_5(pack_9_9_9_5(color)), 0.004)]
            {
                let largest = color.iter().fold(0.0f32, |a, b| a.max(*b));
                for (a, b) in color.iter().zip(back) {
                    assert!((a - b).abs() <= largest * step, "{color:?} {back:?}");
                }
            }
        }
    }
}
