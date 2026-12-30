//! `ALTER TABLE`

use std::sync::Arc;

use super::rename::{column_places, main_places, parts, replace_at, table_places};
use super::{RowChange, is_name};
use crate::compile::{Compiler, Scope};
use crate::error::{Error, Result};
use crate::exec::frame::Frame;
use crate::exec::{Core, Exec};
use crate::parse::ast::{AlterAction, ColumnDef, Expr, Statement};
use crate::parse::parse;
use crate::parse::token::quote_name;
use crate::schema::{IndexKey, Origin, Table, lower, same};
use crate::store::btree;
use crate::value::Value;

impl Core {
    pub(super) fn alter(&mut self, schema: Option<&str>, name: &str, action: &AlterAction) -> Result<()> {
        let (db, table) = self.find_table(schema, name, None).ok_or_else(|| Core::no_table(schema, name))?;
        if lower(&table.name).starts_with("sqlite_") {
            return Err(Error::sql(format!("table {} may not be altered", table.name)));
        }
        if table.is_view() {
            let what = match action {
                AlterAction::RenameTable(_) => {
                    return Err(Error::sql(format!("view {} may not be altered", table.name)));
                }
                AlterAction::RenameColumn(..) => "rename columns of",
                AlterAction::AddColumn(..) => return Err(Error::sql("Cannot add a column to a view")),
                AlterAction::DropColumn(_) => "drop column from",
            };
            return Err(Error::sql(format!("cannot {what} view \"{}\"", table.name)));
        }
        if table.is_virtual() && !matches!(action, AlterAction::RenameTable(_)) {
            return Err(match action {
                AlterAction::AddColumn(..) => Error::sql("virtual tables may not be altered"),
                AlterAction::DropColumn(_) => {
                    Error::sql(format!("cannot drop column from virtual table \"{}\"", table.name))
                }
                _ => Error::sql(format!("cannot rename columns of virtual table \"{}\"", table.name)),
            });
        }
        self.begin_write(db)?;
        match action {
            AlterAction::RenameTable(new) => self.rename_table(db, &table, new)?,
            AlterAction::RenameColumn(old, new) => self.rename_column(db, &table, old, new)?,
            AlterAction::AddColumn(def, text) => self.add_column(db, &table, def, text)?,
            AlterAction::DropColumn(column) => self.drop_column(db, &table, column)?,
        }
        self.bump_cookie(db)?;
        self.load(db)
    }

    fn rename_table(&mut self, db: usize, table: &Arc<Table>, new: &str) -> Result<()> {
        self.check_name(new)?;
        let schema = &self.dbs[db].schema;
        if schema.table(new).is_some_and(|t| !same(&t.name, &table.name)) || schema.index(new).is_some() {
            return Err(Error::sql(format!("there is already another table or index with this name: {new}")));
        }
        let old = table.name.clone();
        if let crate::schema::TableKind::Virtual(module) = &table.kind {
            self.flush()?;
            for end in module.shadows() {
                if let Some(shadow) = self.dbs[db].schema.table(&format!("{old}{end}")).cloned() {
                    self.rename_table(db, &shadow, &format!("{new}{end}"))?;
                }
            }
        }
        let (is_legacy, keys) = (self.settings.legacy_alter, self.settings.foreign_keys);
        let automatic = format!("sqlite_autoindex_{old}_");
        self.change_schema_rows(db, |row| {
            let mut row = row.to_vec();
            let mut changed = false;
            if is_name(&row[2], &old) {
                if is_name(&row[0], "table") {
                    row[1] = new.into();
                }
                let index = row[1].to_text().text().into_owned();
                if let Some(number) = index.strip_prefix(&automatic) {
                    row[1] = format!("sqlite_autoindex_{new}_{number}").into();
                }
                row[2] = new.into();
                changed = true;
            }
            if !row[4].is_null() {
                let sql = row[4].to_text().text().into_owned();
                let places = if is_legacy { main_places(&sql, &old, keys) } else { table_places(&sql, &old) };
                if !places.is_empty() {
                    row[4] = replace_at(&sql, &places, (&old, new), true).into();
                    changed = true;
                }
            }
            Ok(if changed { RowChange::Set(row) } else { RowChange::Keep })
        })?;
        for (name, column) in [("sqlite_sequence", "name"), ("sqlite_stat1", "tbl")] {
            if self.dbs[db].schema.table(name).is_some() {
                let place = quote_name(&self.dbs[db].name);
                let sql = format!("UPDATE {place}.{name} SET {column} = ? WHERE {column} = ?");
                self.internal(&sql, &[new.into(), old.as_str().into()])?;
            }
        }
        Ok(())
    }

    /// The places where the texts of a definition mean a column of a table.
    fn places_of_column(&self, db: usize, sql: &str, table: &Table, column: usize) -> Vec<usize> {
        let Ok(parsed) = parse(sql) else { return Vec::new() };
        let mut compiler = Compiler::new(self);
        compiler.home = Some(db);
        compiler.found = Some(Vec::new());
        let name = &table.columns[column].name;
        let mut out = Vec::new();
        match parsed.statement {
            Some(Statement::CreateTable(create)) => {
                let is_own = same(&create.name, &table.name);
                if is_own {
                    out.extend(column_places(sql, name));
                }
                // Another table can name the column only in its foreign keys.
                if let Some(own) = self.dbs[db].schema.table(&create.name)
                    && own.foreign_keys.iter().any(|k| same(&k.table, &table.name))
                {
                    let is_parent = |k: &&crate::parse::ast::ForeignKey| same(&k.table, &table.name);
                    let has = own
                        .foreign_keys
                        .iter()
                        .filter(is_parent)
                        .any(|k| k.parent_columns.iter().any(|c| same(c, name)));
                    if has && !is_own && own.column(name).is_none() {
                        out.extend(column_places(sql, name));
                    } else if has && !is_own {
                        out.extend(parent_places(sql, &table.name, name));
                    }
                }
                if !is_own {
                    return out;
                }
                let slots = compiler.slots(table.columns.len() + 1);
                let Ok(source) = compiler.row_source(table, &table.name, slots) else { return out };
                compiler.scopes.push(Scope { sources: vec![source], jump: Some(0), ..Scope::default() });
                let expressions = table.checks.iter().map(|(_, e, _)| e);
                let generated = table.columns.iter().filter_map(|c| c.generated.as_ref().map(|(e, _)| e));
                for expr in expressions.chain(generated) {
                    expr.walk(&mut |e| out.extend(own_place(e, name)));
                }
            }
            Some(Statement::CreateIndex(create)) if same(&create.table, &table.name) => {
                for expr in create.terms.iter().map(|t| &t.expr).chain(&create.filter) {
                    expr.walk(&mut |e| out.extend(own_place(e, name)));
                }
            }
            Some(Statement::CreateView(create)) => {
                let _ = compiler.closed_query(&create.select);
            }
            Some(Statement::CreateTrigger(create)) => {
                let Some((_, own)) = self.find_table(None, &create.table, Some(db)) else { return out };
                let is_own = same(&own.name, &table.name);
                if is_own && let crate::parse::ast::TriggerEvent::Update(_) = &create.event {
                    let head = sql.to_ascii_uppercase().find(" ON ").unwrap_or(0);
                    out.extend(column_places(sql, name).into_iter().filter(|p| *p < head));
                }
                let trigger = crate::schema::Trigger {
                    name: create.name.clone(),
                    db,
                    create: *create,
                    sql: String::new(),
                };
                compiler.in_trigger = true;
                let _ = compiler.trigger(&own, &trigger);
                // Columns after `SET` and in the list of an `INSERT` belong to the table of their statement.
                for step in &trigger.create.body {
                    let target = match step {
                        Statement::Insert(i) => &i.table,
                        Statement::Update(u) => &u.table,
                        _ => continue,
                    };
                    if same(target, &table.name) {
                        out.extend(column_places(sql, name));
                    }
                }
            }
            _ => {}
        }
        let tables = std::mem::take(&mut compiler.tables);
        for found in compiler.found.take().unwrap_or_default() {
            let Some(slot) = found.slot else { continue };
            let is_own = tables.iter().any(|(slots, own)| {
                let place = slot.wrapping_sub(slots.start);
                let is_rowid = table.rowid_column == Some(column) && slot + 1 == slots.end;
                slots.contains(&slot) && same(own, &table.name) && (place == column || is_rowid)
            });
            if is_own && same(&found.name, name) {
                out.push(found.at);
            }
        }
        out
    }

    fn rename_column(&mut self, db: usize, table: &Arc<Table>, old: &str, new: &str) -> Result<()> {
        let column = table.column(old).ok_or_else(|| Error::sql(format!("no such column: \"{old}\"")))?;
        if table.column(new).is_some_and(|c| c != column) {
            return Err(Error::sql(format!(
                "error in table {} after rename: duplicate column name: {new}",
                table.name
            )));
        }
        let mut changes = Vec::new();
        for row in self.schema_rows(db)? {
            let Some(sql) = row.sql else { continue };
            let places = self.places_of_column(db, &sql, table, column);
            if !places.is_empty() {
                changes.push((row.kind, row.name, replace_at(&sql, &places, (old, new), false)));
            }
        }
        self.change_schema_rows(db, |row| {
            let own = changes.iter().find(|(kind, name, _)| is_name(&row[0], kind) && is_name(&row[1], name));
            let Some((_, _, sql)) = own else { return Ok(RowChange::Keep) };
            let mut row = row.to_vec();
            row[4] = sql.as_str().into();
            Ok(RowChange::Set(row))
        })
    }

    fn set_sql(&mut self, db: usize, table: &str, sql: &str) -> Result<()> {
        self.change_schema_rows(db, |row| {
            if !is_name(&row[0], "table") || !is_name(&row[1], table) {
                return Ok(RowChange::Keep);
            }
            let mut row = row.to_vec();
            row[4] = sql.into();
            Ok(RowChange::Set(row))
        })
    }

    fn add_column(&mut self, db: usize, table: &Arc<Table>, def: &ColumnDef, text: &str) -> Result<()> {
        if def.primary_key.is_some() {
            return Err(Error::sql("Cannot add a PRIMARY KEY column"));
        }
        if def.unique.is_some() {
            return Err(Error::sql("Cannot add a UNIQUE column"));
        }
        if table.column(&def.name).is_some() {
            return Err(Error::sql(format!("duplicate column name: {}", def.name)));
        }
        if def.generated.as_ref().is_some_and(|(_, stored)| *stored) {
            return Err(Error::sql("cannot add a STORED column"));
        }
        let mut is_null = true;
        if let Some((expr, _)) = &def.default {
            let mut compiler = Compiler::new(self);
            let value = compiler.expr(expr).map(|t| t.ex);
            match value {
                Ok(crate::exec::eval::Ex::Const(value)) => is_null = value.is_null(),
                Ok(other) if !matches!(expr, Expr::Call(_)) => {
                    is_null = matches!(other, crate::exec::eval::Ex::Const(Value::Null));
                }
                _ => return Err(Error::sql("Cannot add a column with non-constant default")),
            }
        }
        let root = table.primary().map_or(table.root, |p| p.root);
        let is_empty = crate::store::cursor::count(&mut self.dbs[db].pager, root)? == 0;
        if def.generated.is_none() && !is_empty {
            if def.not_null.is_some() && is_null {
                return Err(Error::sql("Cannot add a NOT NULL column with default value NULL"));
            }
            if self.settings.foreign_keys && !def.references.is_empty() && !is_null {
                return Err(Error::sql("Cannot add a REFERENCES column with non-NULL default value"));
            }
        }
        // Constraints of the table stay at the end.
        let all = parts(&table.sql);
        let last = all.get(table.columns.len() - 1).copied().ok_or_else(Error::corrupt)?;
        let sql = format!("{}, {}{}", &table.sql[..last.1], text.trim_end(), &table.sql[last.1..]);
        let Some(Statement::CreateTable(create)) = parse(&sql)?.statement else {
            return Err(Error::corrupt());
        };
        Table::of_create(&create, sql.clone())?;
        self.set_sql(db, &table.name, &sql)?;
        if !is_empty && (!def.checks.is_empty() || def.generated.is_some() && def.not_null.is_some()) {
            self.load(db)?;
            self.check_rows(db, &table.name)?;
        }
        Ok(())
    }

    /// Checks the constraints of all rows, after a column was added.
    fn check_rows(&mut self, db: usize, name: &str) -> Result<()> {
        let table = self.dbs[db].schema.table(name).cloned().ok_or_else(Error::corrupt)?;
        let writer = self.writer(db, &table)?;
        let mut x = Exec::new(self, &[], Frame::default());
        writer.each_row(&mut x, &mut |x, row| {
            let mut copy = row.clone();
            writer.check_row(x, &mut copy, None, None).map(|_| true)
        })
    }

    fn drop_column(&mut self, db: usize, table: &Arc<Table>, name: &str) -> Result<()> {
        let column = table.column(name).ok_or_else(|| Error::sql(format!("no such column: \"{name}\"")))?;
        let is_unique =
            |i: &&Arc<crate::schema::Index>| i.origin == Origin::Unique && i.place_of(column).is_some();
        if table.columns[column].key > 0 || table.indexes.iter().any(|i| is_unique(&i)) {
            let kind = if table.columns[column].key > 0 { "PRIMARY KEY" } else { "UNIQUE" };
            return Err(Error::sql(format!("cannot drop {kind} column: \"{name}\"")));
        }
        if table.columns.len() == 1 {
            return Err(Error::sql(format!("cannot drop column \"{name}\": no other columns exist")));
        }
        for index in &table.indexes {
            let uses = |e: &Expr| {
                let mut found = false;
                e.walk(&mut |e| found |= own_place(e, name).is_some());
                found
            };
            let used = index.terms.iter().any(|t| match &t.key {
                IndexKey::Column(c) => *c == column,
                IndexKey::Expr(e) => uses(e),
            });
            if used || index.filter.as_ref().is_some_and(uses) {
                return Err(Error::sql(format!(
                    "error in index {} after drop column: no such column: {name}",
                    index.name
                )));
            }
        }
        let all = parts(&table.sql);
        let (start, end) = all.get(column).copied().ok_or_else(Error::corrupt)?;
        let sql = if column + 1 < all.len() {
            format!("{}{}", &table.sql[..start], table.sql[end + 1..].trim_start())
        } else {
            format!("{}{}", &table.sql[..start - 1], &table.sql[end..])
        };
        let failed =
            |e: Error| Error::sql(format!("error in table {} after drop column: {}", table.name, e.message));
        let Some(Statement::CreateTable(create)) = parse(&sql)?.statement else {
            return Err(Error::corrupt());
        };
        let mut new = Table::of_create(&create, sql.clone()).map_err(failed)?;
        new.root = table.root;
        new.indexes.clone_from(&table.indexes);
        crate::write::writer::check(self, db, &Arc::new(new)).map_err(failed)?;
        let is_virtual = table.columns[column].is_virtual();
        let old = self.writer(db, table)?;
        self.set_sql(db, &table.name, &sql)?;
        if is_virtual {
            return Ok(());
        }
        let mut rows = Vec::new();
        let mut x = Exec::new(self, &[], Frame::default());
        old.each_row(&mut x, &mut |_, row| {
            let mut row = row.clone();
            row.remove(column);
            rows.push(row);
            Ok(true)
        })?;
        // The rows of the other columns are the same, so their entries in indexes stay.
        self.load(db)?;
        let table = self.dbs[db].schema.table(&table.name).cloned().ok_or_else(Error::corrupt)?;
        let writer = self.writer(db, &table)?;
        if writer.primary.is_some() {
            btree::clear(
                &mut self.dbs[db].pager,
                writer.primary.as_ref().map_or(table.root, |p| p.index.root),
            )?;
        }
        let mut x = Exec::new(self, &[], Frame::default());
        for mut row in rows {
            writer.add_content(&mut x, &mut row)?;
        }
        Ok(())
    }
}

/// The place of an expression if it is the column of a table alone.
fn own_place(expr: &Expr, name: &str) -> Option<usize> {
    match expr {
        Expr::Column { name: own, at, .. } if same(own, name) => Some(at.0),
        _ => None,
    }
}

/// The places of a parent column in the foreign keys of a table that has a column with the same name.
fn parent_places(sql: &str, parent: &str, name: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for start in table_places(sql, parent) {
        let Some(open) = sql[start..].find('(').map(|i| start + i) else { continue };
        let Some(close) = sql[open..].find(')').map(|i| open + i) else { continue };
        out.extend(column_places(sql, name).into_iter().filter(|p| (open..close).contains(p)));
    }
    out
}
