//! Uncompressed sound: the formats of samples, and how channels become two.

/// How one sample is stored, in the byte order of the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sample {
    U8,
    I16,
    /// Three bytes without a gap.
    I24,
    I32,
    F32,
}

impl Sample {
    /// Bytes of one sample.
    pub fn size(self) -> usize {
        match self {
            Sample::U8 => 1,
            Sample::I16 => 2,
            Sample::I24 => 3,
            Sample::I32 | Sample::F32 => 4,
        }
    }

    /// Reads one sample. -1 to 1 is the full range. `b` has at least [`size`](Self::size) bytes.
    #[inline]
    pub fn read(self, b: &[u8]) -> f32 {
        match self {
            Sample::U8 => (b[0] as f32 - 128.0) / 128.0,
            Sample::I16 => i16::from_ne_bytes([b[0], b[1]]) as f32 / 32768.0,
            Sample::I24 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
            Sample::I32 => i32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
            Sample::F32 => f32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
        }
    }

    /// Appends one sample. What lies outside of the range becomes the loudest value.
    #[inline]
    pub fn write(self, v: f32, out: &mut Vec<u8>) {
        let whole = |scale: f64| (v as f64 * scale).round().clamp(-scale, scale - 1.0) as i32;
        match self {
            Sample::U8 => out.push((whole(128.0) + 128) as u8),
            Sample::I16 => out.extend((whole(32768.0) as i16).to_ne_bytes()),
            Sample::I24 => out.extend(&whole(8_388_608.0).to_le_bytes()[..3]),
            Sample::I32 => out.extend(whole(2_147_483_648.0).to_ne_bytes()),
            Sample::F32 => out.extend(v.to_ne_bytes()),
        }
    }

    /// The same sound with 16 bits in a sample. Of longer whole numbers, the lower bits are left out.
    pub fn to_16_bits(self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() / self.size() * Sample::I16.size());
        for b in data.chunks_exact(self.size()) {
            match self {
                Sample::I24 => out.extend(i16::from_le_bytes([b[1], b[2]]).to_ne_bytes()),
                Sample::I32 => {
                    let whole = i32::from_ne_bytes([b[0], b[1], b[2], b[3]]);
                    out.extend(((whole >> 16) as i16).to_ne_bytes());
                }
                _ => Sample::I16.write(self.read(b), &mut out),
            }
        }
        out
    }
}

/// Places of channels, as Android numbers them in the mask of a track.
pub mod place {
    pub const LEFT: u32 = 0x1;
    pub const RIGHT: u32 = 0x2;
    pub const CENTER: u32 = 0x4;
    pub const LOW: u32 = 0x8;
    pub const BACK_LEFT: u32 = 0x10;
    pub const BACK_RIGHT: u32 = 0x20;
    pub const LEFT_OF_CENTER: u32 = 0x40;
    pub const RIGHT_OF_CENTER: u32 = 0x80;
    pub const BACK_CENTER: u32 = 0x100;
    pub const SIDE_LEFT: u32 = 0x200;
    pub const SIDE_RIGHT: u32 = 0x400;
}

/// The usual places for a number of channels.
pub fn places_for(channels: usize) -> u32 {
    use place::*;
    let front = LEFT | RIGHT;
    match channels {
        1 => LEFT,
        2 => front,
        3 => front | CENTER,
        4 => front | BACK_LEFT | BACK_RIGHT,
        5 => front | CENTER | BACK_LEFT | BACK_RIGHT,
        6 => front | CENTER | LOW | BACK_LEFT | BACK_RIGHT,
        7 => front | CENTER | LOW | BACK_LEFT | BACK_RIGHT | BACK_CENTER,
        8 => front | CENTER | LOW | BACK_LEFT | BACK_RIGHT | SIDE_LEFT | SIDE_RIGHT,
        n => u32::MAX >> (32 - n.clamp(1, 32)),
    }
}

/// How loud each channel is on the left and on the right.
pub fn two_channels(mask: u32) -> Vec<[f32; 2]> {
    use place::*;
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    if mask.count_ones() == 1 {
        return vec![[1.0, 1.0]];
    }
    (0..32)
        .map(|n| 1u32 << n)
        .filter(|bit| mask & bit != 0)
        .map(|bit| match bit {
            LEFT => [1.0, 0.0],
            RIGHT => [0.0, 1.0],
            BACK_LEFT | LEFT_OF_CENTER | SIDE_LEFT => [HALF, 0.0],
            BACK_RIGHT | RIGHT_OF_CENTER | SIDE_RIGHT => [0.0, HALF],
            CENTER => [HALF, HALF],
            // The low channel and those above the head.
            LOW | BACK_CENTER => [0.5, 0.5],
            _ => [0.25, 0.25],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_samples_become_16_bits() {
        let bytes = |all: &[i16]| all.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<u8>>();
        assert_eq!(Sample::U8.to_16_bits(&[0, 128, 255]), bytes(&[-32768, 0, 32512]));
        assert_eq!(Sample::I16.to_16_bits(&bytes(&[-3, 7])), bytes(&[-3, 7]));
        // -1 of 24 bits is still -1. The half sample at the end has no value.
        assert_eq!(Sample::I24.to_16_bits(&[255, 255, 255, 255, 1, 2, 9]), bytes(&[-1, 0x201]));
        let long: Vec<u8> = [i32::MIN, 0x1_ffff].iter().flat_map(|v| v.to_ne_bytes()).collect();
        assert_eq!(Sample::I32.to_16_bits(&long), bytes(&[i16::MIN, 1]));
        let real: Vec<u8> = [-0.5f32, 2.0].iter().flat_map(|v| v.to_ne_bytes()).collect();
        assert_eq!(Sample::F32.to_16_bits(&real), bytes(&[-16384, i16::MAX]));
    }

    #[test]
    fn samples_survive_the_way_through_floats() {
        for v in [i16::MIN, -1, 0, 1, 12345, i16::MAX] {
            let mut out = Vec::new();
            Sample::I16.write(Sample::I16.read(&v.to_ne_bytes()), &mut out);
            assert_eq!(out, v.to_ne_bytes());
        }
        let bytes = [0x56, 0x34, 0x92];
        let mut out = Vec::new();
        Sample::I24.write(Sample::I24.read(&bytes), &mut out);
        assert_eq!(out, bytes);
        for v in [0u8, 127, 128, 255] {
            let mut out = Vec::new();
            Sample::U8.write(Sample::U8.read(&[v]), &mut out);
            assert_eq!(out, [v]);
        }
    }

    #[test]
    fn too_loud_is_cut_off() {
        let mut out = Vec::new();
        Sample::I16.write(3.0, &mut out);
        Sample::I16.write(-3.0, &mut out);
        assert_eq!(out, [i16::MAX.to_ne_bytes(), i16::MIN.to_ne_bytes()].concat());
    }

    #[test]
    fn channels_are_counted_by_their_mask() {
        for n in 1..=8 {
            assert_eq!(two_channels(places_for(n)).len(), n);
        }
        assert_eq!(two_channels(place::RIGHT), [[1.0, 1.0]]);
    }
}
