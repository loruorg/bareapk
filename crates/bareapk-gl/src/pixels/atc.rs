//! ATC: blocks of 4 x 4 pixels with two colors, as older cards of Qualcomm have them. Alpha is that of S3TC.

use super::etc::Block;

fn five(v: u32) -> i32 {
    (v << 3 | v >> 2) as i32
}

pub fn color(bytes: [u8; 8]) -> Block {
    let [a, b] = [0, 2].map(|i| u32::from(u16::from_le_bytes([bytes[i], bytes[i + 1]])));
    let index = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let green = b >> 5 & 63;
    let one = [five(a >> 10 & 31), five(a >> 5 & 31), five(a & 31)];
    let two = [five(b >> 11), (green << 2 | green >> 4) as i32, five(b & 31)];
    let paint = |mix: fn(i32, i32) -> i32| {
        let [red, green, blue] = std::array::from_fn(|i| mix(one[i], two[i]).clamp(0, 255) as u8);
        [red, green, blue, 255]
    };
    // The highest bit asks for black and a darker color in the place of two mixtures.
    let paints = if a & 0x8000 == 0 {
        [paint(|a, _| a), paint(|a, b| (2 * a + b) / 3), paint(|a, b| (a + 2 * b) / 3), paint(|_, b| b)]
    } else {
        [[0, 0, 0, 255], paint(|a, b| a - b / 4), paint(|a, _| a), paint(|_, b| b)]
    };
    std::array::from_fn(|i| paints[(index >> (2 * i) & 3) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_kinds_of_blocks_have_four_colors() {
        // Red with 5 bits for green, and blue with 6.
        let block = color([0x00, 0x7c, 0x1f, 0x00, 0b1110_0100, 0, 0, 0]);
        assert_eq!(block[..4], [[255, 0, 0, 255], [170, 0, 85, 255], [85, 0, 170, 255], [0, 0, 255, 255]]);
        let block = color([0x00, 0xfc, 0x1f, 0x00, 0b1110_0100, 0, 0, 0]);
        assert_eq!(block[..4], [[0, 0, 0, 255], [255, 0, 0, 255], [255, 0, 0, 255], [0, 0, 255, 255]]);
    }
}
