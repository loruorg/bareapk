//! ETC1, ETC2 and EAC: blocks of 4 x 4 pixels, stored column after column.

const MODIFIERS: [[i32; 2]; 8] =
    [[2, 8], [5, 17], [9, 29], [13, 42], [18, 60], [24, 80], [33, 106], [47, 183]];
const DISTANCES: [i32; 8] = [3, 6, 11, 16, 23, 32, 41, 64];
const ALPHA: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

type Color = [i32; 3];
/// Rows of pixels.
pub type Block = [[u8; 4]; 16];

fn bits(b: u64, high: u32, low: u32) -> i32 {
    (b >> low & ((1 << (high - low + 1)) - 1)) as i32
}

/// A number of 4 to 7 bits as one of 8 bits.
fn widen(v: i32, bits: u32) -> i32 {
    v << (8 - bits) | v >> (2 * bits - 8)
}

fn add(c: Color, by: i32) -> [u8; 4] {
    let [r, g, b] = c.map(|v| (v + by).clamp(0, 255) as u8);
    [r, g, b, 255]
}

/// Colors of a block. `with_alpha` is the format where a bit tells that some pixels are clear.
pub fn color(bytes: [u8; 8], with_alpha: bool) -> Block {
    let b = u64::from_be_bytes(bytes);
    let flag = bits(b, 33, 33) == 1;
    let clear = with_alpha && !flag;
    let index = |i: usize| (b >> (i + 16) & 1) << 1 | b >> i & 1;
    let mut out = [[0, 0, 0, 255]; 16];
    // Pixel `i` of the format is in column `i / 4`.
    let mut each = |f: &dyn Fn(usize, usize, u64) -> [u8; 4]| {
        for i in 0..16 {
            let (x, y) = (i / 4, i % 4);
            out[y * 4 + x] = f(x, y, index(i));
        }
    };
    let (first, second) = if flag || with_alpha {
        let base = [bits(b, 63, 59), bits(b, 55, 51), bits(b, 47, 43)];
        let signed = |v: i32| if v > 3 { v - 8 } else { v };
        let step = [bits(b, 58, 56), bits(b, 50, 48), bits(b, 42, 40)].map(signed);
        let sum: Color = std::array::from_fn(|i| base[i] + step[i]);
        let outside = |v: i32| !(0..=31).contains(&v);
        if outside(sum[0]) {
            let paints = mode_t(b);
            each(&|_, _, i| if clear && i == 2 { [0; 4] } else { paints[i as usize] });
            return out;
        }
        if outside(sum[1]) {
            let paints = mode_h(b);
            each(&|_, _, i| if clear && i == 2 { [0; 4] } else { paints[i as usize] });
            return out;
        }
        if outside(sum[2]) {
            each(&|x, y, _| planar(b, x as i32, y as i32));
            return out;
        }
        (base.map(|v| widen(v, 5)), sum.map(|v| widen(v, 5)))
    } else {
        let one = [bits(b, 63, 60), bits(b, 55, 52), bits(b, 47, 44)];
        let two = [bits(b, 59, 56), bits(b, 51, 48), bits(b, 43, 40)];
        (one.map(|v| widen(v, 4)), two.map(|v| widen(v, 4)))
    };
    let tables = [bits(b, 39, 37), bits(b, 36, 34)].map(|t| MODIFIERS[t as usize]);
    let flip = bits(b, 32, 32) == 1;
    each(&|x, y, i| {
        let half = usize::from(if flip { y > 1 } else { x > 1 });
        let base = [first, second][half];
        let [small, large] = tables[half];
        match i {
            0 if clear => add(base, 0),
            2 if clear => [0; 4],
            0 => add(base, small),
            1 => add(base, large),
            2 => add(base, -small),
            _ => add(base, -large),
        }
    });
    out
}

fn mode_t(b: u64) -> [[u8; 4]; 4] {
    let one = [bits(b, 60, 59) << 2 | bits(b, 57, 56), bits(b, 55, 52), bits(b, 51, 48)].map(|v| widen(v, 4));
    let two = [bits(b, 47, 44), bits(b, 43, 40), bits(b, 39, 36)].map(|v| widen(v, 4));
    let d = DISTANCES[(bits(b, 35, 34) << 1 | bits(b, 32, 32)) as usize];
    [add(one, 0), add(two, d), add(two, 0), add(two, -d)]
}

fn mode_h(b: u64) -> [[u8; 4]; 4] {
    let one =
        [bits(b, 62, 59), bits(b, 58, 56) << 1 | bits(b, 52, 52), bits(b, 51, 51) << 3 | bits(b, 49, 47)];
    let two = [bits(b, 46, 43), bits(b, 42, 39), bits(b, 38, 35)];
    let number = |c: Color| c[0] << 8 | c[1] << 4 | c[2];
    let last = i32::from(number(one) >= number(two));
    let d = DISTANCES[(bits(b, 34, 34) << 2 | bits(b, 32, 32) << 1 | last) as usize];
    let (one, two) = (one.map(|v| widen(v, 4)), two.map(|v| widen(v, 4)));
    [add(one, d), add(one, -d), add(two, d), add(two, -d)]
}

fn planar(b: u64, x: i32, y: i32) -> [u8; 4] {
    let start = [
        widen(bits(b, 62, 57), 6),
        widen(bits(b, 56, 56) << 6 | bits(b, 54, 49), 7),
        widen(bits(b, 48, 48) << 5 | bits(b, 44, 43) << 3 | bits(b, 41, 39), 6),
    ];
    let right = [
        widen(bits(b, 38, 34) << 1 | bits(b, 32, 32), 6),
        widen(bits(b, 31, 25), 7),
        widen(bits(b, 24, 19), 6),
    ];
    let down = [widen(bits(b, 18, 13), 6), widen(bits(b, 12, 6), 7), widen(bits(b, 5, 0), 6)];
    let one = |i: usize| (x * (right[i] - start[i]) + y * (down[i] - start[i]) + 4 * start[i] + 2) >> 2;
    add([one(0), one(1), one(2)], 0)
}

/// The numbers of an EAC block, by rows: base, table with factor, and the choice of each pixel.
fn eac(bytes: [u8; 8], f: impl Fn(i32, i32, i32) -> f32) -> [f32; 16] {
    let b = u64::from_be_bytes(bytes);
    let (base, factor, table) = (bits(b, 63, 56), bits(b, 55, 52), bits(b, 51, 48));
    let mut out = [0.0; 16];
    for i in 0..16u32 {
        let index = b >> (45 - 3 * i) & 7;
        let (x, y) = (i / 4, i % 4);
        out[(y * 4 + x) as usize] = f(base, factor, ALPHA[table as usize][index as usize]);
    }
    out
}

/// Alpha from 0 to 255.
pub fn alpha(bytes: [u8; 8]) -> [f32; 16] {
    eac(bytes, |base, factor, step| (base + factor * step).clamp(0, 255) as f32)
}

/// One number with 11 bits, from 0 to 1 or from -1 to 1.
pub fn eleven(bytes: [u8; 8], signed: bool) -> [f32; 16] {
    eac(bytes, |base, factor, step| {
        let step = if factor == 0 { step } else { step * factor * 8 };
        if signed {
            let base = i32::from(base as u8 as i8).max(-127);
            (base * 8 + step).clamp(-1023, 1023) as f32 / 1023.0
        } else {
            (base * 8 + 4 + step).clamp(0, 2047) as f32 / 2047.0
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_block_has_one_color() {
        // Two halves with the same color of 4 bits, and the smallest step.
        let block = color([0x88, 0x44, 0xff, 0, 0, 0, 0, 0], false);
        assert_eq!(block, [[0x8a, 0x46, 255, 255]; 16]);
    }

    #[test]
    fn a_plane_goes_from_corner_to_corner() {
        // Red starts with 16 of 63. Blue goes below zero, which chooses the plane. Red ends with 63 on the right.
        let b = 16u64 << 57 | 1 << 33 | 0b111 << 40 | 31 << 34 | 1 << 32;
        let block = color(b.to_be_bytes(), false);
        let red: Vec<_> = block[..4].iter().map(|p| p[0]).collect();
        assert_eq!(red, [65, 113, 160, 208]);
        assert_eq!(block[12][0], 16);
    }

    #[test]
    fn numbers_with_eleven_bits_reach_both_ends() {
        assert_eq!(eleven([255, 0x10, 0, 0, 0, 0, 0, 0], false)[0], (2047 - 3 - 24 + 0) as f32 / 2047.0);
        assert!(eleven([0x80, 0, 0, 0, 0, 0, 0, 0], true)[0] < -0.99);
        assert_eq!(alpha([100, 0, 0, 0, 0, 0, 0, 0]), [100.0; 16]);
    }
}
