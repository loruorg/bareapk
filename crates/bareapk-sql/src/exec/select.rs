//! Runs queries.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use super::frame::Cache;
use super::plan::{Body, CompoundQuery, Input, Query, Recursive, Select};
use super::sort::TailRun;
use super::{Exec, Sink};
use crate::error::Result;
use crate::key::{Key, Parts};
use crate::parse::ast::{Compound, Join};
use crate::value::Value;

/// A query in an expression.
pub(crate) struct SubPlan {
    pub query: Query,
    /// Slots around the query that it uses.
    pub outer: Vec<usize>,
    /// Where its first row stays if it uses none.
    pub cache: Option<usize>,
}

impl std::fmt::Debug for SubPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "query of {:?}", self.outer)
    }
}

impl PartialEq for SubPlan {
    fn eq(&self, other: &SubPlan) -> bool {
        std::ptr::eq(self, other)
    }
}

impl SubPlan {
    /// Whether a column is the result of a JSON function.
    pub fn gives_json(&self, column: usize) -> bool {
        matches!(&self.query.body, Body::Select(select) if select.outputs.get(column).is_some_and(|o| match o {
            super::eval::Ex::Slot(slot) => select.group.as_ref().is_some_and(|g| {
                g.calls.iter().any(|c| c.slot == *slot && c.function.gives_json)
            }),
            other => other.is_json(),
        }))
    }

    fn first(&self, x: &mut Exec<'_>) -> Result<Arc<Option<Vec<Value>>>> {
        if let Some(cache) = self.cache
            && let Some(row) = x.frame.caches[cache].as_row()
        {
            return Ok(row);
        }
        let mut first = None;
        self.query.run(x, &mut |_, row| {
            first = Some(std::mem::take(row));
            Ok(false)
        })?;
        let first = Arc::new(first);
        if let Some(cache) = self.cache {
            x.frame.caches[cache] = Cache::Row(first.clone());
        }
        Ok(first)
    }

    /// A column of the first row, or `NULL`.
    pub fn scalar(&self, x: &mut Exec<'_>, column: usize) -> Result<Value> {
        let row = self.first(x)?;
        Ok(row.as_ref().as_ref().and_then(|r| r.get(column).cloned()).unwrap_or_default())
    }

    pub fn exists(&self, x: &mut Exec<'_>) -> Result<bool> {
        Ok(self.first(x)?.is_some())
    }
}

impl Query {
    /// Gives each row to `sink`.
    pub fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        match &self.body {
            Body::Select(select) => select.run(x, sink),
            Body::Compound(compound) => compound.run(x, sink),
            Body::Recursive(recursive) => recursive.run(x, sink),
        }
    }
}

type Emit<'e> = dyn FnMut(&mut Exec<'_>) -> Result<bool> + 'e;

impl Select {
    fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        self.resets.iter().for_each(|r| x.frame.caches[*r] = Cache::Empty);
        let mut tail = TailRun::new(x, &self.tail)?;
        if tail.is_empty() {
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        let mut emit = |x: &mut Exec<'_>| -> Result<bool> {
            if let Some(having) = &self.having
                && having.test(x)? != Some(true)
            {
                return Ok(true);
            }
            let mut row = Vec::with_capacity(self.outputs.len());
            for output in &self.outputs {
                row.push(output.eval(x)?);
            }
            if let Some(parts) = &self.distinct
                && !seen.insert(Key { values: row.clone(), parts: parts.clone() })
            {
                return Ok(true);
            }
            tail.push(x, &mut row, sink)
        };
        if self.windows.is_empty() {
            self.groups(x, &mut emit)?;
        } else {
            let mut rows = Vec::new();
            self.groups(x, &mut |x| {
                rows.push(self.window_keep.iter().map(|s| x.frame.slots[*s].clone()).collect::<Vec<_>>());
                Ok(true)
            })?;
            for step in &self.windows {
                step.run(x, &mut rows, &self.window_keep)?;
            }
            for row in rows {
                for (slot, value) in self.window_keep.iter().zip(row) {
                    x.frame.slots[*slot] = value;
                }
                if !emit(x)? {
                    break;
                }
            }
        }
        tail.finish(x, sink)
    }

    fn groups(&self, x: &mut Exec<'_>, emit: &mut Emit<'_>) -> Result<()> {
        match &self.group {
            Some(group) => group.run(x, self, emit),
            None => self.rows(x, emit).map(|_| ()),
        }
    }

    /// Goes through the joined rows.
    pub fn rows(&self, x: &mut Exec<'_>, emit: &mut Emit<'_>) -> Result<bool> {
        for condition in &self.before {
            if condition.test(x)? != Some(true) {
                return Ok(true);
            }
        }
        if !self.values.is_empty() {
            // The outputs are the slots of the row.
            for row in &self.values {
                for (i, ex) in row.iter().enumerate() {
                    let value = ex.eval(x)?;
                    if let Some(super::eval::Ex::Slot(slot)) = self.outputs.get(i) {
                        x.frame.slots[*slot] = value;
                    }
                }
                if !emit(x)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        for level in self.levels.iter().filter_map(|l| l.matched) {
            x.frame.caches[level] = Cache::Empty;
        }
        if !self.level(x, 0, emit)? {
            return Ok(false);
        }
        for i in 0..self.levels.len() {
            if self.levels[i].matched.is_some() && !self.unmatched(x, i, emit)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn level(&self, x: &mut Exec<'_>, i: usize, emit: &mut Emit<'_>) -> Result<bool> {
        let Some(level) = self.levels.get(i) else { return emit(x) };
        let keeps_left = matches!(level.join, Join::Left | Join::Full);
        let mut matched = false;
        let mut hits = Vec::new();
        let wanted = level.scan(x, &mut |x, number| {
            matched = true;
            if level.matched.is_some() {
                hits.extend(number);
            }
            for filter in &level.filter {
                if filter.test(x)? != Some(true) {
                    return Ok(true);
                }
            }
            self.level(x, i + 1, emit)
        })?;
        if let Some(cache) = level.matched {
            note(x, cache, hits);
        }
        if !wanted || matched || !keeps_left {
            return Ok(wanted);
        }
        level.slots.clone().for_each(|s| x.frame.slots[s] = Value::Null);
        self.after(x, i, emit)
    }

    /// Goes on after a level whose slots are set.
    fn after(&self, x: &mut Exec<'_>, i: usize, emit: &mut Emit<'_>) -> Result<bool> {
        for filter in &self.levels[i].filter {
            if filter.test(x)? != Some(true) {
                return Ok(true);
            }
        }
        self.level(x, i + 1, emit)
    }

    /// The rows of a right table that found no partner.
    fn unmatched(&self, x: &mut Exec<'_>, i: usize, emit: &mut Emit<'_>) -> Result<bool> {
        let level = &self.levels[i];
        let Input::Rows { query, cache, .. } = &level.input else { return Ok(true) };
        let rows = match x.frame.caches[*cache].as_rows() {
            Some(rows) => rows,
            None => {
                let mut rows = Vec::new();
                query.run(x, &mut |_, row| {
                    rows.push(std::mem::take(row));
                    Ok(true)
                })?;
                Arc::new(rows)
            }
        };
        let hits = level.matched.and_then(|m| x.frame.caches[m].as_rows());
        let mut is_hit = vec![false; rows.len()];
        for hit in hits.iter().flat_map(|h| h.iter()).flatten() {
            if let Some(hit) = usize::try_from(hit.to_int()).ok().and_then(|h| is_hit.get_mut(h)) {
                *hit = true;
            }
        }
        for left in &self.levels[..i] {
            left.slots.clone().for_each(|s| x.frame.slots[s] = Value::Null);
        }
        for (row, _) in rows.iter().zip(&is_hit).filter(|(_, hit)| !**hit) {
            for (slot, value) in level.slots.clone().zip(row) {
                x.frame.slots[slot] = value.clone();
            }
            if !self.after(x, i, emit)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Adds numbers of rows to a cache.
fn note(x: &mut Exec<'_>, cache: usize, hits: Vec<usize>) {
    if hits.is_empty() {
        return;
    }
    let Cache::Rows(mut all) = std::mem::take(&mut x.frame.caches[cache]) else {
        let row = hits.into_iter().map(|h| Value::Int(h as i64)).collect();
        x.frame.caches[cache] = Cache::Rows(Arc::new(vec![row]));
        return;
    };
    if let Some(row) = Arc::make_mut(&mut all).first_mut() {
        row.extend(hits.into_iter().map(|h| Value::Int(h as i64)));
    }
    x.frame.caches[cache] = Cache::Rows(all);
}

/// Sorted rows without doubles. Of equal ones the first stays if there is an order, else the last, as in SQLite.
fn as_set(
    rows: impl IntoIterator<Item = Vec<Value>>,
    parts: &Parts,
    keeps_first: bool,
) -> std::collections::BTreeMap<Key, ()> {
    let mut out = std::collections::BTreeMap::new();
    for values in rows {
        let key = Key { values, parts: parts.clone() };
        if !out.contains_key(&key) || !keeps_first && out.remove(&key).is_some() {
            out.insert(key, ());
        }
    }
    out
}

impl CompoundQuery {
    fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        let mut tail = TailRun::new(x, &self.tail)?;
        if tail.is_empty() {
            return Ok(());
        }
        if self.rest.iter().all(|(kind, _)| *kind == Compound::UnionAll) {
            let mut wanted = true;
            for query in std::iter::once(&self.first).chain(self.rest.iter().map(|(_, q)| q)) {
                if wanted {
                    query.run(x, &mut |x, row| {
                        wanted = tail.push(x, row, sink)?;
                        Ok(wanted)
                    })?;
                }
            }
            return tail.finish(x, sink);
        }
        let mut rows = collect(x, &self.first)?;
        let parts = &self.collations;
        let keeps_first = !self.tail.order.is_empty();
        for (kind, query) in &self.rest {
            let right = collect(x, query)?;
            rows = match kind {
                Compound::UnionAll => {
                    rows.extend(right);
                    rows
                }
                Compound::Union => as_set(rows.into_iter().chain(right), parts, keeps_first)
                    .into_keys()
                    .map(|k| k.values)
                    .collect(),
                Compound::Intersect | Compound::Except => {
                    let (right, keep) = (as_set(right, parts, keeps_first), *kind == Compound::Intersect);
                    let left = as_set(rows, parts, keeps_first).into_keys();
                    left.filter(|k| right.contains_key(k) == keep).map(|k| k.values).collect()
                }
            };
        }
        for mut row in rows {
            if !tail.push(x, &mut row, sink)? {
                break;
            }
        }
        tail.finish(x, sink)
    }
}

fn collect(x: &mut Exec<'_>, query: &Query) -> Result<Vec<Vec<Value>>> {
    let mut rows = Vec::new();
    query.run(x, &mut |_, row| {
        rows.push(std::mem::take(row));
        Ok(true)
    })?;
    Ok(rows)
}

/// Rows that wait for their step, in the order in which they are taken.
struct Queue<'r> {
    plain: VecDeque<Vec<Value>>,
    order: &'r [(super::plan::OrderKey, crate::key::SortPart)],
    sorted: BTreeSet<(Key, u64)>,
    rows: std::collections::HashMap<u64, Vec<Value>>,
    count: u64,
}

impl Queue<'_> {
    fn push(&mut self, row: Vec<Value>, parts: &Parts) {
        if self.order.is_empty() {
            self.plain.push_back(row);
            return;
        }
        let values = self.order.iter().map(|(key, _)| match key {
            super::plan::OrderKey::Output(i) => row[*i].clone(),
            super::plan::OrderKey::Ex(_) => Value::Null,
        });
        self.sorted.insert((Key { values: values.collect(), parts: parts.clone() }, self.count));
        self.rows.insert(self.count, row);
        self.count += 1;
    }

    fn pop(&mut self) -> Option<Vec<Value>> {
        if self.order.is_empty() {
            return self.plain.pop_front();
        }
        let (_, number) = self.sorted.pop_first()?;
        self.rows.remove(&number)
    }
}

impl Recursive {
    fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        self.resets.iter().for_each(|r| x.frame.caches[*r] = Cache::Empty);
        // The order says which row is next, so the rows come out sorted already.
        let plain = super::plan::Tail {
            order: Vec::new(),
            limit: self.tail.limit.clone(),
            offset: self.tail.offset.clone(),
        };
        let mut tail = TailRun::new(x, &plain)?;
        if tail.is_empty() {
            return Ok(());
        }
        let parts: Parts = self.tail.order.iter().map(|(_, p)| p.clone()).collect();
        let mut queue = Queue {
            plain: VecDeque::new(),
            order: &self.tail.order,
            sorted: BTreeSet::new(),
            rows: Default::default(),
            count: 0,
        };
        let mut seen = BTreeSet::new();
        let mut add = |queue: &mut Queue<'_>, row: &mut Vec<Value>| {
            let row = std::mem::take(row);
            let is_new = match &self.distinct {
                Some(parts) => seen.insert(Key { values: row.clone(), parts: parts.clone() }),
                None => true,
            };
            if is_new {
                queue.push(row, &parts);
            }
        };
        self.first.run(x, &mut |_, row| {
            add(&mut queue, row);
            Ok(true)
        })?;
        while let Some(row) = queue.pop() {
            x.tick()?;
            let mut out = row.clone();
            x.frame.caches[self.row] = Cache::Rows(Arc::new(vec![row]));
            if !tail.push(x, &mut out, sink)? {
                return Ok(());
            }
            // The sink may have run the same query for another row.
            for step in &self.steps {
                step.run(x, &mut |_, row| {
                    add(&mut queue, row);
                    Ok(true)
                })?;
            }
        }
        Ok(())
    }
}
