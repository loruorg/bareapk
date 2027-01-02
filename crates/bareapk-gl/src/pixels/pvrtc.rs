//! PVRTC: each block of 8 bytes has two colors for the middle of its area and a mixture for each pixel. The colors between the middles
//! come from the four blocks around a pixel, and a picture goes on at its other side.

/// A color with 5 bits for red, green and blue and 4 bits for alpha.
type Color = [u32; 4];

#[derive(Clone, Copy)]
struct Block {
    first: Color,
    second: Color,
    /// How much of the second color a pixel has, in 8 parts, with 8 values for each row. `HOLE` says that it is clear.
    parts: [[u8; 8]; 4],
    /// Which pixels have a value of their own. The others take the mean of those beside them.
    between: Between,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Between {
    Nothing,
    All,
    Sides,
    Levels,
}

const HOLE: u8 = 16;

/// The first color has 4 bits for blue, and the second one has 5.
fn color(bits: u32, blue_bits: u32) -> Color {
    let five = |v: u32, bits: u32| v << (5 - bits) | v >> (2 * bits - 5);
    if bits & 0x8000 != 0 {
        let blue = bits >> (5 - blue_bits) & ((1 << blue_bits) - 1);
        return [bits >> 10 & 31, bits >> 5 & 31, five(blue, blue_bits), 15];
    }
    let blue = bits >> (5 - blue_bits) & ((1 << (blue_bits - 1)) - 1);
    [five(bits >> 8 & 15, 4), five(bits >> 4 & 15, 4), five(blue, blue_bits - 1), (bits >> 12 & 7) << 1]
}

fn block(bytes: &[u8; 8], wide: bool) -> Block {
    let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (mut mixture, colors) = (word(0), word(4));
    let other = colors & 1 != 0;
    let mut parts = [[0; 8]; 4];
    let mut between = Between::Nothing;
    const PARTS: [u8; 4] = [0, 3, 5, 8];
    if wide && other {
        // Every second pixel has two bits. The lowest bit of some of them says which pixels the others look at.
        between = Between::All;
        if mixture & 1 != 0 {
            between = if mixture & 1 << 20 != 0 { Between::Levels } else { Between::Sides };
            mixture = mixture & !(1 << 20) | (mixture >> 21 & 1) << 20;
        }
        mixture = mixture & !1 | mixture >> 1 & 1;
        for (y, row) in parts.iter_mut().enumerate() {
            for x in (0..8).filter(|x| (x ^ y) & 1 == 0) {
                row[x] = PARTS[(mixture & 3) as usize];
                mixture >>= 2;
            }
        }
    } else if wide {
        for part in parts.iter_mut().flatten() {
            *part = if mixture & 1 != 0 { 8 } else { 0 };
            mixture >>= 1;
        }
    } else {
        for row in &mut parts {
            for part in &mut row[..4] {
                let value = (mixture & 3) as usize;
                *part = if other { [0, 4, HOLE | 4, 8][value] } else { PARTS[value] };
                mixture >>= 2;
            }
        }
    }
    Block { first: color(colors & 0xfffe, 4), second: color(colors >> 16, 5), parts, between }
}

/// The place of a block: the bits of both numbers lie in turn, as far as the shorter side goes.
fn place(x: usize, y: usize, columns: usize, rows: usize) -> usize {
    let least = columns.min(rows);
    let bits = least.trailing_zeros();
    let low = (0..bits).fold(0, |out, i| out | (y >> i & 1) << (2 * i) | (x >> i & 1) << (2 * i + 1));
    let longer = if columns > rows { x } else { y };
    low | (longer >> bits) << (2 * bits)
}

/// Unpacks a whole picture with sides that are powers of two. `wide` is for the form with 2 bits for a pixel, whose blocks have 8 by 4
/// pixels. Other pictures stay black, because no card has them.
pub fn unpack(wide: bool, width: usize, height: usize, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0; width * height * 4];
    let (across, down) = (if wide { 8 } else { 4 }, 4);
    // A smaller level has two blocks on each side too.
    let (columns, rows) = ((width / across).max(2), (height / down).max(2));
    let bytes = data.as_chunks::<8>().0;
    if !width.is_power_of_two() || !height.is_power_of_two() || bytes.len() < columns * rows {
        return out;
    }
    let blocks: Vec<Block> = (0..columns * rows)
        .map(|i| block(&bytes[place(i % columns, i / columns, columns, rows)], wide))
        .collect();
    let at = |x: usize, y: usize| &blocks[y % rows * columns + x % columns];
    let (whole_width, whole_height) = (columns * across, rows * down);
    let part = |x: usize, y: usize| at(x / across, y / down).parts[y % down][x % across];
    let mixture = |x: usize, y: usize| {
        let own = at(x / across, y / down);
        if own.between == Between::Nothing || (x ^ y) & 1 == 0 {
            return part(x, y);
        }
        let sides = || {
            let (left, right) = ((x + whole_width - 1) % whole_width, (x + 1) % whole_width);
            [part(left, y), part(right, y)].map(u32::from)
        };
        let levels = || {
            let (low, high) = ((y + whole_height - 1) % whole_height, (y + 1) % whole_height);
            [part(x, low), part(x, high)].map(u32::from)
        };
        let sum = |all: [u32; 2]| all[0] + all[1];
        (match own.between {
            Between::Sides => sum(sides()).div_ceil(2),
            Between::Levels => sum(levels()).div_ceil(2),
            _ => (sum(sides()) + sum(levels()) + 2) / 4,
        }) as u8
    };
    for (i, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % width, i / width);
        // The block whose middle lies to the left and above, and the way from there.
        let (fx, fy) = (x + whole_width - across / 2, y + whole_height - down / 2);
        let (bx, by, dx, dy) = (fx / across, fy / down, (fx % across) as u32, (fy % down) as u32);
        let (w, h) = (across as u32, down as u32);
        let shares = [(w - dx) * (h - dy), dx * (h - dy), (w - dx) * dy, dx * dy];
        let near = [at(bx, by), at(bx + 1, by), at(bx, by + 1), at(bx + 1, by + 1)];
        let mixed = |of: fn(&Block) -> &Color, c: usize| -> u32 {
            let sum: u32 = near.iter().zip(shares).map(|(block, share)| of(block)[c] * share).sum();
            // The sum has the bits of a color and those of the shares. It becomes a number of 8 bits, the largest one 255.
            let own = if c == 3 { 4 } else { 5 };
            let less = (w * h).trailing_zeros() + own - 8;
            (sum >> less) + (sum >> (less + own))
        };
        let m = mixture(x, y);
        let second = u32::from(m & 15);
        for (c, value) in pixel.iter_mut().enumerate() {
            let (a, b) = (mixed(|block| &block.first, c), mixed(|block| &block.second, c));
            *value = ((a * (8 - second) + b * second) / 8) as u8;
        }
        if m & HOLE != 0 {
            pixel[3] = 0;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block with the same mixture in each pixel.
    fn plain(mixture: u32, colors: u32) -> [u8; 8] {
        let mut out = [0; 8];
        out[..4].copy_from_slice(&mixture.to_le_bytes());
        out[4..].copy_from_slice(&colors.to_le_bytes());
        out
    }

    const RED: u32 = 0xfc00;
    const BLUE: u32 = 0x801f;

    #[test]
    fn one_color_fills_a_picture() {
        let red = plain(0, BLUE << 16 | RED);
        assert_eq!(unpack(false, 8, 8, &red.repeat(4)), [255, 0, 0, 255].repeat(64));
        assert_eq!(unpack(true, 16, 8, &red.repeat(4)), [255, 0, 0, 255].repeat(128));
        // All parts are of the second color, and a level below the smallest size has as many blocks.
        let blue = plain(u32::MAX, BLUE << 16 | RED);
        assert_eq!(unpack(false, 2, 2, &blue.repeat(4)), [0, 0, 255, 255].repeat(4));
        assert_eq!(unpack(false, 8, 8, &blue), [0; 256]);
    }

    #[test]
    fn colors_go_from_one_block_to_the_next() {
        // The left blocks are red and the right ones are blue. The second number of a place is for the columns.
        let (red, blue) = (plain(0, RED), plain(0, BLUE & 0xfffe));
        let out = unpack(false, 8, 8, &[red, red, blue, blue].concat());
        let reds: Vec<u8> = out[..32].iter().step_by(4).copied().collect();
        assert_eq!(reds, [127, 191, 255, 191, 127, 63, 0, 63]);
    }

    #[test]
    fn holes_are_clear() {
        let hole = plain(0b10, RED | 1);
        let out = unpack(false, 8, 8, &hole.repeat(4));
        assert_eq!((out[3], out[7]), (0, 255));
    }

    #[test]
    fn pixels_without_a_value_take_the_mean() {
        // With the mode of all four sides, each second pixel has two bits.
        let block = plain(0b10, BLUE << 16 | RED | 1);
        let out = unpack(true, 16, 8, &block.repeat(4));
        // The first pixel has the second color, and the one beside it a quarter of that.
        assert_eq!((out[0], out[2], out[4]), (0, 255, 191));
    }
}
