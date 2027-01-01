//! Tables, indexes, views and triggers of a database.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{Error, OnConflict, Result};
use crate::exec::Core;
use crate::exec::core::TEMP;
use crate::parse::ast::{
    CreateIndex, CreateTable, CreateTrigger, CreateView, CreateVirtual, Expr, ForeignKey, OrderTerm,
    Statement, TableBody, TableConstraint,
};
use crate::parse::parse;
use crate::value::{Affinity, Value};
use crate::virt::VirtualTable;

#[derive(Clone, Debug)]
pub(crate) struct Column {
    pub name: String,
    pub type_name: String,
    pub affinity: Affinity,
    pub collation: String,
    pub not_null: Option<OnConflict>,
    /// The value and its text.
    pub default: Option<(Expr, String)>,
    /// The place in the primary key from 1 on, or 0.
    pub key: usize,
    /// The expression, and whether the value is in the file.
    pub generated: Option<(Expr, bool)>,
    /// `*` leaves it out.
    pub hidden: bool,
}

impl Column {
    pub fn plain(name: &str, type_name: &str) -> Column {
        Column {
            name: name.to_owned(),
            type_name: type_name.to_owned(),
            affinity: Affinity::of_type(type_name),
            collation: "BINARY".to_owned(),
            not_null: None,
            default: None,
            key: 0,
            generated: None,
            hidden: false,
        }
    }

    /// The size that SQLite expects from the type.
    fn width(&self) -> usize {
        if self.affinity.is_numeric() || self.type_name.is_empty() {
            return 1;
        }
        let digits: String = self
            .type_name
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        (digits.parse().unwrap_or(16) / 4 + 1).min(255)
    }

    pub fn is_virtual(&self) -> bool {
        self.generated.as_ref().is_some_and(|(_, stored)| !stored)
    }
}

pub(crate) enum TableKind {
    Table,
    View(Arc<CreateView>),
    Virtual(Arc<dyn VirtualTable>),
}

/// The names that a check has in its error, its expression and its text.
pub(crate) type Check = (Option<String>, Expr, String);

pub(crate) struct Table {
    pub name: String,
    pub kind: TableKind,
    pub root: u32,
    pub columns: Vec<Column>,
    /// The column that is the row number.
    pub rowid_column: Option<usize>,
    pub rowid_conflict: OnConflict,
    pub autoincrement: bool,
    pub without_rowid: bool,
    pub strict: bool,
    pub checks: Vec<Check>,
    pub foreign_keys: Vec<ForeignKey>,
    pub indexes: Vec<Arc<Index>>,
    pub sql: String,
    /// Rows, as `ANALYZE` counted them.
    pub row_count: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Create,
    Unique,
    PrimaryKey,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum IndexKey {
    Column(usize),
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub(crate) struct IndexTerm {
    pub key: IndexKey,
    pub collation: String,
    pub descending: bool,
}

pub(crate) struct Index {
    pub name: String,
    pub table: String,
    pub root: u32,
    pub unique: bool,
    pub conflict: OnConflict,
    pub terms: Vec<IndexTerm>,
    /// Columns after the terms: the primary key of a table without row numbers, or all columns if this is that key.
    pub extra: Vec<IndexTerm>,
    pub filter: Option<Expr>,
    pub origin: Origin,
    pub sql: Option<String>,
    /// For each count of terms from 1 on, how many rows have the same values.
    pub stats: Option<Vec<f64>>,
}

pub(crate) struct Trigger {
    pub name: String,
    /// The database with the table.
    pub db: usize,
    pub create: CreateTrigger,
}

/// The content of one database.
#[derive(Clone, Default)]
pub(crate) struct Schema {
    /// All by their names in lower case.
    pub tables: HashMap<String, Arc<Table>>,
    /// The table of each index.
    pub indexes: HashMap<String, String>,
    pub triggers: HashMap<String, Arc<Trigger>>,
    /// Names of triggers in the order of their making.
    pub trigger_order: Vec<String>,
    pub cookie: u32,
}

pub(crate) fn lower(name: &str) -> String {
    name.to_ascii_lowercase()
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl Schema {
    pub fn table(&self, name: &str) -> Option<&Arc<Table>> {
        self.tables.get(&lower(name))
    }

    pub fn index(&self, name: &str) -> Option<(&Arc<Table>, &Arc<Index>)> {
        let table = self.tables.get(self.indexes.get(&lower(name))?)?;
        table.indexes.iter().find(|i| same(&i.name, name)).map(|i| (table, i))
    }

    /// The triggers of a table, the newest first, as SQLite runs them.
    pub fn triggers_of<'a>(&'a self, db: usize, table: &'a str) -> impl Iterator<Item = &'a Arc<Trigger>> {
        let all = self.trigger_order.iter().rev().filter_map(|n| self.triggers.get(n));
        all.filter(move |t| t.db == db && same(&t.create.table, table))
    }

    pub fn put_table(&mut self, table: Table) {
        let key = lower(&table.name);
        for index in &table.indexes {
            self.indexes.insert(lower(&index.name), key.clone());
        }
        self.tables.insert(key, Arc::new(table));
    }

    /// Adds an index to its table.
    pub fn put_index(&mut self, index: Index) -> Result<()> {
        let key = lower(&index.table);
        let old =
            self.tables.get(&key).ok_or_else(|| Error::sql(format!("no such table: {}", index.table)))?;
        let mut table = old.copy();
        table.indexes.retain(|i| !same(&i.name, &index.name));
        table.indexes.push(Arc::new(index));
        self.put_table(table);
        Ok(())
    }
}

impl Table {
    /// The same table, to change it.
    pub fn copy(&self) -> Table {
        Table {
            name: self.name.clone(),
            kind: match &self.kind {
                TableKind::Table => TableKind::Table,
                TableKind::View(v) => TableKind::View(v.clone()),
                TableKind::Virtual(v) => TableKind::Virtual(v.clone()),
            },
            root: self.root,
            columns: self.columns.clone(),
            rowid_column: self.rowid_column,
            rowid_conflict: self.rowid_conflict,
            autoincrement: self.autoincrement,
            without_rowid: self.without_rowid,
            strict: self.strict,
            checks: self.checks.clone(),
            foreign_keys: self.foreign_keys.clone(),
            indexes: self.indexes.clone(),
            sql: self.sql.clone(),
            row_count: self.row_count,
        }
    }

    /// A table without content.
    pub fn new(name: &str, kind: TableKind, columns: Vec<Column>) -> Table {
        Table {
            name: name.to_owned(),
            kind,
            root: 0,
            columns,
            rowid_column: None,
            rowid_conflict: OnConflict::Abort,
            autoincrement: false,
            without_rowid: false,
            strict: false,
            checks: Vec::new(),
            foreign_keys: Vec::new(),
            indexes: Vec::new(),
            sql: String::new(),
            row_count: None,
        }
    }

    /// The table that has the schema itself.
    pub fn of_schema(name: &str) -> Table {
        let columns =
            [("type", "TEXT"), ("name", "TEXT"), ("tbl_name", "TEXT"), ("rootpage", "INT"), ("sql", "TEXT")];
        let columns = columns.iter().map(|(n, t)| Column::plain(n, t)).collect();
        Table { root: 1, ..Table::new(name, TableKind::Table, columns) }
    }

    pub fn is_view(&self) -> bool {
        matches!(self.kind, TableKind::View(_))
    }

    pub fn is_virtual(&self) -> bool {
        matches!(self.kind, TableKind::Virtual(_))
    }

    /// Whether statements of the user must not change it.
    pub fn is_system(&self) -> bool {
        self.root == 1
    }

    pub fn has_rowid(&self) -> bool {
        !self.without_rowid && !self.is_view()
    }

    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| same(&c.name, name))
    }

    /// The index that holds the rows of a table without row numbers.
    pub fn primary(&self) -> Option<&Arc<Index>> {
        self.indexes.iter().find(|i| i.origin == Origin::PrimaryKey).filter(|_| self.without_rowid)
    }

    /// How large a row is, in units that mean something only next to those of an index.
    pub fn width(&self) -> usize {
        self.columns.iter().map(Column::width).sum::<usize>() + usize::from(self.rowid_column.is_none())
    }

    /// The columns in the order in which a row of the file has them.
    pub fn stored(&self) -> Vec<usize> {
        match self.primary() {
            Some(index) => index.columns().collect(),
            None => (0..self.columns.len()).filter(|i| !self.columns[*i].is_virtual()).collect(),
        }
    }

    /// Makes a table from its statement.
    pub fn of_create(create: &CreateTable, sql: String) -> Result<Table> {
        let TableBody::Columns { columns, constraints, without_rowid, strict } = &create.body else {
            return Err(Error::corrupt());
        };
        let mut table = Table::new(&create.name, TableKind::Table, Vec::with_capacity(columns.len()));
        (table.sql, table.strict) = (sql, *strict);
        let mut keys: Vec<(Vec<OrderTerm>, OnConflict, bool, bool)> = Vec::new();
        let mut key_count = 0;
        for def in columns {
            if table.column(&def.name).is_some() {
                return Err(Error::sql(format!("duplicate column name: {}", def.name)));
            }
            let mut column = Column::plain(&def.name, &def.type_name);
            if *strict {
                column.affinity = strict_affinity(&create.name, &def.name, &def.type_name)?;
            }
            column.not_null = def.not_null;
            column.default.clone_from(&def.default);
            column.generated.clone_from(&def.generated);
            if column.generated.is_some() && def.default.is_some() {
                return Err(Error::sql(format!("error in generated column \"{}\"", def.name)));
            }
            if let Some(collation) = &def.collation {
                column.collation.clone_from(collation);
            }
            table.checks.extend(def.checks.iter().cloned());
            for key in &def.references {
                table.foreign_keys.push(ForeignKey { columns: vec![def.name.clone()], ..key.clone() });
            }
            let term = |descending| OrderTerm {
                expr: Expr::Column {
                    schema: None,
                    table: None,
                    name: def.name.clone(),
                    quoted: false,
                    at: Default::default(),
                },
                descending,
                nulls_first: None,
            };
            if let Some(key) = def.primary_key {
                key_count += 1;
                let is_rowid = same(&def.type_name, "INTEGER") && !key.descending;
                table.columns.push(column);
                table.set_primary_key(
                    &[term(key.descending)],
                    key.conflict,
                    key.autoincrement,
                    is_rowid,
                    &mut keys,
                )?;
            } else {
                table.columns.push(column);
            }
            if let Some(conflict) = def.unique {
                keys.push((vec![term(false)], conflict, false, true));
            }
        }
        for constraint in constraints {
            match constraint {
                TableConstraint::PrimaryKey(terms, conflict, autoincrement) => {
                    key_count += 1;
                    let is_rowid = matches!(&terms[..], [OrderTerm { expr: Expr::Column { name, .. }, .. }]
                        if table.column(name).is_some_and(|i| same(&table.columns[i].type_name, "INTEGER")));
                    table.set_primary_key(terms, *conflict, *autoincrement, is_rowid, &mut keys)?;
                }
                TableConstraint::Unique(terms, conflict) => {
                    keys.push((terms.clone(), *conflict, false, true))
                }
                TableConstraint::Check(name, expr, text) => {
                    table.checks.push((name.clone(), expr.clone(), text.clone()));
                }
                TableConstraint::ForeignKey(key) => table.foreign_keys.push(key.clone()),
            }
        }
        if key_count > 1 {
            return Err(Error::sql(format!("table \"{}\" has more than one primary key", create.name)));
        }
        if *without_rowid {
            table.drop_rowid(&mut keys)?;
        }
        for key in &table.foreign_keys {
            table.check_foreign_key(key)?;
        }
        if table.columns.iter().all(|c| c.generated.is_some()) {
            return Err(Error::sql("must have at least one non-generated column"));
        }
        for (terms, conflict, is_primary, _) in keys {
            table.add_auto_index(&terms, conflict, is_primary)?;
        }
        table.finish_without_rowid();
        Ok(table)
    }

    fn check_foreign_key(&self, key: &ForeignKey) -> Result<()> {
        for column in &key.columns {
            if self.column(column).is_none() {
                return Err(Error::sql(format!("unknown column \"{column}\" in foreign key definition")));
            }
        }
        if !key.parent_columns.is_empty() && key.parent_columns.len() != key.columns.len() {
            return Err(Error::sql(if key.columns.len() == 1 {
                format!(
                    "foreign key on {} should reference only one column of table {}",
                    key.columns[0], key.table
                )
            } else {
                "number of columns in foreign key does not match the number of columns in the referenced table".to_owned()
            }));
        }
        Ok(())
    }

    fn set_primary_key(
        &mut self,
        terms: &[OrderTerm],
        conflict: OnConflict,
        autoincrement: bool,
        is_rowid: bool,
        keys: &mut Vec<(Vec<OrderTerm>, OnConflict, bool, bool)>,
    ) -> Result<()> {
        for (i, term) in terms.iter().enumerate() {
            let (key, _) = self.index_key(term)?;
            let IndexKey::Column(column) = key else {
                return Err(Error::sql("expressions prohibited in PRIMARY KEY and UNIQUE constraints"));
            };
            if self.columns[column].generated.is_some() {
                return Err(Error::sql("generated columns cannot be part of the PRIMARY KEY"));
            }
            self.columns[column].key = i + 1;
        }
        if is_rowid {
            self.rowid_column = self.columns.iter().position(|c| c.key == 1);
            self.rowid_conflict = conflict;
            self.autoincrement = autoincrement;
        } else if autoincrement {
            return Err(Error::sql("AUTOINCREMENT is only allowed on an INTEGER PRIMARY KEY"));
        } else {
            keys.push((terms.to_vec(), conflict, true, true));
        }
        Ok(())
    }

    fn drop_rowid(&mut self, keys: &mut Vec<(Vec<OrderTerm>, OnConflict, bool, bool)>) -> Result<()> {
        if self.autoincrement {
            return Err(Error::sql("AUTOINCREMENT not allowed on WITHOUT ROWID tables"));
        }
        self.without_rowid = true;
        if let Some(column) = self.rowid_column.take() {
            let expr = Expr::Column {
                schema: None,
                table: None,
                name: self.columns[column].name.clone(),
                quoted: false,
                at: Default::default(),
            };
            let term = OrderTerm { expr, descending: false, nulls_first: None };
            keys.push((vec![term], self.rowid_conflict, true, true));
        }
        if !keys.iter().any(|k| k.2) {
            return Err(Error::sql(format!("PRIMARY KEY missing on table {}", self.name)));
        }
        for column in &mut self.columns {
            if column.key > 0 && column.not_null.is_none() {
                column.not_null = Some(OnConflict::Abort);
            }
        }
        Ok(())
    }

    /// What a term of an index means, and its collation.
    fn index_key(&self, term: &OrderTerm) -> Result<(IndexKey, String)> {
        let (expr, collation) = match &term.expr {
            Expr::Collate(inner, name) => (&**inner, Some(name.clone())),
            other => (other, None),
        };
        let name = match expr {
            Expr::Column { table: None, name, .. } => Some(name),
            // A text in quotes is a name here.
            Expr::Literal(Value::Text(_)) => return self.index_key_of_text(expr, collation),
            _ => None,
        };
        if let Some(name) = name {
            if let Some(column) = self.column(name) {
                let collation = collation.unwrap_or_else(|| self.columns[column].collation.clone());
                return Ok((IndexKey::Column(column), collation));
            }
            if !matches!(expr, Expr::Column { quoted: true, .. }) {
                return Err(Error::sql(format!("no such column: {name}")));
            }
        }
        Ok((IndexKey::Expr(expr.clone()), collation.unwrap_or_else(|| "BINARY".to_owned())))
    }

    fn index_key_of_text(&self, expr: &Expr, collation: Option<String>) -> Result<(IndexKey, String)> {
        let Expr::Literal(Value::Text(name)) = expr else { return Err(Error::corrupt()) };
        let name = name.text();
        let column = self.column(&name).ok_or_else(|| Error::sql(format!("no such column: {name}")))?;
        Ok((IndexKey::Column(column), collation.unwrap_or_else(|| self.columns[column].collation.clone())))
    }

    pub fn index_terms(&self, terms: &[OrderTerm]) -> Result<Vec<IndexTerm>> {
        terms
            .iter()
            .map(|term| {
                if term.nulls_first.is_some() {
                    let order = if term.nulls_first == Some(true) { "FIRST" } else { "LAST" };
                    return Err(Error::sql(format!("unsupported use of NULLS {order}")));
                }
                let (key, collation) = self.index_key(term)?;
                Ok(IndexTerm { key, collation, descending: term.descending })
            })
            .collect()
    }

    fn add_auto_index(&mut self, terms: &[OrderTerm], conflict: OnConflict, is_primary: bool) -> Result<()> {
        let terms = self.index_terms(terms)?;
        if terms.iter().any(|t| matches!(t.key, IndexKey::Expr(_))) {
            return Err(Error::sql("expressions prohibited in PRIMARY KEY and UNIQUE constraints"));
        }
        let is_same = |i: &Arc<Index>| {
            i.terms.len() == terms.len()
                && i.terms.iter().zip(&terms).all(|(a, b)| a.key == b.key && same(&a.collation, &b.collation))
        };
        if self.indexes.iter().any(is_same) {
            // Two constraints with the same columns need one index.
            return Ok(());
        }
        let number = self.indexes.len() + 1;
        self.indexes.push(Arc::new(Index {
            name: format!("sqlite_autoindex_{}_{number}", self.name),
            table: self.name.clone(),
            root: 0,
            unique: true,
            conflict,
            terms,
            extra: Vec::new(),
            filter: None,
            origin: if is_primary { Origin::PrimaryKey } else { Origin::Unique },
            sql: None,
            stats: None,
        }));
        Ok(())
    }

    /// Adds to each index the columns that lead to the row.
    fn finish_without_rowid(&mut self) {
        if !self.without_rowid {
            return;
        }
        let indexes = std::mem::take(&mut self.indexes);
        let primary = indexes.iter().find(|i| i.origin == Origin::PrimaryKey).cloned();
        self.indexes = indexes
            .into_iter()
            .map(|index| {
                let mut index = index.copy();
                index.extra = self.extra_terms(&index, primary.as_deref());
                Arc::new(index)
            })
            .collect();
    }

    /// The columns that an index of a table without row numbers has after its own.
    pub fn extra_terms(&self, index: &Index, primary: Option<&Index>) -> Vec<IndexTerm> {
        let Some(primary) = primary else { return Vec::new() };
        if index.origin == Origin::PrimaryKey {
            let known: Vec<usize> = index.columns().collect();
            let others =
                (0..self.columns.len()).filter(|i| !known.contains(i) && !self.columns[*i].is_virtual());
            return others
                .map(|i| IndexTerm {
                    key: IndexKey::Column(i),
                    collation: self.columns[i].collation.clone(),
                    descending: false,
                })
                .collect();
        }
        let is_known =
            |t: &IndexTerm| index.terms.iter().any(|o| o.key == t.key && same(&o.collation, &t.collation));
        primary.terms.iter().filter(|t| !is_known(t)).cloned().collect()
    }

    /// Makes a view from its statement. Its columns get their names later.
    pub fn of_view(create: CreateView, sql: String) -> Table {
        let mut table = Table::new(&create.name.clone(), TableKind::View(Arc::new(create)), Vec::new());
        table.sql = sql;
        table
    }

    pub fn of_virtual(create: &CreateVirtual, sql: String, module: Arc<dyn VirtualTable>) -> Table {
        let mut table = Table::new(&create.name, TableKind::Virtual(module.clone()), module.columns());
        table.sql = sql;
        table
    }
}

fn strict_affinity(table: &str, column: &str, type_name: &str) -> Result<Affinity> {
    Ok(match type_name.to_ascii_uppercase().as_str() {
        "INT" | "INTEGER" => Affinity::Integer,
        "REAL" => Affinity::Real,
        "TEXT" => Affinity::Text,
        "BLOB" => Affinity::Blob,
        "ANY" => Affinity::Blob,
        "" => return Err(Error::sql(format!("missing datatype for {table}.{column}"))),
        _ => return Err(Error::sql(format!("unknown datatype for {table}.{column}: \"{type_name}\""))),
    })
}

impl Index {
    pub fn copy(&self) -> Index {
        Index {
            name: self.name.clone(),
            table: self.table.clone(),
            root: self.root,
            unique: self.unique,
            conflict: self.conflict,
            terms: self.terms.clone(),
            extra: self.extra.clone(),
            filter: self.filter.clone(),
            origin: self.origin,
            sql: self.sql.clone(),
            stats: self.stats.clone(),
        }
    }

    pub fn of_create(create: &CreateIndex, table: &Table, sql: String) -> Result<Index> {
        let mut index = Index {
            name: create.name.clone(),
            table: table.name.clone(),
            root: 0,
            unique: create.unique,
            conflict: OnConflict::Abort,
            terms: table.index_terms(&create.terms)?,
            extra: Vec::new(),
            filter: create.filter.clone(),
            origin: Origin::Create,
            sql: Some(sql),
            stats: None,
        };
        if table.without_rowid {
            index.extra = table.extra_terms(&index, table.primary().map(|p| &**p));
        }
        Ok(index)
    }

    /// The columns that the entries have, in order. Expressions are left out.
    fn columns(&self) -> impl Iterator<Item = usize> {
        self.terms.iter().chain(&self.extra).filter_map(|t| match t.key {
            IndexKey::Column(i) => Some(i),
            IndexKey::Expr(_) => None,
        })
    }

    /// As [`Table::width`], for an entry.
    pub fn width(&self, table: &Table) -> usize {
        let width =
            |t: &IndexTerm| if let IndexKey::Column(c) = t.key { table.columns[c].width() } else { 1 };
        self.terms.iter().chain(&self.extra).map(width).sum::<usize>() + usize::from(table.has_rowid())
    }

    /// Where the entries have a column, if they do.
    pub fn place_of(&self, column: usize) -> Option<usize> {
        self.terms.iter().chain(&self.extra).position(|t| t.key == IndexKey::Column(column))
    }
}

/// A row of the schema table.
pub(crate) struct SchemaRow {
    pub kind: String,
    pub name: String,
    pub table: String,
    pub root: u32,
    pub sql: Option<String>,
}

/// The database with the table of a trigger that is in the database `db`, whose tables are `own` now. Only a temporary trigger can
/// be for a table of another one.
fn place_of_trigger(name: &str, create: &CreateTrigger, db: usize, own: &Schema, core: &Core) -> usize {
    if db != TEMP {
        return db;
    }
    // It stays with its table, also when there is a temporary one with the same name by now.
    let is_same = |t: &&Arc<Trigger>| {
        same(&t.create.table, &create.table) && t.create.table_schema == create.table_schema
    };
    if let Some(old) = core.dbs[TEMP].schema.triggers.get(&lower(name)).filter(is_same) {
        return old.db;
    }
    if create.table_schema.is_none() && own.table(&create.table).is_some() {
        return TEMP;
    }
    core.find_table(create.table_schema.as_deref(), &create.table, None).map_or(TEMP, |(db, _)| db)
}

impl Schema {
    /// Makes the schema from the rows of its table.
    pub fn load(rows: &[SchemaRow], name: &str, db: usize, core: &Core) -> Result<Schema> {
        let mut schema = Schema::default();
        schema.put_table(Table::of_schema(name));
        let broken = |row: &SchemaRow, why: String| {
            let text = if why.is_empty() { String::new() } else { format!(" - {why}") };
            Error::new(crate::code::CORRUPT, format!("malformed database schema ({}){text}", row.name))
        };
        // Tables come first, because an index can be before its table after a table was made again.
        for row in rows.iter().filter(|r| r.kind == "table" || r.kind == "view") {
            let sql = row.sql.clone().unwrap_or_default();
            let parsed = parse(&sql).map_err(|e| broken(row, e.message))?;
            match parsed.statement {
                Some(Statement::CreateTable(create)) => {
                    let mut table = Table::of_create(&create, sql).map_err(|e| broken(row, e.message))?;
                    table.name.clone_from(&row.name);
                    table.root = row.root;
                    schema.put_table(table);
                }
                Some(Statement::CreateView(create)) => schema.put_table(Table::of_view(*create, sql)),
                Some(Statement::CreateVirtual(create)) => {
                    let module = crate::virt::connect(core, &create, db)?;
                    schema.put_table(Table::of_virtual(&create, sql, module));
                }
                _ => return Err(broken(row, String::new())),
            }
        }
        for row in rows.iter().filter(|r| r.kind == "index") {
            let Some(table) = schema.table(&row.table).cloned() else {
                return Err(broken(row, "orphan index".into()));
            };
            let Some(sql) = row.sql.clone() else {
                let mut table = table.copy();
                let Some(index) = table.indexes.iter_mut().find(|i| same(&i.name, &row.name)) else {
                    return Err(broken(row, "orphan index".into()));
                };
                let mut own = index.copy();
                own.root = row.root;
                *index = Arc::new(own);
                schema.put_table(table);
                continue;
            };
            let parsed = parse(&sql).map_err(|e| broken(row, e.message))?;
            let Some(Statement::CreateIndex(create)) = parsed.statement else {
                return Err(broken(row, String::new()));
            };
            let mut index = Index::of_create(&create, &table, sql).map_err(|e| broken(row, e.message))?;
            index.root = row.root;
            schema.put_index(index)?;
        }
        let without: Vec<String> =
            schema.tables.iter().filter(|(_, t)| t.without_rowid).map(|(k, _)| k.clone()).collect();
        for key in without {
            // The rows are in the index of the primary key, which has no row of its own in the schema table.
            let mut table = schema.tables[&key].copy();
            let root = table.root;
            for index in table.indexes.iter_mut().filter(|i| i.origin == Origin::PrimaryKey) {
                let mut own = index.copy();
                own.root = root;
                *index = Arc::new(own);
            }
            schema.put_table(table);
        }
        for row in rows.iter().filter(|r| r.kind == "trigger") {
            let sql = row.sql.clone().unwrap_or_default();
            let parsed = parse(&sql).map_err(|e| broken(row, e.message))?;
            let Some(Statement::CreateTrigger(create)) = parsed.statement else {
                return Err(broken(row, String::new()));
            };
            let of = place_of_trigger(&row.name, &create, db, &schema, core);
            schema.put_trigger(Trigger { name: row.name.clone(), db: of, create: *create });
        }
        Ok(schema)
    }

    pub fn put_trigger(&mut self, trigger: Trigger) {
        let key = lower(&trigger.name);
        self.trigger_order.retain(|n| *n != key);
        self.trigger_order.push(key.clone());
        self.triggers.insert(key, Arc::new(trigger));
    }
}
