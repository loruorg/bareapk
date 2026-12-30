//! S3TC, also called DXT and BC: blocks of 4 x 4 pixels.

use super::etc::Block;

fn wide(p: u16) -> [u32; 3] {
    let (r, g, b) = (u32::from(p >> 11), u32::from(p >> 5 & 63), u32::from(p & 31));
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// `four` always mixes four colors. Otherwise the order of the two colors decides, and the last one can be clear.
pub fn color(bytes: [u8; 8], four: bool, with_alpha: bool) -> Block {
    let [a, b] = [0, 2].map(|i| u16::from_le_bytes([bytes[i], bytes[i + 1]]));
    let index = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let (one, two) = (wide(a), wide(b));
    let mix = |m: u32, n: u32| {
        let c: [u8; 3] = std::array::from_fn(|i| ((one[i] * m + two[i] * n + (m + n) / 2) / (m + n)) as u8);
        [c[0], c[1], c[2], 255]
    };
    let last = [0, 0, 0, if with_alpha { 0 } else { 255 }];
    let paints = if four || a > b {
        [mix(1, 0), mix(0, 1), mix(2, 1), mix(1, 2)]
    } else {
        [mix(1, 0), mix(0, 1), mix(1, 1), last]
    };
    std::array::from_fn(|i| paints[(index >> (2 * i) & 3) as usize])
}

/// Alpha with 4 bits for each pixel.
pub fn plain_alpha(bytes: [u8; 8]) -> [u8; 16] {
    let b = u64::from_le_bytes(bytes);
    std::array::from_fn(|i| (b >> (4 * i) & 15) as u8 * 17)
}

/// Alpha between two values.
pub fn mixed_alpha(bytes: [u8; 8]) -> [u8; 16] {
    let b = u64::from_le_bytes(bytes);
    let (one, two) = (u32::from(bytes[0]), u32::from(bytes[1]));
    let value = |i: u32| -> u8 {
        let v = match i {
            0 => one,
            1 => two,
            _ if one > two => ((8 - i) * one + (i - 1) * two + 3) / 7,
            6 => 0,
            7 => 255,
            _ => ((6 - i) * one + (i - 1) * two + 2) / 5,
        };
        v as u8
    };
    std::array::from_fn(|i| value((b >> (16 + 3 * i) & 7) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_colors_are_mixed() {
        let block = color([0x00, 0xf8, 0x1f, 0x00, 0b1110_0100, 0, 0, 0], false, true);
        assert_eq!(block[..4], [[255, 0, 0, 255], [0, 0, 255, 255], [170, 0, 85, 255], [85, 0, 170, 255]]);
        let block = color([0x1f, 0x00, 0x00, 0xf8, 0b1110_0100, 0, 0, 0], false, true);
        assert_eq!((block[2], block[3]), ([128, 0, 128, 255], [0; 4]));
        assert_eq!(mixed_alpha([255, 0, 0b10_001_000, 0, 0, 0, 0, 0])[..3], [255, 0, 219]);
        assert_eq!(plain_alpha([0xf0, 0, 0, 0, 0, 0, 0, 0])[..2], [0, 255]);
    }
}
