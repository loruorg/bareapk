//! Modified UTF-8: UTF-16 units one by one, and U+0000 as two bytes.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;

/// A string of a DEX file, still encoded.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DexStr<'a> {
    bytes: &'a [u8],
    utf16_len: u32,
}

impl<'a> DexStr<'a> {
    pub(crate) fn new(bytes: &'a [u8], utf16_len: u32) -> Self {
        DexStr { bytes, utf16_len }
    }

    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// The number of UTF-16 units that the file claims. Damaged files may lie.
    pub fn utf16_len(&self) -> usize {
        self.utf16_len as usize
    }

    pub fn is_ascii(&self) -> bool {
        self.bytes.is_ascii()
    }

    pub fn units(&self) -> Units<'a> {
        Units(self.bytes)
    }

    /// The text, with the replacement character for lone surrogates.
    pub fn to_str(&self) -> Cow<'a, str> {
        match std::str::from_utf8(self.bytes) {
            Ok(s) if !self.bytes.contains(&0xc0) => Cow::Borrowed(s),
            _ => Cow::Owned(char::decode_utf16(self.units()).map(|c| c.unwrap_or('\u{fffd}')).collect()),
        }
    }
}

impl PartialEq<str> for DexStr<'_> {
    fn eq(&self, other: &str) -> bool {
        self.bytes == other.as_bytes() || (!other.is_ascii() && self.units().eq(other.encode_utf16()))
    }
}

impl PartialEq<&str> for DexStr<'_> {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl fmt::Display for DexStr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_str())
    }
}

impl fmt::Debug for DexStr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_str(), f)
    }
}

/// The UTF-16 units of modified UTF-8. Damaged sequences give U+FFFD.
#[derive(Clone, Debug)]
pub struct Units<'a>(&'a [u8]);

impl<'a> Units<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Units(bytes)
    }
}

impl Iterator for Units<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        let (unit, used) = match *self.0 {
            [] => return None,
            [a, ..] if a < 0x80 => (u16::from(a), 1),
            [a, b, ..] if a & 0xe0 == 0xc0 && b & 0xc0 == 0x80 => {
                (u16::from(a & 0x1f) << 6 | u16::from(b & 0x3f), 2)
            }
            [a, b, c, ..] if a & 0xf0 == 0xe0 && b & 0xc0 == 0x80 && c & 0xc0 == 0x80 => {
                (u16::from(a & 0xf) << 12 | u16::from(b & 0x3f) << 6 | u16::from(c & 0x3f), 3)
            }
            _ => (0xfffd, 1),
        };
        self.0 = &self.0[used..];
        Some(unit)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.0.len().div_ceil(3), Some(self.0.len()))
    }
}

/// The order of the string table: by UTF-16 units.
pub fn compare(a: &[u8], b: &[u8]) -> Ordering {
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    if a.get(same).is_none_or(|c| *c < 0x80) && b.get(same).is_none_or(|c| *c < 0x80) {
        return a.get(same).cmp(&b.get(same));
    }
    // Go back to the start of the unit that differs.
    let mut start = same;
    while start > 0 && a.get(start).or(b.get(start)).is_some_and(|c| c & 0xc0 == 0x80) {
        start -= 1;
    }
    Units(&a[start..]).cmp(Units(&b[start..]))
}

/// Encodes UTF-16 units as modified UTF-8.
pub fn encode(units: impl IntoIterator<Item = u16>) -> Vec<u8> {
    let mut out = Vec::new();
    for u in units {
        match u {
            1..=0x7f => out.push(u as u8),
            0 | 0x80..=0x7ff => out.extend([0xc0 | (u >> 6) as u8, 0x80 | (u & 0x3f) as u8]),
            _ => out.extend([0xe0 | (u >> 12) as u8, 0x80 | (u >> 6 & 0x3f) as u8, 0x80 | (u & 0x3f) as u8]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_of_units() {
        let units = [0u16, 0x41, 0x7ff, 0x800, 0xd83d, 0xde00, 0xffff];
        let bytes = encode(units);
        assert!(!bytes.contains(&0));
        assert_eq!(Units(&bytes).collect::<Vec<_>>(), units);
        assert_eq!(DexStr::new(&encode([0xd83d, 0xde00]), 2).to_str(), "\u{1f600}");
    }

    #[test]
    fn order_is_by_units() {
        let e = |s: &str| encode(s.encode_utf16());
        // U+FF61 sorts after a surrogate pair by units, but before it by code points.
        assert_eq!(compare(&e("\u{ff61}"), &e("\u{1f600}")), Ordering::Greater);
        assert_eq!(compare(&e("a\0"), &e("ab")), Ordering::Less);
        assert_eq!(compare(&e("ab"), &e("a")), Ordering::Greater);
        assert_eq!(compare(&e("\u{e9}a"), &e("\u{e8}z")), Ordering::Greater);
    }
}
