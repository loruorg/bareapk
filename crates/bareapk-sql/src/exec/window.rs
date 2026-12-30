//! Functions with `OVER`.

use std::cmp::Ordering;
use std::ops::Range;

use super::Exec;
use super::plan::{Edge, WindowCall, WindowStep};
use crate::error::{Error, Result};
use crate::func::{Aggregate, Body, WindowFunction};
use crate::key::Key;
use crate::parse::ast::{Exclude, FrameUnit};
use crate::value::{Collation, Value};

/// A row with what the window needs from it.
struct Row {
    values: Vec<Value>,
    partition: Key,
    order: Key,
    /// For each function its arguments, or None if its filter says no.
    args: Vec<Option<Vec<Value>>>,
}

/// The offsets of a frame.
struct Offsets {
    start: Value,
    end: Value,
}

/// Rows with the same partition.
struct Partition<'p> {
    rows: &'p [Row],
    /// The range of the rows that are equal in order, for each row.
    peers: Vec<Range<usize>>,
    /// The number of the peer group of each row, and the range of each group.
    group_of: Vec<usize>,
    groups: Vec<Range<usize>>,
}

impl WindowStep {
    /// Computes the functions, puts their values in the rows and sorts these.
    pub fn run(&self, x: &mut Exec<'_>, rows: &mut Vec<Vec<Value>>, keep: &[usize]) -> Result<()> {
        let mut own = Vec::with_capacity(rows.len());
        for values in rows.drain(..) {
            for (slot, value) in keep.iter().zip(&values) {
                x.frame.slots[*slot] = value.clone();
            }
            let partition = self.partition.iter().map(|e| e.eval(x)).collect::<Result<_>>()?;
            let order = self.order.iter().map(|e| e.eval(x)).collect::<Result<_>>()?;
            let mut args = Vec::with_capacity(self.calls.len());
            for call in &self.calls {
                let counts = match &call.filter {
                    Some(filter) => filter.test(x)? == Some(true),
                    None => true,
                };
                args.push(if counts {
                    Some(call.args.iter().map(|a| a.eval(x)).collect::<Result<_>>()?)
                } else {
                    None
                });
            }
            own.push(Row {
                values,
                partition: Key { values: partition, parts: self.partition_parts.clone() },
                order: Key { values: order, parts: self.order_parts.clone() },
                args,
            });
        }
        own.sort_by(|a, b| a.partition.cmp(&b.partition).then_with(|| a.order.cmp(&b.order)));
        let places: Vec<Option<usize>> =
            self.calls.iter().map(|c| keep.iter().position(|k| *k == c.slot)).collect();
        let mut start = 0;
        while start < own.len() {
            let len = own[start..].iter().take_while(|r| r.partition == own[start].partition).count();
            let offsets = self.offsets(x)?;
            let partition = Partition::new(&own[start..start + len], self.order.is_empty());
            let mut results = Vec::with_capacity(self.calls.len());
            for (i, call) in self.calls.iter().enumerate() {
                results.push(self.values_of(x, call, i, &partition, &offsets)?);
            }
            for (result, place) in results.into_iter().zip(&places) {
                let Some(place) = place else { continue };
                for (row, value) in own[start..start + len].iter_mut().zip(result) {
                    row.values[*place] = value;
                }
            }
            start += len;
        }
        rows.extend(own.into_iter().map(|r| r.values));
        Ok(())
    }

    fn offsets(&self, x: &mut Exec<'_>) -> Result<Offsets> {
        let mut out = [Value::Null, Value::Null];
        for (edge, (value, name)) in
            [&self.start, &self.end].into_iter().zip(out.iter_mut().zip(["starting", "ending"]))
        {
            let (Edge::Before(ex) | Edge::After(ex)) = edge else { continue };
            let offset = ex.eval(x)?;
            let is_number = match (&offset, self.unit) {
                (Value::Int(i), _) => *i >= 0,
                (Value::Real(r), FrameUnit::Range) => *r >= 0.0,
                (Value::Text(_), _) => {
                    let number = offset.clone().apply(crate::value::Affinity::Numeric);
                    matches!(number, Value::Int(i) if i >= 0)
                }
                _ => false,
            };
            if !is_number {
                let kind = if self.unit == FrameUnit::Range { "number" } else { "integer" };
                return Err(Error::sql(format!("frame {name} offset must be a non-negative {kind}")));
            }
            *value = offset.apply(crate::value::Affinity::Numeric);
        }
        let [start, end] = out;
        Ok(Offsets { start, end })
    }

    /// The rows in the frame of a row, before `EXCLUDE`.
    fn frame(&self, partition: &Partition<'_>, i: usize, offsets: &Offsets) -> Range<usize> {
        let count = partition.rows.len();
        let start = match &self.start {
            Edge::First => 0,
            Edge::Last => count,
            Edge::Current => match self.unit {
                FrameUnit::Rows => i,
                _ => partition.peers[i].start,
            },
            Edge::Before(_) => partition.edge(self.unit, i, &offsets.start, true, true),
            Edge::After(_) => partition.edge(self.unit, i, &offsets.start, false, true),
        };
        let end = match &self.end {
            Edge::First => 0,
            Edge::Last => count,
            Edge::Current => match self.unit {
                FrameUnit::Rows => i + 1,
                _ => partition.peers[i].end,
            },
            Edge::Before(_) => partition.edge(self.unit, i, &offsets.end, true, false),
            Edge::After(_) => partition.edge(self.unit, i, &offsets.end, false, false),
        };
        start..end.max(start)
    }

    fn is_excluded(&self, partition: &Partition<'_>, i: usize, other: usize) -> bool {
        match self.exclude {
            Exclude::Nothing => false,
            Exclude::Current => i == other,
            Exclude::Group => partition.peers[i].contains(&other),
            Exclude::Ties => i != other && partition.peers[i].contains(&other),
        }
    }

    fn values_of(
        &self,
        x: &mut Exec<'_>,
        call: &WindowCall,
        number: usize,
        partition: &Partition<'_>,
        offsets: &Offsets,
    ) -> Result<Vec<Value>> {
        let count = partition.rows.len();
        let arg = |row: usize, i: usize| {
            partition.rows[row].args[number].as_ref().and_then(|a| a.get(i)).cloned().unwrap_or_default()
        };
        let function = match &call.function.body {
            Body::Window(function) => *function,
            Body::Aggregate(make) => {
                return self.aggregate(x, &**make, &call.collation, number, partition, offsets);
            }
            Body::Scalar(_) => {
                return Err(Error::sql(format!(
                    "{}() may not be used as a window function",
                    call.function.name
                )));
            }
        };
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            x.tick()?;
            let peers = &partition.peers[i];
            out.push(match function {
                WindowFunction::RowNumber => Value::Int(i as i64 + 1),
                WindowFunction::Rank => Value::Int(peers.start as i64 + 1),
                WindowFunction::DenseRank => Value::Int(partition.group_of[i] as i64 + 1),
                WindowFunction::PercentRank if count == 1 => Value::Real(0.0),
                WindowFunction::PercentRank => Value::Real(peers.start as f64 / (count - 1) as f64),
                WindowFunction::CumeDist => Value::Real(peers.end as f64 / count as f64),
                WindowFunction::Ntile => {
                    let parts = arg(0, 0).to_int();
                    if parts <= 0 {
                        return Err(Error::sql("argument of ntile must be a positive integer"));
                    }
                    Value::Int(ntile(i as i64, count as i64, parts))
                }
                WindowFunction::Lag | WindowFunction::Lead => {
                    let by = if partition.rows[i].args[number].as_ref().is_some_and(|a| a.len() > 1) {
                        arg(i, 1).to_int()
                    } else {
                        1
                    };
                    let by = if function == WindowFunction::Lag { by.saturating_neg() } else { by };
                    match (i as i64)
                        .checked_add(by)
                        .and_then(|t| usize::try_from(t).ok())
                        .filter(|t| *t < count)
                    {
                        Some(target) => arg(target, 0),
                        None => arg(i, 2),
                    }
                }
                WindowFunction::FirstValue | WindowFunction::LastValue | WindowFunction::NthValue => {
                    let mut frame =
                        self.frame(partition, i, offsets).filter(|r| !self.is_excluded(partition, i, *r));
                    let row = match function {
                        WindowFunction::FirstValue => frame.next(),
                        WindowFunction::LastValue => frame.next_back(),
                        _ => {
                            let place = arg(i, 1);
                            let number = place.to_int();
                            if number <= 0
                                || !matches!(place.apply(crate::value::Affinity::Numeric), Value::Int(_))
                            {
                                return Err(Error::sql(
                                    "second argument to nth_value must be a positive integer",
                                ));
                            }
                            frame.nth(number as usize - 1)
                        }
                    };
                    row.map_or(Value::Null, |r| arg(r, 0))
                }
            });
        }
        Ok(out)
    }

    fn aggregate(
        &self,
        x: &mut Exec<'_>,
        make: &dyn Fn(&Collation) -> Box<dyn Aggregate>,
        collation: &Collation,
        number: usize,
        partition: &Partition<'_>,
        offsets: &Offsets,
    ) -> Result<Vec<Value>> {
        let count = partition.rows.len();
        let args = |row: usize| partition.rows[row].args[number].as_deref();
        let mut out: Vec<Value> = Vec::with_capacity(count);
        let mut aggregate = make(collation);
        let mut inside = 0..0;
        for i in 0..count {
            x.tick()?;
            let frame = self.frame(partition, i, offsets);
            if self.exclude != Exclude::Nothing {
                let mut aggregate = make(collation);
                for row in frame.filter(|r| !self.is_excluded(partition, i, *r)) {
                    args(row).map_or(Ok(()), |a| aggregate.step(a))?;
                }
                out.push(aggregate.value()?);
                continue;
            }
            if frame == inside && i > 0 {
                out.push(out[i - 1].clone());
                continue;
            }
            let mut fits =
                frame.start >= inside.start && frame.end >= inside.end && frame.start <= inside.end;
            while fits && inside.start < frame.start {
                fits = args(inside.start).map_or(Ok(true), |a| aggregate.undo(a))?;
                inside.start += 1;
            }
            if !fits {
                aggregate = make(collation);
                inside = frame.start..frame.start;
            }
            for row in inside.end..frame.end {
                args(row).map_or(Ok(()), |a| aggregate.step(a))?;
            }
            inside = frame;
            out.push(aggregate.value()?);
        }
        Ok(out)
    }
}

fn ntile(i: i64, count: i64, parts: i64) -> i64 {
    let size = count / parts;
    if size == 0 {
        return i + 1;
    }
    let large = count - parts * size;
    if i < large * (size + 1) { i / (size + 1) + 1 } else { large + (i - large * (size + 1)) / size + 1 }
}

impl Partition<'_> {
    fn new(rows: &[Row], all_equal: bool) -> Partition<'_> {
        let mut groups: Vec<Range<usize>> = Vec::new();
        let mut group_of = Vec::with_capacity(rows.len());
        for i in 0..rows.len() {
            match groups.last_mut() {
                Some(last) if all_equal || rows[i].order == rows[last.start].order => last.end = i + 1,
                _ => groups.push(i..i + 1),
            }
            group_of.push(groups.len() - 1);
        }
        let peers = group_of.iter().map(|g| groups[*g].clone()).collect();
        Partition { rows, peers, group_of, groups }
    }

    /// Where a frame starts, or ends, a number of rows, groups or units of the order away from a row.
    fn edge(&self, unit: FrameUnit, i: usize, offset: &Value, before: bool, is_start: bool) -> usize {
        let count = self.rows.len();
        let by = usize::try_from(offset.to_int()).unwrap_or(0);
        match unit {
            FrameUnit::Rows => {
                let end = usize::from(!is_start);
                if before { (i + end).saturating_sub(by) } else { (i + end).saturating_add(by).min(count) }
            }
            FrameUnit::Groups => {
                let own = self.group_of[i];
                let group = if before {
                    own.checked_sub(by)
                } else {
                    own.checked_add(by).filter(|g| *g < self.groups.len())
                };
                match group {
                    Some(group) if is_start => self.groups[group].start,
                    Some(group) => self.groups[group].end,
                    None if before => 0,
                    None => count,
                }
            }
            FrameUnit::Range => {
                let (Some(own), Some(part)) =
                    (self.rows[i].order.values.first(), self.rows[i].order.parts.first())
                else {
                    return if is_start { 0 } else { count };
                };
                if !matches!(own, Value::Int(_) | Value::Real(_)) {
                    // Only numbers have a distance. All others are together with their equals.
                    return if is_start { self.peers[i].start } else { self.peers[i].end };
                }
                let sign = if before != part.part.descending {
                    crate::parse::ast::Binary::Sub
                } else {
                    crate::parse::ast::Binary::Add
                };
                let limit = super::eval::math(sign, own.clone(), offset.clone()).unwrap_or_default();
                let order = |row: &Row| part.compare(&row.order.values[0], &limit);
                if is_start {
                    self.rows.partition_point(|r| order(r) == Ordering::Less)
                } else {
                    self.rows.partition_point(|r| order(r) != Ordering::Greater)
                }
            }
        }
    }
}
