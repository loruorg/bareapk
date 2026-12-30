//! `CREATE ...`

use super::Parser;
use super::ast::{
    ColumnDef, CreateIndex, CreateTable, CreateTrigger, CreateView, CreateVirtual, Expr, ForeignKey,
    KeyAction, OrderTerm, PrimaryKey, Statement, TableBody, TableConstraint, TriggerEvent, TriggerTime,
    Unary,
};
use super::token::Kind;
use crate::error::{Error, OnConflict, Result};
use crate::value::Value;

impl Parser<'_> {
    pub(super) fn create(&mut self) -> Result<Statement> {
        let temporary = self.eat("TEMP")? || self.eat("TEMPORARY")?;
        if self.eat("TABLE")? {
            return self.create_table(temporary);
        }
        if self.eat("VIEW")? {
            return self.create_view(temporary);
        }
        if self.eat("TRIGGER")? {
            return self.create_trigger(temporary);
        }
        if temporary {
            return Err(self.unexpected());
        }
        if self.eat("VIRTUAL")? {
            self.expect("TABLE")?;
            return self.create_virtual();
        }
        let unique = self.eat("UNIQUE")?;
        self.expect("INDEX")?;
        self.create_index(unique)
    }

    /// `IF NOT EXISTS schema.name`. Gives also where the name starts.
    fn new_name(&mut self) -> Result<(bool, Option<String>, String, usize)> {
        let if_not_exists = self.eat_all(&["IF", "NOT", "EXISTS"])?;
        let mut start = self.token.start;
        let first = self.name()?;
        if self.eat_sign(".")? {
            start = self.token.start;
            return Ok((if_not_exists, Some(first), self.name()?, start));
        }
        Ok((if_not_exists, None, first, start))
    }

    fn create_table(&mut self, temporary: bool) -> Result<Statement> {
        let (if_not_exists, schema, name, text_from) = self.new_name()?;
        self.table_names.push(super::TableName { at: text_from, name: name.clone(), is_source: true });
        let body = if self.eat("AS")? {
            TableBody::Select(Box::new(self.select()?))
        } else {
            self.expect_sign("(")?;
            let (mut columns, mut constraints) = (vec![self.column_def()?], Vec::new());
            while !self.is_sign(")") {
                let comma = self.eat_sign(",")?;
                if self.is_constraint() {
                    self.table_constraint(&mut constraints)?;
                } else if comma && constraints.is_empty() {
                    columns.push(self.column_def()?);
                } else {
                    return Err(self.unexpected());
                }
            }
            self.advance()?;
            let (mut without_rowid, mut strict) = (false, false);
            while self.token.kind == Kind::Word {
                if self.eat("WITHOUT")? {
                    if !self.is("ROWID") {
                        return Err(Error::sql(format!("unknown table option: {}", self.text())));
                    }
                    self.advance()?;
                    without_rowid = true;
                } else if self.eat("STRICT")? {
                    strict = true;
                } else {
                    return Err(Error::sql(format!("unknown table option: {}", self.text())));
                }
                if !self.eat_sign(",")? {
                    break;
                }
            }
            TableBody::Columns { columns, constraints, without_rowid, strict }
        };
        Ok(Statement::CreateTable(Box::new(CreateTable {
            temporary,
            if_not_exists,
            schema,
            name,
            body,
            text_from,
        })))
    }

    fn is_constraint(&self) -> bool {
        ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"].iter().any(|w| self.is(w))
    }

    fn conflict_clause(&mut self) -> Result<OnConflict> {
        if self.eat_all(&["ON", "CONFLICT"])? { self.on_conflict_action() } else { Ok(OnConflict::Abort) }
    }

    pub(super) fn column_def(&mut self) -> Result<ColumnDef> {
        let mut column = ColumnDef { name: self.column_name()?, ..ColumnDef::default() };
        column.type_name = self.type_name()?;
        let mut constraint = None;
        loop {
            if self.eat("CONSTRAINT")? {
                constraint = Some(self.name()?);
            } else if self.eat_all(&["PRIMARY", "KEY"])? {
                let mut key = PrimaryKey { descending: self.eat("DESC")?, ..PrimaryKey::default() };
                if !key.descending {
                    self.eat("ASC")?;
                }
                key.conflict = self.conflict_clause()?;
                key.autoincrement = self.eat("AUTOINCREMENT")?;
                column.primary_key = Some(key);
            } else if self.eat_all(&["NOT", "NULL"])? {
                column.not_null = Some(self.conflict_clause()?);
            } else if self.eat("NULL")? {
                self.conflict_clause()?;
            } else if self.eat("UNIQUE")? {
                column.unique = Some(self.conflict_clause()?);
            } else if self.eat("CHECK")? {
                let (expr, text) = self.text_in_parentheses()?;
                self.conflict_clause()?;
                column.checks.push((constraint.take(), expr, text));
            } else if self.eat("DEFAULT")? {
                column.default = Some(self.default_value()?);
            } else if self.eat("COLLATE")? {
                column.collation = Some(self.name()?);
            } else if self.is("REFERENCES") {
                let key = self.references(Vec::new())?;
                column.references.push(key);
            } else if self.is("DEFERRABLE") || self.is("NOT") {
                let deferred = self.deferrable()?;
                if let Some(key) = column.references.last_mut() {
                    key.deferred = deferred;
                }
            } else if self.is("GENERATED") || self.is("AS") {
                if self.eat("GENERATED")? {
                    self.expect("ALWAYS")?;
                }
                self.expect("AS")?;
                let expr = self.text_in_parentheses()?.0;
                let stored = self.eat("STORED")?;
                if !stored {
                    self.eat("VIRTUAL")?;
                }
                column.generated = Some((expr, stored));
            } else {
                return Ok(column);
            }
        }
    }

    fn default_value(&mut self) -> Result<(Expr, String)> {
        if self.is_sign("(") {
            return self.text_in_parentheses();
        }
        let start = self.token.start;
        let sign = if self.eat_sign("-")? {
            Some(Unary::Minus)
        } else if self.eat_sign("+")? {
            Some(Unary::Plus)
        } else {
            None
        };
        let mut expr = match self.token.kind {
            // A word alone is a text, except for the names of constants.
            Kind::Word if !self.is("NULL") && !self.text().to_ascii_uppercase().starts_with("CURRENT_") => {
                let name = self.name()?;
                match name.to_ascii_lowercase().as_str() {
                    "true" => Expr::Literal(Value::Int(1)),
                    "false" => Expr::Literal(Value::Int(0)),
                    _ => Expr::Literal(name.into()),
                }
            }
            Kind::Quoted => Expr::Literal(self.name()?.into()),
            Kind::Word | Kind::Text | Kind::Blob | Kind::Integer | Kind::Real => self.literal()?,
            _ => return Err(self.unexpected()),
        };
        if let Some(sign) = sign {
            expr = Expr::Unary(sign, Box::new(expr));
        }
        Ok((expr, self.sql[start..self.last_end].to_owned()))
    }

    fn deferrable(&mut self) -> Result<bool> {
        let not = self.eat("NOT")?;
        self.expect("DEFERRABLE")?;
        let mut deferred = false;
        if self.eat("INITIALLY")? {
            deferred = self.eat("DEFERRED")?;
            if !deferred {
                self.expect("IMMEDIATE")?;
            }
        }
        Ok(deferred && !not)
    }

    fn references(&mut self, columns: Vec<String>) -> Result<ForeignKey> {
        self.expect("REFERENCES")?;
        let table = self.table_name()?;
        let parent_columns = if self.is_sign("(") { self.list(Self::column_name)? } else { Vec::new() };
        let mut key = ForeignKey {
            columns,
            table,
            parent_columns,
            on_delete: KeyAction::Nothing,
            on_update: KeyAction::Nothing,
            deferred: false,
        };
        loop {
            if self.eat("MATCH")? {
                self.name()?;
            } else if self.eat("ON")? {
                let is_delete = self.eat("DELETE")?;
                if !is_delete && !self.eat("INSERT")? {
                    self.expect("UPDATE")?;
                }
                let action = if self.eat("CASCADE")? {
                    KeyAction::Cascade
                } else if self.eat("RESTRICT")? {
                    KeyAction::Restrict
                } else if self.eat("NO")? {
                    self.expect("ACTION")?;
                    KeyAction::Nothing
                } else {
                    self.expect("SET")?;
                    if self.eat("NULL")? {
                        KeyAction::SetNull
                    } else {
                        self.expect("DEFAULT")?;
                        KeyAction::SetDefault
                    }
                };
                *(if is_delete { &mut key.on_delete } else { &mut key.on_update }) = action;
            } else {
                break;
            }
        }
        if self.is("DEFERRABLE") || self.is("NOT") && self.peek()?.1.eq_ignore_ascii_case("DEFERRABLE") {
            key.deferred = self.deferrable()?;
        }
        Ok(key)
    }

    fn table_constraint(&mut self, out: &mut Vec<TableConstraint>) -> Result<()> {
        let name = if self.eat("CONSTRAINT")? { Some(self.name()?) } else { None };
        if self.eat_all(&["PRIMARY", "KEY"])? {
            self.expect_sign("(")?;
            let terms = self.commas(Self::order_term)?;
            let autoincrement = self.eat("AUTOINCREMENT")?;
            self.expect_sign(")")?;
            out.push(TableConstraint::PrimaryKey(terms, self.conflict_clause()?, autoincrement));
        } else if self.eat("UNIQUE")? {
            let terms = self.list(Self::order_term)?;
            out.push(TableConstraint::Unique(terms, self.conflict_clause()?));
        } else if self.eat("CHECK")? {
            let (expr, text) = self.text_in_parentheses()?;
            self.conflict_clause()?;
            out.push(TableConstraint::Check(name, expr, text));
        } else if self.eat_all(&["FOREIGN", "KEY"])? {
            let columns = self.list(Self::column_name)?;
            out.push(TableConstraint::ForeignKey(self.references(columns)?));
        } else if name.is_none() || !self.is_sign(")") && !self.is_sign(",") && !self.is_constraint() {
            return Err(self.unexpected());
        }
        Ok(())
    }

    fn create_index(&mut self, unique: bool) -> Result<Statement> {
        let (if_not_exists, schema, name, text_from) = self.new_name()?;
        self.expect("ON")?;
        let table = self.table_name()?;
        let terms: Vec<OrderTerm> = self.list(Self::order_term)?;
        let filter = if self.eat("WHERE")? { Some(self.expr()?) } else { None };
        Ok(Statement::CreateIndex(Box::new(CreateIndex {
            unique,
            if_not_exists,
            schema,
            name,
            table,
            terms,
            filter,
            text_from,
        })))
    }

    fn create_view(&mut self, temporary: bool) -> Result<Statement> {
        let (if_not_exists, schema, name, text_from) = self.new_name()?;
        let columns = if self.is_sign("(") { self.list(Self::name)? } else { Vec::new() };
        self.expect("AS")?;
        let select = self.select()?;
        Ok(Statement::CreateView(Box::new(CreateView {
            temporary,
            if_not_exists,
            schema,
            name,
            columns,
            select,
            text_from,
        })))
    }

    fn create_trigger(&mut self, temporary: bool) -> Result<Statement> {
        let (if_not_exists, schema, name, text_from) = self.new_name()?;
        let time = if self.eat("BEFORE")? {
            TriggerTime::Before
        } else if self.eat("AFTER")? {
            TriggerTime::After
        } else if self.eat_all(&["INSTEAD", "OF"])? {
            TriggerTime::Instead
        } else {
            TriggerTime::Before
        };
        let event = if self.eat("INSERT")? {
            TriggerEvent::Insert
        } else if self.eat("DELETE")? {
            TriggerEvent::Delete
        } else {
            self.expect("UPDATE")?;
            let columns = if self.eat("OF")? { self.commas(Self::column_name)? } else { Vec::new() };
            TriggerEvent::Update(columns)
        };
        self.expect("ON")?;
        let (table_schema, table) = self.full_table_name()?;
        if self.eat_all(&["FOR", "EACH"])? {
            self.expect("ROW")?;
        }
        let when = if self.eat("WHEN")? { Some(self.expr()?) } else { None };
        self.expect("BEGIN")?;
        let mut body = Vec::new();
        while !self.is("END") {
            body.push(self.data_statement()?);
            self.expect_sign(";")?;
        }
        if body.is_empty() {
            return Err(self.unexpected());
        }
        self.advance()?;
        Ok(Statement::CreateTrigger(Box::new(CreateTrigger {
            temporary,
            if_not_exists,
            schema,
            name,
            time,
            event,
            table_schema,
            table,
            when,
            body,
            text_from,
        })))
    }

    fn create_virtual(&mut self) -> Result<Statement> {
        let (if_not_exists, schema, name, text_from) = self.new_name()?;
        self.table_names.push(super::TableName { at: text_from, name: name.clone(), is_source: true });
        self.expect("USING")?;
        let module = self.name()?;
        let mut args = Vec::new();
        if self.is_sign("(") {
            self.advance()?;
            let (mut depth, mut start) = (0, self.token.start);
            loop {
                if self.token.kind == Kind::End {
                    return Err(self.unexpected());
                }
                let is_end = depth == 0 && self.is_sign(")");
                if is_end || depth == 0 && self.is_sign(",") {
                    args.push(self.sql[start..self.token.start].trim().to_owned());
                    self.advance()?;
                    start = self.token.start;
                    if is_end {
                        break;
                    }
                    continue;
                }
                depth += i32::from(self.is_sign("(")) - i32::from(self.is_sign(")"));
                self.advance()?;
            }
            if args.len() == 1 && args[0].is_empty() {
                args.clear();
            }
        }
        Ok(Statement::CreateVirtual(Box::new(CreateVirtual {
            if_not_exists,
            schema,
            name,
            module: module.to_ascii_lowercase(),
            args,
            text_from,
        })))
    }

    /// A value without operators.
    fn literal(&mut self) -> Result<Expr> {
        match self.prefix_literal()? {
            Some(expr) => Ok(expr),
            None => Err(self.unexpected()),
        }
    }
}
