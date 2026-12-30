//! Functions for values of all types.

use super::printf::format;
use super::{Context, Functions};
use crate::error::{Error, Result, code};
use crate::number;
use crate::value::{Str, Value, compare_int_real};
use crate::vfs::random;

/// No text and no bytes are longer.
const MAX_LEN: i64 = 1_000_000_000;

pub(crate) fn too_big() -> Error {
    Error::new(code::TOOBIG, "string or blob too big")
}

fn abs(value: &Value) -> Result<Value> {
    Ok(match value {
        Value::Null => Value::Null,
        Value::Int(i) => Value::Int(i.checked_abs().ok_or_else(|| Error::sql("integer overflow"))?),
        other => Value::Real(other.to_real().abs()),
    })
}

fn round(args: &[Value]) -> Value {
    if args.iter().any(Value::is_null) {
        return Value::Null;
    }
    let digits = args.get(1).map_or(0, Value::to_int).clamp(0, 30) as usize;
    let r = args[0].to_real();
    // Numbers this large have no fraction.
    if !(-4_503_599_627_370_496.0..=4_503_599_627_370_496.0).contains(&r) {
        return Value::from(r);
    }
    if digits == 0 {
        return Value::Real((r + if r < 0.0 { -0.5 } else { 0.5 }).trunc());
    }
    let text = format("%!.*f", &[Value::Int(digits as i64), Value::Real(r)]);
    Value::Real(String::from_utf8_lossy(&text).parse().unwrap_or(r))
}

fn choose(context: &Context<'_>, args: &[Value], better: std::cmp::Ordering) -> Value {
    if args.iter().any(Value::is_null) {
        return Value::Null;
    }
    let mut best = &args[0];
    for value in &args[1..] {
        // Of equal values `min` takes the last and `max` the first.
        let order = value.compare(best, context.collation);
        if order == better || order.is_eq() && better.is_lt() {
            best = value;
        }
    }
    best.clone()
}

/// The value as a constant in SQL text.
pub(crate) fn quote(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_owned(),
        Value::Int(i) => i.to_string(),
        Value::Real(r) if r.is_infinite() => if *r > 0.0 { "9.0e+999" } else { "-9.0e+999" }.to_owned(),
        Value::Real(r) => {
            let text = number::real_text(*r);
            if text.parse() == Ok(*r) {
                return text;
            }
            String::from_utf8_lossy(&format("%!.20e", std::slice::from_ref(value))).into_owned()
        }
        Value::Text(t) => format!("'{}'", t.text().replace('\'', "''")),
        Value::Blob(b) => format!("X'{}'", hex(b.bytes())),
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
        for digit in [b >> 4, b & 15] {
            out.push(char::from_digit(digit.into(), 16).unwrap_or('0').to_ascii_uppercase());
        }
        out
    })
}

fn unhex(text: &[u8], ignore: &str) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(text);
    let (mut out, mut high) = (Vec::with_capacity(text.len() / 2), None);
    for c in text.chars() {
        match (c.to_digit(16), high) {
            (Some(digit), None) => high = Some(digit),
            (Some(digit), Some(first)) => {
                out.push((first << 4 | digit) as u8);
                high = None;
            }
            // Between the two digits of a byte nothing is ignored.
            (None, None) if ignore.contains(c) => {}
            _ => return None,
        }
    }
    high.is_none().then_some(out)
}

/// `sqlite_version()`
pub(crate) fn version() -> String {
    let version = crate::store::pager::LIBRARY_VERSION;
    format!("{}.{}.{}", version / 1_000_000, version / 1000 % 1000, version % 1000)
}

pub(crate) fn register(f: &mut Functions) {
    f.scalar("abs", (1, 1), |_, a| abs(&a[0]));
    f.scalar("round", (1, 2), |_, a| Ok(round(a)));
    f.scalar("typeof", (1, 1), |_, a| Ok(a[0].type_name().into()));
    f.scalar("sign", (1, 1), |_, a| {
        let value = a[0].clone().apply(crate::value::Affinity::Numeric);
        Ok(match value {
            Value::Int(i) => Value::Int(i.signum()),
            Value::Real(r) => Value::Int(-(compare_int_real(0, r) as i64)),
            _ => Value::Null,
        })
    });
    f.scalar("min", (2, usize::MAX), |c, a| Ok(choose(c, a, std::cmp::Ordering::Less)));
    f.scalar("max", (2, usize::MAX), |c, a| Ok(choose(c, a, std::cmp::Ordering::Greater)));
    f.scalar("nullif", (2, 2), |c, a| {
        Ok(if a[0].compare(&a[1], c.collation).is_eq() { Value::Null } else { a[0].clone() })
    });
    f.scalar("quote", (1, 1), |_, a| Ok(quote(&a[0]).into()));
    f.scalar("hex", (1, 1), |_, a| Ok(hex(a[0].to_text().bytes()).into()));
    f.scalar("unhex", (1, 2), |_, a| {
        if a.iter().any(Value::is_null) {
            return Ok(Value::Null);
        }
        let ignore = a.get(1).map(Value::to_text).unwrap_or(Str::new(b""));
        Ok(unhex(a[0].to_text().bytes(), &ignore.text()).map_or(Value::Null, |b| Value::Blob(b.into())))
    });
    f.scalar("zeroblob", (1, 1), |_, a| {
        let len = a[0].to_int().max(0);
        if len > MAX_LEN {
            return Err(too_big());
        }
        Ok(Value::Blob(vec![0; len as usize].into()))
    });
    f.scalar("changes", (0, 0), |c, _| Ok(Value::Int(c.core.changes)));
    f.scalar("total_changes", (0, 0), |c, _| Ok(Value::Int(c.core.total_changes)));
    f.scalar("last_insert_rowid", (0, 0), |c, _| Ok(Value::Int(c.core.last_rowid)));
    f.scalar("sqlite_version", (0, 0), |_, _| Ok(version().into()));
    f.scalar(
        "sqlite_source_id",
        (0, 0),
        |_, _| Ok(concat!("bareapk-sql ", env!("CARGO_PKG_VERSION")).into()),
    );
    for name in ["printf", "format"] {
        f.scalar(name, (0, usize::MAX), |_, a| {
            let Some(text) = a.first().filter(|t| !t.is_null()) else { return Ok(Value::Null) };
            Ok(Value::Text(format(&text.to_text().text(), &a[1..]).into()))
        });
    }
    f.scalar("random", (0, 0), |_, _| Ok(Value::Int(random() as i64)));
    f.scalar("randomblob", (1, 1), |_, a| {
        let len = a[0].to_int().max(1);
        if len > MAX_LEN {
            return Err(too_big());
        }
        let mut out = Vec::with_capacity(len as usize + 8);
        while out.len() < len as usize {
            out.extend(random().to_le_bytes());
        }
        out.truncate(len as usize);
        Ok(Value::Blob(out.into()))
    });
    f.make_volatile(&["random", "randomblob", "changes", "total_changes", "last_insert_rowid"]);
}
