//! The plain tables behind a full-text table.

use std::sync::Arc;

use super::Options;
use crate::error::{Error, Result};
use crate::exec::frame::Frame;
use crate::exec::{Core, Exec};
use crate::parse::token::quote_name;
use crate::value::Value;
use crate::write::row::RowKey;
use crate::write::writer::Writer;

/// The tables of one index.
pub(super) struct Tables<'t> {
    pub db: usize,
    pub db_name: String,
    pub table: &'t str,
    /// Documents with high numbers come first.
    pub descending: bool,
    pub options: &'t Options,
}

impl<'t> Tables<'t> {
    pub fn new(core: &Core, db: usize, options: &'t Options) -> Tables<'t> {
        Tables {
            db,
            db_name: core.dbs[db].name.clone(),
            table: &options.name,
            descending: options.descending,
            options,
        }
    }

    /// The name of a table for SQL.
    pub fn name(&self, end: &str) -> String {
        format!("{}.{}", quote_name(&self.db_name), quote_name(&format!("{}{end}", self.table)))
    }

    fn writer(&self, core: &mut Core, end: &str) -> Result<Arc<Writer>> {
        let name = format!("{}{end}", self.table);
        let table = core.dbs[self.db].schema.table(&name).cloned();
        core.writer(self.db, &table.ok_or_else(Error::corrupt)?)
    }

    /// A row of a table by its number.
    pub fn row(&self, core: &mut Core, end: &str, rowid: i64) -> Result<Option<Vec<Value>>> {
        let writer = self.writer(core, end)?;
        writer.read(&mut Exec::new(core, &[], Frame::default()), &RowKey::Rowid(rowid))
    }

    /// Writes a row. One with the same number goes.
    pub fn put(&self, core: &mut Core, end: &str, rowid: i64, mut row: Vec<Value>) -> Result<()> {
        let writer = self.writer(core, end)?;
        row.push(Value::Int(rowid));
        writer.add(&mut Exec::new(core, &[], Frame::default()), &mut row)
    }

    pub fn remove(&self, core: &mut Core, end: &str, rowid: i64) -> Result<()> {
        let writer = self.writer(core, end)?;
        let mut x = Exec::new(core, &[], Frame::default());
        match writer.read(&mut x, &RowKey::Rowid(rowid))? {
            Some(mut row) => writer.remove(&mut x, &mut row),
            None => Ok(()),
        }
    }

    /// Makes the tables.
    pub fn create(&self, core: &mut Core) -> Result<()> {
        // SQLite writes the names in these texts always in quotes.
        let place = quote_name(&self.db_name);
        let name = |end: &str| format!("{place}.'{}{end}'", self.table.replace('\'', "''"));
        if self.options.content.is_none() {
            let columns = self.options.columns.iter().enumerate();
            let mut columns: Vec<String> =
                columns.map(|(i, c)| format!("'c{i}{}'", c.replace('\'', "''"))).collect();
            columns.extend(self.options.language.iter().map(|_| "langid".to_owned()));
            let sql = format!(
                "CREATE TABLE {}(docid INTEGER PRIMARY KEY, {})",
                name("_content"),
                columns.join(", ")
            );
            core.internal(&sql, &[])?;
        }
        core.internal(
            &format!("CREATE TABLE {}(blockid INTEGER PRIMARY KEY, block BLOB)", name("_segments")),
            &[],
        )?;
        core.internal(
            &format!(
                "CREATE TABLE {}(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,\
                 end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))",
                name("_segdir")
            ),
            &[],
        )?;
        if self.options.has_sizes {
            core.internal(
                &format!("CREATE TABLE {}(docid INTEGER PRIMARY KEY, size BLOB)", name("_docsize")),
                &[],
            )?;
        }
        if self.options.is_fts4 {
            core.internal(
                &format!("CREATE TABLE {}(id INTEGER PRIMARY KEY, value BLOB)", name("_stat")),
                &[],
            )?;
        }
        Ok(())
    }

    /// The texts of a document, and its language.
    pub fn content(&self, core: &mut Core, rowid: i64) -> Result<Option<Vec<Value>>> {
        match self.options.content.as_deref() {
            None => Ok(self.row(core, "_content", rowid)?.map(|mut row| {
                row.pop();
                row.remove(0);
                if self.options.language.is_none() {
                    row.push(Value::Int(0));
                }
                row
            })),
            Some("") => Ok(None),
            Some(table) => {
                let columns: Vec<String> = self.options.columns.iter().map(|c| quote_name(c)).collect();
                let language =
                    self.options.language.as_ref().map_or_else(|| "0".to_owned(), |l| quote_name(l));
                let place = quote_name(&self.db_name);
                let table = quote_name(table);
                let sql =
                    format!("SELECT {}, {language} FROM {place}.{table} WHERE rowid = ?", columns.join(", "));
                Ok(core.internal(&sql, &[Value::Int(rowid)])?.pop())
            }
        }
    }
}
