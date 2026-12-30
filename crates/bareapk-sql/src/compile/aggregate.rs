//! Functions over groups and windows.

use super::{Allow, Compiler, Typed};
use crate::error::{Error, Result};
use crate::exec::eval::Ex;
use crate::exec::plan::{AggregateCall, Edge, WindowCall, WindowStep};
use crate::func::Body;
use crate::key::{SortPart, parts};
use crate::parse::ast::{Bound, Call, Exclude, FrameUnit, OrderTerm, Window};
use crate::schema::same;

impl Compiler<'_> {
    /// Compiles something at a place where other functions are allowed.
    pub(super) fn allowing<T>(&mut self, allow: Allow, inner: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let old = std::mem::replace(&mut self.scope()?.allow, allow);
        let result = inner(self);
        self.scope()?.allow = old;
        result
    }

    pub(super) fn aggregate_call(&mut self, call: &Call, allow: Allow) -> Result<Typed> {
        let name = &call.name;
        let misuse = || Error::sql(format!("misuse of aggregate function {}()", name.to_uppercase()));
        // Without tables of its own columns, an aggregate can belong to a query around this one.
        let owner = self.scopes.len() - 1;
        if matches!(allow, Allow::Nothing | Allow::Inside) {
            return Err(if allow == Allow::Inside { misuse() } else { Error::sql(format!("misuse of aggregate: {}()", name.to_uppercase())) });
        }
        let function = self.core.functions.find(name, call.args.len())?.clone();
        let is_min_max = matches!(function.name.as_str(), "min" | "max");
        let (args, filter, order) = self.allowing(Allow::Inside, |c| {
            let args = c.exprs(&call.args)?;
            let filter = call.filter.as_ref().map(|f| c.expr(f)).transpose()?;
            let order = c.sort_terms(&call.order)?;
            Ok((args, filter, order))
        })?;
        if call.distinct && args.len() != 1 && !(args.len() == 2 && matches!(args[1].ex, Ex::Const(_))) {
            return Err(Error::sql("DISTINCT aggregates must have exactly one argument"));
        }
        let collation = args.first().and_then(|a| a.collation.clone()).unwrap_or_default();
        let mut args = args;
        if function.name.starts_with("json_group") {
            // These functions must know if their value is JSON already.
            let is_json = args.last().is_some_and(|a| self.is_json(&a.ex));
            args.push(Typed::constant(is_json));
        }
        let own = AggregateCall {
            function,
            distinct: call.distinct.then(|| parts([collation.clone()])),
            args: args.into_iter().map(|a| a.ex).collect(),
            collation,
            order,
            filter: filter.map(|f| f.ex),
            slot: 0,
            chooses_row: is_min_max && call.args.len() == 1,
        };
        let known = self.scopes[owner].calls.iter().find(|c| **c == own).map(|c| c.slot);
        let slot = match known {
            Some(slot) => slot,
            None => {
                let slot = self.slots(1).start;
                self.scopes[owner].calls.push(AggregateCall { slot, ..own });
                slot
            }
        };
        Ok(Typed::plain(Ex::Slot(slot)))
    }

    /// The terms of an `ORDER BY` that knows only columns.
    pub(super) fn sort_terms(&mut self, terms: &[OrderTerm]) -> Result<Vec<(Ex, SortPart)>> {
        terms
            .iter()
            .map(|term| {
                let value = self.expr(&term.expr)?;
                Ok((value.ex, sort_part(term, value.collation.unwrap_or_default())))
            })
            .collect()
    }

    fn named_window(&self, name: &str) -> Result<Window> {
        let known = self.scopes.last().and_then(|s| s.named_windows.iter().find(|(n, _)| same(n, name)));
        known.map(|(_, w)| w.clone()).ok_or_else(|| Error::sql(format!("no such window: {name}")))
    }

    /// Puts in what a window takes from the one that it is made of.
    fn full_window(&self, window: &Window, depth: usize) -> Result<Window> {
        let Some(base) = &window.base else { return Ok(window.clone()) };
        if depth > 20 {
            return Err(Error::sql(format!("no such window: {base}")));
        }
        let named = self.named_window(base)?;
        let mut full = self.full_window(&named, depth + 1)?;
        if window.is_name {
            return Ok(full);
        }
        let wrong = |what: &str| Err(Error::sql(format!("cannot override {what} of window: {base}")));
        if !window.partition.is_empty() {
            return wrong("PARTITION clause");
        }
        if !window.order.is_empty() && !full.order.is_empty() {
            return wrong("ORDER BY clause");
        }
        if full.frame.is_some() {
            return wrong("frame specification");
        }
        if !window.order.is_empty() {
            full.order.clone_from(&window.order);
        }
        full.frame.clone_from(&window.frame);
        Ok(full)
    }

    pub(super) fn window_call(&mut self, call: &Call) -> Result<Typed> {
        let Some(over) = &call.over else { return Err(Error::sql("no window")) };
        if call.distinct {
            return Err(Error::sql("DISTINCT is not supported for window functions"));
        }
        let window = self.full_window(over, 0)?;
        let function = self.core.functions.find(&call.name, call.args.len())?.clone();
        if call.filter.is_some() && matches!(function.body, Body::Window(_)) {
            return Err(Error::sql("FILTER clause may only be used with aggregate window functions"));
        }
        // Functions over groups can be inside, because the groups come first.
        let mut own = self.allowing(Allow::Aggregates, |c| {
            let partition = c.exprs(&window.partition)?;
            let order = c.sort_terms(&window.order)?;
            let (unit, start, end, exclude) = match &window.frame {
                Some((unit, start, end, exclude)) => (*unit, c.edge(start)?, c.edge(end)?, *exclude),
                None => (FrameUnit::Range, Edge::First, Edge::Current, Exclude::Nothing),
            };
            let has_offset = [&start, &end].iter().any(|e| matches!(e, Edge::Before(_) | Edge::After(_)));
            if unit == FrameUnit::Range && has_offset && order.len() != 1 {
                return Err(Error::sql("RANGE with offset PRECEDING/FOLLOWING requires one ORDER BY expression"));
            }
            if unit == FrameUnit::Groups && order.is_empty() {
                return Err(Error::sql("GROUPS mode requires an ORDER BY clause"));
            }
            Ok(WindowStep {
                partition_parts: parts(partition.iter().map(|p| p.collation.clone().unwrap_or_default())),
                partition: partition.into_iter().map(|p| p.ex).collect(),
                order_parts: order.iter().map(|(_, p)| p.clone()).collect(),
                order: order.into_iter().map(|(ex, _)| ex).collect(),
                unit,
                start,
                end,
                exclude,
                calls: Vec::new(),
            })
        })?;
        let (args, filter) = self.allowing(Allow::Aggregates, |c| {
            Ok((c.exprs(&call.args)?, call.filter.as_ref().map(|f| c.expr(f)).transpose()?))
        })?;
        let mut args = args;
        if function.name.starts_with("json_group") {
            let is_json = args.last().is_some_and(|a| self.is_json(&a.ex));
            args.push(Typed::constant(is_json));
        }
        let slot = self.slots(1).start;
        let collation = args.first().and_then(|a| a.collation.clone()).unwrap_or_default();
        let call = WindowCall {
            function,
            args: args.into_iter().map(|a| a.ex).collect(),
            collation,
            filter: filter.map(|f| f.ex),
            slot,
        };
        let steps = &mut self.scope()?.windows;
        match steps.iter_mut().find(|s| s.is_same(&own)) {
            Some(step) => step.calls.push(call),
            None => {
                own.calls.push(call);
                steps.push(own);
            }
        }
        Ok(Typed::plain(Ex::Slot(slot)))
    }

    fn edge(&mut self, bound: &Bound) -> Result<Edge> {
        Ok(match bound {
            Bound::First => Edge::First,
            Bound::Before(expr) => Edge::Before(self.expr(expr)?.ex),
            Bound::Current => Edge::Current,
            Bound::After(expr) => Edge::After(self.expr(expr)?.ex),
            Bound::Last => Edge::Last,
        })
    }
}

impl WindowStep {
    fn is_same(&self, o: &WindowStep) -> bool {
        self.partition == o.partition
            && self.partition_parts == o.partition_parts
            && self.order == o.order
            && self.order_parts == o.order_parts
            && self.unit == o.unit
            && self.start == o.start
            && self.end == o.end
            && self.exclude == o.exclude
    }
}

pub(super) fn sort_part(term: &OrderTerm, collation: crate::value::Collation) -> SortPart {
    let mut part = SortPart::new(collation, term.descending);
    // `NULL` is the least value, so only the other places need a mark.
    part.nulls_first = term.nulls_first.filter(|first| *first == term.descending);
    part
}
