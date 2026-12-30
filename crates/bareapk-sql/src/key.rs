//! Keys with an order: for groups, sets, sorting and indexes that live only as long as a statement.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::store::record::KeyPart;
use crate::value::{Affinity, Collation, Value};

/// How two values are compared: what happens to them before, and the order of texts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Comparison {
    pub affinity: Affinity,
    pub collation: Collation,
}

impl Comparison {
    /// The order of two values, or None if one is `NULL`.
    #[inline]
    pub fn compare(&self, a: &Value, b: &Value) -> Option<Ordering> {
        if a.is_null() || b.is_null() {
            return None;
        }
        Some(self.order(a, b))
    }

    /// As [`Comparison::compare`], with `NULL` before all others.
    pub fn order(&self, a: &Value, b: &Value) -> Ordering {
        let is_text = |v: &Value| matches!(v, Value::Text(_));
        let is_number = |v: &Value| matches!(v, Value::Int(_) | Value::Real(_));
        let changes = match self.affinity {
            Affinity::Blob => false,
            Affinity::Text => is_number(a) || is_number(b),
            _ => is_text(a) || is_text(b),
        };
        if changes {
            a.clone().apply(self.affinity).compare(&b.clone().apply(self.affinity), &self.collation)
        } else {
            a.compare(b, &self.collation)
        }
    }
}

/// How the parts of a key are compared.
pub(crate) type Parts = Arc<[SortPart]>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SortPart {
    pub part: KeyPart,
    /// `NULL` comes first. If not set, it is less than all others.
    pub nulls_first: Option<bool>,
}

impl SortPart {
    pub fn new(collation: Collation, descending: bool) -> SortPart {
        SortPart { part: KeyPart { collation, descending }, nulls_first: None }
    }

    #[inline]
    pub fn compare(&self, a: &Value, b: &Value) -> Ordering {
        if let Some(first) = self.nulls_first
            && a.is_null() != b.is_null()
        {
            return if a.is_null() == first { Ordering::Less } else { Ordering::Greater };
        }
        let order = a.compare(b, &self.part.collation);
        if self.part.descending { order.reverse() } else { order }
    }
}

/// Values that are compared as a row.
#[derive(Clone, Debug)]
pub(crate) struct Key {
    pub values: Vec<Value>,
    pub parts: Parts,
}

impl Key {
    /// Compares only as many values as both keys have.
    pub fn compare(&self, other: &[Value]) -> Ordering {
        for ((a, b), part) in self.values.iter().zip(other).zip(self.parts.iter()) {
            let order = part.compare(a, b);
            if order != Ordering::Equal {
                return order;
            }
        }
        Ordering::Equal
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.compare(&other.values) == Ordering::Equal
    }
}

impl Eq for Key {}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Key) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Key) -> Ordering {
        self.compare(&other.values)
    }
}

/// Parts for a key where only the collations matter.
pub(crate) fn parts(collations: impl IntoIterator<Item = Collation>) -> Parts {
    collations.into_iter().map(|c| SortPart::new(c, false)).collect()
}

/// The right side of `IN`.
#[derive(Debug, Default)]
pub(crate) struct ValueSet {
    pub rows: BTreeMap<Key, ()>,
    pub has_null: bool,
}

impl ValueSet {
    pub fn insert(&mut self, values: Vec<Value>, parts: &Parts) {
        if values.iter().any(Value::is_null) {
            self.has_null = true;
        }
        self.rows.insert(Key { values, parts: parts.clone() }, ());
    }
}
