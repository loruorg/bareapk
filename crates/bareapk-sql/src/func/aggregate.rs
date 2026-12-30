//! Functions over many rows.

use std::sync::Arc;

use super::json::{Json, escape};
use super::{Aggregate, Body, Function, Functions};
use crate::error::{Error, Result};
use crate::value::{Collation, Value};

#[derive(Default)]
struct Count(i64);

impl Aggregate for Count {
    fn step(&mut self, args: &[Value]) -> Result<()> {
        self.0 += i64::from(args.first().is_none_or(|a| !a.is_null()));
        Ok(())
    }

    fn undo(&mut self, args: &[Value]) -> Result<bool> {
        self.0 -= i64::from(args.first().is_none_or(|a| !a.is_null()));
        Ok(true)
    }

    fn value(&self) -> Result<Value> {
        Ok(Value::Int(self.0))
    }
}

/// `sum`, `total` and `avg`.
#[derive(Default)]
struct Sum {
    kind: SumKind,
    count: i64,
    whole: i64,
    real: f64,
    /// What the sum lost when small numbers were added to large ones.
    lost: f64,
    is_real: bool,
    overflow: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SumKind {
    #[default]
    Sum,
    Total,
    Average,
}

impl Sum {
    fn add_real(&mut self, r: f64) {
        let sum = self.real + r;
        self.lost += if self.real.abs() > r.abs() { self.real - sum + r } else { r - sum + self.real };
        self.real = sum;
    }

    fn add(&mut self, value: &Value, back: bool) {
        // A text counts as a whole number only if all of it is one.
        let number = match value {
            Value::Text(t) => crate::number::parse(t.bytes()).unwrap_or_else(|| Value::Real(value.to_real())),
            Value::Blob(_) => Value::Real(value.to_real()),
            other => other.clone(),
        };
        match number {
            Value::Null => return,
            Value::Int(i) => {
                if !self.is_real {
                    let next = if back { self.whole.checked_sub(i) } else { self.whole.checked_add(i) };
                    match next {
                        Some(next) => self.whole = next,
                        None => self.overflow = true,
                    }
                }
                self.add_real(if back { -(i as f64) } else { i as f64 });
            }
            other => {
                self.is_real = true;
                let r = other.to_real();
                self.add_real(if back { -r } else { r });
            }
        }
        self.count += if back { -1 } else { 1 };
    }

    fn sum(&self) -> f64 {
        if self.lost.is_nan() || self.real.is_infinite() { self.real } else { self.real + self.lost }
    }
}

impl Aggregate for Sum {
    fn step(&mut self, args: &[Value]) -> Result<()> {
        self.add(&args[0], false);
        Ok(())
    }

    fn undo(&mut self, args: &[Value]) -> Result<bool> {
        if self.overflow || self.real.is_infinite() {
            return Ok(false);
        }
        self.add(&args[0], true);
        Ok(true)
    }

    fn value(&self) -> Result<Value> {
        Ok(match self.kind {
            SumKind::Total => Value::from(self.sum()),
            _ if self.count == 0 => Value::Null,
            SumKind::Average => Value::from(self.sum() / self.count as f64),
            SumKind::Sum if self.is_real => Value::from(self.sum()),
            SumKind::Sum if self.overflow => return Err(Error::sql("integer overflow")),
            SumKind::Sum => Value::Int(self.whole),
        })
    }
}

/// `min` and `max` where the row does not matter, as in windows.
struct Best {
    value: Value,
    better: std::cmp::Ordering,
    collation: Collation,
}

impl Aggregate for Best {
    fn step(&mut self, args: &[Value]) -> Result<()> {
        if !args[0].is_null()
            && (self.value.is_null() || args[0].compare(&self.value, &self.collation) == self.better)
        {
            self.value = args[0].clone();
        }
        Ok(())
    }

    fn value(&self) -> Result<Value> {
        Ok(self.value.clone())
    }
}

/// `group_concat`
#[derive(Default)]
struct Join {
    text: Vec<u8>,
    /// The bytes that each row has added, with the sign before it.
    parts: std::collections::VecDeque<(usize, usize)>,
    start: usize,
}

impl Aggregate for Join {
    fn step(&mut self, args: &[Value]) -> Result<()> {
        if args[0].is_null() {
            return Ok(());
        }
        let before = args.get(1).map_or_else(|| ",".into(), Value::to_text);
        let mut len = 0;
        if !self.parts.is_empty() {
            self.text.extend_from_slice(before.bytes());
            len = before.len();
        }
        let text = args[0].to_text();
        self.text.extend_from_slice(text.bytes());
        self.parts.push_back((len, text.len()));
        if self.text.len() > 1_000_000_000 {
            return Err(super::scalar::too_big());
        }
        Ok(())
    }

    fn undo(&mut self, args: &[Value]) -> Result<bool> {
        if args[0].is_null() {
            return Ok(true);
        }
        if let Some((_, len)) = self.parts.pop_front() {
            self.start += len;
        }
        // The next text loses the sign before it.
        if let Some((before, _)) = self.parts.front_mut() {
            self.start += std::mem::take(before);
        }
        Ok(true)
    }

    fn value(&self) -> Result<Value> {
        Ok(if self.parts.is_empty() { Value::Null } else { Value::text(&self.text[self.start..]) })
    }
}

/// `json_group_array` and `json_group_object`. The last argument says if the value is JSON.
struct JsonGroup {
    text: String,
    is_object: bool,
}

impl Aggregate for JsonGroup {
    fn step(&mut self, args: &[Value]) -> Result<()> {
        let is_json = args.last().is_some_and(|a| a.to_int() == 1);
        let value = &args[args.len() - 2];
        if self.is_object && args[0].is_null() {
            return Ok(());
        }
        if !self.text.is_empty() {
            self.text.push(',');
        }
        if self.is_object {
            self.text += &escape(&args[0].to_text().text());
            self.text.push(':');
        }
        self.text += &Json::of_value(value, is_json)?.to_text();
        Ok(())
    }

    fn value(&self) -> Result<Value> {
        let (open, close) = if self.is_object { ('{', '}') } else { ('[', ']') };
        Ok(format!("{open}{}{close}", self.text).into())
    }
}

pub(crate) fn register(f: &mut Functions) {
    let mut add =
        |name: &str, (least, most): (usize, usize), json, make: fn(&Collation) -> Box<dyn Aggregate>| {
            f.add(Function {
                name: name.to_owned(),
                least,
                most: Some(most),
                deterministic: true,
                pattern: None,
                gives_json: json,
                body: Body::Aggregate(Arc::new(make)),
            });
        };
    add("count", (0, 1), false, |_| Box::new(Count::default()));
    add("sum", (1, 1), false, |_| Box::new(Sum::default()));
    add("total", (1, 1), false, |_| Box::new(Sum { kind: SumKind::Total, ..Sum::default() }));
    add("avg", (1, 1), false, |_| Box::new(Sum { kind: SumKind::Average, ..Sum::default() }));
    add("min", (1, 1), false, |c| {
        Box::new(Best { value: Value::Null, better: std::cmp::Ordering::Less, collation: c.clone() })
    });
    add("max", (1, 1), false, |c| {
        Box::new(Best { value: Value::Null, better: std::cmp::Ordering::Greater, collation: c.clone() })
    });
    add("group_concat", (1, 2), false, |_| Box::new(Join::default()));
    add("string_agg", (2, 2), false, |_| Box::new(Join::default()));
    add("json_group_array", (1, 1), true, |_| Box::new(JsonGroup { text: String::new(), is_object: false }));
    add("json_group_object", (2, 2), true, |_| Box::new(JsonGroup { text: String::new(), is_object: true }));
}
