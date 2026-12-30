//! Statements that change data, and short ones.

use super::Parser;
use super::ast::{
    AlterAction, Assignment, Begin, Delete, Expr, Insert, InsertSource, ObjectKind, ResultColumn, Statement,
    Update, Upsert,
};
use super::token::{self, Kind};
use crate::error::{Error, OnConflict, Result};

impl Parser<'_> {
    pub(super) fn statement(&mut self) -> Result<Statement> {
        if self.token.kind != Kind::Word {
            return Err(self.unexpected());
        }
        let word = self.text().to_ascii_uppercase();
        match word.as_str() {
            "SELECT" | "VALUES" | "WITH" | "INSERT" | "REPLACE" | "UPDATE" | "DELETE" => {
                return self.data_statement();
            }
            _ => {}
        }
        self.advance()?;
        Ok(match word.as_str() {
            "CREATE" => self.create()?,
            "DROP" => self.drop()?,
            "ALTER" => self.alter()?,
            "BEGIN" => {
                let kind = if self.eat("IMMEDIATE")? {
                    Begin::Immediate
                } else if self.eat("EXCLUSIVE")? {
                    Begin::Exclusive
                } else {
                    self.eat("DEFERRED")?;
                    Begin::Deferred
                };
                self.transaction_name()?;
                Statement::Begin(kind)
            }
            "COMMIT" | "END" => {
                self.transaction_name()?;
                Statement::Commit
            }
            "ROLLBACK" => {
                self.transaction_name()?;
                let mut savepoint = None;
                if self.eat("TO")? {
                    self.eat_savepoint()?;
                    savepoint = Some(self.name()?);
                }
                Statement::Rollback(savepoint)
            }
            "SAVEPOINT" => Statement::Savepoint(self.name()?),
            "RELEASE" => {
                self.eat_savepoint()?;
                Statement::Release(self.name()?)
            }
            "PRAGMA" => self.pragma()?,
            "ATTACH" => {
                self.eat("DATABASE")?;
                let file = self.expr()?;
                self.expect("AS")?;
                Statement::Attach { file, name: self.expr()? }
            }
            "DETACH" => {
                self.eat("DATABASE")?;
                Statement::Detach(self.expr()?)
            }
            "VACUUM" => {
                let schema = if self.is_name() && !self.is("INTO") { Some(self.name()?) } else { None };
                let into = if self.eat("INTO")? { Some(self.expr()?) } else { None };
                Statement::Vacuum { schema, into }
            }
            "REINDEX" | "ANALYZE" => {
                let (schema, name) = if self.is_name() {
                    let (schema, name) = self.full_name()?;
                    (schema, Some(name))
                } else {
                    (None, None)
                };
                if word == "REINDEX" {
                    Statement::Reindex { schema, name }
                } else {
                    Statement::Analyze { schema, name }
                }
            }
            "EXPLAIN" => {
                let query_plan = self.eat_all(&["QUERY", "PLAN"])?;
                Statement::Explain { query_plan, statement: Box::new(self.statement()?) }
            }
            _ => {
                return Err(Error::sql(format!(
                    "near \"{}\": syntax error",
                    &self.sql[self.last_end - word.len()..self.last_end]
                )));
            }
        })
    }

    fn eat_savepoint(&mut self) -> Result<()> {
        if self.is("SAVEPOINT") && matches!(self.peek()?.0.kind, Kind::Word | Kind::Quoted | Kind::Text) {
            self.advance()?;
        }
        Ok(())
    }

    fn transaction_name(&mut self) -> Result<()> {
        if self.eat("TRANSACTION")? && self.is_name() {
            self.name()?;
        }
        Ok(())
    }

    /// A statement that can also be in a trigger.
    pub(super) fn data_statement(&mut self) -> Result<Statement> {
        if self.is("SELECT") || self.is("VALUES") {
            return Ok(Statement::Select(Box::new(self.select()?)));
        }
        let is_with = self.is("WITH");
        let start = (self.token, self.last_end, self.params.clone(), self.table_names.len());
        let (mut with, recursive) = self.with()?;
        if is_with && (self.is("SELECT") || self.is("VALUES")) {
            // The tables belong to the query, which reads them itself.
            (self.token, self.last_end, self.params) = (start.0, start.1, start.2);
            self.table_names.truncate(start.3);
            return Ok(Statement::Select(Box::new(self.select()?)));
        }
        if self.is("INSERT") || self.is("REPLACE") {
            let mut insert = self.insert()?;
            self.count_uses(&mut with, start.3);
            (insert.with, insert.recursive) = (with, recursive);
            Ok(Statement::Insert(Box::new(insert)))
        } else if self.eat("UPDATE")? {
            let mut update = self.update()?;
            self.count_uses(&mut with, start.3);
            (update.with, update.recursive) = (with, recursive);
            Ok(Statement::Update(Box::new(update)))
        } else if self.eat("DELETE")? {
            let mut delete = self.delete()?;
            self.count_uses(&mut with, start.3);
            (delete.with, delete.recursive) = (with, recursive);
            Ok(Statement::Delete(Box::new(delete)))
        } else {
            Err(self.unexpected())
        }
    }

    pub(super) fn on_conflict_action(&mut self) -> Result<OnConflict> {
        let action = match self.text().to_ascii_uppercase().as_str() {
            "ROLLBACK" => OnConflict::Rollback,
            "ABORT" => OnConflict::Abort,
            "FAIL" => OnConflict::Fail,
            "IGNORE" => OnConflict::Ignore,
            "REPLACE" => OnConflict::Replace,
            _ => return Err(self.unexpected()),
        };
        self.advance()?;
        Ok(action)
    }

    fn insert(&mut self) -> Result<Insert> {
        let mut action = None;
        if self.eat("REPLACE")? {
            action = Some(OnConflict::Replace);
        } else {
            self.expect("INSERT")?;
            if self.eat("OR")? {
                action = Some(self.on_conflict_action()?);
            }
        }
        self.expect("INTO")?;
        let (schema, table) = self.full_table_name()?;
        let alias = if self.eat("AS")? { Some(self.name()?) } else { None };
        let columns = if self.is_sign("(") { self.list(Self::column_name)? } else { Vec::new() };
        let mut upserts = Vec::new();
        let source = if self.eat("DEFAULT")? {
            self.expect("VALUES")?;
            InsertSource::Default
        } else {
            let select = self.select()?;
            while self.eat_all(&["ON", "CONFLICT"])? {
                upserts.push(self.upsert()?);
            }
            InsertSource::Select(Box::new(select))
        };
        let returning = self.returning()?;
        Ok(Insert {
            with: Vec::new(),
            recursive: false,
            action,
            schema,
            table,
            alias,
            columns,
            source,
            upserts,
            returning,
        })
    }

    fn upsert(&mut self) -> Result<Upsert> {
        let (mut target, mut target_filter) = (Vec::new(), None);
        if self.is_sign("(") {
            target = self.list(Self::order_term)?;
            if self.eat("WHERE")? {
                target_filter = Some(self.expr()?);
            }
        }
        self.expect("DO")?;
        if self.eat("NOTHING")? {
            return Ok(Upsert { target, target_filter, update: None });
        }
        self.expect("UPDATE")?;
        self.expect("SET")?;
        let set = self.assignments()?;
        let filter = if self.eat("WHERE")? { Some(self.expr()?) } else { None };
        Ok(Upsert { target, target_filter, update: Some((set, filter)) })
    }

    fn assignments(&mut self) -> Result<Vec<Assignment>> {
        self.commas(|p| {
            let columns = if p.is_sign("(") { p.list(Self::column_name)? } else { vec![p.column_name()?] };
            p.expect_sign("=")?;
            Ok(Assignment { columns, value: p.expr()? })
        })
    }

    fn returning(&mut self) -> Result<Vec<ResultColumn>> {
        if self.eat("RETURNING")? { self.result_columns() } else { Ok(Vec::new()) }
    }

    fn update(&mut self) -> Result<Update> {
        let action = if self.eat("OR")? { Some(self.on_conflict_action()?) } else { None };
        let (schema, table) = self.full_table_name()?;
        let alias = if self.eat("AS")? { Some(self.name()?) } else { None };
        let hint = self.index_hint()?;
        self.expect("SET")?;
        let set = self.assignments()?;
        let from = if self.eat("FROM")? { self.from()? } else { Vec::new() };
        let filter = if self.eat("WHERE")? { Some(self.expr()?) } else { None };
        let returning = self.returning()?;
        Ok(Update {
            with: Vec::new(),
            recursive: false,
            action,
            schema,
            table,
            alias,
            hint,
            set,
            from,
            filter,
            returning,
        })
    }

    fn delete(&mut self) -> Result<Delete> {
        self.expect("FROM")?;
        let (schema, table) = self.full_table_name()?;
        let alias = if self.eat("AS")? { Some(self.name()?) } else { None };
        let hint = self.index_hint()?;
        let filter = if self.eat("WHERE")? { Some(self.expr()?) } else { None };
        let returning = self.returning()?;
        Ok(Delete { with: Vec::new(), recursive: false, schema, table, alias, hint, filter, returning })
    }

    fn drop(&mut self) -> Result<Statement> {
        let kind = match self.text().to_ascii_uppercase().as_str() {
            "TABLE" => ObjectKind::Table,
            "INDEX" => ObjectKind::Index,
            "VIEW" => ObjectKind::View,
            "TRIGGER" => ObjectKind::Trigger,
            _ => return Err(self.unexpected()),
        };
        self.advance()?;
        let if_exists = self.eat_all(&["IF", "EXISTS"])?;
        let (schema, name) = self.full_name()?;
        Ok(Statement::Drop { kind, if_exists, schema, name })
    }

    fn alter(&mut self) -> Result<Statement> {
        self.expect("TABLE")?;
        let (schema, table) = self.full_name()?;
        let action = if self.eat("RENAME")? {
            if self.is("TO") {
                self.advance()?;
                AlterAction::RenameTable(self.name()?)
            } else {
                if self.is("COLUMN") && !self.peek()?.1.eq_ignore_ascii_case("TO") {
                    self.advance()?;
                }
                let old = self.name()?;
                self.expect("TO")?;
                AlterAction::RenameColumn(old, self.name()?)
            }
        } else if self.eat("ADD")? {
            self.eat("COLUMN")?;
            let start = self.token.start;
            let column = self.column_def()?;
            AlterAction::AddColumn(Box::new(column), self.sql[start..self.last_end].to_owned())
        } else {
            self.expect("DROP")?;
            self.eat("COLUMN")?;
            AlterAction::DropColumn(self.name()?)
        };
        Ok(Statement::Alter { schema, table, action })
    }

    fn pragma(&mut self) -> Result<Statement> {
        let (schema, name) = self.full_name()?;
        let mut value = None;
        if self.eat_sign("=")? {
            value = Some(self.pragma_value()?);
        } else if self.eat_sign("(")? {
            value = Some(self.pragma_value()?);
            self.expect_sign(")")?;
        }
        Ok(Statement::Pragma { schema, name: name.to_ascii_lowercase(), value })
    }

    fn pragma_value(&mut self) -> Result<String> {
        let sign = if self.eat_sign("-")? {
            "-"
        } else {
            self.eat_sign("+")?;
            ""
        };
        let text = match self.token.kind {
            Kind::Integer | Kind::Real | Kind::Word => self.text().to_owned(),
            Kind::Text | Kind::Quoted => token::unquote(self.text()),
            _ => return Err(self.unexpected()),
        };
        self.advance()?;
        Ok(format!("{sign}{text}"))
    }

    /// The text of an expression in parentheses, with the expression.
    pub(super) fn text_in_parentheses(&mut self) -> Result<(Expr, String)> {
        self.expect_sign("(")?;
        let start = self.token.start;
        let expr = self.expr()?;
        let text = self.sql[start..self.last_end].to_owned();
        self.expect_sign(")")?;
        Ok((expr, text))
    }
}
