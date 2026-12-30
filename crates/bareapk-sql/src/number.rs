//! Numbers as text and back, with the rules of SQLite.

use crate::value::{Str, Value};

pub(crate) fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// A number with a fraction that is a whole number and fits exactly.
pub(crate) fn whole(r: f64) -> Option<i64> {
    // Beyond 2^51 the neighbours of a number are too far away to say that it was meant as a whole one.
    let i = real_to_int(r);
    (i as f64 == r && i > -2_251_799_813_685_248 && i < 2_251_799_813_685_248).then_some(i)
}

/// Cuts off the fraction. Numbers that are too large become the largest one.
pub(crate) fn real_to_int(r: f64) -> i64 {
    r as i64
}

pub(crate) fn int_text(i: i64) -> Str {
    let mut own = [0u8; 20];
    let mut at = own.len();
    let mut rest = i.unsigned_abs();
    loop {
        at -= 1;
        own[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if i < 0 {
        at -= 1;
        own[at] = b'-';
    }
    Str::new(&own[at..])
}

/// `%!.15g`: 15 digits, always with a point.
pub(crate) fn real_text(r: f64) -> String {
    general(r, 15, true)
}

/// A number as C writes it with `%g`: 6 digits, and no zeros at the end.
pub fn short_text(r: f64) -> String {
    match r {
        _ if r.is_nan() => "nan".to_owned(),
        _ if r.is_infinite() => if r > 0.0 { "inf" } else { "-inf" }.to_owned(),
        _ => general(r, 6, false),
    }
}

/// `%.{digits}g`. With `point` there is always a digit after a point.
pub(crate) fn general(r: f64, digits: usize, point: bool) -> String {
    if r.is_infinite() {
        return if r > 0.0 { "Inf" } else { "-Inf" }.into();
    }
    if r == 0.0 {
        return if point { "0.0" } else { "0" }.into();
    }
    let digits = digits.max(1);
    let text = format!("{:.*e}", digits - 1, r);
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let mut all: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    while all.len() > 1 && all.ends_with('0') {
        all.pop();
    }
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if exponent < -4 || exponent >= digits as i32 {
        out.push_str(&all[..1]);
        if all.len() > 1 {
            out.push('.');
            out.push_str(&all[1..]);
        } else if point {
            out.push_str(".0");
        }
        out.push_str(&format!("e{}{:02}", if exponent < 0 { '-' } else { '+' }, exponent.abs()));
    } else if exponent < 0 {
        out.push_str("0.");
        (1..-exponent).for_each(|_| out.push('0'));
        out.push_str(&all);
    } else {
        let whole = exponent as usize + 1;
        while all.len() < whole {
            all.push('0');
        }
        out.push_str(&all[..whole]);
        if all.len() > whole {
            out.push('.');
            out.push_str(&all[whole..]);
        } else if point {
            out.push_str(".0");
        }
    }
    out
}

/// The first digits of a positive number, and the exponent of the first one. A half is rounded up. With `count` below 1
/// all that can be left is the 1 to which the number is rounded.
fn decimal(r: f64, count: i64) -> (String, i32) {
    let text = format!("{r:.18e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let mut digits = mantissa.replace('.', "").into_bytes();
    let exponent = exponent.parse().unwrap_or(0);
    if count >= digits.len() as i64 {
        return (String::from_utf8_lossy(&digits).into_owned(), exponent);
    }
    let place = usize::try_from(count).ok();
    let rounds_up = place.is_some_and(|p| digits[p] >= b'5');
    digits.truncate(place.unwrap_or(0));
    if !rounds_up {
        return (String::from_utf8_lossy(&digits).into_owned(), exponent);
    }
    match digits.iter().rposition(|d| *d != b'9') {
        Some(i) => {
            digits[i] += 1;
            digits[i + 1..].fill(b'0');
            (String::from_utf8_lossy(&digits).into_owned(), exponent)
        }
        // All of them were 9, or there are none.
        None => (format!("1{}", "0".repeat(digits.len())), exponent + 1),
    }
}

/// `%f`, `%e` and `%g` for a number that is not negative. `more` is the sign `!`, and `keep` is `#`.
pub(crate) fn fixed_or_exponent(r: f64, letter: u8, precision: usize, more: bool, keep: bool) -> String {
    // More digits than these say nothing, so zeros stand for them.
    let most = if more { 19 } else { 16 };
    let is_general = matches!(letter, b'g' | b'G');
    let (mut precision, mut is_exponent) = (precision, matches!(letter, b'e' | b'E'));
    if is_general {
        precision = precision.max(1);
        let exponent = if r == 0.0 { 0 } else { decimal(r, most.min(precision as i64)).1 };
        is_exponent = exponent < -4 || exponent >= precision as i32;
        precision =
            if is_exponent { precision - 1 } else { (precision as i32 - 1 - exponent).max(0) as usize };
    }
    let mut out;
    let mut end = String::new();
    if is_exponent {
        let (digits, exponent) =
            if r == 0.0 { ("0".to_owned(), 0) } else { decimal(r, most.min(precision as i64 + 1)) };
        out = format!("{}.{}", &digits[..1], &digits[1..digits.len().min(precision + 1)]);
        out += &"0".repeat((precision + 1).saturating_sub(digits.len()));
        let letter = if letter.is_ascii_uppercase() { 'E' } else { 'e' };
        end = format!("{letter}{}{:02}", if exponent < 0 { '-' } else { '+' }, exponent.abs());
    } else {
        let mut digits = String::new();
        let mut exponent = 0;
        if r != 0.0 {
            let first = decimal(r, 19).1;
            (digits, exponent) = decimal(r, most.min(i64::from(first) + 1 + precision as i64));
        }
        // Zeros before the first digit and after the last one.
        let mut all = "0".repeat(if exponent < 0 { exponent.unsigned_abs() as usize } else { 0 }) + &digits;
        let whole = exponent.max(0) as usize + 1;
        all += &"0".repeat((whole + precision).saturating_sub(all.len()));
        out = format!("{}.{}", &all[..whole], &all[whole..whole + precision]);
    }
    if if is_general { !keep } else { more } {
        out.truncate(out.trim_end_matches('0').len());
    }
    if out.ends_with('.') {
        if more {
            out.push('0');
        } else if !keep {
            out.pop();
        }
    }
    out + &end
}

/// The parts of a number at the start of a text.
struct Scan {
    /// Where the number ends, without blanks after it.
    end: usize,
    start: usize,
    is_real: bool,
    /// There was at least one digit.
    valid: bool,
}

fn scan(s: &[u8]) -> Scan {
    let mut i = 0;
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    let start = i;
    if i < s.len() && matches!(s[i], b'+' | b'-') {
        i += 1;
    }
    let digits = |mut i: usize| {
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
        i
    };
    let whole = digits(i);
    let mut count = whole - i;
    let mut end = whole;
    let mut is_real = false;
    if whole < s.len() && s[whole] == b'.' {
        let after = digits(whole + 1);
        count += after - whole - 1;
        if count > 0 {
            is_real = true;
            end = after;
        }
    }
    if count > 0 && end < s.len() && matches!(s[end], b'e' | b'E') {
        let mut j = end + 1;
        if j < s.len() && matches!(s[j], b'+' | b'-') {
            j += 1;
        }
        let after = digits(j);
        if after > j {
            is_real = true;
            end = after;
        }
    }
    Scan { end: if count > 0 { end } else { start }, start, is_real, valid: count > 0 }
}

fn value_of(s: &[u8], scan: &Scan) -> Value {
    let text = std::str::from_utf8(&s[scan.start..scan.end]).unwrap_or("0");
    if !scan.is_real
        && let Ok(i) = text.trim_start_matches('+').parse::<i64>()
    {
        return Value::Int(i);
    }
    Value::Real(text.parse().unwrap_or(0.0))
}

/// The number that a whole text is. Blanks around it do not count.
pub(crate) fn parse(s: &[u8]) -> Option<Value> {
    let found = scan(s);
    let rest = s.get(found.end..)?;
    (found.valid && rest.iter().all(|c| is_space(*c))).then(|| value_of(s, &found))
}

/// The number at the start of a text, or 0.
pub(crate) fn prefix(s: &[u8]) -> Value {
    let found = scan(s);
    if found.valid { value_of(s, &found) } else { Value::Int(0) }
}

/// The whole number at the start of a text. A point or an exponent ends it.
pub(crate) fn prefix_int(s: &[u8]) -> i64 {
    let mut i = 0;
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    let negative = s.get(i) == Some(&b'-');
    if matches!(s.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let mut out: i64 = 0;
    while let Some(d) = s.get(i).filter(|c| c.is_ascii_digit()) {
        let d = i64::from(d - b'0');
        let next =
            out.checked_mul(10).and_then(|v| if negative { v.checked_sub(d) } else { v.checked_add(d) });
        let Some(next) = next else { return if negative { i64::MIN } else { i64::MAX } };
        out = next;
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_numbers() {
        let all = [0.1 + 0.2, 1e100, 1.0 / 3.0, 1e15, 123456789012345680.0, -0.5, 1e-5, 100.0, 1.5e-7];
        let texts = [
            "0.3",
            "1.0e+100",
            "0.333333333333333",
            "1.0e+15",
            "1.23456789012346e+17",
            "-0.5",
            "1.0e-05",
            "100.0",
            "1.5e-07",
        ];
        assert_eq!(all.map(real_text), texts);
        assert_eq!(int_text(i64::MIN).bytes(), b"-9223372036854775808");
    }

    #[test]
    fn reads_numbers() {
        assert_eq!(parse(b" 12 "), Some(Value::Int(12)));
        assert_eq!(parse(b"1e3"), Some(Value::Real(1000.0)));
        assert_eq!(parse(b".5"), Some(Value::Real(0.5)));
        assert_eq!([parse(b""), parse(b"1x"), parse(b"."), parse(b"0x10")], [None, None, None, None]);
        assert_eq!(parse(b"9223372036854775808"), Some(Value::Real(9223372036854775808.0)));
        assert_eq!(prefix(b"12.5e"), Value::Real(12.5));
        assert_eq!([prefix_int(b"-12.9"), prefix_int(b"99999999999999999999")], [-12, i64::MAX]);
    }
}
