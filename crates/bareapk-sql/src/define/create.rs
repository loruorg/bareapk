//! `CREATE`

use std::sync::Arc;

use crate::compile::Compiler;
use crate::error::{Error, Result, code};
use crate::exec::frame::Frame;
use crate::exec::{Core, Exec};
use crate::parse::ast::{
    CreateIndex, CreateTable, CreateTrigger, CreateView, CreateVirtual, Select, Statement, TableBody,
    TriggerTime,
};
use crate::parse::token::quote_name;
use crate::schema::{Index, Origin, Table, Trigger, same};
use crate::store::btree;
use crate::store::cursor::Cursor;
use crate::value::{Affinity, Value};
use crate::write::writer::Row;

/// The text of a statement from the name on, without the `;` at its end.
fn text_from(sql: &str, from: usize) -> &str {
    sql[from..].trim_end().trim_end_matches(';').trim_end()
}

impl Core {
    /// The error if a table or an index has the name already. Gives false if that is no error.
    fn is_free(&self, db: usize, name: &str, if_not_exists: bool, is_view: bool) -> Result<bool> {
        self.check_name(name)?;
        let schema = &self.dbs[db].schema;
        if let Some(table) = schema.table(name) {
            if if_not_exists {
                return Ok(false);
            }
            let kind = if table.is_view() { "view" } else { "table" };
            let _ = is_view;
            return Err(Error::sql(format!("{kind} {} already exists", quote_name(name))));
        }
        if schema.index(name).is_some() {
            return Err(Error::sql(format!("there is already an index named {name}")));
        }
        Ok(true)
    }

    pub(super) fn create_table(&mut self, create: &CreateTable, sql: &str) -> Result<()> {
        let db = self.new_place(create.schema.as_deref(), create.temporary)?;
        if !self.is_free(db, &create.name, create.if_not_exists, false)? {
            return Ok(());
        }
        self.begin_write(db)?;
        if let TableBody::Select(select) = &create.body {
            return self.create_from_select(db, &create.name, select);
        }
        let sql = format!("CREATE TABLE {}", text_from(sql, create.text_from));
        let table = Table::of_create(create, sql)?;
        self.add_table(db, table)
    }

    /// Makes the trees and the schema rows of a table.
    fn add_table(&mut self, db: usize, mut table: Table) -> Result<()> {
        for column in &table.columns {
            self.functions.collation(&column.collation)?;
        }
        let without_rowid = table.without_rowid;
        table.root = btree::create(&mut self.dbs[db].pager, !without_rowid)?;
        self.add_schema_row(db, "table", &table.name, &table.name, table.root, Some(&table.sql))?;
        for i in 0..table.indexes.len() {
            let mut index = table.indexes[i].copy();
            if without_rowid && index.origin == Origin::PrimaryKey {
                index.root = table.root;
            } else {
                index.root = btree::create(&mut self.dbs[db].pager, false)?;
                self.add_schema_row(db, "index", &index.name, &table.name, index.root, None)?;
            }
            table.indexes[i] = Arc::new(index);
        }
        let needs_sequence = table.autoincrement && self.dbs[db].schema.table("sqlite_sequence").is_none();
        let name = table.name.clone();
        let table = Arc::new(table);
        // Expressions of the table are looked at only now, because they can use its columns.
        crate::write::writer::check(self, db, &table)?;
        Arc::make_mut(&mut self.dbs[db].schema).put_table(table.copy());
        if needs_sequence {
            let sql = "CREATE TABLE sqlite_sequence(name,seq)";
            let Some(Statement::CreateTable(create)) = crate::parse::parse(sql)?.statement else {
                return Err(Error::corrupt());
            };
            self.add_table(db, Table::of_create(&create, sql.to_owned())?)?;
        }
        let _ = name;
        self.bump_cookie(db)
    }

    fn create_from_select(&mut self, db: usize, name: &str, select: &Select) -> Result<()> {
        let mut compiler = Compiler::new(self);
        let query = compiler.query(select)?;
        let size = compiler.size;
        let mut names: Vec<String> = Vec::with_capacity(query.columns.len());
        let mut columns = Vec::with_capacity(query.columns.len());
        for column in &query.columns {
            let (mut own, mut number) = (column.name.clone(), 0);
            while names.iter().any(|n| same(n, &own)) {
                number += 1;
                own = format!("{}:{number}", column.name);
            }
            names.push(own.clone());
            let kind = match column.affinity {
                None | Some(Affinity::Blob) => "",
                Some(Affinity::Text) => " TEXT",
                Some(Affinity::Numeric) => " NUM",
                Some(Affinity::Integer) => " INT",
                Some(Affinity::Real) => " REAL",
            };
            columns.push(format!("{}{kind}", quote_name(&own)));
        }
        let len = names.iter().map(|n| n.len() + 7).sum::<usize>() + name.len() + 2;
        let (first, between, end) = if len < 50 { ("", ",", ")") } else { ("\n  ", ",\n  ", "\n)") };
        let sql = format!("CREATE TABLE {}({first}{}{end}", quote_name(name), columns.join(between));
        let mut rows = Vec::new();
        let mut x = Exec::new(self, &[], Frame::new(size));
        query.run(&mut x, &mut |_, row| {
            rows.push(std::mem::take(row));
            Ok(true)
        })?;
        let Some(Statement::CreateTable(create)) = crate::parse::parse(&sql)?.statement else {
            return Err(Error::corrupt());
        };
        self.add_table(db, Table::of_create(&create, sql)?)?;
        let table = self.dbs[db].schema.table(name).cloned().ok_or_else(Error::corrupt)?;
        let writer = self.writer(db, &table)?;
        let mut x = Exec::new(self, &[], Frame::default());
        for (i, mut row) in rows.into_iter().enumerate() {
            writer.apply_types(&mut row)?;
            row.push(Value::Int(i as i64 + 1));
            writer.add(&mut x, &mut row)?;
        }
        Ok(())
    }

    pub(super) fn create_index(&mut self, create: &CreateIndex, sql: &str) -> Result<()> {
        self.check_name(&create.name)?;
        let (db, table) = match create.schema.as_deref() {
            Some(schema) => {
                let db = self.db(schema)?;
                let table = self.dbs[db].schema.table(&create.table).cloned();
                (db, table.ok_or_else(|| Core::no_table(Some(schema), &create.table))?)
            }
            None => self
                .find_table(None, &create.table, None)
                .ok_or_else(|| Error::sql(format!("no such table: main.{}", create.table)))?,
        };
        let schema = &self.dbs[db].schema;
        if schema.index(&create.name).is_some() {
            if create.if_not_exists {
                return Ok(());
            }
            return Err(Error::sql(format!("index {} already exists", quote_name(&create.name))));
        }
        if schema.table(&create.name).is_some() {
            return Err(Error::sql(format!("there is already a table named {}", create.name)));
        }
        if table.is_view() {
            return Err(Error::sql("views may not be indexed"));
        }
        if table.is_virtual() {
            return Err(Error::sql("virtual tables may not be indexed"));
        }
        if table.name.to_ascii_lowercase().starts_with("sqlite_") && !self.is_internal {
            return Err(Error::sql(format!("table {} may not be indexed", table.name)));
        }
        let unique = if create.unique { " UNIQUE" } else { "" };
        let sql = format!("CREATE{unique} INDEX {}", text_from(sql, create.text_from));
        let mut index = Index::of_create(create, &table, sql.clone())?;
        for term in &index.terms {
            self.functions.collation(&term.collation)?;
        }
        self.begin_write(db)?;
        index.root = btree::create(&mut self.dbs[db].pager, false)?;
        self.add_schema_row(db, "index", &index.name, &table.name, index.root, Some(&sql))?;
        let name = index.name.clone();
        Arc::make_mut(&mut self.dbs[db].schema).put_index(index)?;
        self.bump_cookie(db)?;
        self.fill_index(db, &name)
    }

    /// Writes the entries of an index for all rows that are there.
    pub fn fill_index(&mut self, db: usize, name: &str) -> Result<()> {
        let schema = self.dbs[db].schema.clone();
        let (table, _) = schema.index(name).ok_or_else(Error::corrupt)?;
        let writer = self.writer(db, table)?;
        let Some(own) = writer.indexes.iter().find(|i| same(&i.index.name, name)) else { return Ok(()) };
        let mut x = Exec::new(self, &[], Frame::default());
        let mut entries: Vec<Vec<Value>> = Vec::new();
        writer.each_row(&mut x, &mut |x, row: &mut Row| {
            entries.extend(writer.entry(x, own, row)?);
            Ok(true)
        })?;
        let parts = &own.order.parts;
        let compare = |a: &Vec<Value>, b: &Vec<Value>, count: usize| {
            for ((a, b), part) in a.iter().zip(b).zip(parts).take(count) {
                let order = a.compare(b, &part.collation);
                if order.is_ne() {
                    return if part.descending { order.reverse() } else { order };
                }
            }
            std::cmp::Ordering::Equal
        };
        entries.sort_by(|a, b| compare(a, b, parts.len()));
        let terms = own.index.terms.len();
        let has_null = |e: &Vec<Value>| e[..terms].iter().any(Value::is_null);
        if own.index.unique
            && entries.windows(2).any(|w| !has_null(&w[0]) && compare(&w[0], &w[1], terms).is_eq())
        {
            let names: Option<Vec<String>> = own
                .index
                .terms
                .iter()
                .map(|t| match t.key {
                    crate::schema::IndexKey::Column(c) => {
                        Some(format!("{}.{}", table.name, table.columns[c].name))
                    }
                    crate::schema::IndexKey::Expr(_) => None,
                })
                .collect();
            let what = names.map_or_else(|| format!("index '{name}'"), |n| n.join(", "));
            return Err(Error::new(code::CONSTRAINT_UNIQUE, format!("UNIQUE constraint failed: {what}")));
        }
        let own_db = &mut x.core.dbs[db];
        let mut record = Vec::new();
        for entry in &entries {
            crate::store::record::encode(entry.iter(), own_db.encoding, &mut record);
            btree::insert_key(&mut own_db.pager, own.index.root, &record, entry, &own.order)?;
        }
        Ok(())
    }

    pub(super) fn create_view(&mut self, create: &CreateView, sql: &str) -> Result<()> {
        let db = self.new_place(create.schema.as_deref(), create.temporary)?;
        if !self.is_free(db, &create.name, create.if_not_exists, true)? {
            return Ok(());
        }
        let mut found = 0;
        count_params(&create.select, &mut found);
        if found > 0 {
            return Err(Error::sql("parameters are not allowed in views"));
        }
        self.begin_write(db)?;
        let sql = format!("CREATE VIEW {}", text_from(sql, create.text_from));
        self.add_schema_row(db, "view", &create.name, &create.name, 0, Some(&sql))?;
        Arc::make_mut(&mut self.dbs[db].schema).put_table(Table::of_view(create.clone(), sql));
        self.bump_cookie(db)
    }

    pub(super) fn create_trigger(&mut self, create: &CreateTrigger, sql: &str) -> Result<()> {
        self.check_name(&create.name)?;
        let name = &create.name;
        if create.temporary && create.schema.is_some() {
            return Err(Error::sql("temporary trigger may not have qualified name"));
        }
        let home = create.schema.as_deref().map(|s| self.db(s)).transpose()?;
        let wanted = create.table_schema.as_deref().or(create.schema.as_deref());
        let (table_db, table) = self.find_table(wanted, &create.table, None).ok_or_else(|| {
            let schema = wanted.unwrap_or(if create.temporary { "temp" } else { "main" });
            Core::no_table(Some(schema).filter(|_| !create.temporary || wanted.is_some()), &create.table)
        })?;
        let db = if create.temporary { crate::exec::core::TEMP } else { home.unwrap_or(table_db) };
        if self.dbs[db].schema.triggers.contains_key(&name.to_ascii_lowercase()) {
            if create.if_not_exists {
                return Ok(());
            }
            return Err(Error::sql(format!("trigger {} already exists", quote_name(name))));
        }
        if table.is_virtual() {
            return Err(Error::sql("cannot create triggers on virtual tables"));
        }
        if table.is_system() || table.name.to_ascii_lowercase().starts_with("sqlite_") {
            return Err(Error::sql("cannot create trigger on system table"));
        }
        if table.is_view() && create.time != TriggerTime::Instead {
            let time = if create.time == TriggerTime::Before { "BEFORE" } else { "AFTER" };
            return Err(Error::sql(format!("cannot create {time} trigger on view: {}", table.name)));
        }
        if !table.is_view() && create.time == TriggerTime::Instead {
            return Err(Error::sql(format!("cannot create INSTEAD OF trigger on table: {}", table.name)));
        }
        self.begin_write(db)?;
        let sql = format!("CREATE TRIGGER {}", text_from(sql, create.text_from));
        self.add_schema_row(db, "trigger", name, &table.name, 0, Some(&sql))?;
        let trigger = Trigger { name: name.clone(), db: table_db, create: create.clone(), sql };
        Arc::make_mut(&mut self.dbs[db].schema).put_trigger(trigger);
        self.bump_cookie(db)
    }

    pub(super) fn create_virtual(&mut self, create: &CreateVirtual, sql: &str) -> Result<()> {
        let db = self.new_place(create.schema.as_deref(), false)?;
        if !self.is_free(db, &create.name, create.if_not_exists, false)? {
            return Ok(());
        }
        let module = crate::virt::connect(create, &self.dbs[db].name)?;
        self.begin_write(db)?;
        let sql = format!("CREATE VIRTUAL TABLE {}", text_from(sql, create.text_from));
        self.add_schema_row(db, "table", &create.name, &create.name, 0, Some(&sql))?;
        Arc::make_mut(&mut self.dbs[db].schema).put_table(Table::of_virtual(create, sql, module.clone()));
        self.bump_cookie(db)?;
        module.create(self, db)
    }
}

fn count_params(select: &Select, found: &mut usize) {
    let mut see =
        |e: &crate::parse::ast::Expr| *found += usize::from(matches!(e, crate::parse::ast::Expr::Param(_)));
    for core in std::iter::once(&select.first).chain(select.rest.iter().map(|(_, c)| c)) {
        core.filter.iter().chain(&core.having).chain(&core.group).for_each(|e| e.walk(&mut see));
        for column in &core.columns {
            if let crate::parse::ast::ResultColumn::Expr { expr, .. } = column {
                expr.walk(&mut see);
            }
        }
    }
    select.limit.iter().chain(&select.offset).for_each(|e| e.walk(&mut see));
}

impl crate::write::writer::Writer {
    /// Reads all rows of the table.
    pub fn each_row(
        &self,
        x: &mut Exec<'_>,
        each: &mut dyn FnMut(&mut Exec<'_>, &mut Row) -> Result<bool>,
    ) -> Result<()> {
        let root = self.primary.as_ref().map_or(self.table.root, |p| p.index.root);
        let width = self.table.columns.len();
        let mut cursor = Cursor::new(root);
        let mut valid = cursor.first(&mut x.core.dbs[self.db].pager)?;
        while valid {
            x.tick()?;
            let db = &mut x.core.dbs[self.db];
            let mut row = vec![Value::Null; width + 1];
            crate::exec::scan::load(
                &self.fields,
                cursor.payload(&mut db.pager, usize::MAX)?,
                &mut row,
                db.encoding,
            )?;
            if self.primary.is_none() {
                row[width] = Value::Int(cursor.rowid());
                if let Some(column) = self.table.rowid_column {
                    row[column] = row[width].clone();
                }
            }
            self.compute(x, &mut row)?;
            if !each(x, &mut row)? {
                break;
            }
            valid = cursor.next(&mut x.core.dbs[self.db].pager)?;
        }
        Ok(())
    }
}
