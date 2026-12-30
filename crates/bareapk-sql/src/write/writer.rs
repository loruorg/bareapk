//! What must happen when a row of a table changes, compiled once for each table.

use std::sync::Arc;

use crate::compile::{Compiler, Scope};
use crate::error::{Error, Result};
use crate::exec::eval::Ex;
use crate::exec::frame::{Frame, FrameSize};
use crate::exec::plan::Field;
use crate::exec::{Core, Exec};
use crate::schema::{Index, IndexKey, IndexTerm, Table, lower};
use crate::store::record::{KeyOrder, KeyPart};
use crate::value::{Affinity, Value};

/// The values of all columns in the order of the table, and the row number at the end.
pub(crate) type Row = Vec<Value>;

pub(crate) struct IndexWriter {
    pub index: Arc<Index>,
    /// Includes what makes entries with the same values different: the row number or the primary key.
    pub order: Arc<KeyOrder>,
    /// The values of an entry.
    pub values: Vec<Ex>,
    pub filter: Option<Ex>,
}

pub(crate) struct Writer {
    pub db: usize,
    pub table: Arc<Table>,
    /// Columns that are computed and kept in the file.
    pub generated: Vec<(usize, Ex)>,
    /// The name for the error, and the condition.
    pub checks: Vec<(String, Ex)>,
    pub indexes: Vec<IndexWriter>,
    /// The tree of a table without row numbers.
    pub primary: Option<IndexWriter>,
    /// How a row of the file is read.
    pub fields: Vec<Field>,
    pub stored: Vec<usize>,
    /// The values of columns that are computed when they are read.
    pub computed: Vec<(usize, Ex)>,
    pub size: FrameSize,
}

impl Core {
    /// The writer of a table.
    pub fn writer(&mut self, db: usize, table: &Arc<Table>) -> Result<Arc<Writer>> {
        let key = (db, lower(&table.name));
        if let Some(known) = self.writers.get(&key) {
            return Ok(known.clone());
        }
        let writer = Arc::new(Writer::new(self, db, table)?);
        self.writers.insert(key, writer.clone());
        Ok(writer)
    }
}

/// Compiles all expressions of a table, to find errors in them.
pub(crate) fn check(core: &Core, db: usize, table: &Arc<Table>) -> Result<()> {
    Writer::new(core, db, table).map(|_| ())
}

impl Writer {
    fn new(core: &Core, db: usize, table: &Arc<Table>) -> Result<Writer> {
        let mut compiler = Compiler::new(core);
        compiler.home = Some(db);
        let slots = compiler.slots(table.columns.len() + 1);
        let source = compiler.row_source(table, &table.name, slots.clone())?;
        let column_ex: Vec<Ex> = source.columns.iter().map(|c| c.value.ex.clone()).collect();
        compiler.scopes.push(Scope { sources: vec![source], jump: Some(0), ..Scope::default() });

        let mut generated = Vec::new();
        for (i, column) in table.columns.iter().enumerate() {
            if let Some((expr, true)) = &column.generated {
                let ex = compiler.expr(expr)?.ex;
                generated.push((i, Ex::Apply(Box::new(ex), column.affinity)));
            }
        }
        sort_generated(&mut generated)?;
        let mut checks = Vec::new();
        for (name, expr, text) in &table.checks {
            checks.push((name.clone().unwrap_or_else(|| text.clone()), compiler.expr(expr)?.ex));
        }
        let encoding = core.dbs[db].encoding;
        let mut writer_of = |index: &Arc<Index>, terms: Vec<&IndexTerm>| -> Result<IndexWriter> {
            let mut values = Vec::with_capacity(terms.len() + 1);
            let mut parts = Vec::with_capacity(terms.len() + 1);
            for term in terms {
                values.push(match &term.key {
                    IndexKey::Column(i) => column_ex[*i].clone(),
                    IndexKey::Expr(expr) => compiler.expr(expr)?.ex,
                });
                parts.push(KeyPart {
                    collation: core.functions.collation(&term.collation)?,
                    descending: term.descending,
                });
            }
            if table.has_rowid() {
                values.push(Ex::Slot(slots.end - 1));
                parts.push(KeyPart::default());
            }
            let filter = index.filter.as_ref().map(|f| compiler.expr(f)).transpose()?.map(|t| t.ex);
            Ok(IndexWriter {
                index: index.clone(),
                order: Arc::new(KeyOrder { parts, encoding }),
                values,
                filter,
            })
        };
        let mut indexes = Vec::with_capacity(table.indexes.len());
        let mut primary = None;
        for index in &table.indexes {
            if table.primary().is_some_and(|p| p.name == index.name) {
                let mut own = writer_of(index, index.terms.iter().chain(&index.extra).collect())?;
                // Only the key counts for the order. The other columns are content.
                let parts = own.order.parts[..index.terms.len()].to_vec();
                own.order = Arc::new(KeyOrder { parts, encoding });
                primary = Some(own);
            } else {
                indexes.push(writer_of(index, index.terms.iter().chain(&index.extra).collect())?);
            }
        }
        let stored = table.stored();
        let mut fields = Vec::with_capacity(stored.len());
        for (position, column) in stored.iter().enumerate() {
            let own = &table.columns[*column];
            let default = match &own.default {
                Some((expr, _)) => match compiler.expr(expr).map(|t| t.ex) {
                    Ok(Ex::Const(value)) => value.apply(own.affinity),
                    _ => Value::Null,
                },
                None => Value::Null,
            };
            fields.push(Field { position, slot: *column, is_real: own.affinity == Affinity::Real, default });
        }
        let computed = (0..table.columns.len())
            .filter(|i| table.columns[*i].is_virtual())
            .map(|i| (i, column_ex[i].clone()))
            .collect();
        Ok(Writer {
            db,
            table: table.clone(),
            generated,
            checks,
            indexes,
            primary,
            fields,
            stored,
            computed,
            size: compiler.size,
        })
    }

    /// Runs code whose expressions see the row in their slots.
    pub fn with_row<T>(
        &self,
        x: &mut Exec<'_>,
        row: &mut Row,
        inner: impl FnOnce(&mut Exec<'_>) -> Result<T>,
    ) -> Result<T> {
        let width = row.len();
        let mut frame = Frame::new(FrameSize { slots: 0, ..self.size });
        frame.slots = std::mem::take(row);
        frame.slots.resize(self.size.slots.max(width), Value::Null);
        std::mem::swap(&mut x.frame, &mut frame);
        let result = inner(x);
        std::mem::swap(&mut x.frame, &mut frame);
        frame.slots.truncate(width);
        *row = frame.slots;
        result
    }

    /// Computes the columns that depend on others.
    pub fn generate(&self, x: &mut Exec<'_>, row: &mut Row) -> Result<()> {
        if self.generated.is_empty() {
            return Ok(());
        }
        self.with_row(x, row, |x| {
            for (column, ex) in &self.generated {
                x.frame.slots[*column] = ex.eval(x)?;
            }
            Ok(())
        })
    }

    /// The entry of an index for a row, or None if the index leaves it out.
    pub fn entry(&self, x: &mut Exec<'_>, index: &IndexWriter, row: &mut Row) -> Result<Option<Vec<Value>>> {
        self.with_row(x, row, |x| {
            if let Some(filter) = &index.filter
                && filter.test(x)? != Some(true)
            {
                return Ok(None);
            }
            index.values.iter().map(|v| v.eval(x)).collect::<Result<_>>().map(Some)
        })
    }

    /// The values of the primary key, for a table without row numbers.
    pub fn key(&self, row: &Row) -> Vec<Value> {
        let Some(primary) = &self.primary else { return Vec::new() };
        let value = |ex: &Ex| if let Ex::Slot(i) = ex { row[*i].clone() } else { Value::Null };
        primary.values[..primary.index.terms.len()].iter().map(value).collect()
    }
}

/// Puts columns after those that they use.
fn sort_generated(all: &mut Vec<(usize, Ex)>) -> Result<()> {
    let mut open = std::mem::take(all);
    while !open.is_empty() {
        let names: Vec<usize> = open.iter().map(|(i, _)| *i).collect();
        let (ready, rest): (Vec<_>, Vec<_>) = open.into_iter().partition(|(own, ex)| {
            let mut waits = false;
            ex.slots(&mut |s| waits |= s != *own && names.contains(&s));
            !waits
        });
        if ready.is_empty() {
            return Err(Error::sql("generated column loop"));
        }
        all.extend(ready);
        open = rest;
    }
    Ok(())
}
