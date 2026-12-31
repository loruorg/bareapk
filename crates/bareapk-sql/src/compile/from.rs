//! The tables that a query reads.

use std::ops::Range;
use std::sync::Arc;

use super::query::Outputs;
use super::{Allow, Compiler, CteState, Scope, Source, SourceColumn, Typed};
use crate::error::{Error, Result};
use crate::exec::Core;
use crate::exec::eval::Ex;
use crate::exec::plan::{OutColumn, Query};
use crate::key::SortPart;
use crate::parse::ast::{
    Binary, Cte, Expr, FromItem, IndexHint, Join, ResultColumn, Select, Source as FromSource,
};
use crate::schema::{Table, TableKind, same};
use crate::virt;

/// Views in views are fine, but not without an end.
const MAX_VIEWS: usize = 100;

/// A table before its place in the join is known.
pub(crate) struct Draft {
    pub label: String,
    /// One for each column, and the last for the row number.
    pub slots: Range<usize>,
    pub input: DraftInput,
    pub join: Join,
    /// Conditions that decide if an outer join finds a row.
    pub on: Vec<Ex>,
    pub hint: Option<IndexHint>,
}

pub(crate) enum DraftInput {
    Table {
        db: usize,
        table: Arc<Table>,
    },
    /// `shared` is the cache of a query that is read at several places.
    Query {
        query: Arc<Query>,
        shared: Option<usize>,
        correlated: bool,
    },
    Current(usize),
    Virtual {
        db: usize,
        table: Arc<Table>,
    },
}

/// What the tables of a query give to the rest of it.
#[derive(Default)]
pub(crate) struct Tables {
    pub drafts: Vec<Draft>,
    pub conditions: Vec<Ex>,
    /// Conditions after `ON` and `USING` of inner joins, with the number of the last table before them.
    pub on: Vec<(Ex, usize)>,
    /// The order of the only table, if that is a query with an order.
    pub order: Vec<(Ex, SortPart)>,
}

/// A table and its place among the others.
#[derive(Clone, Copy)]
struct Place<'p> {
    item: &'p FromItem,
    is_first: bool,
    is_only: bool,
    /// The query has a `RIGHT JOIN` or a `FULL JOIN`.
    has_right: bool,
}

impl Compiler<'_> {
    /// Makes the tables known in the current scope.
    pub(super) fn from(&mut self, items: &[FromItem], out: &mut Tables) -> Result<()> {
        let has_right = items.iter().any(|i| matches!(i.join, Join::Right | Join::Full));
        let has_outer = items.iter().any(|i| i.join != Join::Inner);
        // Conditions of inner joins that name something of a later table.
        let mut later = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let first_source = self.scope()?.sources.len();
            let place = Place { item, is_first: i == 0, is_only: items.len() == 1, has_right };
            self.source_item(place, out)?;
            self.join_names(item, first_source)?;
            let is_outer = matches!(item.join, Join::Left | Join::Right | Join::Full);
            let mut on = Vec::new();
            for name in self.common_names(item, first_source)? {
                on.push(self.equal_columns(&name, first_source, item.join)?);
            }
            if let Some(expr) = &item.on {
                match self.condition(expr) {
                    Ok(value) => value.ex.split_and(&mut on),
                    Err(_) if !has_outer && i + 1 < items.len() => later.push(expr),
                    Err(e) => return Err(e),
                }
            }
            if is_outer {
                if let Some(draft) = out.drafts.last_mut() {
                    draft.on.append(&mut on);
                }
            } else {
                let last = out.drafts.len().saturating_sub(1);
                out.on.extend(on.into_iter().map(|ex| (ex, last)));
            }
        }
        for expr in later {
            let mut on = Vec::new();
            self.condition(expr)?.ex.split_and(&mut on);
            let last = out.drafts.len().saturating_sub(1);
            out.on.extend(on.into_iter().map(|ex| (ex, last)));
        }
        Ok(())
    }

    /// A condition after `ON`. It can use the names of results.
    fn condition(&mut self, expr: &Expr) -> Result<Typed> {
        self.scope()?.use_early = true;
        let value = self.allowing(Allow::Nothing, |c| c.expr(expr));
        self.scope()?.use_early = false;
        value
    }

    /// The columns that `NATURAL` or `USING` compare.
    fn common_names(&mut self, item: &FromItem, first_source: usize) -> Result<Vec<String>> {
        if !item.natural {
            return Ok(item.using.clone());
        }
        let sources = &self.scope()?.sources;
        let (left, right) = sources.split_at(first_source);
        let is_left =
            |name: &str| left.iter().flat_map(|s| &s.columns).any(|c| !c.hidden && same(&c.name, name));
        Ok(right
            .iter()
            .flat_map(|s| &s.columns)
            .filter(|c| !c.hidden && is_left(&c.name))
            .map(|c| c.name.clone())
            .collect())
    }

    fn join_names(&mut self, item: &FromItem, first_source: usize) -> Result<()> {
        let names = self.common_names(item, first_source)?;
        for name in names {
            let sources = &self.scope()?.sources;
            let has = |s: &[Source]| s.iter().any(|s| s.columns.iter().any(|c| same(&c.name, &name)));
            if !has(&sources[..first_source]) || !has(&sources[first_source..]) {
                return Err(Error::sql(format!(
                    "cannot join using column {name} - column not present in both tables"
                )));
            }
        }
        Ok(())
    }

    /// The condition for one column of `USING`. Afterwards the name alone means the left column.
    fn equal_columns(&mut self, name: &str, first_source: usize, join: Join) -> Result<Ex> {
        let sources = &mut self.scope()?.sources;
        let (left, right) = sources.split_at_mut(first_source);
        let find = |s: &mut [Source], skip_joined: bool| -> Option<(usize, usize)> {
            s.iter().enumerate().find_map(|(i, s)| {
                let place =
                    s.columns.iter().position(|c| same(&c.name, name) && !(skip_joined && c.joined))?;
                Some((i, place))
            })
        };
        let (Some(l), Some(r)) = (find(left, true), find(right, false)) else {
            return Err(Error::sql(format!("no such column: {name}")));
        };
        let left = &mut left[l.0].columns[l.1];
        let right = &mut right[r.0].columns[r.1];
        right.joined = true;
        let equal = super::expr::one_compare(Binary::Eq, &left.value, &right.value);
        if matches!(join, Join::Right | Join::Full) {
            // Only one of them has a value when there is no partner.
            left.value.ex = Ex::Coalesce(vec![left.value.ex.clone(), right.value.ex.clone()]);
        }
        Ok(equal)
    }

    fn source_item(&mut self, place: Place<'_>, out: &mut Tables) -> Result<()> {
        let item = place.item;
        match &item.source {
            FromSource::Table { schema, name, args, hint } => {
                if schema.is_none()
                    && let Some(entry) = self.find_cte(name)
                {
                    return self.with_table(place, name, entry, out);
                }
                self.table_item(place, (schema.as_deref(), name), args.as_deref(), hint.clone(), out)
            }
            FromSource::Select(select) => {
                let alias = item.alias.clone().unwrap_or_default();
                self.query_table(place, select, &[], (&alias, "SUBQUERY"), None, out)
            }
            FromSource::Join(items) => {
                // Its tables keep their names, so it is a part of this query if no outer join is around it.
                let has_outer = items.iter().any(|i| i.join != Join::Inner);
                if item.join == Join::Inner && !place.has_right && (place.is_first || !has_outer) {
                    return self.from(items, out);
                }
                self.nested_join(item, items, out)
            }
        }
    }

    /// `a LEFT JOIN (b JOIN c)`: the inner join is a query, and its columns keep the names of their tables.
    fn nested_join(&mut self, item: &FromItem, items: &[FromItem], out: &mut Tables) -> Result<()> {
        self.scopes.push(Scope::default());
        let mut inner = Tables::default();
        let names = self
            .from(items, &mut inner)
            .map(|()| self.scopes.last().map(|s| s.sources.clone()).unwrap_or_default());
        self.scopes.pop();
        let names = names?;
        let core = crate::parse::ast::Core {
            columns: names
                .iter()
                .flat_map(|s| s.columns.iter().map(move |c| (s, c)))
                .map(|(s, c)| ResultColumn::Expr {
                    expr: Expr::Column {
                        schema: None,
                        table: Some(s.name.clone()),
                        name: c.name.clone(),
                        quoted: false,
                        at: Default::default(),
                    },
                    alias: None,
                    text: c.name.clone(),
                })
                .collect(),
            from: items.to_vec(),
            ..Default::default()
        };
        let select = Select { first: core, ..Select::default() };
        let (query, outer) = self.tracked(|c| c.query(&select))?;
        let input = DraftInput::Query { query: Arc::new(query), shared: None, correlated: !outer.is_empty() };
        let columns = names.iter().map(|s| s.columns.len()).sum();
        let slots = self.add_draft(item, "(join)", columns, input, out);
        let mut slot = slots.start;
        for source in names {
            let columns = source.columns.into_iter().map(|c| {
                slot += 1;
                SourceColumn { value: Typed { ex: Ex::Slot(slot - 1), ..c.value }, ..c }
            });
            let own = Source { columns: columns.collect(), rowid: None, ..source };
            self.scope()?.sources.push(own);
        }
        Ok(())
    }

    /// The frame and the place of a table of a `WITH` clause.
    fn find_cte(&self, name: &str) -> Option<(usize, usize)> {
        (0..self.ctes.len())
            .rev()
            .find_map(|f| self.ctes[f].iter().position(|e| same(&e.cte.name, name)).map(|i| (f, i)))
    }

    /// Compiles something where a table of a `WITH` clause was written. Its own name means nothing there.
    fn inside_cte<T>(
        &mut self,
        (frame, i): (usize, usize),
        inner: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let later = self.ctes.split_off(frame + 1);
        let old = std::mem::replace(&mut self.ctes[frame][i].state, CteState::Circular);
        let result = inner(self);
        self.ctes[frame][i].state = old;
        self.ctes.extend(later);
        result
    }

    fn with_table(
        &mut self,
        place: Place<'_>,
        name: &str,
        (frame, i): (usize, usize),
        out: &mut Tables,
    ) -> Result<()> {
        let entry = &self.ctes[frame][i];
        let (cte, state, scopes) = (entry.cte.clone(), entry.state.clone(), entry.scopes);
        let alias = place.item.alias.clone().unwrap_or_else(|| name.to_owned());
        let (query, cache) = match state {
            CteState::Circular => return Err(Error::sql(format!("circular reference: {}", cte.name))),
            CteState::Current(cache, columns) => {
                let slots =
                    self.add_draft(place.item, &alias, columns.len(), DraftInput::Current(cache), out);
                return self.add_source(&alias, &columns, &cte.columns, slots, &cte.name);
            }
            CteState::Kept(query, cache) => (query, cache),
            CteState::Plain => {
                let is_recursive = recursive_parts(&cte.select, &cte.name) > 0;
                let keep = is_recursive
                    || cte.materialized == Some(true)
                    || cte.uses > 1 && cte.materialized.is_none();
                if !keep {
                    return self.inside_cte((frame, i), |c| {
                        c.query_table(
                            place,
                            &cte.select,
                            &cte.columns,
                            (&alias, &cte.name),
                            Some(scopes),
                            out,
                        )
                    });
                }
                self.scopes.push(Scope { jump: Some(scopes), ..Scope::default() });
                let result = self.inside_cte((frame, i), |c| {
                    c.tracked(
                        |c| if is_recursive { c.recursive(&cte, (frame, i)) } else { c.query(&cte.select) },
                    )
                });
                self.scopes.pop();
                let (query, outer) = result?;
                let (query, cache) = (Arc::new(query), self.cache());
                if !outer.is_empty() {
                    self.resets.push(cache);
                }
                self.ctes[frame][i].state = CteState::Kept(query.clone(), cache);
                (query, cache)
            }
        };
        let columns = query.columns.clone();
        let input = DraftInput::Query { query, shared: Some(cache), correlated: false };
        let slots = self.add_draft(place.item, &alias, columns.len(), input, out);
        self.add_source(&alias, &columns, &cte.columns, slots, &cte.name)
    }

    fn table_item(
        &mut self,
        place: Place<'_>,
        (schema, name): (Option<&str>, &str),
        args: Option<&[Expr]>,
        hint: Option<IndexHint>,
        out: &mut Tables,
    ) -> Result<()> {
        let item = place.item;
        let alias = item.alias.clone().unwrap_or_else(|| name.to_owned());
        let (db, table) = match self.core.find_table(schema, name, self.home) {
            Some(found) => found,
            None => match virt::built_in(self.core, name) {
                Some(table) => (0, Arc::new(table)),
                None => return Err(Core::no_table(schema, name)),
            },
        };
        if args.is_some() && !table.is_virtual() {
            return Err(Error::sql(format!("'{name}' is not a function")));
        }
        if let TableKind::View(view) = &table.kind {
            if self.views.len() >= MAX_VIEWS || self.views.iter().any(|v| same(v, &table.name)) {
                return Err(Error::sql(format!("view {} is circularly defined", table.name)));
            }
            self.views.push(table.name.clone());
            let ctes = std::mem::take(&mut self.ctes);
            let home = self.home.replace(db);
            // Queries around the view are not visible in it.
            let result =
                self.query_table(place, &view.select, &view.columns, (&alias, &table.name), Some(0), out);
            self.home = home;
            self.ctes = ctes;
            self.views.pop();
            return result;
        }
        let slots = self.table_source(&table, &alias, db)?;
        let mut on = Vec::new();
        if let Some(args) = args {
            let hidden: Vec<usize> = (0..table.columns.len()).filter(|i| table.columns[*i].hidden).collect();
            if args.len() > hidden.len() {
                return Err(Error::sql(format!("too many arguments on {name}() - max {}", hidden.len())));
            }
            for (arg, column) in args.iter().zip(hidden) {
                let value = self.allowing(Allow::Nothing, |c| c.expr(arg))?;
                let column = Typed::plain(Ex::Slot(slots.start + column));
                on.push(super::expr::one_compare(Binary::Eq, &column, &value));
            }
        }
        let input = if table.is_virtual() {
            DraftInput::Virtual { db, table: table.clone() }
        } else {
            DraftInput::Table { db, table: table.clone() }
        };
        let label =
            if same(&alias, &table.name) { table.name.clone() } else { format!("{} AS {alias}", table.name) };
        if !matches!(item.join, Join::Left | Join::Right | Join::Full) {
            out.conditions.append(&mut on);
        }
        out.drafts.push(Draft { label, slots, input, join: item.join, on, hint });
        Ok(())
    }

    /// Adds a table to the names of the current scope, and gives the slots of a row.
    pub(crate) fn table_source(&mut self, table: &Table, alias: &str, db: usize) -> Result<Range<usize>> {
        let slots = self.slots(table.columns.len() + 1);
        self.tables.push((slots.clone(), table.name.clone()));
        let mut source = self.row_source(table, alias, slots.clone())?;
        source.schema = Some(self.core.dbs[db].name.clone());
        self.scope()?.sources.push(source);
        Ok(slots)
    }

    /// The names of the columns of a row that is in slots.
    pub(crate) fn row_source(&mut self, table: &Table, alias: &str, slots: Range<usize>) -> Result<Source> {
        let rowid = Ex::Slot(slots.end - 1);
        let mut source = Source { name: alias.to_owned(), ..Source::default() };
        for (i, column) in table.columns.iter().enumerate() {
            let ex = if table.rowid_column == Some(i) { rowid.clone() } else { Ex::Slot(slots.start + i) };
            let collation = self.core.functions.collation(&column.collation);
            source.columns.push(SourceColumn {
                name: column.name.clone(),
                value: Typed {
                    ex,
                    affinity: Some(column.affinity),
                    // An unknown order is an error only where it is used.
                    collation: Some(collation.unwrap_or_default()),
                    is_explicit: false,
                },
                type_name: Some(column.type_name.clone()).filter(|t| !t.is_empty()),
                hidden: column.hidden,
                joined: false,
            });
        }
        source.rowid = table.has_rowid().then_some(rowid);
        // Columns that are computed when they are read can use each other, so one pass for each may be necessary.
        let computed: Vec<usize> =
            (0..table.columns.len()).filter(|i| table.columns[*i].is_virtual()).collect();
        let mut open = computed.clone();
        while !open.is_empty() {
            let before = open.len();
            let mut next = Vec::new();
            for i in open {
                let Some((expr, _)) = &table.columns[i].generated else { continue };
                let waits = next.iter().chain(computed.iter().filter(|c| **c > i)).any(|other: &usize| {
                    matches!(source.columns[*other].value.ex, Ex::Slot(s) if s == slots.start + *other)
                        && *other != i
                        && mentions(expr, &table.columns[*other].name)
                });
                if waits {
                    next.push(i);
                    continue;
                }
                self.scopes.push(Scope { sources: vec![source.clone()], jump: Some(0), ..Scope::default() });
                let value = self.expr(expr);
                self.scopes.pop();
                let affinity = table.columns[i].affinity;
                source.columns[i].value.ex = Ex::Apply(Box::new(value?.ex), affinity);
            }
            if next.len() == before {
                let name = &table.columns[next[0]].name;
                return Err(Error::sql(format!("generated column loop on \"{name}\"")));
            }
            open = next;
        }
        Ok(source)
    }

    /// Adds the names of the columns of a query.
    fn add_source(
        &mut self,
        alias: &str,
        columns: &[OutColumn],
        names: &[String],
        slots: Range<usize>,
        name: &str,
    ) -> Result<()> {
        check_names(name, columns.len(), names)?;
        let mut out = Source { name: alias.to_owned(), ..Source::default() };
        for (i, column) in columns.iter().enumerate() {
            out.columns.push(SourceColumn {
                name: names.get(i).unwrap_or(&column.name).clone(),
                value: Typed {
                    ex: Ex::Slot(slots.start + i),
                    affinity: column.affinity,
                    collation: column.collation.clone(),
                    is_explicit: false,
                },
                type_name: column.type_name.clone(),
                hidden: false,
                joined: false,
            });
        }
        unique_names(&mut out.columns);
        self.scope()?.sources.push(out);
        Ok(())
    }

    fn add_draft(
        &mut self,
        item: &FromItem,
        label: &str,
        columns: usize,
        input: DraftInput,
        out: &mut Tables,
    ) -> Range<usize> {
        let slots = self.slots(columns + 1);
        let (label, join) = (label.to_owned(), item.join);
        out.drafts.push(Draft { label, slots: slots.clone(), input, join, on: Vec::new(), hint: None });
        slots
    }

    /// Adds a query as a table. If it is simple, its tables become tables of this query. `jump` says how many scopes the
    /// query sees, if not all.
    fn query_table(
        &mut self,
        place: Place<'_>,
        select: &Select,
        names: &[String],
        (alias, name): (&str, &str),
        jump: Option<usize>,
        out: &mut Tables,
    ) -> Result<()> {
        // A query in `FROM` does not see the tables beside it.
        let own = self.scopes.pop();
        self.scopes.push(Scope { jump: Some(jump.unwrap_or(self.scopes.len())), ..Scope::default() });
        if self.is_simple(select, place, own.as_ref().is_some_and(|s| s.needs_order)) {
            let result = self.inline(place.item, select, names, (alias, name), out);
            self.scopes.pop();
            self.scopes.extend(own);
            let source = result?;
            self.scope()?.sources.push(source);
            return Ok(());
        }
        let result = self.tracked(|c| c.query(select));
        self.scopes.pop();
        self.scopes.extend(own);
        let (query, outer) = result?;
        let columns = query.columns.clone();
        let label = if alias.is_empty() { format!("(subquery {name})") } else { alias.to_owned() };
        let input = DraftInput::Query { query: Arc::new(query), shared: None, correlated: !outer.is_empty() };
        let slots = self.add_draft(place.item, &label, columns.len(), input, out);
        self.add_source(alias, &columns, names, slots, name)
    }

    /// Whether the tables of a query can be tables of the query around it.
    fn is_simple(&self, select: &Select, place: Place<'_>, needs_order: bool) -> bool {
        let (join, core) = (place.item.join, &select.first);
        let has_outer = core.from.iter().any(|i| i.join != Join::Inner);
        let is_right_side = join == Join::Left;
        !place.has_right
            && select.with.is_empty()
            && select.rest.is_empty()
            && select.limit.is_none()
            && (select.order.is_empty() || place.is_only && !needs_order)
            && !core.distinct
            && core.values.is_empty()
            && core.group.is_empty()
            && core.having.is_none()
            && !core.from.is_empty()
            && matches!(join, Join::Inner | Join::Left)
            && (!has_outer || place.is_first && join == Join::Inner)
            && !core.from.iter().any(|i| matches!(i.join, Join::Right | Join::Full))
            // On the right of an outer join, a value without a table would not become `NULL`.
            && (!is_right_side
                || core.from.len() == 1 && core.columns.iter().all(|c| match c {
                    ResultColumn::All(_) => true,
                    ResultColumn::Expr { expr, .. } => matches!(expr, Expr::Column { .. }),
                }))
            && core.columns.iter().all(|c| match c {
                ResultColumn::All(_) => true,
                ResultColumn::Expr { expr, .. } => !self.needs_rows(expr),
            })
    }

    /// Whether an expression has a function over many rows, a query or a value that changes.
    fn needs_rows(&self, expr: &Expr) -> bool {
        let mut found = false;
        expr.walk(&mut |e| match e {
            Expr::Call(call) => {
                let count = if call.star { 0 } else { call.args.len() };
                let function = self.core.functions.find(&call.name, count);
                found |= call.over.is_some()
                    || function
                        .is_ok_and(|f| !f.deterministic || !matches!(f.body, crate::func::Body::Scalar(_)));
            }
            Expr::Subquery(_) | Expr::Exists(_) | Expr::InSelect { .. } => found = true,
            _ => {}
        });
        found
    }

    /// Whether an expression has a function whose result depends on the order of the rows.
    pub(super) fn needs_order(&self, expr: &Expr) -> bool {
        let mut found = false;
        expr.walk(&mut |e| {
            if let Expr::Call(call) = e
                && let Ok(function) = self.core.functions.find(&call.name, call.args.len())
                && matches!(function.body, crate::func::Body::Aggregate(_))
            {
                found |= !matches!(call.name.as_str(), "count" | "sum" | "total" | "avg" | "min" | "max");
            }
        });
        found
    }

    fn inline(
        &mut self,
        item: &FromItem,
        select: &Select,
        names: &[String],
        (alias, name): (&str, &str),
        out: &mut Tables,
    ) -> Result<Source> {
        self.scopes.push(Scope::default());
        let mut inner = Tables::default();
        let result: Result<Outputs> = (|| {
            self.from(&select.first.from, &mut inner)?;
            if let Some(filter) = &select.first.filter {
                self.expr(filter)?.ex.split_and(&mut inner.conditions);
            }
            let columns = self.result_columns(&select.first.columns)?;
            if !select.order.is_empty() {
                inner.order = self.order_values(&select.order, &columns)?;
            }
            Ok(columns)
        })();
        let scope = self.scopes.pop().unwrap_or_default();
        let columns = result?;
        check_names(name, columns.len(), names)?;
        if item.join == Join::Left
            && let [draft] = &mut inner.drafts[..]
        {
            draft.join = Join::Left;
            draft.on.append(&mut inner.conditions);
            draft.on.extend(inner.on.drain(..).map(|(ex, _)| ex));
        }
        let mut source = Source { name: alias.to_owned(), ..Source::default() };
        // SQLite lets views of one table have its row numbers.
        if let [only] = &scope.sources[..] {
            source.rowid.clone_from(&only.rowid);
        }
        for (i, (column, value)) in columns.into_iter().enumerate() {
            source.columns.push(SourceColumn {
                name: names.get(i).cloned().unwrap_or(column.name),
                value: Typed { is_explicit: false, ..value },
                type_name: column.type_name,
                hidden: false,
                joined: false,
            });
        }
        unique_names(&mut source.columns);
        let first = out.drafts.len();
        out.drafts.append(&mut inner.drafts);
        out.conditions.append(&mut inner.conditions);
        out.on.extend(inner.on.into_iter().map(|(ex, i)| (ex, i + first)));
        out.order = inner.order;
        Ok(source)
    }
}

/// The error for a view or a `WITH` table that names more or fewer columns than its query has.
fn check_names(name: &str, columns: usize, names: &[String]) -> Result<()> {
    if names.is_empty() || names.len() == columns {
        return Ok(());
    }
    Err(Error::sql(format!("table {name} has {columns} values for {} columns", names.len())))
}

/// Gives columns with the same name different ones, as `a:1`.
fn unique_names(columns: &mut [SourceColumn]) {
    for i in 1..columns.len() {
        let name = columns[i].name.clone();
        let mut number = 0;
        while columns[..i].iter().any(|c| same(&c.name, &columns[i].name)) {
            number += 1;
            columns[i].name = format!("{name}:{number}");
        }
    }
}

/// Whether an expression has the name of a column.
fn mentions(expr: &Expr, column: &str) -> bool {
    let mut found = false;
    expr.walk(&mut |e| found |= matches!(e, Expr::Column { name, .. } if same(name, column)));
    found
}

/// How many parts at the end of a compound query read the table that the query makes.
pub(super) fn recursive_parts(select: &Select, name: &str) -> usize {
    let reads = |core: &crate::parse::ast::Core| {
        core.from.iter().any(|i| match &i.source {
            FromSource::Table { schema: None, name: own, .. } => same(own, name),
            FromSource::Join(items) => items.iter().any(
                |i| matches!(&i.source, FromSource::Table { schema: None, name: own, .. } if same(own, name)),
            ),
            _ => false,
        })
    };
    select.rest.iter().rev().take_while(|(_, core)| reads(core)).count()
}

impl Compiler<'_> {
    fn recursive(&mut self, cte: &Cte, (frame, i): (usize, usize)) -> Result<Query> {
        self.recursive_query(cte, |c, state| {
            c.ctes[frame][i].state = match state {
                Some((cache, columns)) => CteState::Current(cache, columns),
                None => CteState::Circular,
            };
        })
    }
}
