//! Reads SQL text.

pub(crate) mod ast;
mod create;
mod expr;
mod select;
mod statement;
pub(crate) mod token;
mod walk;

use ast::Statement;
use token::{Kind, Token};

use crate::error::{Error, Result};

/// A statement and what the text says about it.
#[derive(Debug)]
pub(crate) struct Parsed {
    /// None if there are only blanks and comments.
    pub statement: Option<Statement>,
    /// Where the next statement starts.
    pub end: usize,
    /// The names of the parameters. `?` has none.
    pub params: Vec<Option<String>>,
}

/// A name of a table in the text, for `ALTER TABLE ... RENAME`.
#[derive(Clone, Debug)]
pub(crate) struct TableName {
    pub at: usize,
    pub name: String,
    /// The table is read or written here, so this is no `table.column`.
    pub is_source: bool,
}

pub(crate) struct Parser<'a> {
    sql: &'a str,
    token: Token,
    /// Where the last token that was taken ends.
    last_end: usize,
    params: Vec<Option<String>>,
    pub table_names: Vec<TableName>,
    /// Columns of definitions, with their places.
    pub column_names: Vec<TableName>,
    depth: usize,
}

type Name = String;

/// Reads the first statement of a text.
pub(crate) fn parse(sql: &str) -> Result<Parsed> {
    let mut parser = Parser::new(sql)?;
    while parser.eat_sign(";")? {}
    if parser.token.kind == Kind::End {
        return Ok(Parsed { statement: None, end: sql.len(), params: Vec::new() });
    }
    let statement = parser.statement()?;
    if parser.token.kind != Kind::End && !parser.is_sign(";") {
        return Err(parser.unexpected());
    }
    let end = if parser.token.kind == Kind::End { sql.len() } else { parser.token.end };
    Ok(Parsed { statement: Some(statement), end, params: parser.params })
}

impl<'a> Parser<'a> {
    pub fn new(sql: &'a str) -> Result<Parser<'a>> {
        let token = token::next(sql, 0)?;
        Ok(Parser {
            sql,
            token,
            last_end: 0,
            params: Vec::new(),
            table_names: Vec::new(),
            column_names: Vec::new(),
            depth: 0,
        })
    }

    /// Reads a whole statement, for the names that it has.
    pub fn whole(&mut self) -> Result<Statement> {
        self.statement()
    }

    fn text(&self) -> &'a str {
        &self.sql[self.token.start..self.token.end]
    }

    fn advance(&mut self) -> Result<Token> {
        let old = self.token;
        self.last_end = old.end;
        self.token = token::next(self.sql, old.end)?;
        Ok(old)
    }

    /// The token after the current one.
    fn peek(&self) -> Result<(Token, &'a str)> {
        let token = token::next(self.sql, self.token.end)?;
        Ok((token, &self.sql[token.start..token.end]))
    }

    fn unexpected(&self) -> Error {
        if self.token.kind == Kind::End {
            Error::sql("incomplete input")
        } else {
            Error::sql(format!("near \"{}\": syntax error", self.text()))
        }
    }

    fn is(&self, word: &str) -> bool {
        self.token.kind == Kind::Word && self.text().eq_ignore_ascii_case(word)
    }

    fn is_sign(&self, sign: &str) -> bool {
        self.token.kind == Kind::Sign && self.text() == sign
    }

    fn eat(&mut self, word: &str) -> Result<bool> {
        let found = self.is(word);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    fn eat_sign(&mut self, sign: &str) -> Result<bool> {
        let found = self.is_sign(sign);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    fn expect(&mut self, word: &str) -> Result<()> {
        if self.eat(word)? { Ok(()) } else { Err(self.unexpected()) }
    }

    fn expect_sign(&mut self, sign: &str) -> Result<()> {
        if self.eat_sign(sign)? { Ok(()) } else { Err(self.unexpected()) }
    }

    /// Eats all words, or none if the first is another one.
    fn eat_all(&mut self, words: &[&str]) -> Result<bool> {
        if !self.is(words[0]) {
            return Ok(false);
        }
        words.iter().try_for_each(|w| self.expect(w))?;
        Ok(true)
    }

    fn is_name(&self) -> bool {
        match self.token.kind {
            Kind::Word => !token::is_reserved(self.text()),
            Kind::Quoted | Kind::Text => true,
            _ => false,
        }
    }

    fn name(&mut self) -> Result<Name> {
        if !self.is_name() {
            return Err(self.unexpected());
        }
        let name = token::unquote(self.text());
        self.advance()?;
        Ok(name)
    }

    fn table_name(&mut self) -> Result<Name> {
        let at = self.token.start;
        let name = self.name()?;
        self.table_names.push(TableName { at, name: name.clone(), is_source: true });
        Ok(name)
    }

    fn column_name(&mut self) -> Result<Name> {
        let at = self.token.start;
        let name = self.name()?;
        self.column_names.push(TableName { at, name: name.clone(), is_source: false });
        Ok(name)
    }

    /// `name`, or `schema.name`
    fn full_name(&mut self) -> Result<(Option<Name>, Name)> {
        let first = self.name()?;
        Ok(if self.eat_sign(".")? { (Some(first), self.name()?) } else { (None, first) })
    }

    /// As [`Parser::full_name`], for a table that the statement uses.
    fn full_table_name(&mut self) -> Result<(Option<Name>, Name)> {
        let at = self.token.start;
        let first = self.name()?;
        if self.eat_sign(".")? {
            return Ok((Some(first), self.table_name()?));
        }
        self.table_names.push(TableName { at, name: first.clone(), is_source: true });
        Ok((None, first))
    }

    /// `(a, b, c)`
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        self.expect_sign("(")?;
        let out = self.commas(&mut item)?;
        self.expect_sign(")")?;
        Ok(out)
    }

    fn commas<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let mut out = vec![item(self)?];
        while self.eat_sign(",")? {
            out.push(item(self)?);
        }
        Ok(out)
    }

    /// Protects the stack from text that is nested very deep.
    fn deeper<T>(&mut self, inner: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.depth += 1;
        if self.depth > 400 {
            return Err(Error::sql("Expression tree is too large (maximum depth 1000)"));
        }
        let result = inner(self);
        self.depth -= 1;
        result
    }
}
