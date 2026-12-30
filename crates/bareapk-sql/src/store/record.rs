//! Records: the values of a row or of an index entry as bytes.

use std::cmp::Ordering;

use super::{put_varint, varint, varint_len};
use crate::error::{Error, Result};
use crate::value::{Collation, Value, compare_int_real};

/// How the file keeps text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Encoding {
    #[default]
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    pub fn of_header(n: u32) -> Encoding {
        match n {
            2 => Encoding::Utf16Le,
            3 => Encoding::Utf16Be,
            _ => Encoding::Utf8,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf16Le => "UTF-16le",
            Encoding::Utf16Be => "UTF-16be",
        }
    }

    pub fn to_file(self, text: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(text);
        match self {
            Encoding::Utf8 => text.into_owned().into_bytes(),
            Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }

    pub fn of_file(self, bytes: &[u8]) -> Vec<u8> {
        let units = bytes.as_chunks::<2>().0.iter();
        let units = units
            .map(|b| if self == Encoding::Utf16Le { u16::from_le_bytes(*b) } else { u16::from_be_bytes(*b) });
        char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect::<String>().into_bytes()
    }
}

/// How one part of a key is compared.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeyPart {
    pub collation: Collation,
    pub descending: bool,
}

/// How the entries of an index are compared.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeyOrder {
    pub parts: Vec<KeyPart>,
    pub encoding: Encoding,
}

fn int_type(i: i64) -> (u64, usize) {
    match i {
        0 => (8, 0),
        1 => (9, 0),
        -0x80..=0x7f => (1, 1),
        -0x8000..=0x7fff => (2, 2),
        -0x80_0000..=0x7f_ffff => (3, 3),
        -0x8000_0000..=0x7fff_ffff => (4, 4),
        -0x8000_0000_0000..=0x7fff_ffff_ffff => (5, 6),
        _ => (6, 8),
    }
}

/// Writes values as a record.
pub(crate) fn encode<'a>(
    values: impl Iterator<Item = &'a Value> + Clone,
    encoding: Encoding,
    out: &mut Vec<u8>,
) {
    if encoding != Encoding::Utf8 && values.clone().any(|v| matches!(v, Value::Text(_))) {
        // The type stays, and the bytes are those of the file.
        let own: Vec<Value> = values
            .map(|v| match v {
                Value::Text(t) => Value::Text(encoding.to_file(t.bytes()).into()),
                other => other.clone(),
            })
            .collect();
        return encode(own.iter(), Encoding::Utf8, out);
    }
    out.clear();
    // Most headers are shorter than 128 bytes, and then their length needs one byte.
    out.push(0);
    for value in values.clone() {
        let kind = match value {
            Value::Null => 0,
            Value::Int(i) => int_type(*i).0,
            Value::Real(_) => 7,
            Value::Text(t) => t.len() as u64 * 2 + 13,
            Value::Blob(b) => b.len() as u64 * 2 + 12,
        };
        put_varint(out, kind);
    }
    let kinds = out.len() - 1;
    if kinds + 1 < 128 {
        out[0] = kinds as u8 + 1;
    } else {
        let mut len = kinds + 2;
        if varint_len(len as u64) > 2 {
            len = kinds + varint_len(len as u64);
        }
        let mut start = Vec::with_capacity(4);
        put_varint(&mut start, len as u64);
        out.splice(..1, start);
    }
    for value in values {
        match value {
            Value::Null => {}
            Value::Int(i) => {
                let size = int_type(*i).1;
                out.extend_from_slice(&i.to_be_bytes()[8 - size..]);
            }
            Value::Real(r) => out.extend(r.to_bits().to_be_bytes()),
            Value::Text(t) | Value::Blob(t) => out.extend_from_slice(t.bytes()),
        }
    }
}

/// The size of the content for a type number.
#[inline]
fn size_of(kind: u64) -> usize {
    match kind {
        0 | 8..=11 => 0,
        1..=4 => kind as usize,
        5 => 6,
        6 | 7 => 8,
        n => usize::try_from((n - 12) / 2).unwrap_or(usize::MAX),
    }
}

#[inline]
fn int_of(bytes: &[u8]) -> i64 {
    let mut own = if bytes.first().is_some_and(|b| *b >= 0x80) { [0xff; 8] } else { [0; 8] };
    own[8 - bytes.len()..].copy_from_slice(bytes);
    i64::from_be_bytes(own)
}

/// One value in a record, still as bytes.
#[derive(Clone, Copy)]
pub(crate) struct Raw<'a> {
    kind: u64,
    bytes: &'a [u8],
}

impl<'a> Raw<'a> {
    #[inline]
    pub fn value(self, encoding: Encoding) -> Value {
        match self.kind {
            0 | 10 | 11 => Value::Null,
            1..=6 => Value::Int(int_of(self.bytes)),
            7 => Value::from(f64::from_bits(int_of(self.bytes) as u64)),
            8 => Value::Int(0),
            9 => Value::Int(1),
            n if n % 2 == 0 => Value::blob(self.bytes),
            _ if encoding == Encoding::Utf8 => Value::text(self.bytes),
            _ => Value::Text(encoding.of_file(self.bytes).into()),
        }
    }

    fn compare(self, other: &Value, part: &KeyPart, encoding: Encoding) -> Ordering {
        match (self.kind, other) {
            (1..=6 | 8 | 9, Value::Int(b)) => self.int().cmp(b),
            (1..=6 | 8 | 9, Value::Real(b)) => compare_int_real(self.int(), *b),
            (7, Value::Real(b)) => {
                f64::from_bits(int_of(self.bytes) as u64).partial_cmp(b).unwrap_or(Ordering::Equal)
            }
            (n, Value::Text(b)) if n >= 13 && n % 2 == 1 && encoding == Encoding::Utf8 => {
                part.collation.compare(self.bytes, b.bytes())
            }
            (n, Value::Text(b)) if n >= 13 && n % 2 == 1 && part.collation.is_binary() => {
                self.bytes.cmp(&encoding.to_file(b.bytes()))
            }
            _ => self.value(encoding).compare(other, &part.collation),
        }
    }

    fn int(self) -> i64 {
        match self.kind {
            8 => 0,
            9 => 1,
            _ => int_of(self.bytes),
        }
    }
}

/// Goes through the values of a record.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    head: usize,
    head_end: usize,
    body: usize,
}

impl<'a> Reader<'a> {
    #[inline]
    pub fn new(data: &'a [u8]) -> Result<Reader<'a>> {
        let (len, size) = varint(data);
        if size == 0 || len > data.len() as u64 {
            return Err(Error::corrupt());
        }
        Ok(Reader { data, head: size, head_end: len as usize, body: len as usize })
    }

    /// The next value, or None at the end.
    #[inline]
    pub fn next(&mut self) -> Result<Option<Raw<'a>>> {
        if self.head >= self.head_end {
            return Ok(None);
        }
        let (kind, size) = varint(&self.data[self.head..]);
        let len = size_of(kind);
        let bytes = self.body.checked_add(len).and_then(|end| self.data.get(self.body..end));
        let (Some(bytes), true) = (bytes, size > 0) else { return Err(Error::corrupt()) };
        self.head += size;
        self.body += len;
        Ok(Some(Raw { kind, bytes }))
    }

    /// Goes over a value without a look at its content.
    #[inline]
    pub fn skip(&mut self) -> Result<bool> {
        if self.head >= self.head_end {
            return Ok(false);
        }
        let (kind, size) = varint(&self.data[self.head..]);
        if size == 0 {
            return Err(Error::corrupt());
        }
        self.head += size;
        self.body = self.body.saturating_add(size_of(kind));
        Ok(true)
    }
}

/// All values of a record.
pub(crate) fn decode(data: &[u8], encoding: Encoding) -> Result<Vec<Value>> {
    let mut reader = Reader::new(data)?;
    let mut out = Vec::new();
    while let Some(raw) = reader.next()? {
        out.push(raw.value(encoding));
    }
    Ok(out)
}

/// How many bytes from the start of a record hold all of its first `columns` values. None if `data` ends before.
pub(crate) fn needed(data: &[u8], columns: usize) -> Option<usize> {
    let (len, size) = varint(data);
    let (len, mut at) = (usize::try_from(len).ok()?, size);
    if size == 0 || len > data.len() {
        return None;
    }
    let mut body = len;
    for _ in 0..columns {
        if at >= len {
            break;
        }
        let (kind, size) = varint(&data[at..]);
        at += size.max(1);
        body = body.saturating_add(size_of(kind));
    }
    Some(body)
}

/// Compares an entry with a key. Parts that only one of them has do not count.
pub(crate) fn compare(data: &[u8], key: &[Value], order: &KeyOrder) -> Result<Ordering> {
    static PLAIN: KeyPart = KeyPart { collation: Collation::Binary, descending: false };
    let mut reader = Reader::new(data)?;
    for (i, value) in key.iter().enumerate() {
        let Some(raw) = reader.next()? else { break };
        let part = order.parts.get(i).unwrap_or(&PLAIN);
        let result = raw.compare(value, part, order.encoding);
        if result != Ordering::Equal {
            return Ok(if part.descending { result.reverse() } else { result });
        }
    }
    Ok(Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_come_back() {
        let mut values = vec![Value::Null, Value::Real(1.5), "text".into(), Value::blob(b"\0\x01")];
        for i in [0, 1, -1, 127, -129, 40000, -8_388_609, 1 << 40, i64::MAX, i64::MIN] {
            values.push(Value::Int(i));
        }
        values.extend((0..200).map(Value::Int));
        for encoding in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be] {
            let mut out = Vec::new();
            encode(values.iter(), encoding, &mut out);
            assert_eq!(decode(&out, encoding).unwrap(), values);
            let order = KeyOrder { parts: Vec::new(), encoding };
            assert_eq!(compare(&out, &values, &order).unwrap(), Ordering::Equal);
        }
    }

    #[test]
    fn broken_records_are_errors() {
        for data in [&b""[..], b"\x05\x01", b"\x02\x06\x01", b"\x81"] {
            assert!(decode(data, Encoding::Utf8).is_err(), "{data:?}");
        }
    }
}
