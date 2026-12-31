//! String pools: the texts of a table or an XML file, with their styles.

use bytes::Bytes;

use super::chunk::Chunk;
use crate::{Error, Result, le};

const WHAT: &str = "string pool";
const FLAG_SORTED: u32 = 1;
const FLAG_UTF8: u32 = 1 << 8;
const NONE: u32 = u32::MAX;

/// A part of a text with a style, such as `<b>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// The tag with its attributes, for example `font;color=#ff0000`.
    pub tag: String,
    /// The index of the tag in the pool.
    pub tag_index: u32,
    /// First and last UTF-16 unit.
    pub first: u32,
    pub last: u32,
}

#[derive(Clone, Debug, Default)]
pub struct StringPool {
    data: Bytes,
    count: u32,
    style_count: u32,
    flags: u32,
    strings: usize,
    styles: usize,
}

impl StringPool {
    pub(crate) fn read(data: &Bytes, chunk: &Chunk) -> Result<Self> {
        let bad = |detail: &str| Error::malformed(WHAT, detail);
        let data = data.slice(chunk.at..chunk.end());
        let field = |at| le::u32(&data, at).ok_or_else(|| bad("header is cut off"));
        let (count, style_count, flags) = (field(8)?, field(12)?, field(16)?);
        let (strings, styles) = (field(20)? as usize, field(24)? as usize);
        let offsets = (u64::from(count) + u64::from(style_count)) * 4 + chunk.header_len as u64;
        if offsets > data.len() as u64 || (count > 0 && strings > data.len()) {
            return Err(bad(&format!("{count} strings and {style_count} styles do not fit")));
        }
        let styles = if style_count > 0 { styles } else { data.len() };
        let mut pool = Self { data, count, style_count, flags, strings, styles };
        // Offsets start behind the header, wherever that ends.
        if chunk.header_len != 28 {
            pool.data = Self::with_plain_header(&pool.data, chunk.header_len);
            pool.strings = (pool.strings + 28).saturating_sub(chunk.header_len);
            pool.styles = (pool.styles + 28).saturating_sub(chunk.header_len);
        }
        Ok(pool)
    }

    fn with_plain_header(data: &Bytes, header_len: usize) -> Bytes {
        let head = data.get(..28.min(header_len)).unwrap_or_default();
        let mut out = head.to_vec();
        out.resize(28, 0);
        out.extend_from_slice(data.get(header_len..).unwrap_or_default());
        out.into()
    }

    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// How many texts have styles. They are the first ones of the pool.
    pub fn style_count(&self) -> u32 {
        self.style_count
    }

    pub fn is_utf8(&self) -> bool {
        self.flags & FLAG_UTF8 != 0
    }

    /// The encoded bytes of a text, and whether they are UTF-8.
    fn raw(&self, index: u32) -> Option<&[u8]> {
        if index >= self.count {
            return None;
        }
        let at = self.strings + le::u32(&self.data, 28 + index as usize * 4)? as usize;
        let area = self.data.get(at..self.styles.max(self.strings).min(self.data.len()))?;
        if self.is_utf8() {
            let (_, rest) = short_len(area)?;
            let (len, text) = short_len(rest)?;
            // The length has 15 bits, so a longer text goes on up to its final zero.
            if text.get(len) == Some(&0) {
                return Some(&text[..len]);
            }
            let end = text.iter().position(|b| *b == 0)?;
            (end & 0x7fff == len).then(|| &text[..end])
        } else {
            let first = usize::from(le::u16(area, 0)?);
            let (len, start): (usize, usize) = if first & 0x8000 != 0 {
                ((first & 0x7fff) << 16 | usize::from(le::u16(area, 2)?), 4)
            } else {
                (first, 2)
            };
            area.get(start..start.checked_add(len.checked_mul(2)?)?)
        }
    }

    /// A text of the pool. `None` when there is none with this index or when it is damaged.
    pub fn get(&self, index: u32) -> Option<String> {
        let raw = self.raw(index)?;
        if !self.is_utf8() {
            let units = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c));
            return Some(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect());
        }
        Some(match std::str::from_utf8(raw) {
            Ok(text) => text.to_owned(),
            Err(_) => decode_modified(raw),
        })
    }

    /// A text in the form that this pool has, for [`is`](Self::is): its length, its bytes and a zero.
    pub(super) fn encode(&self, text: &str) -> Vec<u8> {
        if self.is_utf8() {
            let bytes = encode_modified(text);
            // The length has 15 bits. A longer text has only the low ones of its length.
            let len = bytes.len() & 0x7fff;
            let long = (len > 0x7f).then_some(0x80 | (len >> 8) as u8);
            return long.into_iter().chain([len as u8]).chain(bytes).chain([0]).collect();
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        let len = units.len();
        let long = (len > 0x7fff).then_some(0x8000 | (len >> 16) as u16);
        long.into_iter().chain([len as u16]).chain(units).chain([0]).flat_map(u16::to_le_bytes).collect()
    }

    /// If the pool has this encoded text at a place. A search for a name asks this for thousands of places.
    pub(super) fn is(&self, index: u32, encoded: &[u8]) -> bool {
        if index >= self.count {
            return false;
        }
        let Some(offset) = le::u32(&self.data, 28 + index as usize * 4) else { return false };
        let mut at = self.strings + offset as usize;
        if self.is_utf8() {
            // The number of UTF-16 units comes first, in one byte or two.
            let Some(first) = self.data.get(at) else { return false };
            at += 1 + usize::from(first >> 7);
        }
        self.data.get(at..).is_some_and(|rest| rest.starts_with(encoded))
    }

    /// The index of a text.
    pub fn find(&self, text: &str) -> Option<u32> {
        if self.flags & FLAG_SORTED != 0 && !self.is_utf8() {
            let units = |raw: &[u8]| -> Vec<u16> {
                raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect()
            };
            let key: Vec<u16> = text.encode_utf16().collect();
            let (mut low, mut high) = (0, self.count);
            while low < high {
                let middle = low + (high - low) / 2;
                match units(self.raw(middle)?).cmp(&key) {
                    std::cmp::Ordering::Equal => return Some(middle),
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            }
            return None;
        }
        let wanted = self.encode(text);
        (0..self.count).find(|n| self.is(*n, &wanted))
    }

    /// The styles of a text, in the order of the pool.
    pub fn spans(&self, index: u32) -> Vec<Span> {
        self.span_indexes(index)
            .into_iter()
            .filter_map(|(tag_index, first, last)| {
                Some(Span { tag: self.get(tag_index)?, tag_index, first, last })
            })
            .collect()
    }

    /// Tag, first and last unit of each style of a text.
    pub fn span_indexes(&self, index: u32) -> Vec<(u32, u32, u32)> {
        let mut out = Vec::new();
        if index >= self.style_count {
            return out;
        }
        let offset = 28 + (self.count as usize + index as usize) * 4;
        let Some(mut at) = le::u32(&self.data, offset).map(|o| self.styles + o as usize) else { return out };
        while let Some(tag) = le::u32(&self.data, at).filter(|tag| *tag != NONE) {
            let (Some(first), Some(last)) = (le::u32(&self.data, at + 4), le::u32(&self.data, at + 8)) else {
                break;
            };
            out.push((tag, first, last));
            at += 12;
        }
        out
    }
}

/// A length in one or two bytes.
fn short_len(data: &[u8]) -> Option<(usize, &[u8])> {
    let first = usize::from(*data.first()?);
    if first & 0x80 == 0 {
        return Some((first, &data[1..]));
    }
    Some(((first & 0x7f) << 8 | usize::from(*data.get(1)?), &data[2..]))
}

/// Decodes the form in which `aapt2` writes characters above U+FFFF: as two surrogates of three bytes each.
fn decode_modified(raw: &[u8]) -> String {
    let mut units = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((&first, tail)) = rest.split_first() {
        let next = |n: usize| tail.get(n).filter(|b| **b & 0xc0 == 0x80).map(|b| u32::from(*b & 0x3f));
        let (value, len) = match first {
            0..=0x7f => (u32::from(first), 1),
            0xc0..=0xdf if next(0).is_some() => {
                (u32::from(first & 0x1f) << 6 | next(0).unwrap_or_default(), 2)
            }
            0xe0..=0xef if next(0).is_some() && next(1).is_some() => (
                u32::from(first & 0x0f) << 12
                    | next(0).unwrap_or_default() << 6
                    | next(1).unwrap_or_default(),
                3,
            ),
            0xf0..=0xf7 if next(0).is_some() && next(1).is_some() && next(2).is_some() => (
                u32::from(first & 7) << 18
                    | next(0).unwrap_or_default() << 12
                    | next(1).unwrap_or_default() << 6
                    | next(2).unwrap_or_default(),
                4,
            ),
            _ => (0xfffd, 1),
        };
        match u16::try_from(value) {
            Ok(unit) => units.push(unit),
            Err(_) => {
                let c = char::from_u32(value).unwrap_or('\u{fffd}');
                units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
        rest = &rest[len..];
    }
    String::from_utf16_lossy(&units)
}

fn encode_modified(text: &str) -> Vec<u8> {
    if text.chars().all(|c| u32::from(c) < 0x1_0000) {
        return text.as_bytes().to_vec();
    }
    let mut out = Vec::with_capacity(text.len() + 8);
    for c in text.chars() {
        if u32::from(c) < 0x1_0000 {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.extend([
                    0xe0 | (*unit >> 12) as u8,
                    0x80 | (*unit >> 6 & 0x3f) as u8,
                    0x80 | (*unit & 0x3f) as u8,
                ]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_above_the_first_plane() {
        let text = "a\u{1f600}\u{e9}\u{20ac}";
        let packed = encode_modified(text);
        assert_eq!(packed.len(), 1 + 6 + 2 + 3);
        assert_eq!(decode_modified(&packed), text);
        assert_eq!(decode_modified(text.as_bytes()), text);
        assert_eq!(decode_modified(b"\xff\xe2a"), "\u{fffd}\u{fffd}a");
    }

    #[test]
    fn finds_texts_of_all_lengths() {
        let texts =
            ["", "a", "ab", "\u{e9}\u{20ac}", &"x".repeat(127), &"x".repeat(128), &"y".repeat(33_000)];
        for flags in [0, FLAG_UTF8] {
            let mut pool = StringPool { flags, count: texts.len() as u32, ..StringPool::default() };
            let (mut offsets, mut bytes) = (vec![0; 28], Vec::new());
            for text in texts {
                offsets.extend((bytes.len() as u32).to_le_bytes());
                if flags == FLAG_UTF8 {
                    let units = text.encode_utf16().count();
                    if units > 0x7f {
                        bytes.push(0x80 | (units >> 8 & 0x7f) as u8);
                    }
                    bytes.push(units as u8);
                }
                bytes.extend(pool.encode(text));
            }
            pool.strings = offsets.len();
            offsets.extend(bytes);
            (pool.styles, pool.data) = (offsets.len(), offsets.into());
            for (n, text) in texts.iter().enumerate() {
                assert_eq!(pool.find(text), Some(n as u32), "{} letters", text.len());
                assert_eq!(pool.get(n as u32).as_deref(), Some(*text));
            }
            assert_eq!(pool.find("abc"), None);
            assert!(!pool.is(texts.len() as u32, &pool.encode("")) && !pool.is(u32::MAX, &[]));
        }
    }
}
