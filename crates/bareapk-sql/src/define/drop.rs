//! `DROP`

use super::{RowChange, is_name};
use crate::error::{Error, Result};
use crate::exec::Core;
use crate::parse::ast::ObjectKind;
use crate::parse::token::quote_name;
use crate::schema::{Origin, Table, lower, same};
use crate::value::Value;

fn full(schema: Option<&str>, name: &str) -> String {
    schema.map_or_else(|| name.to_owned(), |s| format!("{s}.{name}"))
}

impl Core {
    pub(super) fn drop_object(
        &mut self,
        kind: ObjectKind,
        if_exists: bool,
        schema: Option<&str>,
        name: &str,
    ) -> Result<()> {
        if let Some(schema) = schema {
            self.db(schema)?;
        }
        let places: Vec<usize> = match schema {
            Some(schema) => vec![self.db(schema)?],
            None => [1, 0].into_iter().chain(2..self.dbs.len()).collect(),
        };
        match kind {
            ObjectKind::Table | ObjectKind::View => {
                let found =
                    places.iter().find_map(|i| self.dbs[*i].schema.table(name).map(|t| (*i, t.clone())));
                let word = if kind == ObjectKind::View { "view" } else { "table" };
                let Some((db, table)) = found.filter(|(_, t)| t.root != 1) else {
                    if if_exists {
                        return Ok(());
                    }
                    return Err(Error::sql(format!("no such {word}: {}", full(schema, name))));
                };
                if table.is_view() != (kind == ObjectKind::View) {
                    let other = if table.is_view() { "VIEW" } else { "TABLE" };
                    let name = &table.name;
                    return Err(Error::sql(format!(
                        "use DROP {other} to delete {} {name}",
                        other.to_ascii_lowercase()
                    )));
                }
                if lower(name).starts_with("sqlite_")
                    && !lower(name).starts_with("sqlite_stat")
                    && !self.is_internal
                {
                    return Err(Error::sql(format!("table {} may not be dropped", table.name)));
                }
                self.begin_write(db)?;
                self.drop_table(db, &table)
            }
            ObjectKind::Index => {
                let found =
                    places.iter().find_map(|i| self.dbs[*i].schema.index(name).map(|(_, x)| (*i, x.clone())));
                let Some((db, index)) = found else {
                    if if_exists {
                        return Ok(());
                    }
                    return Err(Error::sql(format!("no such index: {}", full(schema, name))));
                };
                if index.origin != Origin::Create {
                    return Err(Error::sql(
                        "index associated with UNIQUE or PRIMARY KEY constraint cannot be dropped",
                    ));
                }
                self.begin_write(db)?;
                self.change_schema_rows(db, |row| {
                    let is_own = is_name(&row[0], "index") && is_name(&row[1], &index.name);
                    Ok(if is_own { RowChange::Remove } else { RowChange::Keep })
                })?;
                self.drop_stats(db, "idx", &index.name)?;
                self.drop_root(db, index.root)?;
                self.bump_cookie(db)?;
                self.load(db)
            }
            ObjectKind::Trigger => {
                let found =
                    places.into_iter().find(|i| self.dbs[*i].schema.triggers.contains_key(&lower(name)));
                let Some(db) = found else {
                    if if_exists {
                        return Ok(());
                    }
                    return Err(Error::sql(format!("no such trigger: {}", full(schema, name))));
                };
                self.begin_write(db)?;
                self.change_schema_rows(db, |row| {
                    let is_own = is_name(&row[0], "trigger") && is_name(&row[1], name);
                    Ok(if is_own { RowChange::Remove } else { RowChange::Keep })
                })?;
                self.bump_cookie(db)?;
                self.load(db)
            }
        }
    }

    /// Removes a table or a view with everything that belongs to it.
    pub fn drop_table(&mut self, db: usize, table: &Table) -> Result<()> {
        let name = &table.name;
        if let crate::schema::TableKind::Virtual(module) = &table.kind {
            self.pending.remove(&(db, lower(name)));
            for end in module.shadows() {
                let shadow = format!("{name}{end}");
                if let Some(own) = self.dbs[db].schema.table(&shadow).cloned() {
                    self.drop_table(db, &own)?;
                }
            }
        } else if !table.is_view() && self.settings.foreign_keys && self.is_parent(db, name) {
            // Rows of other tables can depend on those that go.
            self.internal(
                &format!("DELETE FROM {}.{}", quote_name(&self.dbs[db].name), quote_name(name)),
                &[],
            )?;
            crate::write::fk::check_statement(self)?;
        }
        // A temporary trigger for a table of this name in another database stays.
        let others: Vec<String> =
            self.dbs[db].schema.triggers.values().filter(|t| t.db != db).map(|t| t.name.clone()).collect();
        self.change_schema_rows(db, |row| {
            let stays = is_name(&row[0], "trigger") && others.iter().any(|other| is_name(&row[1], other));
            Ok(if is_name(&row[2], name) && !stays { RowChange::Remove } else { RowChange::Keep })
        })?;
        // Temporary triggers can be for tables of other databases.
        let own: Vec<String> = self.dbs[1]
            .schema
            .triggers
            .values()
            .filter(|t| t.db == db && same(&t.create.table, name) && db != 1)
            .map(|t| t.name.clone())
            .collect();
        for trigger in own {
            self.drop_object(ObjectKind::Trigger, true, Some("temp"), &trigger)?;
        }
        let mut roots: Vec<u32> =
            table.indexes.iter().map(|i| i.root).chain([table.root]).filter(|r| *r > 1).collect();
        roots.sort_unstable();
        roots.dedup();
        for root in roots.into_iter().rev() {
            self.drop_root(db, root)?;
        }
        if table.autoincrement && self.dbs[db].schema.table("sqlite_sequence").is_some() {
            let sql =
                format!("DELETE FROM {}.sqlite_sequence WHERE name = ?", quote_name(&self.dbs[db].name));
            self.internal(&sql, &[Value::from(name.as_str())])?;
        }
        self.drop_stats(db, "tbl", name)?;
        self.bump_cookie(db)?;
        self.load(db)
    }

    /// Whether foreign keys of any table point to a table.
    fn is_parent(&self, db: usize, name: &str) -> bool {
        self.dbs[db].schema.tables.values().any(|t| t.foreign_keys.iter().any(|k| same(&k.table, name)))
    }

    fn drop_stats(&mut self, db: usize, column: &str, name: &str) -> Result<()> {
        if self.dbs[db].schema.table("sqlite_stat1").is_none() {
            return Ok(());
        }
        let sql = format!("DELETE FROM {}.sqlite_stat1 WHERE {column} = ?", quote_name(&self.dbs[db].name));
        self.internal(&sql, &[Value::from(name)]).map(|_| ())
    }

    /// Removes a tree. Another one can move to its first page, and then its schema row changes.
    pub fn drop_root(&mut self, db: usize, root: u32) -> Result<()> {
        let moved = crate::store::vacuum::drop_root(&mut self.dbs[db].pager, root)?;
        let Some((old, new)) = moved else { return Ok(()) };
        self.change_schema_rows(db, |row| {
            if row[3].to_int() != i64::from(old) {
                return Ok(RowChange::Keep);
            }
            let mut row = row.to_vec();
            row[3] = Value::Int(new.into());
            Ok(RowChange::Set(row))
        })
    }
}
