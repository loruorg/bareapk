//! Chooses the order of the tables and the way to the rows of each.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::Compiler;
use super::access::{Candidate, Step, TableInfo, Way};
use super::from::{Draft, DraftInput, Tables};
use super::terms::{self, Mask, Term};
use crate::error::{Error, Result};
use crate::exec::eval::Ex;
use crate::exec::plan::{AggregateCall, Body, Edge, Field, Input, Level, Path, Query, Select, WindowStep};
use crate::key::SortPart;
use crate::parse::ast::Join;
use crate::schema::Table;
use crate::value::{Affinity, Value};

/// How many partial orders of tables the search keeps.
const WIDTH: usize = 18;

/// What would be good for the rest of the query.
pub(super) enum Wish {
    Nothing,
    /// Rows in this order.
    Order(Vec<(Ex, SortPart)>),
    /// Rows with the same values one after the other.
    Group(Vec<(Ex, SortPart)>),
    /// The first row with a value decides, for `min` and `max`.
    First(Vec<(Ex, SortPart)>),
}

impl Wish {
    pub fn is_group(&self) -> bool {
        matches!(self, Wish::Group(_))
    }

    fn terms(&self) -> &[(Ex, SortPart)] {
        match self {
            Wish::Nothing => &[],
            Wish::Order(terms) | Wish::Group(terms) | Wish::First(terms) => terms,
        }
    }
}

impl WindowStep {
    /// Calls `see` with each slot that the step reads or writes.
    pub(super) fn slots(&self, see: &mut dyn FnMut(usize)) {
        self.partition.iter().chain(&self.order).for_each(|e| e.slots(see));
        for edge in [&self.start, &self.end] {
            if let Edge::Before(ex) | Edge::After(ex) = edge {
                ex.slots(see);
            }
        }
        for call in &self.calls {
            see(call.slot);
            call.args.iter().chain(&call.filter).for_each(|e| e.slots(see));
        }
    }
}

impl Query {
    /// How many rows the planner expects.
    pub(super) fn estimate(&self) -> f64 {
        let limit = |limit: &Option<Ex>| match limit {
            Some(Ex::Const(Value::Int(n))) if *n >= 0 => *n as f64,
            _ => f64::MAX,
        };
        match &self.body {
            Body::Select(select) => {
                let rows = if select.group.as_ref().is_some_and(|g| g.keys.is_empty()) {
                    1.0
                } else if select.values.is_empty() {
                    select.estimate
                } else {
                    select.values.len() as f64
                };
                rows.min(limit(&select.tail.limit))
            }
            Body::Compound(compound) => {
                let sum =
                    compound.first.estimate() + compound.rest.iter().map(|(_, q)| q.estimate()).sum::<f64>();
                sum.min(limit(&compound.tail.limit))
            }
            Body::Recursive(recursive) => {
                (recursive.first.estimate() * 10.0).min(limit(&recursive.tail.limit))
            }
        }
    }
}

/// A table and the way to its rows.
type Choice = (usize, Candidate);

/// Some tables in the order in which they are read.
#[derive(Clone)]
struct Partial {
    /// Places in the list of all choices.
    tables: Vec<usize>,
    mask: Mask,
    cost: f64,
    rows: f64,
}

/// What the order of the rows says about a wish.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Sorted {
    Yes,
    /// With more tables it can still be right.
    Open,
    No,
}

/// Compares the order in which rows come with a wish. Gives also which tables must be read backward.
fn is_sorted(
    tables: &[&Choice],
    wish: &[(Ex, SortPart)],
    fixed: &[Ex],
    can_reverse: bool,
) -> (Sorted, Vec<bool>) {
    let mut backward = vec![false; tables.len()];
    let is_fixed = |ex: &Ex| fixed.contains(ex) || terms::is_fixed(ex);
    let mut next = 0;
    let skip = |next: &mut usize| {
        while wish.get(*next).is_some_and(|(ex, _)| is_fixed(ex)) {
            *next += 1;
        }
    };
    skip(&mut next);
    for (place, (_, table)) in tables.iter().enumerate() {
        if next == wish.len() {
            break;
        }
        if table.is_single {
            continue;
        }
        let mut direction = None;
        let mut complete = true;
        for step in &table.steps {
            let Some((ex, part)) = wish.get(next) else { break };
            if step.is_fixed || is_fixed(&step.ex) && *ex != step.ex {
                continue;
            }
            let fits = *ex == step.ex && is_same_order(step, part);
            let reverse = step.part.descending != part.part.descending;
            if !fits || direction.is_some_and(|d| d != reverse) || reverse && !can_reverse {
                complete = false;
                break;
            }
            direction = Some(reverse);
            next += 1;
            skip(&mut next);
        }
        backward[place] = direction == Some(true);
        if next == wish.len() {
            break;
        }
        if !complete || !table.is_unique {
            return (Sorted::No, backward);
        }
    }
    (if next == wish.len() { Sorted::Yes } else { Sorted::Open }, backward)
}

fn is_same_order(step: &Step, part: &SortPart) -> bool {
    step.part.collation == part.part.collation && part.nulls_first.is_none()
}

/// The tables that must be read before each one.
fn prerequisites(drafts: &[Draft]) -> Vec<Mask> {
    let (mut before, mut fixed): (Mask, Mask) = (0, 0);
    let mut out = Vec::with_capacity(drafts.len());
    for (i, draft) in drafts.iter().enumerate() {
        match draft.join {
            Join::Inner => out.push(fixed),
            Join::Cross | Join::Left => out.push(before),
            Join::Right | Join::Full => {
                out.push(before);
                // Nothing moves over such a join.
                fixed = before | 1 << i;
            }
        }
        before |= 1 << i;
    }
    out
}

impl Compiler<'_> {
    pub(super) fn wish(
        &self,
        plan: &Select,
        order: &[(Ex, SortPart)],
        keys: &[(Ex, SortPart)],
        calls: &[AggregateCall],
        is_grouped: bool,
    ) -> Wish {
        if is_grouped {
            if !keys.is_empty() {
                return Wish::Group(keys.to_vec());
            }
            if let [call] = calls
                && call.chooses_row
                && call.filter.is_none()
            {
                let part = SortPart::new(call.collation.clone(), call.function.name == "max");
                return Wish::First(vec![(call.args[0].clone(), part)]);
            }
            return Wish::Nothing;
        }
        if !plan.windows.is_empty() || order.is_empty() {
            return Wish::Nothing;
        }
        Wish::Order(order.to_vec())
    }

    /// Plans the join. Gives true if the rows come as wished.
    pub(super) fn join(
        &mut self,
        tables: Tables,
        used: &[usize],
        wish: &Wish,
        plan: &mut Select,
    ) -> Result<bool> {
        let Tables { mut drafts, conditions, on, .. } = tables;
        if drafts.len() > 64 {
            return Err(Error::sql("at most 64 tables in a join"));
        }
        let has_right = drafts.iter().any(|d| matches!(d.join, Join::Right | Join::Full));
        let mut all = Vec::with_capacity(conditions.len() + on.len());
        let conditions = conditions.into_iter().map(|ex| (ex, None));
        for (ex, place) in on.into_iter().map(|(ex, i)| (ex, Some(i))).chain(conditions) {
            let ex = terms::or_to_list(terms::push_not(ex), &mut || self.cache());
            let mut mask = terms::mask(&ex, &drafts);
            if let (true, Some(place)) = (has_right, place) {
                mask |= 1 << place;
            }
            if mask == 0 {
                if !ex.is_volatile() || drafts.is_empty() {
                    plan.before.push(ex);
                    continue;
                }
                // It has another value for each row.
                mask = Mask::MAX >> (64 - drafts.len());
            }
            all.push(Term { ex, mask, join: None, is_on: place.is_some() });
        }
        plan.before.sort_by(terms::by_cost);
        if !has_right {
            for draft in drafts.iter_mut().filter(|d| d.join == Join::Left) {
                if all.iter().any(|t| terms::rejects_null(&t.ex, draft)) {
                    // Rows without a partner would not pass, so this is an inner join.
                    draft.join = Join::Inner;
                    for ex in std::mem::take(&mut draft.on) {
                        all.push(Term { ex, mask: 0, join: None, is_on: false });
                    }
                }
            }
            for i in 0..all.len() {
                if all[i].mask == 0 {
                    all[i].mask = terms::mask(&all[i].ex, &drafts);
                }
            }
        }
        for i in 0..drafts.len() {
            for ex in std::mem::take(&mut drafts[i].on) {
                let ex = terms::or_to_list(ex, &mut || self.cache());
                let mask = terms::mask(&ex, &drafts) | 1 << i;
                all.push(Term { ex, mask, join: Some(i), is_on: false });
            }
        }
        let infos = self.table_infos(&drafts, &all, used, has_right)?;
        if drafts.is_empty() {
            plan.estimate = 1.0;
            return Ok(true);
        }
        let fixed = fixed_values(&all);
        let (best, rows) = search(&drafts, &infos, &all, wish, &fixed, plan)?;
        let can_reverse = !wish.is_group();
        let (sorted, backward) =
            is_sorted(&best.iter().collect::<Vec<_>>(), wish.terms(), &fixed, can_reverse);
        plan.estimate = rows;
        self.levels(drafts, infos, all, best, &backward, used, plan)?;
        Ok(sorted == Sorted::Yes && !matches!(wish, Wish::Nothing) && !has_right)
    }

    fn table_infos(
        &mut self,
        drafts: &[Draft],
        terms: &[Term],
        used: &[usize],
        has_right: bool,
    ) -> Result<Vec<TableInfo>> {
        let mut out = Vec::with_capacity(drafts.len());
        for (i, draft) in drafts.iter().enumerate() {
            let mut info = TableInfo::of_rows(TableInfo::guess_rows(draft));
            let is_kept = matches!(draft.join, Join::Right | Join::Full);
            if !is_kept {
                info.indexes = self.index_infos(draft)?;
            }
            if let DraftInput::Table { db, table } = &draft.input
                && let Some(primary) = table.primary()
            {
                info.primary_order = Some(self.key_order(*db, primary)?);
            }
            info.used = used.iter().copied().filter(|s| draft.slots.contains(s)).collect();
            for (number, term) in terms.iter().enumerate() {
                let is_own = match term.join {
                    Some(join) => join == i,
                    // A condition after an outer join does not choose the rows that can match.
                    None => draft.join != Join::Left && !has_right,
                };
                if is_own && !is_kept {
                    terms::constraints(number, term, i, drafts, &mut info.constraints);
                }
            }
            out.push(info);
        }
        Ok(out)
    }

    /// Makes the steps of the plan.
    #[expect(clippy::too_many_arguments, reason = "everything that the planner has found")]
    fn levels(
        &mut self,
        drafts: Vec<Draft>,
        infos: Vec<TableInfo>,
        terms: Vec<Term>,
        best: Vec<Choice>,
        backward: &[bool],
        used: &[usize],
        plan: &mut Select,
    ) -> Result<()> {
        let mut drafts: Vec<Option<Draft>> = drafts.into_iter().map(Some).collect();
        let mut open: Vec<bool> = vec![true; terms.len()];
        let mut needed: HashSet<usize> = used.iter().copied().collect();
        for (_, candidate) in &best {
            candidate.done.iter().for_each(|t| open[*t] = false);
        }
        for (term, _) in terms.iter().zip(&open).filter(|(_, open)| **open) {
            term.ex.slots(&mut |s| {
                needed.insert(s);
            });
        }
        // Values that a path compares with come from the tables before it.
        for (i, candidate) in &best {
            for constraint in &infos[*i].constraints {
                if candidate.done.contains(&constraint.term) {
                    constraint_slots(constraint, &mut |s| {
                        needed.insert(s);
                    });
                }
            }
        }
        let last_right = best.iter().rposition(|(i, _)| {
            drafts[*i].as_ref().is_some_and(|d| matches!(d.join, Join::Right | Join::Full))
        });
        let mut seen: Mask = 0;
        for (place, (i, candidate)) in best.iter().enumerate() {
            let Some(draft) = drafts[*i].take() else { return Err(Error::corrupt()) };
            seen |= 1 << i;
            let is_outer = matches!(draft.join, Join::Left | Join::Right | Join::Full);
            let (mut checks, mut filter) = (Vec::new(), Vec::new());
            for (number, term) in terms.iter().enumerate() {
                let is_ready = term.mask & !seen == 0
                    && last_right.is_none_or(|r| term.join.is_some() || term.is_on || r <= place);
                if !open[number] || !is_ready || term.join.is_some_and(|j| j != *i) {
                    continue;
                }
                open[number] = false;
                // The path of this table can still need the term.
                let ex = term.ex.clone();
                if term.join.is_none() && (is_outer || last_right == Some(place) && !term.is_on) {
                    filter.push(ex)
                } else {
                    checks.push(ex)
                }
            }
            checks.sort_by(terms::by_cost);
            filter.sort_by(terms::by_cost);
            let place = (*i, place == 0, backward[place]);
            let level = self.level(draft, place, &infos[*i], candidate, &terms, (checks, filter), &needed)?;
            plan.levels.push(level);
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "everything that the planner has found")]
    fn level(
        &mut self,
        draft: Draft,
        (own, is_first, reverse): (usize, bool, bool),
        info: &TableInfo,
        candidate: &Candidate,
        terms: &[Term],
        (checks, filter): (Vec<Ex>, Vec<Ex>),
        needed: &HashSet<usize>,
    ) -> Result<Level> {
        let mut level = Level {
            label: draft.label.clone(),
            join: draft.join,
            slots: draft.slots.clone(),
            cursor: self.cursor(),
            first: Vec::new(),
            first_from_index: false,
            checks,
            then: Vec::new(),
            late_checks: Vec::new(),
            filter,
            matched: None,
            input: Input::Current { cache: 0, lookup: None },
        };
        let is_kept = matches!(draft.join, Join::Right | Join::Full);
        if is_kept {
            level.matched = Some(self.cache());
        }
        let mut caches = Vec::new();
        let base = self.size.caches;
        let mut new_cache = || {
            caches.push(base + caches.len());
            base + caches.len() - 1
        };
        let lookup = match &candidate.way {
            Way::Lookup(keys) if !matches!(draft.input, DraftInput::Table { .. }) => {
                Some(info.make_lookup(keys, &draft, &mut new_cache)?)
            }
            _ => None,
        };
        level.input = match &draft.input {
            DraftInput::Table { db, table } if is_kept => {
                self.size.caches += caches.len();
                let query = self.whole_table(*db, table)?;
                Input::Rows { query: std::sync::Arc::new(query), cache: self.cache(), lookup: None }
            }
            DraftInput::Table { db, table } => {
                let path = info.path(&candidate.way, table, &draft, own, terms, reverse, &mut new_cache)?;
                self.size.caches += caches.len();
                self.fields(&mut level, table, &path, &draft, needed)?;
                Input::Table { db: *db, table: table.clone(), path }
            }
            DraftInput::Query { query, shared, correlated } => {
                self.size.caches += caches.len();
                match shared {
                    Some(cache) => Input::Rows { query: query.clone(), cache: *cache, lookup },
                    None if is_first && !is_kept && lookup.is_none() => Input::Pipe(query.clone()),
                    None => {
                        let cache = self.cache();
                        if *correlated {
                            self.resets.push(cache);
                            self.resets.extend(lookup.as_ref().map(|l| l.cache));
                        }
                        Input::Rows { query: query.clone(), cache, lookup }
                    }
                }
            }
            DraftInput::Current(cache) => {
                self.size.caches += caches.len();
                // The rows change with each step, so an index of them would be old.
                Input::Current { cache: *cache, lookup: None }
            }
            DraftInput::Virtual { db, table } => {
                let Way::Virtual(plan, used) = &candidate.way else { return Err(Error::corrupt()) };
                let args = used.iter().map(|u| info.value_of(*u)).collect::<Result<Vec<_>>>()?;
                Input::Virtual { db: *db, table: table.clone(), plan: plan.clone(), args }
            }
        };
        if let (Input::Current { .. }, Way::Lookup(keys)) = (&level.input, &candidate.way) {
            // Without the index its conditions must be checked.
            for key in keys {
                level.checks.push(info.condition(*key)?);
            }
        }
        Ok(level)
    }

    /// `SELECT *` with the row number, for a table whose rows are kept.
    fn whole_table(&mut self, db: usize, table: &std::sync::Arc<Table>) -> Result<Query> {
        let slots = self.slots(table.columns.len() + 1);
        let draft = Draft {
            label: table.name.clone(),
            slots: slots.clone(),
            input: DraftInput::Table { db, table: table.clone() },
            join: Join::Inner,
            on: Vec::new(),
            hint: None,
        };
        let used: Vec<usize> = slots.clone().collect();
        let mut plan = Select { outputs: slots.map(Ex::Slot).collect(), ..Select::default() };
        let tables = Tables { drafts: vec![draft], ..Tables::default() };
        self.join(tables, &used, &Wish::Nothing, &mut plan)?;
        Ok(Query { columns: Vec::new(), body: Body::Select(Box::new(plan)) })
    }

    /// Says which values are taken from the row, and when.
    fn fields(
        &mut self,
        level: &mut Level,
        table: &Table,
        path: &Path,
        draft: &Draft,
        needed: &HashSet<usize>,
    ) -> Result<()> {
        let stored = table.stored();
        let mut wanted: Vec<usize> = Vec::new();
        for column in 0..table.columns.len() {
            // An index that is made at run time needs its own columns also.
            let is_key =
                matches!(path, Path::Lookup(lookup, _) if lookup.keys.iter().any(|(c, ..)| *c == column));
            let is_needed = is_key || needed.contains(&(draft.slots.start + column));
            if is_needed && table.rowid_column != Some(column) {
                wanted.push(column);
            }
        }
        let field = |column: usize, position: usize, default: Value| Field {
            position,
            slot: draft.slots.start + column,
            is_real: table.columns[column].affinity == Affinity::Real,
            default,
        };
        let mut defaults = Vec::with_capacity(wanted.len());
        for column in &wanted {
            defaults.push(match &table.columns[*column].default {
                Some((expr, _)) => match self.expr(expr) {
                    Ok(super::Typed { ex: Ex::Const(value), .. }) => {
                        value.apply(table.columns[*column].affinity)
                    }
                    _ => Value::Null,
                },
                None => Value::Null,
            });
        }
        let row_fields: Vec<(usize, Field)> = wanted
            .iter()
            .zip(defaults)
            .filter_map(|(c, d)| Some((*c, field(*c, stored.iter().position(|s| s == c)?, d))))
            .collect();
        let checked: HashSet<usize> = {
            let mut out = HashSet::new();
            level.checks.iter().for_each(|e| {
                e.slots(&mut |s| {
                    out.insert(s);
                });
            });
            out
        };
        let by_position = |fields: &mut Vec<Field>| fields.sort_by_key(|f| f.position);
        if let Path::Index(index) = path {
            let place = |column: usize| index.index.place_of(column);
            if index.covering {
                level.first =
                    wanted.iter().filter_map(|c| Some(field(*c, place(*c)?, Value::Null))).collect();
                by_position(&mut level.first);
                return Ok(());
            }
            // Conditions that the index alone can check save the search of the row.
            let rowid = draft.slots.end - 1;
            let in_index = |s: usize| {
                s == rowid && table.has_rowid()
                    || !draft.slots.contains(&s)
                    || s < rowid && place(s - draft.slots.start).is_some()
            };
            let (early, late): (Vec<Ex>, Vec<Ex>) =
                std::mem::take(&mut level.checks).into_iter().partition(|e| {
                    let mut fits = !e.has_plan();
                    e.slots(&mut |s| fits &= in_index(s));
                    fits
                });
            level.late_checks = late;
            if !early.is_empty() {
                level.first_from_index = true;
                let mut slots = HashSet::new();
                early.iter().for_each(|e| {
                    e.slots(&mut |s| {
                        slots.insert(s);
                    });
                });
                level.first = wanted
                    .iter()
                    .filter(|c| slots.contains(&(draft.slots.start + **c)))
                    .filter_map(|c| Some(field(*c, place(*c)?, Value::Null)))
                    .collect();
                by_position(&mut level.first);
                level.checks = early;
            }
            level.then = row_fields.into_iter().map(|(_, f)| f).collect();
            by_position(&mut level.then);
            return Ok(());
        }
        let (first, then): (Vec<_>, Vec<_>) =
            row_fields.into_iter().partition(|(_, f)| checked.contains(&f.slot));
        level.first = first.into_iter().map(|(_, f)| f).collect();
        level.then = then.into_iter().map(|(_, f)| f).collect();
        by_position(&mut level.first);
        by_position(&mut level.then);
        Ok(())
    }
}

impl Level {
    /// The tree with all rows, or the smallest index that has an entry for each of them.
    pub(super) fn whole_tree(&self) -> Option<(usize, u32)> {
        let Input::Table { db, table, path } = &self.input else { return None };
        match path {
            Path::Scan { .. } => {
                let index = table.indexes.iter().find(|i| i.filter.is_none() && i.root > 1);
                Some((*db, index.map_or(table.root, |i| i.root)))
            }
            Path::Index(index) if index.equal.is_empty() && index.low.is_none() && index.high.is_none() => {
                index.index.filter.is_none().then_some((*db, index.index.root))
            }
            _ => None,
        }
    }
}

fn constraint_slots(constraint: &terms::Constraint, see: &mut dyn FnMut(usize)) {
    use crate::exec::plan::KeyValue;
    use terms::ConstraintKind;
    match &constraint.kind {
        ConstraintKind::Equal(KeyValue::One(ex) | KeyValue::Is(ex)) => ex.slots(see),
        ConstraintKind::Equal(KeyValue::Many(set, _)) | ConstraintKind::Many(KeyValue::Many(set, _), _) => {
            Ex::In(Box::new((**set).clone())).slots(see);
        }
        ConstraintKind::Many(KeyValue::One(ex) | KeyValue::Is(ex), _) => ex.slots(see),
        ConstraintKind::Low(bound) | ConstraintKind::High(bound) => {
            bound.value.iter().for_each(|v| v.slots(see))
        }
    }
}

/// Columns that a condition makes equal to a constant. They say nothing about the order.
fn fixed_values(terms: &[Term]) -> Vec<Ex> {
    let mut out = Vec::new();
    for term in terms.iter().filter(|t| t.join.is_none()) {
        if let Ex::Compare(compare) = &term.ex
            && compare.operator == crate::parse::ast::Binary::Eq
        {
            for (a, b) in [(&compare.left, &compare.right), (&compare.right, &compare.left)] {
                if matches!(a, Ex::Slot(_)) && terms::is_fixed(b) {
                    out.push(a.clone());
                }
            }
        }
    }
    out
}

/// Finds a cheap order of the tables. Gives also how many rows come out.
fn search(
    drafts: &[Draft],
    infos: &[TableInfo],
    terms: &[Term],
    wish: &Wish,
    fixed: &[Ex],
    plan: &Select,
) -> Result<(Vec<Choice>, f64)> {
    let before = prerequisites(drafts);
    let limit = match &plan.tail.limit {
        Some(Ex::Const(Value::Int(n))) if *n >= 0 => *n as f64,
        _ => f64::MAX,
    };
    let (can_reverse, wishes_order) = (!wish.is_group(), !matches!(wish, Wish::Nothing));
    // Tables that have nothing to do with a table do not change the ways to its rows.
    let related: Vec<Mask> = (0..drafts.len())
        .map(|i| {
            let own = terms.iter().filter(|t| t.mask & 1 << i != 0).fold(0, |m, t| m | t.mask);
            infos[i].constraints.iter().fold(own, |m, c| m | c.needs)
        })
        .collect();
    let mut choices: Vec<Choice> = Vec::new();
    let mut known: HashMap<(usize, Mask), Range<usize>> = HashMap::new();
    let state = |choices: &[Choice], tables: &[usize]| {
        if !wishes_order {
            return Sorted::Yes;
        }
        let tables: Vec<&Choice> = tables.iter().map(|t| &choices[*t]).collect();
        is_sorted(&tables, wish.terms(), fixed, can_reverse).0
    };
    let mut level = vec![Partial { tables: Vec::new(), mask: 0, cost: 0.0, rows: 1.0 }];
    for _ in 0..drafts.len() {
        let mut next: Vec<Partial> = Vec::new();
        let mut places: HashMap<(Mask, Sorted), usize> = HashMap::new();
        for partial in &level {
            for (i, draft) in drafts.iter().enumerate() {
                if partial.mask & 1 << i != 0 || before[i] & !partial.mask != 0 {
                    continue;
                }
                let available = partial.mask & related[i];
                let ways = known.entry((i, available)).or_insert_with(|| {
                    let start = choices.len();
                    let all = infos[i].candidates(draft, i, terms, available, wishes_order);
                    choices.extend(all.into_iter().map(|c| (i, c)));
                    start..choices.len()
                });
                for choice in ways.clone() {
                    let candidate = &choices[choice].1;
                    let mut tables = Vec::with_capacity(drafts.len());
                    tables.extend_from_slice(&partial.tables);
                    tables.push(choice);
                    let new = Partial {
                        cost: partial.cost + candidate.setup + partial.rows * candidate.cost,
                        rows: (partial.rows * candidate.rows).max(1.0),
                        mask: partial.mask | 1 << i,
                        tables,
                    };
                    let sorted = state(&choices, &new.tables);
                    match places.get(&(new.mask, sorted)) {
                        Some(old) if (next[*old].cost, next[*old].rows) <= (new.cost, new.rows) => {}
                        Some(old) => next[*old] = new,
                        None => {
                            places.insert((new.mask, sorted), next.len());
                            next.push(new);
                        }
                    }
                }
            }
        }
        next.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        next.truncate(WIDTH);
        level = next;
    }
    let total = |p: &Partial| {
        if state(&choices, &p.tables) == Sorted::Yes {
            return p.cost;
        }
        p.cost + p.rows * p.rows.min(limit).max(2.0).log2() * 1.2
    };
    let best = level.into_iter().min_by(|a, b| total(a).total_cmp(&total(b)));
    let best = best.ok_or_else(|| Error::sql("no query solution"))?;
    Ok((best.tables.iter().map(|t| choices[*t].clone()).collect(), best.rows))
}
