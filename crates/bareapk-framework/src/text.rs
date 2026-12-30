//! Forms of text that Java and its native code exchange.

/// UTF-16 as Java's modified UTF-8: zero takes two bytes, and each surrogate takes three.
pub(crate) fn modified_utf8(units: impl Iterator<Item = u16>) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.size_hint().0);
    for unit in units {
        match unit {
            1..=0x7f => out.push(unit as u8),
            0 | 0x80..=0x7ff => out.extend([0xc0 | (unit >> 6) as u8, 0x80 | (unit & 0x3f) as u8]),
            _ => out.extend([
                0xe0 | (unit >> 12) as u8,
                0x80 | (unit >> 6 & 0x3f) as u8,
                0x80 | (unit & 0x3f) as u8,
            ]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::modified_utf8;

    #[test]
    fn special_characters() {
        let encode = |text: &str| modified_utf8(text.encode_utf16());
        assert_eq!(encode("a\0"), [b'a', 0xc0, 0x80]);
        assert_eq!(encode("é€"), "é€".as_bytes());
        assert_eq!(encode("\u{1f600}"), [0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]);
    }
}
