//! Compiles `SELECT`.

use super::from::{Tables, recursive_parts};
use super::plan::Wish;
use super::{Allow, Compiler, Scope, Typed};
use crate::error::{Error, Result};
use crate::exec::eval::Ex;
use crate::exec::plan::{Body, CompoundQuery, Group, OrderKey, OutColumn, Query, Recursive, Select, Tail};
use crate::key::{SortPart, parts};
use crate::parse::ast::{self, Compound, Core, Cte, Expr, OrderTerm, ResultColumn};
use crate::schema::same;
use crate::value::{Affinity, Value};

/// SQLite has the same limit.
const MAX_COLUMNS: usize = 2000;

pub(super) type Outputs = Vec<(OutColumn, Typed)>;

fn compound_name(kind: Compound) -> &'static str {
    match kind {
        Compound::Union => "UNION",
        Compound::UnionAll => "UNION ALL",
        Compound::Intersect => "INTERSECT",
        Compound::Except => "EXCEPT",
    }
}

/// The number of a term that is only a whole number, which then is the place of a result column.
fn place_of(expr: &Expr) -> Option<i64> {
    match expr {
        Expr::Literal(Value::Int(i)) => Some(*i),
        Expr::Unary(ast::Unary::Minus, inner) => place_of(inner).and_then(i64::checked_neg),
        Expr::Unary(ast::Unary::Plus, inner) => place_of(inner),
        _ => None,
    }
}

fn ordinal(n: usize) -> String {
    let end = match (n % 10, n % 100) {
        (1, r) if r != 11 => "st",
        (2, r) if r != 12 => "nd",
        (3, r) if r != 13 => "rd",
        _ => "th",
    };
    format!("{n}{end}")
}

impl Compiler<'_> {
    /// Compiles a query. It sees the names of the scopes around it.
    pub fn query(&mut self, select: &ast::Select) -> Result<Query> {
        if self.scopes.len() > 200 {
            return Err(Error::sql("Expression tree is too large (maximum depth 1000)"));
        }
        self.push_with(&select.with);
        let resets = std::mem::take(&mut self.resets);
        let mut result =
            if select.rest.is_empty() { self.simple(select, &select.first) } else { self.compound(select) };
        let own = std::mem::replace(&mut self.resets, resets);
        if let Ok(query) = &mut result {
            match &mut query.body {
                Body::Select(select) => select.resets.extend(own),
                Body::Recursive(recursive) => recursive.resets.extend(own),
                // The parts clear nothing that belongs to all of them, so the query around does it.
                Body::Compound(_) => self.resets.extend(own),
            }
        }
        self.pop_with();
        result
    }

    fn limits(&mut self, limit: Option<&Expr>, offset: Option<&Expr>) -> Result<(Option<Ex>, Option<Ex>)> {
        self.scopes.push(Scope { jump: Some(0), ..Scope::default() });
        let mut one = |e: Option<&Expr>| e.map(|e| self.expr(e).map(|t| t.ex)).transpose();
        let result = (one(limit), one(offset));
        self.scopes.pop();
        Ok((result.0?, result.1?))
    }

    fn compound(&mut self, select: &ast::Select) -> Result<Query> {
        let part = |core: &Core| ast::Select { first: core.clone(), ..ast::Select::default() };
        let first = self.query(&part(&select.first))?;
        let mut rest = Vec::with_capacity(select.rest.len());
        for (kind, core) in &select.rest {
            let query = self.query(&part(core))?;
            check_width(first.columns.len(), &query, *kind)?;
            rest.push((*kind, query));
        }
        let mut columns = first.columns.clone();
        for (i, column) in columns.iter_mut().enumerate() {
            let later = || rest.iter().map(|(_, q)| &q.columns[i]);
            if column.collation.is_none() {
                column.collation = later().find_map(|c| c.collation.clone());
            }
            let all: Vec<&OutColumn> = std::iter::once(&first.columns[i]).chain(later()).collect();
            let typed =
                all.iter().position(|c| c.affinity.is_some_and(|a| a != Affinity::Blob || c.kinds == 7));
            let kinds =
                all.iter().enumerate().filter(|(n, _)| Some(*n) != typed).fold(0, |k, (_, c)| k | c.kinds);
            column.kinds |= kinds;
            column.affinity = typed.and_then(|t| all[t].affinity).map(|a| match a {
                // A column with several kinds of values changes none of them.
                Affinity::Text if kinds & 1 != 0 => Affinity::Blob,
                a if a.is_numeric() && kinds & 2 != 0 => Affinity::Blob,
                a => a,
            });
        }
        let mut order = Vec::with_capacity(select.order.len());
        for (i, term) in select.order.iter().enumerate() {
            order.push(self.compound_order(i + 1, term, &columns, select)?);
        }
        let (limit, offset) = self.limits(select.limit.as_ref(), select.offset.as_ref())?;
        let collations = parts(columns.iter().map(|c| c.collation.clone().unwrap_or_default()));
        let tail = Tail { order, limit, offset };
        Ok(Query { columns, body: Body::Compound(Box::new(CompoundQuery { first, rest, collations, tail })) })
    }

    /// The order of a compound query can use only its columns.
    fn compound_order(
        &mut self,
        number: usize,
        term: &OrderTerm,
        columns: &[OutColumn],
        select: &ast::Select,
    ) -> Result<(OrderKey, SortPart)> {
        let (expr, collation) = match &term.expr {
            Expr::Collate(inner, name) => (&**inner, Some(self.core.functions.collation(name)?)),
            other => (other, None),
        };
        let cores = std::iter::once(&select.first).chain(select.rest.iter().map(|(_, c)| c));
        let place = match place_of(expr) {
            Some(i) => Some(check_place(i, number, columns.len(), "ORDER")?),
            None => {
                let by_name = match expr {
                    Expr::Column { table: None, name, .. } => {
                        columns.iter().position(|c| same(&c.name, name))
                    }
                    _ => None,
                };
                by_name.or_else(|| {
                    cores.into_iter().find_map(|core| {
                        core.columns.iter().position(|c| match c {
                            ResultColumn::Expr { expr: own, alias, .. } => {
                                own == expr
                                    || matches!((expr, alias), (Expr::Column { table: None, name, .. }, Some(a)) if same(a, name))
                            }
                            ResultColumn::All(_) => false,
                        })
                    })
                })
            }
        };
        let place = place.ok_or_else(|| {
            Error::sql(format!(
                "{} ORDER BY term does not match any column in the result set",
                ordinal(number)
            ))
        })?;
        let collation = collation.or_else(|| columns[place].collation.clone()).unwrap_or_default();
        Ok((OrderKey::Output(place), super::aggregate::sort_part(term, collation)))
    }

    /// Compiles a table that reads itself. `set` changes what its name means.
    pub(super) fn recursive_query(
        &mut self,
        cte: &Cte,
        set: impl Fn(&mut Self, Option<(usize, Vec<OutColumn>)>),
    ) -> Result<Query> {
        let select = &cte.select;
        let steps_from = select.rest.len() - recursive_parts(select, &cte.name);
        let start = ast::Select {
            with: select.with.clone(),
            first: select.first.clone(),
            rest: select.rest[..steps_from].to_vec(),
            ..ast::Select::default()
        };
        let first = self.query(&start)?;
        let mut columns = first.columns.clone();
        if !cte.columns.is_empty() && cte.columns.len() != columns.len() {
            return Err(Error::sql(format!(
                "table {} has {} values for {} columns",
                cte.name,
                columns.len(),
                cte.columns.len()
            )));
        }
        for (column, name) in columns.iter_mut().zip(&cte.columns) {
            column.name.clone_from(name);
        }
        let row = self.cache();
        set(self, Some((row, columns.clone())));
        self.push_with(&select.with);
        let mut steps = Vec::new();
        let mut distinct = None;
        for (kind, core) in &select.rest[steps_from..] {
            let step = ast::Select { first: core.clone(), ..ast::Select::default() };
            let step = self.query(&step)?;
            check_width(columns.len(), &step, *kind)?;
            if *kind == Compound::Union {
                distinct = Some(parts(columns.iter().map(|c| c.collation.clone().unwrap_or_default())));
            }
            steps.push(step);
        }
        self.pop_with();
        set(self, None);
        let mut order = Vec::new();
        for (i, term) in select.order.iter().enumerate() {
            order.push(self.compound_order(i + 1, term, &columns, select)?);
        }
        let (limit, offset) = self.limits(select.limit.as_ref(), select.offset.as_ref())?;
        let tail = Tail { order, limit, offset };
        let body = Recursive { first, steps, distinct, row, tail, resets: Vec::new() };
        Ok(Query { columns, body: Body::Recursive(Box::new(body)) })
    }

    fn simple(&mut self, select: &ast::Select, core: &Core) -> Result<Query> {
        let (limit, offset) = self.limits(select.limit.as_ref(), select.offset.as_ref())?;
        if !core.values.is_empty() {
            return self.values(core, select, limit, offset);
        }
        self.scopes.push(Scope { named_windows: core.windows.clone(), ..Scope::default() });
        let result = self.select_core(select, core, limit, offset);
        self.scopes.pop();
        result
    }

    fn values(
        &mut self,
        core: &Core,
        select: &ast::Select,
        limit: Option<Ex>,
        offset: Option<Ex>,
    ) -> Result<Query> {
        self.scopes.push(Scope::default());
        let rows = core.values.iter().map(|r| self.exprs(r)).collect::<Result<Vec<_>>>();
        self.scopes.pop();
        let rows = rows?;
        let slots = self.slots(rows[0].len());
        let columns: Vec<OutColumn> = rows[0]
            .iter()
            .enumerate()
            .map(|(i, t)| OutColumn {
                name: format!("column{}", i + 1),
                affinity: if rows.len() == 1 { t.affinity } else { None },
                kinds: rows.iter().fold(0, |k, r| k | r[i].ex.kinds(r[i].affinity)),
                ..OutColumn::default()
            })
            .collect();
        let mut order = Vec::new();
        for (i, term) in select.order.iter().enumerate() {
            order.push(self.compound_order(i + 1, term, &columns, select)?);
        }
        let plan = Select {
            values: rows.into_iter().map(|r| r.into_iter().map(|t| t.ex).collect()).collect(),
            outputs: slots.map(Ex::Slot).collect(),
            tail: Tail { order, limit, offset },
            ..Select::default()
        };
        Ok(Query { columns, body: Body::Select(Box::new(plan)) })
    }

    fn select_core(
        &mut self,
        select: &ast::Select,
        core: &Core,
        limit: Option<Ex>,
        offset: Option<Ex>,
    ) -> Result<Query> {
        let mut tables = Tables::default();
        let is_ordered =
            |c: &ResultColumn| matches!(c, ResultColumn::Expr { expr, .. } if self.needs_order(expr));
        self.scope()?.needs_order = core.columns.iter().any(is_ordered);
        if core.from.len() > 1 || core.from.iter().any(|i| matches!(i.source, ast::Source::Join(_))) {
            let named = |c: &ResultColumn| match c {
                ResultColumn::Expr { expr, alias: Some(alias), .. } => Some((alias.clone(), expr.clone())),
                _ => None,
            };
            self.scope()?.early = core.columns.iter().filter_map(named).collect();
        }
        self.from(&core.from, &mut tables)?;
        let outputs = self.allowing(Allow::Windows, |c| c.result_columns(&core.columns))?;
        if outputs.len() > MAX_COLUMNS {
            return Err(Error::sql("too many columns in result set"));
        }
        let scope = self.scope()?;
        scope.use_aliases = true;
        scope.aliases = aliases(&core.columns, &outputs, &scope.starred);
        let mut wheres = Vec::new();
        if let Some(filter) = &core.filter {
            self.expr(filter)?.ex.split_and(&mut wheres);
        }
        let keys = self.group_keys(core, &outputs)?;
        let having = match &core.having {
            Some(having) => Some(self.allowing(Allow::Aggregates, |c| c.expr(having))?.ex),
            None => None,
        };
        let mut order = self.allowing(Allow::Windows, |c| c.order_values(&select.order, &outputs))?;
        let is_grouped = !keys.is_empty() || !self.scope()?.calls.is_empty();
        if core.having.is_some() && !is_grouped {
            return Err(Error::sql("HAVING clause on a non-aggregate query"));
        }
        if select.order.is_empty() && !is_grouped && self.scope()?.windows.is_empty() {
            order = std::mem::take(&mut tables.order);
        }
        if order.iter().all(|(ex, _)| matches!(ex, Ex::Const(_))) {
            order.clear();
        }
        let scope = self.scope()?;
        let (calls, mut windows) = (std::mem::take(&mut scope.calls), std::mem::take(&mut scope.windows));
        // The first window decides the order of the result, so it is the last one that sorts.
        windows.reverse();
        let columns: Vec<OutColumn> = outputs.iter().map(|(c, _)| c.clone()).collect();
        let distinct = core
            .distinct
            .then(|| parts(outputs.iter().map(|(_, t)| t.collation.clone().unwrap_or_default())));
        let outputs: Vec<Ex> = outputs.into_iter().map(|(_, t)| t.ex).collect();

        let mut plan = Select { having, outputs, distinct, ..Select::default() };
        plan.tail = Tail { order: Vec::new(), limit, offset };
        // Slots that are read after the rows are joined.
        let mut late = Vec::new();
        plan.outputs.iter().chain(&plan.having).for_each(|e| e.slots(&mut |s| late.push(s)));
        order.iter().for_each(|(e, _)| e.slots(&mut |s| late.push(s)));
        for step in &windows {
            step.slots(&mut |s| late.push(s));
        }
        late.sort_unstable();
        late.dedup();
        plan.window_keep.clone_from(&late);
        plan.windows = windows;
        let key_exs: Vec<(Ex, SortPart)> = keys;
        let mut early = Vec::new();
        if is_grouped {
            for (ex, _) in &key_exs {
                ex.slots(&mut |s| early.push(s));
            }
            for call in &calls {
                call.args.iter().chain(&call.filter).for_each(|e| e.slots(&mut |s| early.push(s)));
                call.order.iter().for_each(|(e, _)| e.slots(&mut |s| early.push(s)));
            }
        }
        early.extend(&late);
        let wish = self.wish(&plan, &order, &key_exs, &calls, is_grouped);
        tables.conditions.append(&mut wheres);
        let is_ordered = self.join(tables, &early, &wish, &mut plan)?;
        if is_grouped {
            let is_own = |s: &usize| plan.levels.iter().any(|l| l.slots.contains(s));
            plan.group = Some(Group {
                parts: key_exs.iter().map(|(_, p)| p.clone()).collect(),
                count_of: self.count_of(&plan, &key_exs, &calls),
                keys: key_exs.into_iter().map(|(ex, _)| ex).collect(),
                keep: late.iter().copied().filter(is_own).collect(),
                is_sorted: is_ordered && wish.is_group(),
                first_only: is_ordered && matches!(wish, Wish::First(_)),
                calls,
            });
        }
        let is_sorted = is_ordered && matches!(wish, Wish::Order(_));
        if !is_sorted && !self.is_order_of_groups(&plan, &order) {
            plan.tail.order =
                order.into_iter().map(|(ex, part)| (order_key(ex, &plan.outputs), part)).collect();
        }
        Ok(Query { columns, body: Body::Select(Box::new(plan)) })
    }

    /// Groups come out sorted by their keys, so the same order needs no work.
    fn is_order_of_groups(&self, plan: &Select, order: &[(Ex, SortPart)]) -> bool {
        let Some(group) = plan.group.as_ref().filter(|_| plan.windows.is_empty()) else { return false };
        order.len() <= group.keys.len()
            && order
                .iter()
                .zip(group.keys.iter().zip(group.parts.iter()))
                .all(|((ex, part), (key, own))| ex == key && part == own)
    }

    /// The database and the first page of the smallest tree that has all rows, if the query only counts them.
    fn count_of(
        &self,
        plan: &Select,
        keys: &[(Ex, SortPart)],
        calls: &[crate::exec::plan::AggregateCall],
    ) -> Option<(usize, u32)> {
        let ([level], [call]) = (&plan.levels[..], calls) else { return None };
        let plain = call.function.name == "count" && call.args.is_empty() && call.filter.is_none();
        let has_columns = plan.outputs.iter().chain(&plan.having).any(|e| {
            let mut found = false;
            e.slots(&mut |s| found |= level.slots.contains(&s));
            found
        });
        let free = !has_columns
            && level.checks.is_empty()
            && level.late_checks.is_empty()
            && level.filter.is_empty()
            && plan.before.is_empty();
        if !plain || !keys.is_empty() || !free || level.matched.is_some() {
            return None;
        }
        level.whole_tree()
    }

    /// The columns of a result, with `*` replaced.
    pub(super) fn result_columns(&mut self, columns: &[ResultColumn]) -> Result<Outputs> {
        let mut out = Outputs::new();
        let mut starred = Vec::new();
        for column in columns {
            match column {
                ResultColumn::All(table) => {
                    let first = out.len();
                    let sources = &self.scope()?.sources;
                    if sources.is_empty() {
                        return Err(Error::sql("no tables specified"));
                    }
                    let fits: Vec<_> =
                        sources.iter().filter(|s| table.as_ref().is_none_or(|t| same(t, &s.name))).collect();
                    if let (Some(table), true) = (table, fits.is_empty()) {
                        return Err(Error::sql(format!("no such table: {table}")));
                    }
                    for source in fits {
                        let shown = |c: &&super::SourceColumn| !c.hidden && (table.is_some() || !c.joined);
                        out.extend(
                            source.columns.iter().filter(shown).map(|c| {
                                (out_column(&c.name, &c.value, c.type_name.clone()), c.value.clone())
                            }),
                        );
                    }
                    starred.extend(first..out.len());
                    let scope = self.scopes.len() - 1;
                    for (_, value) in &out {
                        let ex = value.ex.clone();
                        self.note_use(scope, &ex);
                    }
                }
                ResultColumn::Expr { expr, alias, text } => {
                    let value = self.expr(expr)?;
                    let mut type_name = None;
                    let mut name = text.clone();
                    if let Expr::Column { table, name: own, .. } = expr {
                        // The name is as in the table, not as in the query.
                        let found = self
                            .scope()?
                            .sources
                            .iter()
                            .filter(|s| table.as_ref().is_none_or(|t| same(t, &s.name)));
                        let found = found.flat_map(|s| &s.columns).find(|c| same(&c.name, own));
                        name.clone_from(found.map_or(own, |c| &c.name));
                        type_name = found.and_then(|c| c.type_name.clone());
                    }
                    let column = out_column(alias.as_ref().unwrap_or(&name), &value, type_name);
                    out.push((column, value));
                }
            }
        }
        self.scope()?.starred = starred;
        Ok(out)
    }

    fn group_keys(&mut self, core: &Core, outputs: &Outputs) -> Result<Vec<(Ex, SortPart)>> {
        let mut out = Vec::with_capacity(core.group.len());
        for (i, expr) in core.group.iter().enumerate() {
            let value = match place_of(expr) {
                Some(n) => outputs[check_place(n, i + 1, outputs.len(), "GROUP")?].1.clone(),
                None => self.expr(expr)?,
            };
            let calls: Vec<usize> = self.scope()?.calls.iter().map(|c| c.slot).collect();
            let mut has_call = false;
            value.ex.slots(&mut |s| has_call |= calls.contains(&s));
            if has_call {
                return Err(Error::sql("aggregate functions are not allowed in the GROUP BY clause"));
            }
            out.push((value.ex, SortPart::new(value.collation.unwrap_or_default(), false)));
        }
        Ok(out)
    }

    /// The values that `ORDER BY` names: numbers and names of result columns, or expressions.
    pub(super) fn order_values(
        &mut self,
        terms: &[OrderTerm],
        outputs: &Outputs,
    ) -> Result<Vec<(Ex, SortPart)>> {
        let mut out = Vec::with_capacity(terms.len());
        for (i, term) in terms.iter().enumerate() {
            let (expr, collation) = match &term.expr {
                Expr::Collate(inner, name) => (&**inner, Some(self.core.functions.collation(name)?)),
                other => (other, None),
            };
            let by_name = match expr {
                Expr::Column { schema: None, table: None, name, .. } => {
                    self.scope()?.aliases.iter().find(|(a, _)| same(a, name)).map(|(_, v)| v.clone())
                }
                _ => None,
            };
            let value = match (place_of(expr), by_name) {
                (_, Some(value)) => value,
                (Some(n), _) => outputs[check_place(n, i + 1, outputs.len(), "ORDER")?].1.clone(),
                _ => self.expr(expr)?,
            };
            let collation = collation.or(value.collation).unwrap_or_default();
            out.push((value.ex, super::aggregate::sort_part(term, collation)));
        }
        Ok(out)
    }
}

fn order_key(ex: Ex, outputs: &[Ex]) -> OrderKey {
    // A result that is computed already is not computed again.
    match outputs.iter().position(|o| *o == ex) {
        Some(i) => OrderKey::Output(i),
        None => OrderKey::Ex(ex),
    }
}

/// The results that have a name of their own: those with an alias, and those behind `*`, which are at `starred`.
fn aliases(columns: &[ResultColumn], outputs: &Outputs, starred: &[usize]) -> Vec<(String, Typed)> {
    let mut out = Vec::new();
    let mut at = 0;
    for column in columns {
        let end = match column {
            ResultColumn::All(_) => at + run(starred, at),
            ResultColumn::Expr { alias, .. } => {
                if let (Some(alias), Some((_, value))) = (alias, outputs.get(at)) {
                    out.push((alias.clone(), value.clone()));
                }
                at += 1;
                continue;
            }
        };
        out.extend(outputs[at..end].iter().map(|(c, v)| (c.name.clone(), v.clone())));
        at = end;
    }
    out
}

/// How many places follow each other in `places` from `first` on.
fn run(places: &[usize], first: usize) -> usize {
    (first..).take_while(|at| places.contains(at)).count()
}

fn out_column(name: &str, value: &Typed, type_name: Option<String>) -> OutColumn {
    OutColumn {
        name: name.to_owned(),
        affinity: value.affinity,
        collation: value.collation.clone(),
        type_name,
        kinds: value.ex.kinds(value.affinity),
    }
}

fn check_place(n: i64, term: usize, columns: usize, clause: &str) -> Result<usize> {
    let place = usize::try_from(n).ok().filter(|p| (1..=columns).contains(p));
    place.map(|p| p - 1).ok_or_else(|| {
        let term = ordinal(term);
        Error::sql(format!("{term} {clause} BY term out of range - should be between 1 and {columns}"))
    })
}

fn check_width(width: usize, query: &Query, kind: Compound) -> Result<()> {
    if query.columns.len() == width {
        return Ok(());
    }
    if let Body::Select(select) = &query.body
        && !select.values.is_empty()
    {
        return Err(Error::sql("all VALUES must have the same number of terms"));
    }
    let name = compound_name(kind);
    Err(Error::sql(format!(
        "SELECTs to the left and right of {name} do not have the same number of result columns"
    )))
}
