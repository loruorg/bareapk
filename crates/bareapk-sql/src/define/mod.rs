//! `CREATE`, `DROP` and `ALTER`.

mod alter;
mod create;
mod drop;
mod rename;

use crate::error::{Error, Result};
use crate::exec::Core;
use crate::exec::core::{MAIN, TEMP};
use crate::parse::ast::Statement;
use crate::schema::{lower, same};
use crate::store::cursor::Cursor;
use crate::store::record::{decode, encode};
use crate::store::{btree, record::Encoding};
use crate::value::Value;

/// A change of a row of the schema table.
pub(crate) enum RowChange {
    Keep,
    Set(Vec<Value>),
    Remove,
}

impl Core {
    /// Runs a statement that changes a schema. `sql` is its text.
    pub fn define(&mut self, statement: &Statement, sql: &str) -> Result<()> {
        match statement {
            Statement::CreateTable(create) => self.create_table(create, sql),
            Statement::CreateIndex(create) => self.create_index(create, sql),
            Statement::CreateView(create) => self.create_view(create, sql),
            Statement::CreateTrigger(create) => self.create_trigger(create, sql),
            Statement::CreateVirtual(create) => self.create_virtual(create, sql),
            Statement::Drop { kind, if_exists, schema, name } => {
                self.drop_object(*kind, *if_exists, schema.as_deref(), name)
            }
            Statement::Alter { schema, table, action } => self.alter(schema.as_deref(), table, action),
            _ => Err(Error::sql("not a definition")),
        }
    }

    /// The database for a new object.
    fn new_place(&self, schema: Option<&str>, temporary: bool) -> Result<usize> {
        match schema {
            Some(name) => {
                let db = self.db(name)?;
                if temporary && db != TEMP {
                    return Err(Error::sql("temporary table name must be unqualified"));
                }
                Ok(db)
            }
            None => Ok(if temporary { TEMP } else { MAIN }),
        }
    }

    fn check_name(&self, name: &str) -> Result<()> {
        if lower(name).starts_with("sqlite_") && !self.settings.writable_schema && !self.is_internal {
            return Err(Error::sql(format!("object name reserved for internal use: {name}")));
        }
        Ok(())
    }

    /// Adds a row to the schema table.
    pub fn add_schema_row(
        &mut self,
        db: usize,
        kind: &str,
        name: &str,
        table: &str,
        root: u32,
        sql: Option<&str>,
    ) -> Result<()> {
        let own = &mut self.dbs[db];
        let mut cursor = Cursor::new(1);
        let rowid = if cursor.last(&mut own.pager)? { cursor.rowid() + 1 } else { 1 };
        let row = [kind.into(), name.into(), table.into(), Value::Int(root.into()), sql.into()];
        write_row(&mut own.pager, own.encoding, rowid, &row)
    }

    /// Goes through the rows of the schema table and changes them.
    pub fn change_schema_rows(
        &mut self,
        db: usize,
        mut change: impl FnMut(&[Value]) -> Result<RowChange>,
    ) -> Result<()> {
        let own = &mut self.dbs[db];
        let mut cursor = Cursor::new(1);
        let mut rows = Vec::new();
        let mut valid = cursor.first(&mut own.pager)?;
        while valid {
            let mut row = decode(cursor.payload(&mut own.pager, 5)?, own.encoding)?;
            row.resize(5, Value::Null);
            rows.push((cursor.rowid(), row));
            valid = cursor.next(&mut own.pager)?;
        }
        for (rowid, row) in rows {
            match change(&row)? {
                RowChange::Keep => {}
                RowChange::Set(row) => write_row(&mut own.pager, own.encoding, rowid, &row)?,
                RowChange::Remove => {
                    btree::delete_row(&mut own.pager, 1, rowid)?;
                }
            }
        }
        Ok(())
    }

    /// Runs a statement for the library itself, which can use names that are reserved.
    pub fn internal(&mut self, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>> {
        use crate::exec::Exec;
        use crate::exec::frame::Frame;
        let statement = crate::parse::parse(sql)?.statement.ok_or_else(Error::corrupt)?;
        if !matches!(
            statement,
            Statement::Select(_) | Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_)
        ) {
            let was_internal = std::mem::replace(&mut self.is_internal, true);
            let result = self.define(&statement, sql);
            self.is_internal = was_internal;
            return result.map(|()| Vec::new());
        }
        let program = crate::compile::write::compile(self, &statement)?;
        let (changes, total, rowid) = (self.changes, self.total_changes, self.last_rowid);
        let mut rows = Vec::new();
        let mut x = Exec::new(self, params, Frame::new(program.size));
        let result = program.plan.run(&mut x, &mut |_, row| {
            rows.push(std::mem::take(row));
            Ok(true)
        });
        (self.changes, self.total_changes, self.last_rowid) = (changes, total, rowid);
        result.map(|()| rows)
    }
}

fn write_row(
    pager: &mut crate::store::pager::Pager,
    encoding: Encoding,
    rowid: i64,
    row: &[Value],
) -> Result<()> {
    let mut record = Vec::new();
    encode(row.iter(), encoding, &mut record);
    btree::insert_row(pager, 1, rowid, &record)
}

/// Whether a value of a schema row is a name.
fn is_name(value: &Value, name: &str) -> bool {
    same(&value.to_text().text(), name)
}
