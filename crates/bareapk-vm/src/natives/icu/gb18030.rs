//! The codes of GB18030 that its table leaves out. They have four bytes and follow the order of the characters.

/// The first and last character of a range, and the code of the first one.
const RANGES: [(u32, u32, [u8; 4]); 14] = [
    (0x1_0000, 0x10_ffff, [0x90, 0x30, 0x81, 0x30]),
    (0x9fa6, 0xd7ff, [0x82, 0x35, 0x8f, 0x33]),
    (0x0452, 0x1e3e, [0x81, 0x30, 0xd3, 0x30]),
    (0x1e40, 0x200f, [0x81, 0x35, 0xf4, 0x38]),
    (0xe865, 0xf92b, [0x83, 0x36, 0xd0, 0x30]),
    (0x2643, 0x2e80, [0x81, 0x37, 0xa8, 0x39]),
    (0xfa2a, 0xfe2f, [0x84, 0x30, 0x9c, 0x38]),
    (0x3ce1, 0x4055, [0x82, 0x31, 0xd4, 0x38]),
    (0x361b, 0x3917, [0x82, 0x30, 0xa6, 0x33]),
    (0x49b8, 0x4c76, [0x82, 0x34, 0xa1, 0x31]),
    (0x4160, 0x4336, [0x82, 0x32, 0xc9, 0x37]),
    (0x478e, 0x4946, [0x82, 0x33, 0xe8, 0x38]),
    (0x44d7, 0x464b, [0x82, 0x33, 0xa3, 0x39]),
    (0xffe6, 0xffff, [0x84, 0x31, 0xa2, 0x34]),
];

/// The place of a code in the order of all codes with four bytes. None if a byte cannot be in such a code.
fn place([a, b, c, d]: [u8; 4]) -> Option<u32> {
    let is_code = (0x81..=0xfe).contains(&a)
        && b.is_ascii_digit()
        && (0x81..=0xfe).contains(&c)
        && d.is_ascii_digit();
    let digits = [(a, 0x81, 1), (b, 0x30, 10), (c, 0x81, 126), (d, 0x30, 10)];
    is_code.then(|| digits.iter().fold(0, |sum, (byte, first, count)| sum * count + u32::from(byte - first)))
}

pub(super) fn decode(code: [u8; 4]) -> Option<char> {
    let place = place(code)?;
    RANGES.iter().find_map(|(first, last, code)| {
        let c = first + place.checked_sub(self::place(*code)?)?;
        char::from_u32(c).filter(|_| c <= *last)
    })
}

pub(super) fn encode(c: char) -> Option<[u8; 4]> {
    let c = u32::from(c);
    let (first, _, code) = RANGES.iter().find(|(first, last, _)| (*first..=*last).contains(&c))?;
    let at = place(*code)? + c - first;
    let digit = |size: u32, count: u32, first: u8| first + (at / size % count) as u8;
    Some([digit(12_600, 126, 0x81), digit(1260, 10, 0x30), digit(10, 126, 0x81), digit(1, 10, 0x30)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_come_back() {
        assert_eq!(encode('\u{1f600}'), Some([0x94, 0x39, 0xfc, 0x36]));
        assert_eq!(encode('\u{ffff}'), Some([0x84, 0x31, 0xa4, 0x39]));
        assert_eq!(encode('\u{10ffff}'), Some([0xe3, 0x32, 0x9a, 0x35]));
        assert_eq!(encode('a'), None);
        for (first, last, code) in RANGES {
            assert_eq!(encode(char::from_u32(first).unwrap()), Some(code));
            for c in (first..=last).step_by(97).chain([last]) {
                let c = char::from_u32(c).unwrap();
                assert_eq!(decode(encode(c).unwrap()), Some(c));
            }
        }
        assert_eq!(decode([0xe3, 0x32, 0x9a, 0x36]), None);
        assert_eq!(decode([0x81, 0x30, 0x81, 0x20]), None);
    }
}
