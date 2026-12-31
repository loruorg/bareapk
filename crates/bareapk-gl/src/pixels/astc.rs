//! ASTC: blocks of 4 x 4 to 12 x 12 pixels in 128 bits, with 8 bits for each color.

/// The color of a block that breaks a rule of the format.
const WRONG: [u8; 4] = [255, 0, 255, 255];

/// How numbers up to a limit are stored: factors of 3 or 5, and bits.
#[derive(Clone, Copy)]
struct Range {
    trits: bool,
    quints: bool,
    bits: u32,
}

const fn range(trits: bool, quints: bool, bits: u32) -> Range {
    Range { trits, quints, bits }
}

/// From 2 to 256 steps.
const RANGES: [Range; 21] = [
    range(false, false, 1),
    range(true, false, 0),
    range(false, false, 2),
    range(false, true, 0),
    range(true, false, 1),
    range(false, false, 3),
    range(false, true, 1),
    range(true, false, 2),
    range(false, false, 4),
    range(false, true, 2),
    range(true, false, 3),
    range(false, false, 5),
    range(false, true, 3),
    range(true, false, 4),
    range(false, false, 6),
    range(false, true, 4),
    range(true, false, 5),
    range(false, false, 7),
    range(false, true, 5),
    range(true, false, 6),
    range(false, false, 8),
];

impl Range {
    /// Bits that `count` numbers need.
    fn size(self, count: u32) -> u32 {
        let extra = if self.trits {
            (8 * count).div_ceil(5)
        } else if self.quints {
            (7 * count).div_ceil(3)
        } else {
            0
        };
        count * self.bits + extra
    }

    /// Reads numbers. Each one has the factor of 3 or 5 in the first place, and the bits in the second one.
    fn read(self, data: u128, count: u32) -> Vec<(u32, u32)> {
        let size = self.size(count);
        let data = if size >= 128 { data } else { data & ((1 << size) - 1) };
        let mut at = 0;
        let mut take = |bits: u32| {
            let v = if at >= 128 { 0 } else { (data >> at) as u32 & ((1u32 << bits) - 1) };
            at += bits;
            v
        };
        let mut out = Vec::with_capacity(count as usize);
        while out.len() < count as usize {
            if self.trits {
                let (mut m, mut t) = ([0; 5], 0);
                for (i, (bits, shift)) in [(2, 0), (2, 2), (1, 4), (2, 5), (1, 7)].into_iter().enumerate() {
                    m[i] = take(self.bits);
                    t |= take(bits) << shift;
                }
                out.extend(trits(t).into_iter().zip(m));
            } else if self.quints {
                let (mut m, mut q) = ([0; 3], 0);
                for (i, (bits, shift)) in [(3, 0), (2, 3), (2, 5)].into_iter().enumerate() {
                    m[i] = take(self.bits);
                    q |= take(bits) << shift;
                }
                out.extend(quints(q).into_iter().zip(m));
            } else {
                out.push((0, take(self.bits)));
            }
        }
        out.truncate(count as usize);
        out
    }
}

fn trits(t: u32) -> [u32; 5] {
    let (c, t3, t4) = if t >> 2 & 7 == 7 {
        ((t >> 5 & 7) << 2 | t & 3, 2, 2)
    } else if t >> 5 & 3 == 3 {
        (t & 31, t >> 7 & 1, 2)
    } else {
        (t & 31, t >> 5 & 3, t >> 7 & 1)
    };
    let mixed = |high: u32, low: u32| high << 1 | (low & !high & 1);
    let (t0, t1, t2) = if c & 3 == 3 {
        (mixed(c >> 3 & 1, c >> 2 & 1), c >> 4 & 1, 2)
    } else if c >> 2 & 3 == 3 {
        (c & 3, 2, 2)
    } else {
        (mixed(c >> 1 & 1, c & 1), c >> 2 & 3, c >> 4 & 1)
    };
    [t0, t1, t2, t3, t4]
}

fn quints(q: u32) -> [u32; 3] {
    if q >> 1 & 3 == 3 && q >> 5 & 3 == 0 {
        let low = q & 1;
        return [4, 4, low << 2 | (q >> 4 & !low & 1) << 1 | (q >> 3 & !low & 1)];
    }
    let (c, q2) = if q >> 1 & 3 == 3 {
        ((q >> 3 & 3) << 3 | (!(q >> 5) & 3) << 1 | q & 1, 4)
    } else {
        (q & 31, q >> 5 & 3)
    };
    if c & 7 == 5 { [c >> 3 & 3, 4, q2] } else { [c & 7, c >> 3 & 3, q2] }
}

/// A number of `bits` bits, repeated until it has `to` bits.
fn repeat(v: u32, bits: u32, to: u32) -> u32 {
    let mut out = 0;
    let mut left = to as i32;
    while left > 0 {
        left -= bits as i32;
        out |= if left >= 0 { v << left } else { v >> -left };
    }
    out & ((1 << to) - 1)
}

/// The number for a color, from 0 to 255.
fn color_value(r: Range, (d, m): (u32, u32)) -> i32 {
    if !r.trits && !r.quints {
        return repeat(m, r.bits, 8) as i32;
    }
    let a = if m & 1 == 1 { 0x1ff } else { 0 };
    let x = m >> 1;
    let (b, c) = match (r.trits, r.bits) {
        (true, 1) => (0, 204),
        (true, 2) => (x << 8 | x << 4 | x << 2 | x << 1, 93),
        (true, 3) => (x << 7 | x << 2 | x, 44),
        (true, 4) => (x << 6 | x, 22),
        (true, 5) => (x << 5 | x >> 2, 11),
        (true, _) => (x << 4 | x >> 4, 5),
        (false, 1) => (0, 113),
        (false, 2) => (x << 8 | x << 3 | x << 2, 54),
        (false, 3) => (x << 7 | x << 1 | x >> 1, 26),
        (false, 4) => (x << 6 | x >> 1, 13),
        (false, _) => (x << 5 | x >> 3, 6),
    };
    let t = (d * c + b) ^ a;
    (a & 0x80 | t >> 2) as i32
}

/// The number for a weight, from 0 to 64.
fn weight_value(r: Range, (d, m): (u32, u32)) -> u32 {
    let v = match (r.trits, r.quints, r.bits) {
        (true, _, 0) => [0, 32, 63][d as usize],
        (_, true, 0) => [0, 16, 32, 47, 63][d as usize],
        (false, false, bits) => repeat(m, bits, 6),
        (trits, _, bits) => {
            let a = if m & 1 == 1 { 0x7f } else { 0 };
            let x = m >> 1;
            let (b, c) = match (trits, bits) {
                (true, 1) => (0, 50),
                (true, 2) => (x << 6 | x << 2 | x, 23),
                (true, _) => (x << 5 | x, 11),
                (false, 1) => (0, 28),
                (false, _) => (x << 6 | x << 1, 13),
            };
            let t = (d * c + b) ^ a;
            a & 0x20 | t >> 2
        }
    };
    if v > 32 { v + 1 } else { v }
}

/// The grid of weights: width, height, range, and whether each place has two weights.
fn block_mode(mode: u32) -> Option<(u32, u32, Range, bool)> {
    let (a, b) = (mode >> 5 & 3, mode >> 7 & 3);
    let (mut double, mut fine) = (mode >> 10 & 1 == 1, mode >> 9 & 1);
    let low = mode & 3;
    let (r, width, height) = if low != 0 {
        let r = low << 1 | mode >> 4 & 1;
        let (w, h) = match mode >> 2 & 3 {
            0 => (b + 4, a + 2),
            1 => (b + 8, a + 2),
            2 => (a + 2, b + 8),
            _ if b & 2 == 0 => (a + 2, (b & 1) + 6),
            _ => ((b & 1) + 2, a + 2),
        };
        (r, w, h)
    } else {
        let r = (mode >> 2 & 3) << 1 | mode >> 4 & 1;
        let (w, h) = match (b, a) {
            (0, _) => (12, a + 2),
            (1, _) => (a + 2, 12),
            (2, _) => {
                (double, fine) = (false, 0);
                (a + 6, (mode >> 9 & 3) + 6)
            }
            (_, 0) => (6, 10),
            (_, 1) => (10, 6),
            _ => return None,
        };
        (r, w, h)
    };
    let index = r.checked_sub(2)? + 6 * fine;
    Some((width, height, RANGES[index as usize], double))
}

/// Which of the parts of a block a pixel belongs to.
fn part_of(seed: u32, x: u32, y: u32, parts: u32, small: bool) -> usize {
    let (x, y) = if small { (x << 1, y << 1) } else { (x, y) };
    let seed = seed + (parts - 1) * 1024;
    let mut p = seed;
    p ^= p >> 15;
    p = p.wrapping_sub(p << 17);
    p = p.wrapping_add(p << 7);
    p = p.wrapping_add(p << 4);
    p ^= p >> 5;
    p = p.wrapping_add(p << 16);
    p ^= p >> 7;
    p ^= p >> 3;
    p ^= p << 6;
    p ^= p >> 17;
    let square = |shift: u32| (p >> shift & 15) * (p >> shift & 15);
    let (one, two) = (if seed & 2 != 0 { 4 } else { 5 }, if parts == 3 { 6 } else { 5 });
    let (first, second) = if seed & 1 != 0 { (one, two) } else { (two, one) };
    let along = |i: u32, start: u32| {
        let a = square(8 * i) >> first;
        let b = square(8 * i + 4) >> second;
        (a * x + b * y + (p >> start)) & 63
    };
    let a = along(0, 14);
    let b = along(1, 10);
    let c = if parts > 2 { along(2, 6) } else { 0 };
    let d = if parts > 3 { along(3, 2) } else { 0 };
    if a >= b && a >= c && a >= d {
        0
    } else if b >= c && b >= d {
        1
    } else if c >= d {
        2
    } else {
        3
    }
}

type Ends = [[i32; 4]; 2];

/// Moves the sign of an offset out of its number.
fn transfer(a: i32, b: i32) -> (i32, i32) {
    let base = b >> 1 | a & 0x80;
    let offset = a >> 1 & 0x3f;
    (if offset & 0x20 != 0 { offset - 0x40 } else { offset }, base)
}

fn contract([r, g, b, a]: [i32; 4]) -> [i32; 4] {
    [(r + b) >> 1, (g + b) >> 1, b, a]
}

/// The two colors of a part. None for colors that are brighter than 1.
fn ends(mode: u32, v: &[i32]) -> Option<Ends> {
    let found = match mode {
        0 => [[v[0], v[0], v[0], 255], [v[1], v[1], v[1], 255]],
        1 => {
            let low = v[0] >> 2 | v[1] & 0xc0;
            let high = low + (v[1] & 0x3f);
            [[low, low, low, 255], [high, high, high, 255]]
        }
        4 => [[v[0], v[0], v[0], v[2]], [v[1], v[1], v[1], v[3]]],
        5 => {
            let ((l, base), (a, alpha)) = (transfer(v[1], v[0]), transfer(v[3], v[2]));
            [[base, base, base, alpha], [base + l, base + l, base + l, alpha + a]]
        }
        6 | 10 => {
            let (low, high) = if mode == 10 { (v[4], v[5]) } else { (255, 255) };
            let scale = |c: i32| (c * v[3]) >> 8;
            [[scale(v[0]), scale(v[1]), scale(v[2]), low], [v[0], v[1], v[2], high]]
        }
        8 | 12 => {
            let (low, high) = if mode == 12 { (v[6], v[7]) } else { (255, 255) };
            let (one, two) = ([v[0], v[2], v[4], low], [v[1], v[3], v[5], high]);
            if v[1] + v[3] + v[5] >= v[0] + v[2] + v[4] { [one, two] } else { [contract(two), contract(one)] }
        }
        9 | 13 => {
            let pairs = [transfer(v[1], v[0]), transfer(v[3], v[2]), transfer(v[5], v[4])];
            let (alpha, more) = if mode == 13 { transfer(v[7], v[6]) } else { (0, 255) };
            let one = [pairs[0].1, pairs[1].1, pairs[2].1, more];
            let two = [one[0] + pairs[0].0, one[1] + pairs[1].0, one[2] + pairs[2].0, more + alpha];
            if pairs.iter().map(|p| p.0).sum::<i32>() >= 0 {
                [one, two]
            } else {
                [contract(two), contract(one)]
            }
        }
        _ => return None,
    };
    Some(found.map(|c| c.map(|v| v.clamp(0, 255))))
}

/// Unpacks a block into rows of `width` pixels.
pub fn block(bytes: [u8; 16], width: usize, height: usize, srgb: bool, out: &mut [[u8; 4]]) {
    if unpack(u128::from_le_bytes(bytes), width as u32, height as u32, srgb, out).is_none() {
        out.fill(WRONG);
    }
}

fn unpack(b: u128, width: u32, height: u32, srgb: bool, out: &mut [[u8; 4]]) -> Option<()> {
    let bits = |at: u32, count: u32| (b >> at) as u32 & ((1u32 << count) - 1);
    if bits(0, 9) == 0x1fc {
        // One color for the whole block, and maybe for an area around it. The first bit after the mode is for colors with a high
        // range, and the next two are always set.
        let area = [12, 25, 38, 51].map(|at| bits(at, 13));
        let has_area = area != [0x1fff; 4];
        if bits(9, 3) != 0b110 || (has_area && (area[0] >= area[1] || area[2] >= area[3])) {
            return None;
        }
        out.fill([64, 80, 96, 112].map(|at| (bits(at, 16) >> 8) as u8));
        return Some(());
    }
    let (columns, rows, weight_range, double) = block_mode(bits(0, 11))?;
    let planes = 1 + u32::from(double);
    let count = columns * rows * planes;
    let weight_bits = weight_range.size(count);
    let parts = bits(11, 2) + 1;
    let fits = columns <= width && rows <= height && count <= 64 && (24..=96).contains(&weight_bits);
    if !fits || (double && parts == 4) {
        return None;
    }
    let mut end = 128 - weight_bits;
    let mut modes = [0; 4];
    let start = if parts == 1 {
        modes[0] = bits(13, 4);
        17
    } else if bits(23, 2) == 0 {
        modes = [bits(25, 4); 4];
        29
    } else {
        // The bits that do not fit at the usual place lie before the weights.
        let more = 3 * parts - 4;
        end -= more;
        let all = bits(23, 6) >> 2 | bits(end, more) << 4;
        let class = bits(23, 2) - 1;
        for i in 0..parts {
            modes[i as usize] = (class + (all >> i & 1)) << 2 | all >> (parts + 2 * i) & 3;
        }
        29
    };
    let mut second = 4;
    if double {
        end -= 2;
        second = bits(end, 2) as usize;
    }
    let modes = &modes[..parts as usize];
    let numbers: u32 = modes.iter().map(|m| 2 * (m / 4 + 1)).sum();
    let room = end.checked_sub(start)?;
    if numbers > 18 {
        return None;
    }
    // The finest steps that fit. Fewer than 6 are not allowed.
    let color_range = RANGES[4..].iter().rev().find(|r| r.size(numbers) <= room)?;
    let values: Vec<i32> =
        color_range.read(b >> start, numbers).into_iter().map(|v| color_value(*color_range, v)).collect();
    let (mut colors, mut at) = ([[[0; 4]; 2]; 4], 0);
    let mut good = [true; 4];
    for (i, mode) in modes.iter().enumerate() {
        match ends(*mode, &values[at..]) {
            Some(e) => colors[i] = e,
            None => good[i] = false,
        }
        at += 2 * (*mode as usize / 4 + 1);
    }
    let weights: Vec<u32> = weight_range
        .read(b.reverse_bits(), count)
        .into_iter()
        .map(|v| weight_value(weight_range, v))
        .collect();
    let weight_at = |column: u32, row: u32, plane: u32| {
        weights.get(((row * columns + column) * planes + plane) as usize).copied().unwrap_or(0)
    };
    let step = |size: u32| (1024 + size / 2) / (size - 1);
    let (step_x, step_y) = (step(width), step(height));
    let small = width * height < 31;
    let seed = bits(13, 10);
    for y in 0..height {
        for x in 0..width {
            let place = |v: u32, step: u32, count: u32| {
                let g = (step * v * (count - 1) + 32) >> 6;
                (g >> 4, g & 15)
            };
            let (column, fx) = place(x, step_x, columns);
            let (row, fy) = place(y, step_y, rows);
            let both = (fx * fy + 8) >> 4;
            let weight = |plane: u32| {
                let sum = weight_at(column, row, plane) * (16 + both - fx - fy)
                    + weight_at(column + 1, row, plane) * (fx - both)
                    + weight_at(column, row + 1, plane) * (fy - both)
                    + weight_at(column + 1, row + 1, plane) * both;
                ((sum + 8) >> 4) as i32
            };
            let part = if parts == 1 { 0 } else { part_of(seed, x, y, parts, small) };
            let pixel = &mut out[(y * width + x) as usize];
            if !good[part] {
                *pixel = WRONG;
                continue;
            }
            let first = weight(0);
            let other = if double { weight(1) } else { first };
            let [low, high] = colors[part];
            *pixel = std::array::from_fn(|i| {
                let w = if i == second { other } else { first };
                let wide = |c: i32| if srgb && i < 3 { c << 8 | 0x80 } else { c << 8 | c };
                ((wide(low[i]) * (64 - w) + wide(high[i]) * w + 32) >> 14) as u8
            });
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_numbers_are_all_there() {
        // Every combination of three or five numbers exists.
        let all: std::collections::HashSet<_> = (0..256).map(trits).collect();
        assert_eq!(all.len(), 243);
        let all: std::collections::HashSet<_> = (0..128).map(quints).collect();
        assert_eq!(all.len(), 125);
        assert_eq!((repeat(1, 1, 8), repeat(0b101, 3, 8)), (255, 0b1011_0110));
        assert_eq!(color_value(RANGES[4], (2, 1)), 255 - 204 / 2);
    }

    #[test]
    fn a_block_with_one_color() {
        let mut bytes = [0xff; 16];
        bytes[..2].copy_from_slice(&[0xfc, 0xfd]);
        bytes[8..].copy_from_slice(&[0, 10, 0, 20, 0, 30, 0, 255]);
        let mut out = [[0; 4]; 16];
        block(bytes, 4, 4, false, &mut out);
        assert_eq!(out, [[10, 20, 30, 255]; 16]);
        block([0; 16], 4, 4, false, &mut out);
        assert_eq!(out, [WRONG; 16]);
        // Without one of the bits that are always set, and with areas from 0 to 8191 and from 5 to 5.
        let with = |change: &dyn Fn(u128) -> u128| {
            let mut out = [[0; 4]; 16];
            block(change(u128::from_le_bytes(bytes)).to_le_bytes(), 4, 4, false, &mut out);
            out[0]
        };
        assert_eq!((with(&|b| b & !(1 << 10)), with(&|b| b & !(1 << 11))), (WRONG, WRONG));
        let area = |low: u128| move |b: u128| b & !(0x1fff << 12 | 0x1fff << 38) | low << 12 | low << 38;
        assert_eq!((with(&area(0)), with(&area(0x1ffe))), ([10, 20, 30, 255], [10, 20, 30, 255]));
        assert_eq!(with(&|b| b & !(0x3ff_ffff << 12) | 5 << 12 | 5 << 25), WRONG);
    }

    #[test]
    fn no_block_ends_the_program() {
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut out = [[0; 4]; 144];
        for _ in 0..20_000 {
            let bytes: [u8; 16] = std::array::from_fn(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            });
            for (w, h) in [(4, 4), (6, 5), (12, 12)] {
                block(bytes, w, h, seed & 1 == 0, &mut out[..w * h]);
            }
        }
    }
}
