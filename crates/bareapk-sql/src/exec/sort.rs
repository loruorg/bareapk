//! Sorts rows, and leaves out those before `OFFSET` and after `LIMIT`.

use std::cmp::Ordering;

use super::plan::{OrderKey, Tail};
use super::{Exec, Sink};
use crate::error::{Error, Result, code};
use crate::key::SortPart;
use crate::value::{Affinity, Value};

pub(crate) struct TailRun<'t> {
    tail: &'t Tail,
    limit: Option<usize>,
    offset: usize,
    given: usize,
    rows: Vec<(Vec<Value>, Vec<Value>)>,
    /// Rows from this place on are not sorted yet.
    sorted: usize,
}

fn count(x: &mut Exec<'_>, ex: Option<&super::eval::Ex>) -> Result<Option<i64>> {
    let Some(ex) = ex else { return Ok(None) };
    match ex.eval(x)?.apply(Affinity::Integer) {
        Value::Int(i) => Ok(Some(i)),
        _ => Err(Error::new(code::MISMATCH, "datatype mismatch")),
    }
}

impl<'t> TailRun<'t> {
    pub fn new(x: &mut Exec<'_>, tail: &'t Tail) -> Result<TailRun<'t>> {
        let limit = count(x, tail.limit.as_ref())?.and_then(|l| usize::try_from(l).ok());
        let offset = count(x, tail.offset.as_ref())?.and_then(|o| usize::try_from(o).ok()).unwrap_or(0);
        Ok(TailRun { tail, limit, offset, given: 0, rows: Vec::new(), sorted: 0 })
    }

    /// Whether no row can come out.
    pub fn is_empty(&self) -> bool {
        self.limit == Some(0)
    }

    /// Takes a row. Gives false when no more are needed.
    pub fn push(&mut self, x: &mut Exec<'_>, row: &mut Vec<Value>, sink: &mut Sink<'_>) -> Result<bool> {
        if self.tail.order.is_empty() {
            return self.give(x, row, sink);
        }
        let mut key = Vec::with_capacity(self.tail.order.len());
        for (part, _) in &self.tail.order {
            key.push(match part {
                OrderKey::Output(i) => row[*i].clone(),
                OrderKey::Ex(ex) => ex.eval(x)?,
            });
        }
        if let Some(limit) = self.limit {
            let most = limit.saturating_add(self.offset);
            if self.sorted == most
                && compare(&self.tail.order, &key, &self.rows[most - 1].0) != Ordering::Less
            {
                return Ok(true);
            }
            self.rows.push((key, std::mem::take(row)));
            if self.rows.len() >= most.saturating_mul(2).max(64) {
                self.sort();
                self.rows.truncate(most);
                self.sorted = self.rows.len();
            }
            return Ok(true);
        }
        self.rows.push((key, std::mem::take(row)));
        Ok(true)
    }

    fn sort(&mut self) {
        let order = &self.tail.order;
        self.rows.sort_by(|a, b| compare(order, &a.0, &b.0));
    }

    fn give(&mut self, x: &mut Exec<'_>, row: &mut Vec<Value>, sink: &mut Sink<'_>) -> Result<bool> {
        if self.offset > 0 {
            self.offset -= 1;
            return Ok(true);
        }
        if self.limit.is_some_and(|l| self.given >= l) {
            return Ok(false);
        }
        self.given += 1;
        Ok(sink(x, row)? && self.limit.is_none_or(|l| self.given < l))
    }

    /// Gives the sorted rows.
    pub fn finish(mut self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        if self.tail.order.is_empty() {
            return Ok(());
        }
        self.sort();
        for (_, mut row) in std::mem::take(&mut self.rows) {
            x.tick()?;
            if !self.give(x, &mut row, sink)? {
                break;
            }
        }
        Ok(())
    }
}

fn compare(order: &[(OrderKey, SortPart)], a: &[Value], b: &[Value]) -> Ordering {
    for ((a, b), (_, part)) in a.iter().zip(b).zip(order) {
        let result = part.compare(a, b);
        if result != Ordering::Equal {
            return result;
        }
    }
    Ordering::Equal
}
