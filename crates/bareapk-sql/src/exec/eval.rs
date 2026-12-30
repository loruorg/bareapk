//! Expressions whose names have a place, and their values.

use std::cmp::Ordering;
use std::sync::Arc;

use super::select::SubPlan;
use super::{Exec, frame};
use crate::error::{Error, OnConflict, Result, code};
use crate::func::{Body, Context, Function};
use crate::key::{Comparison, Parts, ValueSet};
use crate::parse::ast::{Binary, Unary};
use crate::value::{Affinity, Collation, Value};

/// An expression. Columns are places in the frame of the statement.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ex {
    Const(Value),
    Slot(usize),
    Param(usize),
    Unary(Unary, Box<Ex>),
    /// Numbers, bits and `||`.
    Math(Binary, Box<(Ex, Ex)>),
    And(Box<(Ex, Ex)>),
    Or(Box<(Ex, Ex)>),
    Compare(Box<Compare>),
    Between(Box<Between>),
    IsNull(Box<Ex>, bool),
    /// `IS TRUE` and the like: what is wanted, and `NOT`.
    IsTruth(Box<Ex>, bool, bool),
    In(Box<In>),
    Case(Box<Case>),
    Cast(Box<Ex>, Affinity),
    /// The value as a column with this affinity would have it.
    Apply(Box<Ex>, Affinity),
    Call(Box<CallEx>),
    /// The first value that is not `NULL`.
    Coalesce(Vec<Ex>),
    /// A column of the first row.
    Scalar(Arc<SubPlan>, usize),
    Exists(Arc<SubPlan>),
    Raise(Option<OnConflict>, Option<Box<Ex>>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Compare {
    pub operator: Binary,
    pub left: Ex,
    pub right: Ex,
    pub how: Comparison,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Between {
    pub value: Ex,
    pub low: Ex,
    pub high: Ex,
    pub how: (Comparison, Comparison),
    pub not: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Set {
    List(Vec<Ex>),
    Plan(Arc<SubPlan>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct In {
    pub values: Vec<Ex>,
    pub affinities: Vec<Affinity>,
    pub parts: Parts,
    pub set: Set,
    /// Where the set stays when it does not change during the statement.
    pub cache: Option<usize>,
    pub not: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Case {
    /// With an operand, the comparison for each branch.
    pub operand: Option<(Ex, Vec<Comparison>)>,
    pub whens: Vec<(Ex, Ex)>,
    pub otherwise: Option<Ex>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CallEx {
    pub function: Arc<Function>,
    pub args: Vec<Ex>,
    pub collation: Collation,
    /// One bit for each argument that is JSON.
    pub json: u32,
}

fn from_truth(v: Option<bool>) -> Value {
    v.map_or(Value::Null, Value::from)
}

impl Ex {
    /// The value without a copy, if it is known already.
    #[inline]
    pub fn peek<'a>(&'a self, slots: &'a [Value], params: &'a [Value]) -> Option<&'a Value> {
        match self {
            Ex::Slot(i) => slots.get(*i),
            Ex::Const(v) => Some(v),
            Ex::Param(i) => params.get(*i - 1),
            _ => None,
        }
    }

    pub fn eval(&self, x: &mut Exec<'_>) -> Result<Value> {
        Ok(match self {
            Ex::Const(v) => v.clone(),
            Ex::Slot(i) => x.frame.slots[*i].clone(),
            Ex::Param(i) => x.params.get(*i - 1).cloned().unwrap_or_default(),
            Ex::Unary(Unary::Not, inner) => from_truth(inner.test(x)?.map(|b| !b)),
            Ex::Unary(operator, inner) => unary(*operator, inner.eval(x)?),
            Ex::Math(operator, sides) => {
                let (left, right) = (sides.0.eval(x)?, sides.1.eval(x)?);
                math(*operator, left, right)?
            }
            Ex::Coalesce(all) => {
                for ex in all {
                    let value = ex.eval(x)?;
                    if !value.is_null() {
                        return Ok(value);
                    }
                }
                Value::Null
            }
            Ex::Case(case) => return case.eval(x),
            Ex::Cast(inner, affinity) => inner.eval(x)?.cast(*affinity),
            Ex::Apply(inner, affinity) => inner.eval(x)?.apply(*affinity),
            Ex::Call(call) => return call.eval(x),
            Ex::Scalar(plan, column) => return plan.scalar(x, *column),
            Ex::Raise(action, message) => {
                let Some(action) = action else { return Err(ignore_row()) };
                let message = message.as_ref().map(|m| m.eval(x)).transpose()?.unwrap_or_default();
                let text = message.to_text().text().into_owned();
                return Err(Error::new(code::CONSTRAINT_TRIGGER, text).with_action(*action));
            }
            _ => from_truth(self.test(x)?),
        })
    }

    /// Whether the expression is true. None is `NULL`.
    pub fn test(&self, x: &mut Exec<'_>) -> Result<Option<bool>> {
        Ok(match self {
            Ex::Compare(compare) => return compare.test(x),
            Ex::And(sides) => match sides.0.test(x)? {
                Some(false) => Some(false),
                left => match sides.1.test(x)? {
                    Some(false) => Some(false),
                    Some(true) => left,
                    None => None,
                },
            },
            Ex::Or(sides) => match sides.0.test(x)? {
                Some(true) => Some(true),
                left => match sides.1.test(x)? {
                    Some(true) => Some(true),
                    Some(false) => left,
                    None => None,
                },
            },
            Ex::Unary(Unary::Not, inner) => inner.test(x)?.map(|b| !b),
            Ex::IsNull(inner, not) => {
                if let Some(value) = inner.peek(&x.frame.slots, x.params) {
                    return Ok(Some(value.is_null() != *not));
                }
                Some(inner.eval(x)?.is_null() != *not)
            }
            Ex::IsTruth(inner, want, not) => Some((inner.test(x)? == Some(*want)) != *not),
            Ex::Between(between) => {
                let value = between.value.eval(x)?;
                let low = between.low.eval(x)?;
                let low = between.how.0.compare(&value, &low).map(|o| o != Ordering::Less);
                let result = if low == Some(false) {
                    low
                } else {
                    let high = between.high.eval(x)?;
                    match between.how.1.compare(&value, &high).map(|o| o != Ordering::Greater) {
                        Some(true) => low,
                        other => other,
                    }
                };
                result.map(|b| b != between.not)
            }
            Ex::In(inner) => inner.test(x)?.map(|b| b != inner.not),
            Ex::Exists(plan) => Some(plan.exists(x)?),
            _ => {
                if let Some(value) = self.peek(&x.frame.slots, x.params) {
                    return Ok(value.truth());
                }
                self.eval(x)?.truth()
            }
        })
    }

    /// Calls `see` with each expression in this one, from the outside in. `see` says if it goes deeper.
    pub fn walk(&self, see: &mut dyn FnMut(&Ex) -> bool) {
        if !see(self) {
            return;
        }
        match self {
            Ex::Const(_) | Ex::Slot(_) | Ex::Param(_) | Ex::Scalar(..) | Ex::Exists(_) => {}
            Ex::Unary(_, a) | Ex::IsNull(a, _) | Ex::IsTruth(a, ..) | Ex::Cast(a, _) | Ex::Apply(a, _) => {
                a.walk(see)
            }
            Ex::Math(_, s) | Ex::And(s) | Ex::Or(s) => {
                s.0.walk(see);
                s.1.walk(see);
            }
            Ex::Compare(c) => {
                c.left.walk(see);
                c.right.walk(see);
            }
            Ex::Between(b) => [&b.value, &b.low, &b.high].iter().for_each(|e| e.walk(see)),
            Ex::In(i) => {
                i.values.iter().for_each(|e| e.walk(see));
                if let Set::List(list) = &i.set {
                    list.iter().for_each(|e| e.walk(see));
                }
            }
            Ex::Case(c) => {
                if let Some((operand, _)) = &c.operand {
                    operand.walk(see);
                }
                for (when, then) in &c.whens {
                    when.walk(see);
                    then.walk(see);
                }
                if let Some(otherwise) = &c.otherwise {
                    otherwise.walk(see);
                }
            }
            Ex::Call(c) => c.args.iter().for_each(|e| e.walk(see)),
            Ex::Coalesce(all) => all.iter().for_each(|e| e.walk(see)),
            Ex::Raise(_, message) => {
                if let Some(message) = message {
                    message.walk(see);
                }
            }
        }
    }

    /// Calls `see` with each slot that the value depends on.
    pub fn slots(&self, see: &mut dyn FnMut(usize)) {
        self.walk(&mut |ex| {
            match ex {
                Ex::Slot(i) => see(*i),
                Ex::Scalar(plan, _) | Ex::Exists(plan) => plan.outer.iter().for_each(|i| see(*i)),
                Ex::In(i) => {
                    if let Set::Plan(plan) = &i.set {
                        plan.outer.iter().for_each(|i| see(*i));
                    }
                }
                _ => {}
            }
            true
        });
    }

    /// Which kinds of values are possible: numbers are 1, texts 2 and bytes 4.
    pub fn kinds(&self, affinity: Option<Affinity>) -> u8 {
        match self {
            Ex::Const(Value::Null) => 0,
            Ex::Const(Value::Text(_)) => 2,
            Ex::Const(Value::Blob(_)) => 4,
            Ex::Math(Binary::Concat, _) => 6,
            Ex::Slot(_) | Ex::Scalar(..) | Ex::Cast(..) | Ex::Apply(..) => match affinity {
                Some(a) if a.is_numeric() => 5,
                Some(Affinity::Text) => 6,
                _ => 7,
            },
            Ex::Param(_) | Ex::Call(_) | Ex::Coalesce(_) => 7,
            Ex::Case(case) => {
                let all = case.whens.iter().map(|(_, then)| then).chain(&case.otherwise);
                all.fold(0, |kinds, ex| kinds | ex.kinds(None))
            }
            _ => 1,
        }
    }

    /// Whether the value is the result of a JSON function.
    pub fn is_json(&self) -> bool {
        match self {
            Ex::Call(call) => call.function.gives_json,
            Ex::Case(case) => case.whens.iter().any(|(_, then)| then.is_json()),
            Ex::Coalesce(all) => all.iter().any(Ex::is_json),
            Ex::Scalar(plan, column) => plan.gives_json(*column),
            _ => false,
        }
    }

    /// Whether the value can change although no slot does.
    pub fn is_volatile(&self) -> bool {
        let mut found = false;
        self.walk(&mut |ex| {
            found |= matches!(ex, Ex::Call(c) if !c.function.deterministic) || matches!(ex, Ex::Raise(..));
            !found
        });
        found
    }

    pub fn has_plan(&self) -> bool {
        let mut found = false;
        self.walk(&mut |ex| {
            found |= matches!(ex, Ex::Scalar(..) | Ex::Exists(_))
                || matches!(ex, Ex::In(i) if matches!(i.set, Set::Plan(_)));
            !found
        });
        found
    }

    /// The parts of a condition that must all be true.
    pub fn split_and(self, out: &mut Vec<Ex>) {
        match self {
            Ex::And(sides) => {
                let (left, right) = *sides;
                left.split_and(out);
                right.split_and(out);
            }
            other => out.push(other),
        }
    }
}

/// The signal of `RAISE(IGNORE)`, which ends a trigger and leaves out its row.
pub(crate) fn ignore_row() -> Error {
    Error::new(frame::IGNORE_ROW, "").with_action(OnConflict::Ignore)
}

fn unary(operator: Unary, value: Value) -> Value {
    match operator {
        Unary::Plus | Unary::Not => value,
        Unary::Minus => match value.to_number() {
            Value::Int(i) => i.checked_neg().map_or(Value::Real(-(i as f64)), Value::Int),
            Value::Real(r) => Value::Real(-r),
            other => other,
        },
        Unary::BitNot => {
            if value.is_null() {
                Value::Null
            } else {
                Value::Int(!value.to_int())
            }
        }
    }
}

pub(crate) fn math(operator: Binary, left: Value, right: Value) -> Result<Value> {
    if left.is_null() || right.is_null() {
        return Ok(Value::Null);
    }
    Ok(match operator {
        Binary::Concat => {
            let (a, b) = (left.to_text(), right.to_text());
            let mut out = Vec::with_capacity(a.len() + b.len());
            out.extend_from_slice(a.bytes());
            out.extend_from_slice(b.bytes());
            Value::Text(out.into())
        }
        Binary::BitAnd => Value::Int(left.to_int() & right.to_int()),
        Binary::BitOr => Value::Int(left.to_int() | right.to_int()),
        Binary::Left => Value::Int(shift(left.to_int(), right.to_int())),
        Binary::Right => Value::Int(shift(left.to_int(), right.to_int().saturating_neg())),
        Binary::Rem => {
            // The rest of a division is for whole numbers, so of a text only its whole number counts.
            let (a, b) = (left.to_int(), right.to_int());
            let is_int = |v: &Value| matches!(v.to_number(), Value::Int(_));
            match a.checked_rem(b) {
                _ if b == 0 => Value::Null,
                rest if is_int(&left) && is_int(&right) => Value::Int(rest.unwrap_or(0)),
                rest => Value::Real(rest.unwrap_or(0) as f64),
            }
        }
        _ => return Ok(arithmetic(operator, &left.to_number(), &right.to_number())),
    })
}

fn shift(value: i64, by: i64) -> i64 {
    match by {
        0..64 => value << by,
        64.. => 0,
        -63..0 => value >> -by,
        _ if value < 0 => -1,
        _ => 0,
    }
}

fn arithmetic(operator: Binary, left: &Value, right: &Value) -> Value {
    if let (Value::Int(a), Value::Int(b)) = (left, right) {
        let exact = match operator {
            Binary::Add => a.checked_add(*b),
            Binary::Sub => a.checked_sub(*b),
            Binary::Mul => a.checked_mul(*b),
            Binary::Div if *b == 0 => return Value::Null,
            _ => a.checked_div(*b),
        };
        if let Some(exact) = exact {
            return Value::Int(exact);
        }
    }
    let (a, b) = (left.to_real(), right.to_real());
    match operator {
        Binary::Add => Value::from(a + b),
        Binary::Sub => Value::from(a - b),
        Binary::Mul => Value::from(a * b),
        _ if b == 0.0 => Value::Null,
        _ => Value::from(a / b),
    }
}

impl Compare {
    #[inline]
    fn test(&self, x: &mut Exec<'_>) -> Result<Option<bool>> {
        let known = (self.left.peek(&x.frame.slots, x.params), self.right.peek(&x.frame.slots, x.params));
        if let (Some(a), Some(b)) = known {
            return Ok(self.result(a, b));
        }
        let (a, b) = (self.left.eval(x)?, self.right.eval(x)?);
        Ok(self.result(&a, &b))
    }

    #[inline]
    fn result(&self, a: &Value, b: &Value) -> Option<bool> {
        match self.operator {
            Binary::Is => return Some(self.how.order(a, b) == Ordering::Equal),
            Binary::IsNot => return Some(self.how.order(a, b) != Ordering::Equal),
            _ => {}
        }
        let order = self.how.compare(a, b)?;
        Some(match self.operator {
            Binary::Eq => order == Ordering::Equal,
            Binary::Ne => order != Ordering::Equal,
            Binary::Lt => order == Ordering::Less,
            Binary::Le => order != Ordering::Greater,
            Binary::Gt => order == Ordering::Greater,
            _ => order != Ordering::Less,
        })
    }
}

impl Case {
    fn eval(&self, x: &mut Exec<'_>) -> Result<Value> {
        let operand = match &self.operand {
            Some((ex, how)) => Some((ex.eval(x)?, how)),
            None => None,
        };
        for (i, (when, then)) in self.whens.iter().enumerate() {
            let fits = match &operand {
                Some((value, how)) => how[i].compare(value, &when.eval(x)?) == Some(Ordering::Equal),
                None => when.test(x)? == Some(true),
            };
            if fits {
                return then.eval(x);
            }
        }
        self.otherwise.as_ref().map_or(Ok(Value::Null), |o| o.eval(x))
    }
}

impl CallEx {
    fn eval(&self, x: &mut Exec<'_>) -> Result<Value> {
        let Body::Scalar(body) = &self.function.body else {
            return Err(Error::sql(format!("misuse of aggregate: {}()", self.function.name)));
        };
        let mut own: [Value; 4] = Default::default();
        let mut long;
        let args = if self.args.len() <= own.len() {
            for (slot, ex) in own.iter_mut().zip(&self.args) {
                *slot = ex.eval(x)?;
            }
            &own[..self.args.len()]
        } else {
            long = Vec::with_capacity(self.args.len());
            for ex in &self.args {
                long.push(ex.eval(x)?);
            }
            &long[..]
        };
        body(&mut Context { core: x.core, collation: &self.collation, json: self.json }, args)
    }
}

impl In {
    fn test(&self, x: &mut Exec<'_>) -> Result<Option<bool>> {
        let mut values = Vec::with_capacity(self.values.len());
        for (ex, affinity) in self.values.iter().zip(&self.affinities) {
            values.push(ex.eval(x)?.apply(*affinity));
        }
        if let (Set::List(list), None) = (&self.set, self.cache) {
            let value = &values[0];
            if list.is_empty() {
                return Ok(Some(false));
            }
            if value.is_null() {
                return Ok(None);
            }
            let mut has_null = false;
            for ex in list {
                let other = ex.eval(x)?.apply(self.affinities[0]);
                if other.is_null() {
                    has_null = true;
                } else if self.parts[0].compare(value, &other) == Ordering::Equal {
                    return Ok(Some(true));
                }
            }
            return Ok(if has_null { None } else { Some(false) });
        }
        let set = self.set(x)?;
        if set.rows.is_empty() {
            return Ok(Some(false));
        }
        let key = crate::key::Key { values, parts: self.parts.clone() };
        if !key.values.iter().any(Value::is_null) {
            if set.rows.contains_key(&key) {
                return Ok(Some(true));
            }
            if !set.has_null {
                return Ok(Some(false));
            }
        }
        // With `NULL` the answer is open if all other parts are equal in some row.
        let is_open = set.rows.keys().any(|row| {
            let mut all = row.values.iter().zip(&key.values).zip(self.parts.iter());
            all.all(|((a, b), part)| a.is_null() || b.is_null() || part.compare(a, b) == Ordering::Equal)
        });
        Ok(if is_open { None } else { Some(false) })
    }

    /// All values of the right side.
    pub fn set(&self, x: &mut Exec<'_>) -> Result<Arc<ValueSet>> {
        if let Some(cache) = self.cache
            && let Some(set) = x.frame.caches[cache].as_set()
        {
            return Ok(set);
        }
        let mut set = ValueSet::default();
        match &self.set {
            Set::List(list) => {
                for ex in list {
                    let value = ex.eval(x)?.apply(self.affinities[0]);
                    set.insert(vec![value], &self.parts);
                }
            }
            Set::Plan(plan) => plan.query.run(x, &mut |_, row| {
                let row =
                    row.iter_mut().zip(&self.affinities).map(|(v, a)| std::mem::take(v).apply(*a)).collect();
                set.insert(row, &self.parts);
                Ok(true)
            })?,
        }
        let set = Arc::new(set);
        if let Some(cache) = self.cache {
            x.frame.caches[cache] = frame::Cache::Set(set.clone());
        }
        Ok(set)
    }
}
