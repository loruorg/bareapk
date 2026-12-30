//! Compiles statements that change rows, and triggers.

use std::sync::Arc;

use super::from::Tables;
use super::plan::Wish;
use super::query::Outputs;
use super::{Allow, Compiler, Scope, Source, Typed};
use crate::error::{Error, Result};
use crate::exec::Core;
use crate::exec::eval::Ex;
use crate::exec::plan::{Body, OutColumn, Program, Query, Select};
use crate::parse::ast::{
    self, Assignment, Binary, Cte, Expr, FromItem, InsertSource, ResultColumn, Statement, TriggerEvent,
};
use crate::schema::{Column, IndexKey, Table, Trigger, lower, same};
use crate::value::{Affinity, Value};
use crate::write::trigger::TriggerProgram;
use crate::write::{Action, ColumnSource, Delete, Insert, Returning, Update, Upsert, UpsertUpdate};

/// Compiles a statement that reads or changes rows.
pub(crate) fn compile(core: &Core, statement: &Statement) -> Result<Program<Action>> {
    let mut compiler = Compiler::new(core);
    let plan = compiler.action(statement)?;
    Ok(Program { plan, size: compiler.size })
}

impl Core {
    /// The compiled form of a trigger.
    pub fn trigger_program(
        &mut self,
        db: usize,
        table: &Arc<Table>,
        trigger: &Trigger,
    ) -> Result<Arc<Program<TriggerProgram>>> {
        let key = (db, lower(&trigger.name));
        if let Some(known) = self.programs.get(&key) {
            return Ok(known.clone());
        }
        let mut compiler = Compiler::new(self);
        compiler.in_trigger = true;
        // A temporary trigger can use the tables of all databases.
        let is_temporary = self.dbs[crate::exec::core::TEMP].schema.triggers.contains_key(&key.1);
        compiler.home = (!is_temporary).then_some(db);
        let program = compiler.trigger(table, trigger);
        let program = program.map_err(|e| Error { message: e.message, ..e })?;
        let program = Arc::new(Program { plan: program, size: compiler.size });
        self.programs.insert(key, program.clone());
        Ok(program)
    }

    /// The columns that a view has.
    pub fn view_columns(&self, db: usize, table: &Table) -> Result<Vec<Column>> {
        let mut compiler = Compiler::new(self);
        compiler.scopes.push(Scope::default());
        let source = ast::Source::Table {
            schema: Some(self.dbs[db].name.clone()),
            name: table.name.clone(),
            args: None,
            hint: None,
        };
        compiler.from(&[FromItem::of(source)], &mut Tables::default())?;
        let columns = compiler.scopes[0].sources.iter().flat_map(|s| &s.columns);
        Ok(columns
            .map(|c| {
                let mut column = Column::plain(&c.name, c.type_name.as_deref().unwrap_or_default());
                column.affinity = c.value.affinity.unwrap_or(Affinity::Blob);
                column
            })
            .collect())
    }

    /// A table for a statement. A view gets its columns.
    pub fn target(
        &self,
        schema: Option<&str>,
        name: &str,
        home: Option<usize>,
    ) -> Result<(usize, Arc<Table>)> {
        let (db, table) = self.find_table(schema, name, home).ok_or_else(|| Core::no_table(schema, name))?;
        if !table.is_view() {
            return Ok((db, table));
        }
        let mut own = table.copy();
        own.columns = self.view_columns(db, &table)?;
        Ok((db, Arc::new(own)))
    }
}

/// A small query for the row with some values: its key, or for a child the keys of all its rows.
pub(crate) fn find_by_columns(
    core: &Core,
    db: usize,
    table: &Arc<Table>,
    columns: &[usize],
    parent: Option<(&Table, &[usize])>,
) -> Result<Program<Query>> {
    let mut compiler = Compiler::new(core);
    compiler.home = Some(db);
    compiler.scopes.push(Scope::default());
    let mut tables = Tables::default();
    let source = ast::Source::Table {
        schema: Some(core.dbs[db].name.clone()),
        name: table.name.clone(),
        args: None,
        hint: None,
    };
    compiler.from(&[FromItem::of(source)], &mut tables)?;
    let source = compiler.scopes[0].sources[0].clone();
    for (i, column) in columns.iter().enumerate() {
        let mut value = Typed::plain(Ex::Param(i + 1));
        if let Some((parent, own)) = parent {
            let own = &parent.columns[own[i]];
            value.affinity = Some(own.affinity);
            value.collation = Some(core.functions.collation(&own.collation)?);
        }
        tables.conditions.push(super::expr::one_compare(Binary::Eq, &value, &source.columns[*column].value));
    }
    let outputs = compiler.key_outputs(table, &source);
    let query = compiler.find(tables, outputs)?;
    Ok(Program { plan: query, size: compiler.size })
}

impl Compiler<'_> {
    pub fn action(&mut self, statement: &Statement) -> Result<Action> {
        Ok(match statement {
            Statement::Select(select) => Action::Query(self.query(select)?),
            Statement::Insert(insert) => {
                Action::Insert(Box::new(self.with(&insert.with, |c| c.insert(insert))?))
            }
            Statement::Update(update) => {
                Action::Update(Box::new(self.with(&update.with, |c| c.update(update))?))
            }
            Statement::Delete(delete) => {
                Action::Delete(Box::new(self.with(&delete.with, |c| c.delete(delete))?))
            }
            _ => return Err(Error::sql("not a statement for rows")),
        })
    }

    fn with<T>(&mut self, with: &[Cte], inner: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.push_with(with);
        let result = inner(self);
        self.pop_with();
        result
    }

    /// What finds a row of a table again.
    fn key_outputs(&self, table: &Table, source: &Source) -> Vec<Ex> {
        match table.primary() {
            Some(primary) => primary
                .terms
                .iter()
                .filter_map(|t| match t.key {
                    IndexKey::Column(c) => Some(source.columns[c].value.ex.clone()),
                    IndexKey::Expr(_) => None,
                })
                .collect(),
            None => source.rowid.iter().cloned().collect(),
        }
    }

    /// Plans a query whose result nobody sees.
    fn find(&mut self, tables: Tables, outputs: Vec<Ex>) -> Result<Query> {
        let mut used = Vec::new();
        outputs.iter().for_each(|e| e.slots(&mut |s| used.push(s)));
        let mut plan = Select { outputs, ..Select::default() };
        self.join(tables, &used, &Wish::Nothing, &mut plan)?;
        let resets = std::mem::take(&mut self.resets);
        plan.resets.extend(resets);
        Ok(Query { columns: Vec::new(), body: Body::Select(Box::new(plan)) })
    }

    fn returning(
        &mut self,
        db: usize,
        table: &Table,
        alias: &str,
        columns: &[ResultColumn],
    ) -> Result<Option<Returning>> {
        if columns.is_empty() {
            return Ok(None);
        }
        self.scopes.push(Scope::default());
        let result = (|| {
            let slots = self.table_source(table, alias, db)?;
            let outputs: Outputs = self.allowing(Allow::Nothing, |c| c.result_columns(columns))?;
            let (columns, values): (Vec<OutColumn>, Vec<Typed>) = outputs.into_iter().unzip();
            Ok(Some(Returning { columns, outputs: values.into_iter().map(|v| v.ex).collect(), slots }))
        })();
        self.scopes.pop();
        result
    }

    fn insert(&mut self, insert: &ast::Insert) -> Result<Insert> {
        let (db, table) = self.core.target(insert.schema.as_deref(), &insert.table, self.home)?;
        let name = &table.name;
        let source = match &insert.source {
            InsertSource::Select(select) => Some(self.query(select)?),
            InsertSource::Default => None,
        };
        let width = source.as_ref().map(|s| s.columns.len());
        // For each column of the source the column of the table. The number after the last is the row number.
        let mut targets = Vec::new();
        if insert.columns.is_empty() {
            targets.extend((0..table.columns.len()).filter(|i| {
                let column = &table.columns[*i];
                !column.hidden && column.generated.is_none()
            }));
            if let Some(width) = width
                && width != targets.len()
            {
                return Err(Error::sql(format!(
                    "table {name} has {} columns but {width} values were supplied",
                    targets.len()
                )));
            }
        } else {
            for column in &insert.columns {
                let target = self
                    .target_column(&table, column)
                    .ok_or_else(|| Error::sql(format!("table {name} has no column named {column}")))?;
                if table.columns.get(target).is_some_and(|c| c.generated.is_some()) {
                    return Err(Error::sql(format!("cannot INSERT into generated column \"{column}\"")));
                }
                targets.push(target);
            }
            if let Some(width) = width
                && width != targets.len()
            {
                return Err(Error::sql(format!("{width} values for {} columns", targets.len())));
            }
        }
        if width.is_none() {
            targets.clear();
        }
        let mut columns = Vec::with_capacity(table.columns.len());
        self.scopes.push(Scope { jump: Some(0), ..Scope::default() });
        for (i, column) in table.columns.iter().enumerate() {
            columns.push(match targets.iter().position(|t| *t == i) {
                Some(place) => ColumnSource::Source(place),
                None if column.generated.is_some() => ColumnSource::Generated,
                None => match &column.default {
                    Some((expr, _)) => ColumnSource::Default(self.expr(expr)?.ex),
                    None => ColumnSource::Default(Ex::Const(Value::Null)),
                },
            });
        }
        self.scopes.pop();
        let alias = insert.alias.as_deref().unwrap_or(name);
        let mut upserts = Vec::with_capacity(insert.upserts.len());
        for upsert in &insert.upserts {
            upserts.push(self.upsert(&table, alias, upsert)?);
        }
        if !upserts.is_empty() && (table.is_view() || table.is_virtual()) {
            let kind = if table.is_view() { "a view" } else { "virtual table" };
            return Err(Error::sql(format!("UPSERT not implemented for {kind} \"{name}\"")));
        }
        let returning = self.returning(db, &table, alias, &insert.returning)?;
        Ok(Insert {
            rowid: targets.iter().position(|t| *t == table.columns.len()),
            db,
            source,
            columns,
            action: insert.action,
            upserts,
            returning,
            table,
        })
    }

    /// The number of a column, or the one after the last for the row number.
    fn target_column(&self, table: &Table, name: &str) -> Option<usize> {
        table.column(name).or_else(|| {
            let is_rowid = ["rowid", "oid", "_rowid_"].iter().any(|r| same(r, name)) && table.has_rowid();
            is_rowid.then(|| table.rowid_column.unwrap_or(table.columns.len()))
        })
    }

    fn upsert(&mut self, table: &Table, alias: &str, upsert: &ast::Upsert) -> Result<Upsert> {
        let index = self.upsert_index(table, upsert)?;
        let Some((set, filter)) = &upsert.update else { return Ok(Upsert { index, update: None }) };
        let width = table.columns.len() + 1;
        let (row, excluded) = (self.slots(width), self.slots(width));
        let own = self.row_source(table, alias, row.clone())?;
        let mut other = self.row_source(table, "excluded", excluded.clone())?;
        other.is_qualified = true;
        self.scopes.push(Scope { sources: vec![own, other], ..Scope::default() });
        let result = (|| {
            let set = self.assignments(table, set)?;
            let filter = filter.as_ref().map(|f| self.expr(f)).transpose()?.map(|f| f.ex);
            Ok(Upsert { index, update: Some(UpsertUpdate { set, filter, row, excluded }) })
        })();
        self.scopes.pop();
        result
    }

    /// The unique index that `ON CONFLICT (...)` means.
    fn upsert_index(&mut self, table: &Table, upsert: &ast::Upsert) -> Result<Option<String>> {
        if upsert.target.is_empty() {
            return Ok(None);
        }
        if let ([term], Some(column)) = (&upsert.target[..], table.rowid_column)
            && let Expr::Column { name, .. } = &term.expr
            && self.target_column(table, name) == Some(column)
        {
            return Ok(Some(String::new()));
        }
        if let ([term], true) = (&upsert.target[..], table.has_rowid())
            && let Expr::Column { name, .. } = &term.expr
            && table.column(name).is_none()
            && self.target_column(table, name).is_some()
        {
            return Ok(Some(String::new()));
        }
        let terms = table.index_terms(&upsert.target)?;
        let has_collation = |i: usize| matches!(upsert.target[i].expr, Expr::Collate(..));
        for index in table.indexes.iter().filter(|i| i.unique && i.terms.len() == terms.len()) {
            let fits = index.terms.iter().all(|own| {
                terms.iter().enumerate().any(|(i, t)| {
                    t.key == own.key && (!has_collation(i) || same(&t.collation, &own.collation))
                })
            });
            let filter_fits = match (&index.filter, &upsert.target_filter) {
                (None, _) => true,
                (Some(own), Some(wanted)) => own == wanted,
                (Some(_), None) => false,
            };
            if fits && filter_fits {
                return Ok(Some(index.name.clone()));
            }
        }
        Err(Error::sql("ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint"))
    }

    fn assignments(&mut self, table: &Table, set: &[Assignment]) -> Result<Vec<(usize, Ex)>> {
        let mut out: Vec<(usize, Ex)> = Vec::with_capacity(set.len());
        for assignment in set {
            let values = if assignment.columns.len() == 1 {
                vec![self.expr(&assignment.value)?]
            } else {
                self.row(&assignment.value)?
            };
            if values.len() != assignment.columns.len() {
                return Err(Error::sql(format!(
                    "{} columns assigned {} values",
                    assignment.columns.len(),
                    values.len()
                )));
            }
            for (name, value) in assignment.columns.iter().zip(values) {
                let column = self
                    .target_column(table, name)
                    .ok_or_else(|| Error::sql(format!("no such column: {name}")))?;
                if table.columns.get(column).is_some_and(|c| c.generated.is_some()) {
                    return Err(Error::sql(format!("cannot UPDATE generated column \"{name}\"")));
                }
                // Of two assignments to one column the last counts.
                out.retain(|(c, _)| *c != column);
                out.push((column, value.ex));
            }
        }
        Ok(out)
    }

    /// Reads the target of `UPDATE` or `DELETE` as the first table of a query. The scope stays.
    fn target_tables(
        &mut self,
        (schema, name): (Option<&str>, &str),
        alias: Option<&String>,
        hint: Option<&ast::IndexHint>,
        from: &[FromItem],
        filter: Option<&Expr>,
    ) -> Result<Tables> {
        let source = ast::Source::Table {
            schema: schema.map(str::to_owned),
            name: name.to_owned(),
            args: None,
            hint: hint.cloned(),
        };
        let mut items = vec![FromItem { alias: alias.cloned(), ..FromItem::of(source) }];
        items.extend(from.iter().cloned());
        let mut tables = Tables::default();
        // The table itself is meant, also if a `WITH` has the same name.
        let ctes = if from.is_empty() { std::mem::take(&mut self.ctes) } else { Vec::new() };
        let result = self.from(&items, &mut tables);
        if from.is_empty() {
            self.ctes = ctes;
        }
        result?;
        if let Some(filter) = filter {
            self.expr(filter)?.ex.split_and(&mut tables.conditions);
        }
        Ok(tables)
    }

    /// What `UPDATE` and `DELETE` must know about each row.
    fn target_outputs(&self, table: &Table) -> Vec<Ex> {
        let source = &self.scopes[self.scopes.len() - 1].sources[0];
        let all = || source.columns.iter().map(|c| c.value.ex.clone());
        if table.is_view() {
            all().collect()
        } else if table.is_virtual() {
            source.rowid.iter().cloned().chain(all()).collect()
        } else {
            self.key_outputs(table, source)
        }
    }

    fn update(&mut self, update: &ast::Update) -> Result<Update> {
        let schema = update.schema.as_deref();
        let (db, table) = self.core.target(schema, &update.table, self.home)?;
        self.scopes.push(Scope::default());
        let result = (|| {
            let tables = self.target_tables(
                (schema, &update.table),
                update.alias.as_ref(),
                update.hint.as_ref(),
                &update.from,
                update.filter.as_ref(),
            )?;
            let slots = tables.drafts.first().map(|d| d.slots.clone()).unwrap_or_default();
            let set = self.assignments(&table, &update.set)?;
            let has_values = !update.from.is_empty() || table.is_view() || table.is_virtual();
            let mut outputs = self.target_outputs(&table);
            if has_values {
                outputs.extend(set.iter().map(|(_, ex)| ex.clone()));
            }
            Ok::<_, Error>((self.find(tables, outputs)?, set, slots, has_values))
        })();
        self.scopes.pop();
        let (find, set, slots, has_values) = result?;
        let alias = update.alias.as_deref().unwrap_or(&table.name);
        let returning = self.returning(db, &table, alias, &update.returning)?;
        Ok(Update { db, action: update.action, find, set, has_values, slots, returning, table })
    }

    fn delete(&mut self, delete: &ast::Delete) -> Result<Delete> {
        let schema = delete.schema.as_deref();
        let (db, table) = self.core.target(schema, &delete.table, self.home)?;
        self.scopes.push(Scope::default());
        let result = (|| {
            let tables = self.target_tables(
                (schema, &delete.table),
                delete.alias.as_ref(),
                delete.hint.as_ref(),
                &[],
                delete.filter.as_ref(),
            )?;
            let outputs = self.target_outputs(&table);
            self.find(tables, outputs)
        })();
        self.scopes.pop();
        let find = result?;
        let alias = delete.alias.as_deref().unwrap_or(&table.name);
        let returning = self.returning(db, &table, alias, &delete.returning)?;
        Ok(Delete { db, find, is_all: delete.filter.is_none(), returning, table })
    }

    /// Compiles a trigger. The first slots are the old row, then comes the new one.
    pub fn trigger(&mut self, table: &Table, trigger: &Trigger) -> Result<TriggerProgram> {
        let width = table.columns.len() + 1;
        let (old, new) = (self.slots(width), self.slots(width));
        let mut sources = Vec::new();
        for (name, slots, is_known) in [
            ("new", new, trigger.create.event != TriggerEvent::Delete),
            ("old", old, trigger.create.event != TriggerEvent::Insert),
        ] {
            if is_known {
                self.tables.push((slots.clone(), table.name.clone()));
                let mut source = self.row_source(table, name, slots)?;
                source.is_qualified = true;
                sources.push(source);
            }
        }
        self.scopes.push(Scope { sources, ..Scope::default() });
        let result = (|| {
            let when = trigger.create.when.as_ref().map(|w| self.expr(w)).transpose()?.map(|w| w.ex);
            let steps = trigger.create.body.iter().map(|s| self.action(s)).collect::<Result<_>>()?;
            Ok(TriggerProgram { when, steps })
        })();
        self.scopes.pop();
        result
    }
}
