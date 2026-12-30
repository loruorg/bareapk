//! Adds, changes and removes single rows, with their index entries and constraints.

use super::fk;
use super::writer::{IndexWriter, Row, Writer};
use crate::error::{Error, OnConflict, Result, code};
use crate::exec::Exec;
use crate::exec::scan::load;
use crate::schema::{IndexKey, Origin, TableKind};
use crate::store::btree;
use crate::store::cursor::Cursor;
use crate::store::record::encode;
use crate::value::{Affinity, Value};

/// What finds a row again.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowKey {
    Rowid(i64),
    /// The primary key of a table without row numbers.
    Key(Vec<Value>),
}

/// What the constraints say about a new row.
pub(crate) enum Verdict {
    Good,
    /// `OR IGNORE`
    Skip,
    /// The row that is in the way, and the place of the `ON CONFLICT` that wants to change it.
    Conflict(RowKey, usize),
}

impl Writer {
    pub fn key_of(&self, row: &Row) -> RowKey {
        if self.primary.is_some() {
            RowKey::Key(self.key(row))
        } else {
            RowKey::Rowid(row[row.len() - 1].to_int())
        }
    }

    /// Reads a row, also the columns that are computed when they are read.
    pub fn read(&self, x: &mut Exec<'_>, key: &RowKey) -> Result<Option<Row>> {
        let db = &mut x.core.dbs[self.db];
        let mut row = vec![Value::Null; self.table.columns.len() + 1];
        let mut cursor;
        match (key, &self.primary) {
            (RowKey::Rowid(rowid), None) => {
                cursor = Cursor::new(self.table.root);
                if !cursor.seek_row(&mut db.pager, *rowid)? {
                    return Ok(None);
                }
                row[self.table.columns.len()] = Value::Int(*rowid);
            }
            (RowKey::Key(values), Some(primary)) => {
                cursor = Cursor::new(primary.index.root);
                let found = cursor.seek_key(&mut db.pager, values, &primary.order, false)?
                    && cursor.compare(&mut db.pager, values, &primary.order)?.is_eq();
                if !found {
                    return Ok(None);
                }
            }
            _ => return Err(Error::corrupt()),
        }
        load(&self.fields, cursor.payload(&mut db.pager, usize::MAX)?, &mut row, db.encoding)?;
        if let (Some(column), RowKey::Rowid(rowid)) = (self.table.rowid_column, key) {
            row[column] = Value::Int(*rowid);
        }
        self.compute(x, &mut row)?;
        Ok(Some(row))
    }

    /// Sets the columns that are computed when they are read.
    pub fn compute(&self, x: &mut Exec<'_>, row: &mut Row) -> Result<()> {
        if self.computed.is_empty() {
            return Ok(());
        }
        self.with_row(x, row, |x| {
            for (column, ex) in &self.computed {
                x.frame.slots[*column] = ex.eval(x)?;
            }
            Ok(())
        })
    }

    /// Gives the values the types of their columns.
    pub fn apply_types(&self, row: &mut Row) -> Result<()> {
        for (value, column) in row.iter_mut().zip(&self.table.columns) {
            *value = std::mem::take(value).apply(column.affinity);
        }
        if self.table.strict {
            for (value, column) in row.iter().zip(&self.table.columns) {
                let name = column.type_name.to_ascii_uppercase();
                let fits = match name.as_str() {
                    "INT" | "INTEGER" => matches!(value, Value::Int(_)),
                    "REAL" => matches!(value, Value::Real(_)),
                    "TEXT" => matches!(value, Value::Text(_)),
                    "BLOB" => matches!(value, Value::Blob(_)),
                    _ => true,
                };
                if !fits && !value.is_null() && column.generated.is_none() {
                    let found = value.type_name().to_ascii_uppercase();
                    let found = if found == "INTEGER" { "INT".to_owned() } else { found };
                    let (table, column) = (&self.table.name, &column.name);
                    let text = format!("cannot store {found} value in {name} column {table}.{column}");
                    return Err(Error::new(code::CONSTRAINT_DATATYPE, text));
                }
            }
        }
        Ok(())
    }

    /// Checks everything that does not depend on other rows. `defaults` are for `NOT NULL ON CONFLICT REPLACE`.
    pub fn check_row(
        &self,
        x: &mut Exec<'_>,
        row: &mut Row,
        action: Option<OnConflict>,
        changed: Option<&[bool]>,
    ) -> Result<Verdict> {
        for (i, column) in self.table.columns.iter().enumerate() {
            let Some(own) = column.not_null else { continue };
            if self.table.rowid_column == Some(i) || !row[i].is_null() || changed.is_some_and(|c| !c[i]) {
                continue;
            }
            let mut action = action.unwrap_or(own);
            if action == OnConflict::Replace {
                let default =
                    self.fields.iter().find(|f| f.slot == i).map(|f| f.default.clone()).unwrap_or_default();
                if default.is_null() {
                    action = OnConflict::Abort;
                } else {
                    row[i] = default;
                    continue;
                }
            }
            if action == OnConflict::Ignore {
                return Ok(Verdict::Skip);
            }
            let text = format!("NOT NULL constraint failed: {}.{}", self.table.name, column.name);
            return Err(Error::new(code::CONSTRAINT_NOTNULL, text).with_action(action));
        }
        if self.checks.is_empty() || x.core.settings.ignore_checks {
            return Ok(Verdict::Good);
        }
        let failed = self.with_row(x, row, |x| {
            for (name, check) in &self.checks {
                if check.test(x)? == Some(false) {
                    return Ok(Some(name));
                }
            }
            Ok(None)
        })?;
        match (failed, action) {
            (None, _) => Ok(Verdict::Good),
            (Some(_), Some(OnConflict::Ignore)) => Ok(Verdict::Skip),
            (Some(name), action) => {
                // `REPLACE` has no meaning for a check.
                let action = action.filter(|a| *a != OnConflict::Replace).unwrap_or_default();
                Err(Error::new(code::CONSTRAINT_CHECK, format!("CHECK constraint failed: {name}"))
                    .with_action(action))
            }
        }
    }

    /// The row that has the same key as a new one, if there is one.
    fn same_key(
        &self,
        x: &mut Exec<'_>,
        index: Option<&IndexWriter>,
        row: &mut Row,
    ) -> Result<Option<RowKey>> {
        let Some(index) = index else {
            // The row number itself.
            let rowid = row[row.len() - 1].to_int();
            let pager = &mut x.core.dbs[self.db].pager;
            return Ok(Cursor::new(self.table.root).seek_row(pager, rowid)?.then_some(RowKey::Rowid(rowid)));
        };
        let Some(entry) = self.entry(x, index, row)? else { return Ok(None) };
        let terms = index.index.terms.len();
        if entry[..terms].iter().any(Value::is_null) {
            return Ok(None);
        }
        let db = &mut x.core.dbs[self.db];
        let mut cursor = Cursor::new(index.index.root);
        let found = cursor.seek_key(&mut db.pager, &entry[..terms], &index.order, false)?
            && cursor.compare(&mut db.pager, &entry[..terms], &index.order)?.is_eq();
        if !found {
            return Ok(None);
        }
        let other = crate::store::record::decode(cursor.payload(&mut db.pager, usize::MAX)?, db.encoding)?;
        let Some(primary) = &self.primary else {
            return Ok(Some(RowKey::Rowid(other.get(terms).map_or(0, Value::to_int))));
        };
        let places = primary.index.terms.iter().map(|t| match t.key {
            IndexKey::Column(c) => index.index.place_of(c),
            IndexKey::Expr(_) => None,
        });
        Ok(Some(RowKey::Key(
            places.map(|p| p.and_then(|p| other.get(p).cloned()).unwrap_or_default()).collect(),
        )))
    }

    /// Looks for rows with the same unique values. With `REPLACE` they are removed. `own` is the row that is changed.
    pub fn check_unique(
        &self,
        x: &mut Exec<'_>,
        row: &mut Row,
        own: Option<&RowKey>,
        action: Option<OnConflict>,
        upserts: &[Option<String>],
    ) -> Result<Verdict> {
        let mut all: Vec<(Option<&IndexWriter>, OnConflict)> = Vec::with_capacity(self.indexes.len() + 1);
        match &self.primary {
            Some(primary) => all.push((Some(primary), primary.index.conflict)),
            None => all.push((None, self.table.rowid_conflict)),
        }
        all.extend(self.indexes.iter().filter(|i| i.index.unique).map(|i| (Some(i), i.index.conflict)));
        let name_of = |index: Option<&IndexWriter>| index.map(|i| i.index.name.clone());
        let upsert_of = |index: Option<&IndexWriter>| {
            let name = name_of(index).unwrap_or_default();
            upserts.iter().position(|u| u.as_ref().is_none_or(|u| *u == name))
        };
        // What removes rows comes last, so that another constraint can still stop everything.
        all.sort_by_key(|(index, own)| {
            (upsert_of(*index).is_none() && action.unwrap_or(*own) == OnConflict::Replace)
        });
        for (index, default) in all {
            let Some(other) = self.same_key(x, index, row)? else { continue };
            if own.is_some_and(|own| self.is_same_row(own, &other)) {
                continue;
            }
            if let Some(upsert) = upsert_of(index) {
                return Ok(Verdict::Conflict(other, upsert));
            }
            match action.unwrap_or(default) {
                OnConflict::Ignore => return Ok(Verdict::Skip),
                OnConflict::Replace => {
                    let fires = x.core.settings.recursive_triggers;
                    self.replace(x, &other, fires)?;
                }
                action => return Err(self.unique_error(index).with_action(action)),
            }
        }
        Ok(Verdict::Good)
    }

    fn is_same_row(&self, a: &RowKey, b: &RowKey) -> bool {
        match (a, b, &self.primary) {
            (RowKey::Key(a), RowKey::Key(b), Some(primary)) => a
                .iter()
                .zip(b)
                .zip(&primary.order.parts)
                .all(|((a, b), p)| a.compare(b, &p.collation).is_eq()),
            _ => a == b,
        }
    }

    fn unique_error(&self, index: Option<&IndexWriter>) -> Error {
        let table = &self.table.name;
        let Some(index) = index.map(|i| &i.index) else {
            return match self.table.rowid_column {
                Some(column) => {
                    let name = &self.table.columns[column].name;
                    Error::new(
                        code::CONSTRAINT_PRIMARYKEY,
                        format!("UNIQUE constraint failed: {table}.{name}"),
                    )
                }
                None => {
                    Error::new(code::CONSTRAINT_ROWID, format!("UNIQUE constraint failed: {table}.rowid"))
                }
            };
        };
        let code = if index.origin == Origin::PrimaryKey {
            code::CONSTRAINT_PRIMARYKEY
        } else {
            code::CONSTRAINT_UNIQUE
        };
        let mut names = Vec::with_capacity(index.terms.len());
        for term in &index.terms {
            match term.key {
                IndexKey::Column(i) => names.push(format!("{table}.{}", self.table.columns[i].name)),
                IndexKey::Expr(_) => {
                    return Error::new(code, format!("UNIQUE constraint failed: index '{}'", index.name));
                }
            }
        }
        Error::new(code, format!("UNIQUE constraint failed: {}", names.join(", ")))
    }

    /// Removes a row that is in the way of a new one.
    fn replace(&self, x: &mut Exec<'_>, key: &RowKey, fires: bool) -> Result<()> {
        let Some(mut old) = self.read(x, key)? else { return Ok(()) };
        if fires {
            super::delete::delete_with_triggers(x, self, old, false)?;
            return Ok(());
        }
        fk::before_delete(x, self, &mut old)?;
        self.remove(x, &mut old)?;
        fk::after_delete(x, self, &old)
    }

    /// Writes a new row. The constraints are checked before.
    pub fn add(&self, x: &mut Exec<'_>, row: &mut Row) -> Result<()> {
        for index in &self.indexes {
            self.add_entry(x, index, row)?;
        }
        self.add_content(x, row)
    }

    pub fn add_entry(&self, x: &mut Exec<'_>, index: &IndexWriter, row: &mut Row) -> Result<()> {
        let Some(entry) = self.entry(x, index, row)? else { return Ok(()) };
        let db = &mut x.core.dbs[self.db];
        let mut record = Vec::new();
        encode(entry.iter(), db.encoding, &mut record);
        btree::insert_key(&mut db.pager, index.index.root, &record, &entry, &index.order)
    }

    /// Writes the row into its own tree.
    pub fn add_content(&self, x: &mut Exec<'_>, row: &mut Row) -> Result<()> {
        let null = Value::Null;
        let mut short = Vec::new();
        for column in &self.stored {
            let value = match (&row[*column], self.table.columns[*column].affinity) {
                // The row number is the key, so the record has nothing for it.
                _ if self.table.rowid_column == Some(*column) => null.clone(),
                // Whole numbers need less space, and the column says that they are `REAL`.
                (Value::Real(r), Affinity::Real) => match crate::number::whole(*r) {
                    Some(i) if i.unsigned_abs() < 1 << 47 => Value::Int(i),
                    _ => Value::Real(*r),
                },
                (other, _) => other.clone(),
            };
            short.push(value);
        }
        let db = &mut x.core.dbs[self.db];
        let mut record = Vec::new();
        encode(short.iter(), db.encoding, &mut record);
        if record.len() > 1_000_000_000 {
            return Err(Error::new(code::TOOBIG, "string or blob too big"));
        }
        if let Some(primary) = &self.primary {
            let key = self.key(row);
            return btree::insert_key(&mut db.pager, primary.index.root, &record, &key, &primary.order);
        }
        btree::insert_row(&mut db.pager, self.table.root, row[row.len() - 1].to_int(), &record)
    }

    /// Removes a row and its entries.
    pub fn remove(&self, x: &mut Exec<'_>, row: &mut Row) -> Result<()> {
        for index in &self.indexes {
            if let Some(entry) = self.entry(x, index, row)? {
                btree::delete_key(&mut x.core.dbs[self.db].pager, index.index.root, &entry, &index.order)?;
            }
        }
        self.remove_content(x, row)
    }

    fn remove_content(&self, x: &mut Exec<'_>, row: &Row) -> Result<()> {
        let pager = &mut x.core.dbs[self.db].pager;
        match &self.primary {
            Some(primary) => btree::delete_key(pager, primary.index.root, &self.key(row), &primary.order)?,
            None => btree::delete_row(pager, self.table.root, row[row.len() - 1].to_int())?,
        };
        Ok(())
    }

    /// Changes a row in its place. Only entries with other values are written.
    pub fn change(&self, x: &mut Exec<'_>, old: &mut Row, new: &mut Row) -> Result<()> {
        for index in &self.indexes {
            let (before, after) = (self.entry(x, index, old)?, self.entry(x, index, new)?);
            if before == after {
                continue;
            }
            let db = &mut x.core.dbs[self.db];
            if let Some(entry) = before {
                btree::delete_key(&mut db.pager, index.index.root, &entry, &index.order)?;
            }
            if let Some(entry) = after {
                let mut record = Vec::new();
                encode(entry.iter(), db.encoding, &mut record);
                btree::insert_key(&mut db.pager, index.index.root, &record, &entry, &index.order)?;
            }
        }
        if self.key_of(old) != self.key_of(new) {
            self.remove_content(x, old)?;
        }
        self.add_content(x, new)
    }

    /// The error if a statement must not write to the table.
    pub fn check_writable(&self, x: &Exec<'_>) -> Result<()> {
        let is_shadow = matches!(self.table.kind, TableKind::Virtual(_));
        if self.table.is_system() && !x.core.settings.writable_schema || is_shadow {
            return Err(Error::sql(format!("table {} may not be modified", self.table.name)));
        }
        Ok(())
    }
}
