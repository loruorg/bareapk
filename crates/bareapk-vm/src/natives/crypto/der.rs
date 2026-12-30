//! ASN.1 in its distinguished encoding: a reader that never leaves its bytes, and a writer.

/// One element.
#[derive(Clone, Copy, Debug)]
pub(super) struct Element<'a> {
    /// The first byte: class, "contains elements" and number. Numbers above 30 are not used by any format here.
    pub tag: u8,
    pub body: &'a [u8],
    /// With tag and length.
    pub whole: &'a [u8],
}

pub(super) const INTEGER: u8 = 0x02;
pub(super) const BIT_STRING: u8 = 0x03;
pub(super) const OCTET_STRING: u8 = 0x04;
pub(super) const NULL: u8 = 0x05;
pub(super) const OID: u8 = 0x06;
pub(super) const UTC_TIME: u8 = 0x17;
pub(super) const GENERALIZED_TIME: u8 = 0x18;
pub(super) const SEQUENCE: u8 = 0x30;
pub(super) const SET: u8 = 0x31;

#[derive(Clone, Copy, Debug)]
pub(super) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }

    pub fn next(&mut self) -> Option<Element<'a>> {
        let data = self.0;
        let tag = *data.first()?;
        if tag & 0x1f == 0x1f {
            return None;
        }
        let first = *data.get(1)?;
        let (len, head) = if first < 0x80 {
            (usize::from(first), 2)
        } else {
            let n = usize::from(first & 0x7f);
            // The form without a length is not allowed here.
            if n == 0 || n > 4 {
                return None;
            }
            (data.get(2..2 + n)?.iter().fold(0usize, |l, b| l << 8 | usize::from(*b)), 2 + n)
        };
        let end = head.checked_add(len)?;
        let whole = data.get(..end)?;
        self.0 = &data[end..];
        Some(Element { tag, body: &whole[head..], whole })
    }

    /// The next element, if it has this tag.
    pub fn want(&mut self, tag: u8) -> Option<Element<'a>> {
        if self.peek() != Some(tag) {
            return None;
        }
        self.next()
    }

    /// The elements inside of the next sequence.
    pub fn sequence(&mut self) -> Option<Reader<'a>> {
        self.want(SEQUENCE).map(|e| Reader(e.body))
    }

    /// The bytes of a number without a sign byte.
    pub fn unsigned(&mut self) -> Option<&'a [u8]> {
        let b = self.want(INTEGER)?.body;
        Some(if b.len() > 1 && b[0] == 0 { &b[1..] } else { b })
    }
}

impl<'a> Iterator for Reader<'a> {
    type Item = Element<'a>;
    fn next(&mut self) -> Option<Element<'a>> {
        Reader::next(self)
    }
}

/// An element with a body made of parts.
pub(super) fn wrap(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![tag];
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let used = &bytes[bytes.iter().position(|b| *b != 0).unwrap_or(7)..];
        out.push(0x80 | used.len() as u8);
        out.extend_from_slice(used);
    }
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

/// A number that is not negative, from its big-endian bytes.
pub(super) fn integer(bytes: &[u8]) -> Vec<u8> {
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    let bytes = &bytes[start..];
    if bytes.first().is_none_or(|b| b & 0x80 != 0) {
        wrap(INTEGER, &[&[0], bytes])
    } else {
        wrap(INTEGER, &[bytes])
    }
}

/// `1.2.840.113549` from the bytes of an object identifier.
pub(super) fn oid_text(bytes: &[u8]) -> Option<String> {
    let mut parts: Vec<u64> = Vec::new();
    let mut value = 0u64;
    for b in bytes {
        value = value.checked_mul(128)? | u64::from(b & 0x7f);
        if b & 0x80 == 0 {
            if parts.is_empty() {
                let first = (value / 40).min(2);
                parts.push(first);
                value -= first * 40;
            }
            parts.push(value);
            value = 0;
        }
    }
    if bytes.last().is_none_or(|b| b & 0x80 != 0) {
        return None;
    }
    Some(parts.iter().map(u64::to_string).collect::<Vec<_>>().join("."))
}

pub(super) fn oid_bytes(text: &str) -> Option<Vec<u8>> {
    let mut parts = text.split('.').map(|p| p.parse::<u64>().ok());
    let (first, second) = (parts.next()??, parts.next()??);
    if first > 2 || first < 2 && second >= 40 {
        return None;
    }
    let mut out = Vec::new();
    let mut put = |v: u64| {
        let bits = (64 - v.leading_zeros()).max(1);
        for i in (0..bits.div_ceil(7)).rev() {
            out.push((v >> (i * 7)) as u8 & 0x7f | if i > 0 { 0x80 } else { 0 });
        }
    };
    put(first * 40 + second);
    for p in parts {
        put(p?);
    }
    Some(out)
}

/// Seconds since 1970 of a time in a certificate.
pub(super) fn time(e: &Element<'_>) -> Option<i64> {
    let text = std::str::from_utf8(e.body).ok()?.strip_suffix('Z')?;
    let (year, rest) = match e.tag {
        UTC_TIME => {
            let y: i64 = text.get(..2)?.parse().ok()?;
            (if y < 50 { 2000 + y } else { 1900 + y }, text.get(2..)?)
        }
        GENERALIZED_TIME => (text.get(..4)?.parse().ok()?, text.get(4..)?),
        _ => return None,
    };
    let two = |i: usize| rest.get(i * 2..i * 2 + 2).map_or(Some(0), |t| t.parse::<i64>().ok());
    let (month, day) = (two(0)?, two(1)?);
    Some(days(year, month, day) * 86_400 + two(2)? * 3600 + two(3)? * 60 + two(4)?)
}

/// Days from 1970 to a date.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let of_era = y - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Year, month and day of a number of days from 1970.
pub(super) fn date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_times() {
        let rsa = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
        assert_eq!(oid_text(&rsa).unwrap(), "1.2.840.113549.1.1.1");
        assert_eq!(oid_bytes("1.2.840.113549.1.1.1").unwrap(), rsa);
        assert_eq!(oid_bytes("2.999.3").and_then(|b| oid_text(&b)).unwrap(), "2.999.3");
        let at = |tag, body: &[u8]| time(&Element { tag, body, whole: body });
        assert_eq!(at(UTC_TIME, b"700101000000Z"), Some(0));
        assert_eq!(at(GENERALIZED_TIME, b"20240229120000Z"), Some(1_709_208_000));
        assert_eq!(date(19_782), (2024, 2, 29));
        assert_eq!(date(-1), (1969, 12, 31));
    }

    #[test]
    fn lengths_never_leave_the_data() {
        for data in
            [&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff, 0][..], &[0x30, 5, 1], &[0x30], &[0x1f, 1, 0], &[2, 0x80]]
        {
            assert!(Reader(data).next().is_none());
        }
        let long = wrap(OCTET_STRING, &[&[7; 300]]);
        assert_eq!(&long[..4], [4, 0x82, 1, 44]);
        assert_eq!(Reader(&long).next().unwrap().body.len(), 300);
        assert_eq!(integer(&[0, 0, 0x80]), [2, 2, 0, 0x80]);
        assert_eq!(integer(&[]), [2, 1, 0]);
    }
}
