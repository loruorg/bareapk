//! `GROUP BY` and functions over many rows.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::Exec;
use super::plan::{AggregateCall, Group, Select};
use crate::error::{Error, Result};
use crate::func::{Aggregate, Body};
use crate::key::{Key, Parts};
use crate::store::cursor;
use crate::value::Value;

type Emit<'e> = dyn FnMut(&mut Exec<'_>) -> Result<bool> + 'e;

/// What a function has collected for a group.
struct Collected {
    /// None for `min` and `max` that choose a row. Then `best` has the value.
    aggregate: Option<Box<dyn Aggregate>>,
    best: Value,
    seen: BTreeSet<Key>,
    /// Rows that wait to be sorted.
    rows: Vec<(Key, Vec<Value>)>,
}

struct State {
    calls: Vec<Collected>,
    /// The values of [`Group::keep`].
    kept: Vec<Value>,
}

impl AggregateCall {
    fn start(&self) -> Result<Collected> {
        let Body::Aggregate(make) = &self.function.body else {
            return Err(Error::sql(format!("misuse of window function {}()", self.function.name)));
        };
        Ok(Collected {
            aggregate: (!self.chooses_row).then(|| make(&self.collation)),
            best: Value::Null,
            seen: BTreeSet::new(),
            rows: Vec::new(),
        })
    }

    /// Takes the current row. Gives true if it is the one that `min` or `max` choose.
    fn step(&self, x: &mut Exec<'_>, own: &mut Collected) -> Result<bool> {
        if let Some(filter) = &self.filter
            && filter.test(x)? != Some(true)
        {
            return Ok(false);
        }
        let Some(aggregate) = &mut own.aggregate else {
            let value = self.args[0].eval(x)?;
            let better = if self.function.name == "min" { Ordering::Less } else { Ordering::Greater };
            if value.is_null() || !own.best.is_null() && value.compare(&own.best, &self.collation) != better {
                return Ok(false);
            }
            own.best = value;
            return Ok(true);
        };
        if self.args.len() == 1 && self.distinct.is_none() && self.order.is_empty() {
            if let Some(value) = self.args[0].peek(&x.frame.slots, x.params) {
                aggregate.step(std::slice::from_ref(value))?;
            } else {
                aggregate.step(&[self.args[0].eval(x)?])?;
            }
            return Ok(false);
        }
        let args = self.args.iter().map(|a| a.eval(x)).collect::<Result<Vec<_>>>()?;
        if let Some(parts) = &self.distinct {
            if !own.seen.insert(Key { values: args[..1].to_vec(), parts: parts.clone() }) {
                return Ok(false);
            }
        }
        if self.order.is_empty() {
            aggregate.step(&args)?;
        } else {
            let values = self.order.iter().map(|(ex, _)| ex.eval(x)).collect::<Result<Vec<_>>>()?;
            let parts: Parts = self.order.iter().map(|(_, p)| p.clone()).collect();
            own.rows.push((Key { values, parts }, args));
        }
        Ok(false)
    }

    fn result(&self, own: &mut Collected) -> Result<Value> {
        let Some(aggregate) = &mut own.aggregate else { return Ok(std::mem::take(&mut own.best)) };
        own.rows.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, args) in own.rows.drain(..) {
            aggregate.step(&args)?;
        }
        aggregate.value()
    }
}

impl Group {
    fn start(&self) -> Result<State> {
        let calls = self.calls.iter().map(AggregateCall::start).collect::<Result<_>>()?;
        Ok(State { calls, kept: Vec::new() })
    }

    fn step(&self, x: &mut Exec<'_>, state: &mut State) -> Result<bool> {
        let mut chosen = state.kept.is_empty();
        for (call, own) in self.calls.iter().zip(&mut state.calls) {
            chosen |= call.step(x, own)?;
        }
        if chosen && !self.keep.is_empty() {
            state.kept = self.keep.iter().map(|s| x.frame.slots[*s].clone()).collect();
        }
        Ok(chosen)
    }

    fn give(&self, x: &mut Exec<'_>, mut state: State, emit: &mut Emit<'_>) -> Result<bool> {
        if state.kept.is_empty() {
            self.keep.iter().for_each(|s| x.frame.slots[*s] = Value::Null);
        }
        for (slot, value) in self.keep.iter().zip(state.kept) {
            x.frame.slots[*slot] = value;
        }
        for (call, own) in self.calls.iter().zip(&mut state.calls) {
            x.frame.slots[call.slot] = call.result(own)?;
        }
        emit(x)
    }

    pub fn run(&self, x: &mut Exec<'_>, select: &Select, emit: &mut Emit<'_>) -> Result<()> {
        if let Some((db, root)) = self.count_of {
            let count = cursor::count(&mut x.core.dbs[db].pager, root)?;
            x.frame.slots[self.calls[0].slot] = Value::Int(count);
            return emit(x).map(|_| ());
        }
        if self.keys.is_empty() {
            let mut state = self.start()?;
            select.rows(x, &mut |x| {
                self.step(x, &mut state)?;
                Ok(!(self.first_only && !state.calls[0].best.is_null()))
            })?;
            return self.give(x, state, emit).map(|_| ());
        }
        let key_of = |x: &mut Exec<'_>| -> Result<Key> {
            let values = self.keys.iter().map(|k| k.eval(x)).collect::<Result<_>>()?;
            Ok(Key { values, parts: self.parts.clone() })
        };
        if self.is_sorted {
            let mut current: Option<(Key, State)> = None;
            let wanted = select.rows(x, &mut |x| {
                let key = key_of(x)?;
                if let Some((last, state)) = &mut current
                    && *last == key
                {
                    self.step(x, state)?;
                    return Ok(true);
                }
                let mut state = self.start()?;
                self.step(x, &mut state)?;
                let Some((_, done)) = current.replace((key, state)) else { return Ok(true) };
                // The tables go on with the values that they have in the slots now.
                let now: Vec<Value> = self.keep.iter().map(|s| x.frame.slots[*s].clone()).collect();
                let wanted = self.give(x, done, emit)?;
                for (slot, value) in self.keep.iter().zip(now) {
                    x.frame.slots[*slot] = value;
                }
                Ok(wanted)
            })?;
            if let (true, Some((_, state))) = (wanted, current) {
                self.give(x, state, emit)?;
            }
            return Ok(());
        }
        let mut groups: BTreeMap<Key, State> = BTreeMap::new();
        select.rows(x, &mut |x| {
            let key = key_of(x)?;
            if let Some(state) = groups.get_mut(&key) {
                self.step(x, state)?;
            } else {
                let mut state = self.start()?;
                self.step(x, &mut state)?;
                groups.insert(key, state);
            }
            Ok(true)
        })?;
        for (_, state) in groups {
            x.tick()?;
            if !self.give(x, state, emit)? {
                break;
            }
        }
        Ok(())
    }
}
