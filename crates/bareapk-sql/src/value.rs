//! Values, their order, and how they change from one type to another.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use crate::number;

/// Bytes that are cheap to copy. Short ones need no memory of their own.
#[derive(Clone)]
pub struct Str(Repr);

const INLINE: usize = 22;

#[derive(Clone)]
enum Repr {
    Inline(u8, [u8; INLINE]),
    Heap(Arc<[u8]>),
}

impl Str {
    /// Copies bytes.
    pub fn new(bytes: &[u8]) -> Str {
        if bytes.len() <= INLINE {
            let mut own = [0; INLINE];
            own[..bytes.len()].copy_from_slice(bytes);
            Str(Repr::Inline(bytes.len() as u8, own))
        } else {
            Str(Repr::Heap(bytes.into()))
        }
    }

    /// The bytes.
    pub fn bytes(&self) -> &[u8] {
        match &self.0 {
            Repr::Inline(len, own) => &own[..usize::from(*len)],
            Repr::Heap(bytes) => bytes,
        }
    }

    /// The bytes as text. Parts that are no UTF-8 become U+FFFD.
    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(self.bytes())
    }

    /// Number of bytes.
    pub fn len(&self) -> usize {
        self.bytes().len()
    }

    /// Whether there are no bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl From<Vec<u8>> for Str {
    fn from(bytes: Vec<u8>) -> Str {
        if bytes.len() <= INLINE { Str::new(&bytes) } else { Str(Repr::Heap(bytes.into())) }
    }
}

impl From<&str> for Str {
    fn from(text: &str) -> Str {
        Str::new(text.as_bytes())
    }
}

impl From<String> for Str {
    fn from(text: String) -> Str {
        text.into_bytes().into()
    }
}

impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.text())
    }
}

impl PartialEq for Str {
    fn eq(&self, o: &Str) -> bool {
        self.bytes() == o.bytes()
    }
}

/// A value of a column, a parameter or an expression.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    /// `NULL`
    #[default]
    Null,
    /// A whole number.
    Int(i64),
    /// A number with a fraction. Never NaN: that becomes `NULL`.
    Real(f64),
    /// Text, which should be UTF-8.
    Text(Str),
    /// Bytes.
    Blob(Str),
}

impl From<i64> for Value {
    fn from(v: i64) -> Value {
        Value::Int(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Value {
        Value::Int(v.into())
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Value {
        if v.is_nan() { Value::Null } else { Value::Real(v) }
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Value {
        Value::Text(v.into())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Value {
        Value::Text(v.into())
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Value {
        v.map_or(Value::Null, Into::into)
    }
}

/// Which type a column prefers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Affinity {
    /// Keeps what it gets. Also the affinity of expressions.
    #[default]
    Blob,
    /// Numbers become text.
    Text,
    /// Text that is a number becomes one.
    Numeric,
    /// Like `Numeric`. Differs only in `CAST`.
    Integer,
    /// Like `Numeric`, and whole numbers become `Real`.
    Real,
}

impl Affinity {
    /// The affinity of a declared type.
    pub fn of_type(name: &str) -> Affinity {
        let name = name.to_ascii_uppercase();
        let has = |part: &str| name.contains(part);
        if has("INT") {
            Affinity::Integer
        } else if has("CHAR") || has("CLOB") || has("TEXT") {
            Affinity::Text
        } else if has("BLOB") || name.is_empty() {
            Affinity::Blob
        } else if has("REAL") || has("FLOA") || has("DOUB") {
            Affinity::Real
        } else {
            Affinity::Numeric
        }
    }

    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, Affinity::Numeric | Affinity::Integer | Affinity::Real)
    }
}

type Compare = dyn Fn(&[u8], &[u8]) -> Ordering + Send + Sync;

/// An order of texts.
#[derive(Clone, Default)]
pub enum Collation {
    /// By bytes.
    #[default]
    Binary,
    /// ASCII letters are equal in both cases.
    NoCase,
    /// Without blanks at the end.
    RTrim,
    /// An order that the program has added, with its name.
    Custom(Arc<str>, Arc<Compare>),
}

impl fmt::Debug for Collation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl PartialEq for Collation {
    fn eq(&self, o: &Collation) -> bool {
        self.name().eq_ignore_ascii_case(o.name())
    }
}

impl Collation {
    /// The name in SQL.
    pub fn name(&self) -> &str {
        match self {
            Collation::Binary => "BINARY",
            Collation::NoCase => "NOCASE",
            Collation::RTrim => "RTRIM",
            Collation::Custom(name, _) => name,
        }
    }

    pub(crate) fn is_binary(&self) -> bool {
        matches!(self, Collation::Binary)
    }

    /// Compares two texts.
    pub fn compare(&self, a: &[u8], b: &[u8]) -> Ordering {
        match self {
            Collation::Binary => a.cmp(b),
            Collation::NoCase => {
                let lower = |s: &[u8]| s.iter().map(u8::to_ascii_lowercase).collect::<Vec<_>>();
                // Most pairs differ early, and then nothing is copied.
                for (x, y) in a.iter().zip(b) {
                    let order = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
                    if order != Ordering::Equal {
                        return order;
                    }
                }
                debug_assert!(a.len() != b.len() || lower(a) == lower(b));
                a.len().cmp(&b.len())
            }
            Collation::RTrim => trim_end(a).cmp(trim_end(b)),
            Collation::Custom(_, compare) => compare(a, b),
        }
    }
}

fn trim_end(mut s: &[u8]) -> &[u8] {
    while let [rest @ .., b' '] = s {
        s = rest;
    }
    s
}

/// Compares a whole number with one that has a fraction, without loss for large ones.
pub(crate) fn compare_int_real(i: i64, r: f64) -> Ordering {
    if r.is_nan() {
        return Ordering::Greater;
    }
    if r < -9_223_372_036_854_775_808.0 {
        return Ordering::Greater;
    }
    if r >= 9_223_372_036_854_775_808.0 {
        return Ordering::Less;
    }
    let whole = r as i64;
    match i.cmp(&whole) {
        Ordering::Equal => (0.0).partial_cmp(&(r - whole as f64)).unwrap_or(Ordering::Equal),
        order => order,
    }
}

impl Value {
    pub(crate) fn text(bytes: &[u8]) -> Value {
        Value::Text(Str::new(bytes))
    }

    pub(crate) fn blob(bytes: &[u8]) -> Value {
        Value::Blob(Str::new(bytes))
    }

    /// Whether this is `NULL`.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// The name that `typeof` gives.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Int(_) => "integer",
            Value::Real(_) => "real",
            Value::Text(_) => "text",
            Value::Blob(_) => "blob",
        }
    }

    fn class(&self) -> u8 {
        match self {
            Value::Null => 0,
            Value::Int(_) | Value::Real(_) => 1,
            Value::Text(_) => 2,
            Value::Blob(_) => 3,
        }
    }

    /// The order of values: `NULL`, numbers, texts, bytes.
    pub fn compare(&self, o: &Value, collation: &Collation) -> Ordering {
        match (self, o) {
            (Value::Int(a), Value::Int(b)) => a.cmp(b),
            (Value::Real(a), Value::Real(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Value::Int(a), Value::Real(b)) => compare_int_real(*a, *b),
            (Value::Real(a), Value::Int(b)) => compare_int_real(*b, *a).reverse(),
            (Value::Text(a), Value::Text(b)) => collation.compare(a.bytes(), b.bytes()),
            (Value::Blob(a), Value::Blob(b)) => a.bytes().cmp(b.bytes()),
            _ => self.class().cmp(&o.class()),
        }
    }

    /// Changes the value to the type that a column prefers, if nothing is lost.
    pub fn apply(self, affinity: Affinity) -> Value {
        match (affinity, &self) {
            (Affinity::Blob, _) | (_, Value::Null | Value::Blob(_)) => self,
            (Affinity::Text, Value::Int(_) | Value::Real(_)) => Value::Text(self.to_text()),
            (Affinity::Text, Value::Text(_)) => self,
            (Affinity::Real, Value::Int(i)) => Value::Real(*i as f64),
            (_, Value::Int(_)) | (Affinity::Real, Value::Real(_)) => self,
            (_, Value::Real(r)) => number::whole(*r).map_or(self, Value::Int),
            (_, Value::Text(t)) => match number::parse(t.bytes()) {
                Some(Value::Int(i)) if affinity == Affinity::Real => Value::Real(i as f64),
                Some(Value::Real(r)) if affinity != Affinity::Real => {
                    number::whole(r).map_or(Value::Real(r), Value::Int)
                }
                Some(number) => number,
                None => self,
            },
        }
    }

    /// `CAST(value AS type)`
    pub fn cast(self, affinity: Affinity) -> Value {
        match (affinity, self) {
            (_, Value::Null) => Value::Null,
            (Affinity::Blob, Value::Text(t)) => Value::Blob(t),
            (Affinity::Blob, v @ Value::Blob(_)) => v,
            (Affinity::Blob, v) => Value::Blob(v.to_text()),
            (Affinity::Text, Value::Blob(t)) => Value::Text(t),
            (Affinity::Text, v) => Value::Text(v.to_text()),
            (Affinity::Integer, v) => Value::Int(v.to_int()),
            (Affinity::Real, v) => Value::Real(v.to_real()),
            (Affinity::Numeric, v @ (Value::Int(_) | Value::Real(_))) => v,
            (Affinity::Numeric, Value::Text(t) | Value::Blob(t)) => match number::prefix(t.bytes()) {
                Value::Real(r) => number::whole(r).map_or(Value::Real(r), Value::Int),
                v => v,
            },
        }
    }

    /// The text of the value. `NULL` gives an empty one.
    pub fn to_text(&self) -> Str {
        match self {
            Value::Null => Str::new(b""),
            Value::Int(i) => number::int_text(*i),
            Value::Real(r) => number::real_text(*r).into(),
            Value::Text(t) | Value::Blob(t) => t.clone(),
        }
    }

    /// The value as a whole number. Text counts up to where its number ends.
    pub fn to_int(&self) -> i64 {
        match self {
            Value::Null => 0,
            Value::Int(i) => *i,
            Value::Real(r) => number::real_to_int(*r),
            Value::Text(t) | Value::Blob(t) => number::prefix_int(t.bytes()),
        }
    }

    /// The value as a number with a fraction.
    pub fn to_real(&self) -> f64 {
        match self {
            Value::Null => 0.0,
            Value::Int(i) => *i as f64,
            Value::Real(r) => *r,
            Value::Text(t) | Value::Blob(t) => match number::prefix(t.bytes()) {
                Value::Real(r) => r,
                v => v.to_int() as f64,
            },
        }
    }

    /// The value as a number for arithmetic.
    pub(crate) fn to_number(&self) -> Value {
        match self {
            Value::Text(t) | Value::Blob(t) => number::prefix(t.bytes()),
            other => other.clone(),
        }
    }

    /// Whether the value counts as true, or None for `NULL`.
    pub(crate) fn truth(&self) -> Option<bool> {
        match self {
            Value::Null => None,
            Value::Int(i) => Some(*i != 0),
            Value::Real(r) => Some(*r != 0.0),
            Value::Text(_) | Value::Blob(_) => Some(self.to_real() != 0.0),
        }
    }

    pub(crate) fn bytes_len(&self) -> usize {
        match self {
            Value::Text(t) | Value::Blob(t) => t.len(),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_have_an_order() {
        let c = Collation::Binary;
        let all =
            [Value::Null, Value::Int(-1), Value::Real(0.5), Value::Int(1), "a".into(), Value::blob(b"a")];
        for pair in all.windows(2) {
            assert_eq!(pair[0].compare(&pair[1], &c), Ordering::Less, "{pair:?}");
        }
        assert_eq!(
            Value::Int(i64::MAX).compare(&Value::Real(9_223_372_036_854_775_807.0), &c),
            Ordering::Less
        );
        assert_eq!(Collation::NoCase.compare(b"aB", b"Ab"), Ordering::Equal);
        assert_eq!(Collation::RTrim.compare(b"a  ", b"a"), Ordering::Equal);
    }

    #[test]
    fn affinities_change_values() {
        let v = |v: Value, a| v.apply(a);
        assert_eq!(v(" 12 ".into(), Affinity::Integer), Value::Int(12));
        assert_eq!(v("1.0".into(), Affinity::Numeric), Value::Int(1));
        assert_eq!(v("0x1".into(), Affinity::Numeric), "0x1".into());
        assert_eq!(v("5".into(), Affinity::Real), Value::Real(5.0));
        assert_eq!(v(Value::Real(1.5), Affinity::Text), "1.5".into());
        assert_eq!(Affinity::of_type("VARCHAR(20)"), Affinity::Text);
        assert_eq!(Affinity::of_type("FLOATING POINT"), Affinity::Integer);
        assert_eq!(Value::from("12abc").cast(Affinity::Integer), Value::Int(12));
    }
}
