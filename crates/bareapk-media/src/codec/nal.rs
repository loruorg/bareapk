//! The outer form of H.264 and H.265 streams: units between start codes, and numbers of any count of bits.

/// Splits a stream with start codes into its units, without the codes.
pub fn start_codes(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = after_code(data).map_or(&data[data.len()..], |at| &data[at..]);
    std::iter::from_fn(move || {
        while !rest.is_empty() {
            let (unit, next) = match find_code(rest) {
                Some(at) => (&rest[..at], &rest[at + 3..]),
                None => (rest, &rest[rest.len()..]),
            };
            rest = next;
            // Zeros before the next code belong to it.
            let end = unit.iter().rposition(|b| *b != 0).map_or(0, |n| n + 1);
            if end > 0 {
                return Some(&unit[..end]);
            }
        }
        None
    })
}

fn find_code(data: &[u8]) -> Option<usize> {
    data.windows(3).position(|w| w == [0, 0, 1])
}

fn after_code(data: &[u8]) -> Option<usize> {
    find_code(data).map(|at| at + 3)
}

/// Changes units with their length in front, as files have them, into units with start codes. `None` when the lengths do not
/// fit the data.
pub fn to_start_codes(data: &[u8], length_size: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() + 16);
    let mut rest = data;
    while !rest.is_empty() {
        let (length, after) = rest.split_at_checked(length_size)?;
        let length = length.iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
        let (unit, next) = after.split_at_checked(length)?;
        out.extend([0, 0, 0, 1]);
        out.extend(unit);
        rest = next;
    }
    Some(out)
}

/// Takes out the bytes that keep start codes away from the data.
pub(super) fn unescape(unit: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(unit.len());
    let mut zeros = 0;
    for &b in unit {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Reads numbers from the highest bit of each byte on. Behind the end everything is zero.
pub struct BitReader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader { data, at: 0 }
    }

    pub fn bit(&mut self) -> bool {
        let byte = self.data.get(self.at / 8).copied().unwrap_or(0);
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        bit != 0
    }

    /// Up to 32 bits.
    pub fn bits(&mut self, count: u32) -> u32 {
        (0..count).fold(0, |n, _| n << 1 | u32::from(self.bit()))
    }

    pub fn skip(&mut self, count: usize) {
        self.at += count;
    }

    /// A number whose length is in the number of zeros before it.
    pub fn golomb(&mut self) -> u32 {
        let mut zeros = 0;
        while !self.bit() {
            zeros += 1;
            if zeros > 32 || self.is_over() {
                return 0;
            }
        }
        if zeros == 32 { u32::MAX } else { (1u32 << zeros) - 1 + self.bits(zeros) }
    }

    pub fn signed_golomb(&mut self) -> i32 {
        let n = self.golomb();
        let half = (n / 2 + n % 2) as i32;
        if n % 2 == 1 { half } else { -half }
    }

    pub fn is_over(&self) -> bool {
        self.at >= self.data.len() * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_are_split_at_their_codes() {
        let data = [9, 0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 0, 0, 0, 1, 0x65, 0, 3, 0];
        let units: Vec<&[u8]> = start_codes(&data).collect();
        assert_eq!(units, [&[0x67, 1, 2][..], &[0x68], &[0x65, 0, 3]]);
        assert_eq!(start_codes(&[1, 2, 3]).count(), 0);
    }

    #[test]
    fn lengths_become_codes() {
        let data = [0, 0, 0, 2, 7, 8, 0, 0, 0, 1, 9];
        assert_eq!(to_start_codes(&data, 4).unwrap(), [0, 0, 0, 1, 7, 8, 0, 0, 0, 1, 9]);
        assert_eq!(to_start_codes(&data[..5], 4), None);
    }

    #[test]
    fn numbers_come_from_bits() {
        // 1 | 010 | 011 | 00100 | 0001 000
        let mut r = BitReader::new(&[0b1010_0110, 0b0100_0001, 0b0000_0000]);
        assert_eq!([r.golomb(), r.golomb(), r.golomb(), r.golomb()], [0, 1, 2, 3]);
        assert_eq!(r.golomb(), 7);
        assert_eq!(BitReader::new(&[0; 8]).golomb(), 0);
        let mut r = BitReader::new(&[0b0100_1100, 0b1000_0101]);
        assert_eq!(
            [r.signed_golomb(), r.signed_golomb(), r.signed_golomb(), r.signed_golomb()],
            [1, -1, 2, -2]
        );
    }
}
