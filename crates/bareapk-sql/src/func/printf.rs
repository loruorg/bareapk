//! `printf` and `format`.

use crate::number;
use crate::value::Value;

#[derive(Default)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alternate: bool,
    zero: bool,
    commas: bool,
    /// `!`: more digits for numbers, characters in place of bytes for texts.
    more: bool,
    width: usize,
    precision: Option<usize>,
}

/// No field is wider.
const MAX_WIDTH: usize = 100_000_000;

/// Writes values into a text with `%` signs.
pub(crate) fn format(text: &str, args: &[Value]) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 16);
    let (mut at, mut next) = (0, args.iter());
    while at < bytes.len() {
        let rest = &bytes[at..];
        let plain = rest.iter().position(|b| *b == b'%').unwrap_or(rest.len());
        out.extend_from_slice(&rest[..plain]);
        at += plain + 1;
        if at > bytes.len() {
            break;
        }
        let Some(kind) = spec(bytes, &mut at, &mut next) else {
            if at >= bytes.len() && bytes.last() == Some(&b'%') {
                out.push(b'%');
            }
            break;
        };
        let (spec, letter) = kind;
        if !one(&spec, letter, &mut next, &mut out) {
            break;
        }
    }
    out
}

fn spec<'v>(bytes: &[u8], at: &mut usize, next: &mut impl Iterator<Item = &'v Value>) -> Option<(Spec, u8)> {
    let mut spec = Spec::default();
    loop {
        match bytes.get(*at)? {
            b'-' => spec.left = true,
            b'+' => spec.plus = true,
            b' ' => spec.space = true,
            b'#' => spec.alternate = true,
            b'0' => spec.zero = true,
            b',' => spec.commas = true,
            b'!' => spec.more = true,
            _ => break,
        }
        *at += 1;
    }
    let mut number = |at: &mut usize, is_width: bool| -> Option<i64> {
        if bytes.get(*at) == Some(&b'*') {
            *at += 1;
            let value = next.next().map_or(0, Value::to_int);
            return Some(value);
        }
        let start = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at += 1;
        }
        let digits = std::str::from_utf8(&bytes[start..*at]).unwrap_or_default();
        if digits.is_empty() { (!is_width).then_some(0) } else { digits.parse().ok() }
    };
    if let Some(width) = number(at, true) {
        spec.left |= width < 0;
        spec.width = (width.unsigned_abs() as usize).min(MAX_WIDTH);
    }
    if bytes.get(*at) == Some(&b'.') {
        *at += 1;
        let precision = number(at, false).unwrap_or(0);
        spec.precision = Some((precision.unsigned_abs() as usize).min(MAX_WIDTH));
    }
    while bytes.get(*at) == Some(&b'l') {
        *at += 1;
    }
    let letter = *bytes.get(*at)?;
    *at += 1;
    Some((spec, letter))
}

fn one<'v>(spec: &Spec, letter: u8, next: &mut impl Iterator<Item = &'v Value>, out: &mut Vec<u8>) -> bool {
    let null = Value::Null;
    let mut value = || next.next().unwrap_or(&null).clone();
    let body = match letter {
        b'%' => b"%".to_vec(),
        b'n' => Vec::new(),
        b'd' | b'i' | b'u' => {
            let value = value().to_int();
            let digits = value.unsigned_abs().to_string();
            return pad_number(spec, value < 0, "", digits, spec.commas, out);
        }
        b'x' | b'X' | b'o' | b'p' => {
            let value = value().to_int() as u64;
            let (digits, prefix) = match letter {
                b'o' => (format!("{value:o}"), "0"),
                b'X' => (format!("{value:X}"), "0X"),
                _ => (format!("{value:x}"), "0x"),
            };
            let prefix = if spec.alternate && value != 0 { prefix } else { "" };
            let plain = Spec { plus: false, space: false, ..*spec };
            return pad_number(&plain, false, prefix, digits, spec.commas, out);
        }
        b'f' | b'e' | b'E' | b'g' | b'G' => {
            let value = value().to_real();
            return real(spec, letter, value, out);
        }
        b'c' => {
            let text = value().to_text();
            let c = text.text().chars().next().map(String::from).unwrap_or_default();
            c.repeat(spec.precision.unwrap_or(1).max(1)).into_bytes()
        }
        b's' | b'z' | b'q' | b'Q' | b'w' => {
            let value = value();
            if value.is_null() && letter == b'Q' {
                b"NULL".to_vec()
            } else {
                let text = if value.is_null() && letter != b's' && letter != b'z' {
                    "(NULL)".into()
                } else {
                    value.to_text()
                };
                let mut bytes = text.bytes().to_vec();
                if let Some(zero) = bytes.iter().position(|b| *b == 0) {
                    bytes.truncate(zero);
                }
                if let Some(most) = spec.precision {
                    let end = if spec.more {
                        String::from_utf8_lossy(&bytes)
                            .char_indices()
                            .nth(most)
                            .map_or(bytes.len(), |(i, _)| i)
                    } else {
                        most
                    };
                    bytes.truncate(end);
                }
                let quote = if letter == b'w' { b'"' } else { b'\'' };
                if matches!(letter, b'q' | b'Q' | b'w') {
                    bytes = bytes
                        .iter()
                        .flat_map(|b| std::iter::repeat_n(*b, 1 + usize::from(*b == quote)))
                        .collect();
                }
                if letter == b'Q' {
                    bytes.insert(0, b'\'');
                    bytes.push(b'\'');
                }
                bytes
            }
        }
        _ => return false,
    };
    let len = if spec.more { String::from_utf8_lossy(&body).chars().count() } else { body.len() };
    pad(spec, len, &body, out);
    true
}

fn pad(spec: &Spec, len: usize, body: &[u8], out: &mut Vec<u8>) {
    let blanks = std::iter::repeat_n(b' ', spec.width.saturating_sub(len));
    if spec.left {
        out.extend_from_slice(body);
        out.extend(blanks);
    } else {
        out.extend(blanks);
        out.extend_from_slice(body);
    }
}

fn with_commas(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() * 4 / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Writes a number with its sign and zeros before it.
fn pad_number(
    spec: &Spec,
    negative: bool,
    prefix: &str,
    digits: String,
    commas: bool,
    out: &mut Vec<u8>,
) -> bool {
    let sign = if negative {
        "-"
    } else if spec.plus {
        "+"
    } else if spec.space {
        " "
    } else {
        ""
    };
    let whole = digits.find(['.', 'e', 'E']).unwrap_or(digits.len());
    let mut least = spec.precision.filter(|_| whole == digits.len()).unwrap_or(0);
    if spec.zero && !spec.left {
        least = least.max(spec.width.saturating_sub(sign.len() + prefix.len() + digits.len() - whole));
    }
    let mut body = String::from(sign);
    body += prefix;
    let zeros = "0".repeat(least.saturating_sub(whole));
    let number = format!("{zeros}{}", &digits[..whole]);
    body += &if commas { with_commas(&number) } else { number };
    body += &digits[whole..];
    pad(spec, body.len(), body.as_bytes(), out);
    true
}

fn real(spec: &Spec, letter: u8, value: f64, out: &mut Vec<u8>) -> bool {
    if value.is_nan() || value.is_infinite() {
        let text = if value.is_nan() {
            "NaN"
        } else if spec.zero && value > 0.0 {
            "9.0e+999"
        } else {
            "Inf"
        };
        if spec.zero && value.is_infinite() {
            let sign = if value < 0.0 { "-9.0e+999" } else { "9.0e+999" };
            pad(spec, sign.len(), sign.as_bytes(), out);
            return true;
        }
        let sign = if value < 0.0 {
            "-"
        } else if spec.plus && !value.is_nan() {
            "+"
        } else {
            ""
        };
        let body = format!("{sign}{text}");
        pad(spec, body.len(), body.as_bytes(), out);
        return true;
    }
    let digits = number::fixed_or_exponent(
        value.abs(),
        letter,
        spec.precision.unwrap_or(6),
        spec.more,
        spec.alternate,
    );
    // The precision was for the digits after the point.
    let plain = Spec { precision: None, ..*spec };
    let is_negative = value < 0.0 && digits.bytes().any(|b| (b'1'..=b'9').contains(&b));
    pad_number(&plain, is_negative, "", digits, spec.commas, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_get_a_form() {
        let f = |t: &str, a: &[Value]| String::from_utf8(format(t, a)).unwrap();
        assert_eq!(
            f("%05d|%-5d|%+d|%,d", &[7.into(), 7.into(), 7.into(), 1_234_567.into()]),
            "00007|7    |+7|1,234,567"
        );
        assert_eq!(
            f("%.2f %e %g", &[1.005.into(), 12345.678.into(), 0.0001.into()]),
            "1.00 1.234568e+04 0.0001"
        );
        assert_eq!(
            f("%s %q %Q %w", &["a".into(), "it's".into(), "it's".into(), "a\"b".into()]),
            "a it''s 'it''s' a\"\"b"
        );
        assert_eq!(f("%x %X %#o %c%%", &[255.into(), 255.into(), 8.into(), "xyz".into()]), "ff FF 010 x%");
        assert_eq!(f("%*d|%.3s", &[4.into(), 5.into(), "abcdef".into()]), "   5|abc");
    }
}
