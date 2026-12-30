//! The ways to the rows of a table, and what they cost.

use std::sync::Arc;

use super::from::{Draft, DraftInput};
use super::terms::{self, Constraint, ConstraintKind, Mask, Term};
use super::{Compiler, Scope};
use crate::error::{Error, Result};
use crate::exec::eval::Ex;
use crate::exec::plan::{Bound, IndexPath, KeyValue, Lookup, Path};
use crate::key::parts;
use crate::parse::ast::IndexHint;
use crate::schema::{Index, IndexKey, Table, same};
use crate::store::record::{KeyOrder, KeyPart};
use crate::value::Affinity;
use crate::virt::{Offer, OfferKind, VirtualPlan};

/// Rows that SQLite expects in a table that nobody counted.
const UNKNOWN_ROWS: f64 = 1_048_576.0;

/// An index and what its terms mean for one table of a query.
pub(super) struct IndexInfo {
    pub index: Arc<Index>,
    pub order: Arc<KeyOrder>,
    /// The values of the entries, without the row number at the end.
    pub values: Vec<Ex>,
    pub affinities: Vec<Affinity>,
    pub filter: Vec<Ex>,
}

/// A table of a join with everything that the planner knows about it.
pub(super) struct TableInfo {
    pub rows: f64,
    pub indexes: Vec<IndexInfo>,
    pub constraints: Vec<Constraint>,
    /// Slots that something else than the conditions reads.
    pub used: Vec<usize>,
    /// The order of the rows of a table without row numbers.
    pub primary_order: Option<Arc<KeyOrder>>,
}

/// How a path is made when it is chosen.
#[derive(Clone, Debug)]
pub(super) enum Way {
    Scan,
    /// The place of the constraint in the list.
    Rowid(usize),
    RowidRange(Option<usize>, Option<usize>),
    Index {
        index: usize,
        equal: Vec<usize>,
        low: Option<usize>,
        high: Option<usize>,
        covering: bool,
    },
    /// Paths for the alternatives of a term.
    Any(usize),
    Lookup(Vec<usize>),
    Virtual(VirtualPlan, Vec<usize>),
}

/// One column of the order in which rows come.
#[derive(Clone, Debug)]
pub(super) struct Step {
    pub ex: Ex,
    pub part: KeyPart,
    /// All rows have the same value.
    pub is_fixed: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub way: Way,
    pub setup: f64,
    /// For one run.
    pub cost: f64,
    pub rows: f64,
    /// The terms that need no check.
    pub done: Vec<usize>,
    pub steps: Vec<Step>,
    /// No two rows are equal in all steps.
    pub is_unique: bool,
    /// There is one row at most.
    pub is_single: bool,
}

fn log(rows: f64) -> f64 {
    rows.max(2.0).log2()
}

/// Rows with the same first `equal` values, for an index that nobody counted.
fn default_rows(index: &Index, equal: usize) -> f64 {
    if index.unique && equal >= index.terms.len() {
        return 1.0;
    }
    if let Some(rows) = index.stats.as_ref().and_then(|s| s.get(equal - 1)) {
        return rows.max(1.0);
    }
    [10.0, 9.2, 8.0, 7.0, 6.5].get(equal - 1).copied().unwrap_or(5.0)
}

impl Compiler<'_> {
    /// The order of the entries of an index.
    pub(crate) fn key_order(&self, db: usize, index: &Index) -> Result<Arc<KeyOrder>> {
        let part = |t: &crate::schema::IndexTerm| {
            Ok(KeyPart { collation: self.core.functions.collation(&t.collation)?, descending: t.descending })
        };
        let parts = index.terms.iter().map(part).collect::<Result<_>>()?;
        Ok(Arc::new(KeyOrder { parts, encoding: self.core.dbs[db].encoding }))
    }

    pub(super) fn index_infos(&mut self, draft: &Draft) -> Result<Vec<IndexInfo>> {
        let DraftInput::Table { db, table } = &draft.input else { return Ok(Vec::new()) };
        let mut out = Vec::with_capacity(table.indexes.len());
        for index in &table.indexes {
            match &draft.hint {
                Some(IndexHint::NoIndex) if table.primary().is_none_or(|p| p.name != index.name) => continue,
                Some(IndexHint::Use(name)) if !same(name, &index.name) => continue,
                _ => {}
            }
            // An index with an order that nobody knows is of no use for reading.
            let Ok(order) = self.key_order(*db, index) else { continue };
            let has_text =
                index.filter.is_some() || index.terms.iter().any(|t| matches!(t.key, IndexKey::Expr(_)));
            if has_text {
                let source = self.row_source(table, &table.name, draft.slots.clone())?;
                self.scopes.push(Scope { sources: vec![source], jump: Some(0), ..Scope::default() });
            }
            let mut values = Vec::with_capacity(index.terms.len());
            let mut affinities = Vec::with_capacity(index.terms.len());
            let mut filter = Vec::new();
            let result: Result<()> = (|| {
                for term in index.terms.iter().chain(&index.extra) {
                    let (value, affinity) = match &term.key {
                        IndexKey::Column(i) => {
                            (self.column_ex(table, *i, draft)?, table.columns[*i].affinity)
                        }
                        IndexKey::Expr(expr) => {
                            let value = self.expr(expr)?;
                            (value.ex, value.affinity.unwrap_or_default())
                        }
                    };
                    values.push(value);
                    affinities.push(affinity);
                }
                if let Some(expr) = &index.filter {
                    self.expr(expr)?.ex.split_and(&mut filter);
                }
                Ok(())
            })();
            if has_text {
                self.scopes.pop();
            }
            result?;
            out.push(IndexInfo { index: index.clone(), order, values, affinities, filter });
        }
        if let (Some(IndexHint::Use(name)), true) = (&draft.hint, out.is_empty()) {
            return Err(Error::sql(format!("no such index: {name}")));
        }
        Ok(out)
    }

    fn column_ex(&mut self, table: &Table, column: usize, draft: &Draft) -> Result<Ex> {
        if table.columns[column].is_virtual() {
            let source = self.row_source(table, &table.name, draft.slots.clone())?;
            return Ok(source.columns[column].value.ex.clone());
        }
        Ok(if table.rowid_column == Some(column) {
            Ex::Slot(draft.slots.end - 1)
        } else {
            Ex::Slot(draft.slots.start + column)
        })
    }
}

impl TableInfo {
    pub fn of_rows(rows: f64) -> TableInfo {
        TableInfo {
            rows,
            indexes: Vec::new(),
            constraints: Vec::new(),
            used: Vec::new(),
            primary_order: None,
        }
    }

    pub fn guess_rows(draft: &Draft) -> f64 {
        match &draft.input {
            DraftInput::Table { table, .. } => table.row_count.unwrap_or(UNKNOWN_ROWS),
            DraftInput::Query { query, .. } => query.estimate(),
            DraftInput::Current(_) => 1.0,
            DraftInput::Virtual { .. } => UNKNOWN_ROWS,
        }
    }

    /// Whether an index has all values that the query needs from the table.
    fn covers(&self, info: &IndexInfo, draft: &Draft, own: usize, terms: &[Term], done: &[usize]) -> bool {
        let rowid = draft.slots.end - 1;
        let has = |slot: usize| slot == rowid || info.values.iter().any(|v| *v == Ex::Slot(slot));
        let mut covers = self.used.iter().all(|s| has(*s));
        for (i, term) in terms.iter().enumerate() {
            if covers && term.mask & 1 << own != 0 && !done.contains(&i) {
                term.ex.slots(&mut |s| covers &= !draft.slots.contains(&s) || has(s));
            }
        }
        covers
    }

    /// The terms that this table can use when some others are read already.
    fn usable(&self, available: Mask) -> impl Iterator<Item = (usize, &Constraint)> {
        self.constraints.iter().enumerate().filter(move |(_, c)| c.needs & !available == 0)
    }

    /// All ways to the rows of a table, if the tables in `available` are read before it.
    pub fn candidates(
        &self,
        draft: &Draft,
        own: usize,
        terms: &[Term],
        available: Mask,
        wishes_order: bool,
    ) -> Vec<Candidate> {
        let mut out = Vec::new();
        match &draft.input {
            // Its rows are kept, because those without a partner come later.
            _ if matches!(draft.join, crate::parse::ast::Join::Right | crate::parse::ast::Join::Full) => {
                return vec![self.scan(self.rows)];
            }
            DraftInput::Table { table, .. } => {
                self.table_ways(table, draft, own, terms, available, wishes_order, &mut out)
            }
            DraftInput::Virtual { table, .. } => self.virtual_ways(table, draft, available, &mut out),
            _ => out.push(self.scan(self.rows)),
        }
        if !matches!(draft.input, DraftInput::Virtual { .. }) {
            self.lookup(draft, available, &mut out);
        }
        // Conditions that no index uses leave out some rows also.
        let seen = available | 1 << own;
        for candidate in &mut out {
            for (i, term) in terms.iter().enumerate() {
                let is_new = term.mask & 1 << own != 0 && term.mask & !seen == 0;
                if is_new && !candidate.done.contains(&i) && term.join.is_none_or(|j| j == own) {
                    let is_equal =
                        matches!(&term.ex, Ex::Compare(c) if c.operator == crate::parse::ast::Binary::Eq);
                    candidate.rows *= 0.93;
                    if is_equal {
                        candidate.rows = candidate.rows.min(self.rows * 0.25).max(1.0);
                    }
                }
            }
        }
        out
    }

    fn scan(&self, cost: f64) -> Candidate {
        Candidate {
            way: Way::Scan,
            setup: 0.0,
            cost,
            rows: self.rows,
            done: Vec::new(),
            steps: Vec::new(),
            is_unique: false,
            is_single: false,
        }
    }

    /// Makes an index at run time, if that is better than to look at all rows again and again.
    fn lookup(&self, draft: &Draft, available: Mask, out: &mut Vec<Candidate>) {
        if matches!(draft.hint, Some(_)) {
            return;
        }
        let is_equal = |c: &Constraint| {
            matches!(&c.kind, ConstraintKind::Equal(KeyValue::One(_))) && matches!(c.target, Ex::Slot(_))
        };
        let mut keys: Vec<usize> = Vec::new();
        for (i, constraint) in self.usable(available).filter(|(_, c)| is_equal(c)) {
            if !keys.iter().any(|k| self.constraints[*k].target == constraint.target) {
                keys.push(i);
            }
        }
        if keys.is_empty() || keys.iter().all(|k| self.constraints[*k].needs == 0) {
            return;
        }
        let weight = if matches!(draft.input, DraftInput::Table { .. }) { 7.0 } else { 0.2 };
        out.push(Candidate {
            done: keys.iter().map(|k| self.constraints[*k].term).collect(),
            way: Way::Lookup(keys),
            setup: self.rows * log(self.rows) * weight,
            cost: log(self.rows) + 20.0,
            rows: self.rows.min(20.0),
            steps: Vec::new(),
            is_unique: false,
            is_single: false,
        });
    }

    #[expect(clippy::too_many_arguments, reason = "all that the planner knows about a table")]
    fn table_ways(
        &self,
        table: &Table,
        draft: &Draft,
        own: usize,
        terms: &[Term],
        available: Mask,
        wishes_order: bool,
        out: &mut Vec<Candidate>,
    ) {
        let rowid = Ex::Slot(draft.slots.end - 1);
        let rowid_step = Step { ex: rowid.clone(), part: KeyPart::default(), is_fixed: false };
        if table.has_rowid() {
            if !matches!(draft.hint, Some(IndexHint::Use(_))) {
                let mut scan = self.scan(self.rows * 3.0);
                (scan.steps, scan.is_unique) = (vec![rowid_step.clone()], true);
                out.push(scan);
                self.rowid_ways(&rowid, &rowid_step, available, out);
                if let Some(any) = self.any_way(draft, own, terms, available) {
                    out.push(any);
                }
            }
        }
        for (i, info) in self.indexes.iter().enumerate() {
            let is_primary = !table.has_rowid() && table.primary().is_some_and(|p| p.name == info.index.name);
            if !info.filter.is_empty() {
                let fits = |t: &&Term| t.join.map_or(!is_left(draft), |j| j == own);
                let known: Vec<&Ex> = terms.iter().filter(fits).map(|t| &t.ex).collect();
                if !terms::implies(&known, &info.filter) {
                    continue;
                }
            }
            let mut candidate = self.index_way(i, info, available);
            let Way::Index { equal, low, high, covering, .. } = &mut candidate.way else { continue };
            let is_search = !equal.is_empty() || low.is_some() || high.is_some();
            let tail = if table.has_rowid() { Some(rowid_step.clone()) } else { None };
            *covering = is_primary || self.covers(info, draft, own, terms, &candidate.done);
            let covers = *covering;
            candidate.steps.extend(tail);
            candidate.is_unique = true;
            let (width, table_width) = (info.index.width(table), table.width());
            let is_smaller = covers && width < table_width;
            let is_useful = is_search || is_primary || is_smaller || wishes_order || !info.filter.is_empty();
            if !is_useful && draft.hint.is_none() {
                continue;
            }
            // An entry is smaller than a row, and to look a row up costs more than to read the next one.
            let part = log(width as f64 * 4.0) / log(table_width as f64 * 4.0);
            let row = if is_primary { 3.0 } else { ((1.0 + 15.0 * part) / 10.0).exp2() };
            let lookup = if covers { 0.0 } else { 3.1 };
            let partial = if info.filter.is_empty() { 1.0 } else { 0.5 };
            candidate.cost += candidate.rows * (row + lookup) * partial;
            out.push(candidate);
        }
    }

    fn rowid_ways(&self, rowid: &Ex, step: &Step, available: Mask, out: &mut Vec<Candidate>) {
        let (mut low, mut high) = (None, None);
        // `rowid LIKE '1%'` compares texts, whose order is another one.
        let fits = |c: &Constraint| c.target == *rowid && c.how.affinity != Affinity::Text;
        for (i, constraint) in self.usable(available).filter(|(_, c)| fits(c)) {
            let done = if constraint.is_exact { vec![constraint.term] } else { Vec::new() };
            let base = Candidate {
                way: Way::Rowid(i),
                setup: 0.0,
                cost: log(self.rows) + 3.0,
                rows: 1.0,
                done,
                steps: vec![step.clone()],
                is_unique: true,
                is_single: true,
            };
            match &constraint.kind {
                ConstraintKind::Equal(_) => out.push(base),
                ConstraintKind::Many(_, count) => {
                    out.push(Candidate { cost: base.cost * count, rows: *count, is_single: false, ..base });
                }
                ConstraintKind::Low(_) => low = low.or(Some(i)),
                ConstraintKind::High(_) => high = high.or(Some(i)),
            }
        }
        if low.is_some() || high.is_some() {
            let rows = self.range_rows(self.rows, low.is_some(), high.is_some());
            out.push(Candidate {
                done: self.done([low, high].into_iter().flatten()),
                way: Way::RowidRange(low, high),
                setup: 0.0,
                cost: log(self.rows) + rows * 3.0,
                rows,
                steps: vec![step.clone()],
                is_unique: true,
                is_single: false,
            });
        }
    }

    fn range_rows(&self, rows: f64, low: bool, high: bool) -> f64 {
        let part = match (low, high) {
            (true, true) => 64.0,
            (false, false) => 1.0,
            _ => 4.0,
        };
        (rows / part).max(rows.min(2.0))
    }

    /// The terms that need no check if these constraints are used. `BETWEEN` needs none if both of its halves are used.
    fn done(&self, used: impl Iterator<Item = usize>) -> Vec<usize> {
        let used: Vec<&Constraint> = used.map(|i| &self.constraints[i]).collect();
        let is_done = |c: &&&Constraint| {
            c.is_exact
                || matches!(c.how.affinity, Affinity::Blob | Affinity::Numeric) && {
                    let same_term = used.iter().filter(|o| o.term == c.term).count();
                    same_term == 2
                }
        };
        used.iter().filter(is_done).map(|c| c.term).collect()
    }

    /// The best use of an index. Its cost is only for the search of the first entry.
    fn index_way(&self, number: usize, info: &IndexInfo, available: Mask) -> Candidate {
        let (mut equal, mut low, mut high) = (Vec::new(), None, None);
        let (mut runs, mut steps) = (1.0, Vec::with_capacity(info.index.terms.len() + 1));
        for (place, part) in info.order.parts.iter().enumerate() {
            let fits = |c: &Constraint| {
                let is_null =
                    matches!(&c.kind, ConstraintKind::Equal(KeyValue::Is(Ex::Const(v))) if v.is_null());
                // The entries have values as the column has them, so a comparison that changes them cannot use the index.
                let is_right_type = match c.how.affinity {
                    Affinity::Blob => true,
                    Affinity::Text => info.affinities[place] == Affinity::Text,
                    _ => info.affinities[place].is_numeric(),
                };
                c.target == info.values[place]
                    && is_right_type
                    && (is_null || part.collation == c.how.collation)
            };
            let all: Vec<(usize, &Constraint)> = self.usable(available).filter(|(_, c)| fits(c)).collect();
            let one = all.iter().find(|(_, c)| matches!(c.kind, ConstraintKind::Equal(_)));
            let many = all.iter().find(|(_, c)| matches!(c.kind, ConstraintKind::Many(..)));
            let step = Step { ex: info.values[place].clone(), part: part.clone(), is_fixed: one.is_some() };
            steps.push(step);
            if let Some((i, constraint)) = one.or(many) {
                if let ConstraintKind::Many(_, count) = &constraint.kind {
                    runs *= count;
                }
                equal.push(*i);
                continue;
            }
            // In a descending index the high bound is where the entries start.
            low = all.iter().find(|(_, c)| matches!(c.kind, ConstraintKind::Low(_))).map(|(i, _)| *i);
            high = all.iter().find(|(_, c)| matches!(c.kind, ConstraintKind::High(_))).map(|(i, _)| *i);
            let rest = info.order.parts.iter().zip(&info.values).skip(place + 1);
            steps.extend(rest.map(|(p, v)| Step { ex: v.clone(), part: p.clone(), is_fixed: false }));
            break;
        }
        let mut rows =
            if equal.is_empty() { self.rows } else { default_rows(&info.index, equal.len()).min(self.rows) };
        rows = self.range_rows(rows, low.is_some(), high.is_some()) * runs;
        let is_single = info.index.unique
            && equal.len() == info.index.terms.len()
            && equal
                .iter()
                .all(|i| matches!(&self.constraints[*i].kind, ConstraintKind::Equal(KeyValue::One(_))));
        let mut used = equal.clone();
        used.extend(low.into_iter().chain(high));
        let is_search = !used.is_empty();
        Candidate {
            done: self.done(used.into_iter()),
            way: Way::Index { index: number, equal, low, high, covering: false },
            setup: 0.0,
            cost: if is_search { log(self.rows) * runs } else { 1.0 },
            rows,
            steps,
            is_unique: false,
            is_single,
        }
    }

    /// `a = 1 OR b = 2`, where each side has its index.
    fn any_way(&self, draft: &Draft, own: usize, terms: &[Term], available: Mask) -> Option<Candidate> {
        for (i, term) in terms.iter().enumerate() {
            let is_ready = term.mask & 1 << own != 0 && term.mask & !(available | 1 << own) == 0;
            if !is_ready || term.join.map_or(is_left(draft), |j| j != own) {
                continue;
            }
            let Some(all) = terms::alternatives(&term.ex) else { continue };
            let ways: Option<Vec<Candidate>> =
                all.iter().map(|one| self.one_way(one, draft).map(|w| w.1)).collect();
            if let Some(ways) = ways {
                return Some(Candidate {
                    way: Way::Any(i),
                    setup: 0.0,
                    cost: ways.iter().map(|w| w.cost + w.rows * 4.7).sum(),
                    rows: ways.iter().map(|w| w.rows).sum(),
                    done: Vec::new(),
                    steps: Vec::new(),
                    is_unique: false,
                    is_single: false,
                });
            }
        }
        None
    }

    /// The best search for one alternative, with its own list of constraints.
    fn one_way(&self, alternative: &[Ex], draft: &Draft) -> Option<(TableInfo, Candidate)> {
        let mut constraints = Vec::new();
        for (i, ex) in alternative.iter().enumerate() {
            // Other tables are read before, which was checked for the whole term.
            let term = Term { ex: ex.clone(), mask: 1, join: None, is_on: false };
            terms::constraints(i, &term, 0, std::slice::from_ref(draft), &mut constraints);
        }
        let info = TableInfo {
            constraints,
            primary_order: self.primary_order.clone(),
            ..TableInfo::of_rows(self.rows)
        };
        let mut ways = Vec::new();
        let rowid = Ex::Slot(draft.slots.end - 1);
        let step = Step { ex: rowid.clone(), part: KeyPart::default(), is_fixed: false };
        info.rowid_ways(&rowid, &step, u64::MAX, &mut ways);
        for (i, index) in self.indexes.iter().enumerate().filter(|(_, i)| i.filter.is_empty()) {
            let way = info.index_way(i, index, u64::MAX);
            let is_search = matches!(&way.way, Way::Index { equal, low, high, .. }
                if !equal.is_empty() || low.is_some() || high.is_some());
            if is_search {
                ways.push(way);
            }
        }
        let best =
            ways.into_iter().min_by(|a, b| (a.cost + a.rows * 4.7).total_cmp(&(b.cost + b.rows * 4.7)))?;
        Some((info, best))
    }

    fn virtual_ways(&self, table: &Table, draft: &Draft, available: Mask, out: &mut Vec<Candidate>) {
        let crate::schema::TableKind::Virtual(module) = &table.kind else { return };
        let mut offers = Vec::new();
        for (i, constraint) in self.constraints.iter().enumerate() {
            let Ex::Slot(slot) = constraint.target else { continue };
            if slot == draft.slots.end - 1 && constraint.how.affinity == Affinity::Text {
                continue;
            }
            let column = slot - draft.slots.start;
            let kind = match &constraint.kind {
                ConstraintKind::Equal(KeyValue::One(_)) => OfferKind::Equal,
                ConstraintKind::Low(b) => OfferKind::Low(b.inclusive),
                ConstraintKind::High(b) => OfferKind::High(b.inclusive),
                _ => continue,
            };
            let column = if slot == draft.slots.end - 1 { None } else { Some(column) };
            offers.push((i, Offer { column, kind, is_usable: constraint.needs & !available == 0 }));
        }
        let plain: Vec<Offer> = offers.iter().map(|(_, o)| o.clone()).collect();
        let Some(plan) = module.plan(&plain) else { return };
        let used: Vec<usize> = plan.args.iter().map(|a| offers[*a].0).collect();
        out.push(Candidate {
            done: if plan.is_exact {
                used.iter().map(|u| self.constraints[*u].term).collect()
            } else {
                Vec::new()
            },
            setup: 0.0,
            cost: plan.cost,
            rows: plan.rows,
            way: Way::Virtual(plan, used),
            steps: Vec::new(),
            is_unique: false,
            is_single: false,
        });
    }

    /// Makes the path of the way that was chosen.
    pub fn path(
        &self,
        way: &Way,
        table: &Table,
        draft: &Draft,
        own: usize,
        terms: &[Term],
        reverse: bool,
        caches: &mut impl FnMut() -> usize,
    ) -> Result<Path> {
        let bound = |i: &Option<usize>| {
            i.and_then(|i| match &self.constraints[i].kind {
                ConstraintKind::Low(b) | ConstraintKind::High(b) => Some(b.clone()),
                _ => None,
            })
        };
        let key = |i: usize| match &self.constraints[i].kind {
            ConstraintKind::Equal(key) | ConstraintKind::Many(key, _) => Ok(key.clone()),
            _ => Err(Error::corrupt()),
        };
        Ok(match way {
            Way::Scan => Path::Scan { reverse },
            Way::Rowid(i) => Path::Rowid(key(*i)?, reverse),
            Way::RowidRange(low, high) => Path::RowidRange { low: bound(low), high: bound(high), reverse },
            Way::Index { index, equal, low, high, covering } => {
                let info = &self.indexes[*index];
                let equal = equal.iter().map(|i| key(*i)).collect::<Result<Vec<_>>>()?;
                Path::Index(Box::new(self.index_path(
                    info,
                    table,
                    equal,
                    bound(low),
                    bound(high),
                    *covering,
                    reverse,
                )))
            }
            Way::Any(term) => {
                let all = terms::alternatives(&terms[*term].ex).ok_or_else(Error::corrupt)?;
                let mut paths = Vec::with_capacity(all.len());
                for one in &all {
                    let (mut info, best) = self.one_way(one, draft).ok_or_else(Error::corrupt)?;
                    if let Way::Index { index, .. } = &best.way {
                        // Its number is the one in the list of this table.
                        let place = *index;
                        info.indexes = self.indexes.iter().take(place + 1).map(IndexInfo::copy).collect();
                    }
                    paths.push(info.path(&best.way, table, draft, own, terms, false, caches)?);
                }
                Path::Any(paths)
            }
            Way::Lookup(keys) => Path::Lookup(self.make_lookup(keys, draft, caches)?, caches()),
            Way::Virtual(..) => return Err(Error::corrupt()),
        })
    }

    /// The value that a constraint compares with.
    pub fn value_of(&self, constraint: usize) -> Result<Ex> {
        match &self.constraints[constraint].kind {
            ConstraintKind::Equal(KeyValue::One(ex) | KeyValue::Is(ex)) => Ok(ex.clone()),
            ConstraintKind::Low(Bound { value: Some(ex), .. })
            | ConstraintKind::High(Bound { value: Some(ex), .. }) => Ok(ex.clone()),
            _ => Err(Error::corrupt()),
        }
    }

    /// The condition of an equality, to check it.
    pub fn condition(&self, constraint: usize) -> Result<Ex> {
        let own = &self.constraints[constraint];
        Ok(Ex::Compare(Box::new(crate::exec::eval::Compare {
            operator: crate::parse::ast::Binary::Eq,
            left: own.target.clone(),
            right: self.value_of(constraint)?,
            how: own.how.clone(),
        })))
    }

    pub fn make_lookup(
        &self,
        keys: &[usize],
        draft: &Draft,
        caches: &mut impl FnMut() -> usize,
    ) -> Result<Lookup> {
        let mut out = Vec::with_capacity(keys.len());
        for i in keys {
            let constraint = &self.constraints[*i];
            let (Ex::Slot(slot), ConstraintKind::Equal(KeyValue::One(value))) =
                (&constraint.target, &constraint.kind)
            else {
                return Err(Error::corrupt());
            };
            out.push((slot - draft.slots.start, value.clone(), constraint.how.clone()));
        }
        let parts = parts(out.iter().map(|(_, _, how)| how.collation.clone()));
        Ok(Lookup { cache: caches(), keys: out, parts })
    }

    #[expect(clippy::too_many_arguments, reason = "the parts of a path")]
    fn index_path(
        &self,
        info: &IndexInfo,
        table: &Table,
        equal: Vec<KeyValue>,
        low: Option<Bound>,
        high: Option<Bound>,
        covering: bool,
        reverse: bool,
    ) -> IndexPath {
        let descending = info.order.parts.get(equal.len()).is_some_and(|p| p.descending);
        let has_range = low.is_some() || high.is_some();
        // `NULL` is in no range, and it is at the low end.
        let low = low.or_else(|| has_range.then_some(Bound { value: None, inclusive: false }));
        let (low, high) = if descending { (high, low) } else { (low, high) };
        let is_primary = !table.has_rowid() && table.primary().is_some_and(|p| p.name == info.index.name);
        let primary = table.primary().filter(|_| !covering && !is_primary).map(|p| {
            let columns =
                p.terms.iter().filter_map(|t| if let IndexKey::Column(c) = t.key { Some(c) } else { None });
            let places = columns.map(|c| info.index.place_of(c).unwrap_or(0)).collect();
            (places, p.root, self.primary_order.clone().unwrap_or_default())
        });
        IndexPath {
            index: info.index.clone(),
            order: info.order.clone(),
            covering,
            equal,
            low,
            high,
            reverse,
            primary,
        }
    }
}

impl IndexInfo {
    fn copy(&self) -> IndexInfo {
        IndexInfo {
            index: self.index.clone(),
            order: self.order.clone(),
            values: self.values.clone(),
            affinities: self.affinities.clone(),
            filter: self.filter.clone(),
        }
    }
}

fn is_left(draft: &Draft) -> bool {
    matches!(draft.join, crate::parse::ast::Join::Left | crate::parse::ast::Join::Full)
}
