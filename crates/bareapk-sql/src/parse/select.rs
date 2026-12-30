//! `SELECT` and what it reads from.

use super::Parser;
use super::ast::{Compound, Core, Cte, Expr, FromItem, IndexHint, Join, ResultColumn, Select, Source};
use super::token::{self, Kind};
use crate::error::{Error, Result};

impl Select {
    /// `SELECT * FROM table`
    pub fn of_table(item: FromItem) -> Select {
        let first = Core { columns: vec![ResultColumn::All(None)], from: vec![item], ..Core::default() };
        Select { first, ..Select::default() }
    }
}

impl Parser<'_> {
    pub(super) fn is_select(&self) -> bool {
        ["SELECT", "VALUES", "WITH"].iter().any(|w| self.is(w))
    }

    /// `WITH ...`, which can be missing. Gives the tables and whether they can use themselves.
    pub(super) fn with(&mut self) -> Result<(Vec<Cte>, bool)> {
        if !self.eat("WITH")? {
            return Ok((Vec::new(), false));
        }
        let recursive = self.eat("RECURSIVE")?;
        let all = self.commas(|p| {
            let name = p.name()?;
            let columns = if p.is_sign("(") { p.list(Self::name)? } else { Vec::new() };
            p.expect("AS")?;
            let mut materialized = None;
            if p.eat("NOT")? {
                p.expect("MATERIALIZED")?;
                materialized = Some(false);
            } else if p.eat("MATERIALIZED")? {
                materialized = Some(true);
            }
            p.expect_sign("(")?;
            let select = p.select()?;
            p.expect_sign(")")?;
            Ok(Cte { name, columns, select, materialized, uses: 0 })
        })?;
        for (i, cte) in all.iter().enumerate() {
            if all[..i].iter().any(|c| c.name.eq_ignore_ascii_case(&cte.name)) {
                return Err(Error::sql(format!("duplicate WITH table name: {}", cte.name)));
            }
        }
        Ok((all, recursive))
    }

    pub(super) fn select(&mut self) -> Result<Select> {
        self.deeper(|p| {
            let names = p.table_names.len();
            let (with, recursive) = p.with()?;
            let mut select = Select { with, recursive, first: p.core()?, ..Select::default() };
            loop {
                let kind = if p.eat("UNION")? {
                    if p.eat("ALL")? { Compound::UnionAll } else { Compound::Union }
                } else if p.eat("INTERSECT")? {
                    Compound::Intersect
                } else if p.eat("EXCEPT")? {
                    Compound::Except
                } else {
                    break;
                };
                let core = p.core()?;
                select.rest.push((kind, core));
            }
            if p.eat_all(&["ORDER", "BY"])? {
                select.order = p.commas(Self::order_term)?;
            }
            p.limit(&mut select.limit, &mut select.offset)?;
            if p.is("UNION") || p.is("INTERSECT") || p.is("EXCEPT") {
                let clause = if select.limit.is_some() { "LIMIT" } else { "ORDER BY" };
                let name = p.text().to_ascii_uppercase();
                let all =
                    if name == "UNION" && p.peek()?.1.eq_ignore_ascii_case("ALL") { " ALL" } else { "" };
                return Err(Error::sql(format!("{clause} clause should come after {name}{all} not before")));
            }
            p.count_uses(&mut select.with, names);
            Ok(select)
        })
    }

    /// Counts how often the text since the name number `from` reads each table of a `WITH`.
    pub(super) fn count_uses(&self, with: &mut [Cte], from: usize) {
        for cte in with {
            let uses = self.table_names[from..]
                .iter()
                .filter(|n| n.is_source && n.name.eq_ignore_ascii_case(&cte.name));
            cte.uses = uses.count();
        }
    }

    fn limit(&mut self, limit: &mut Option<Expr>, offset: &mut Option<Expr>) -> Result<()> {
        if self.eat("LIMIT")? {
            *limit = Some(self.expr()?);
            if self.eat("OFFSET")? {
                *offset = Some(self.expr()?);
            } else if self.eat_sign(",")? {
                *offset = limit.replace(self.expr()?);
            }
        }
        Ok(())
    }

    fn core(&mut self) -> Result<Core> {
        if self.eat("VALUES")? {
            let values = self.commas(|p| p.list(Self::expr))?;
            if values.iter().any(|v| v.len() != values[0].len()) {
                return Err(Error::sql("all VALUES must have the same number of terms"));
            }
            return Ok(Core { values, ..Core::default() });
        }
        self.expect("SELECT")?;
        let distinct = self.eat("DISTINCT")?;
        if !distinct {
            self.eat("ALL")?;
        }
        let mut core = Core { distinct, columns: self.result_columns()?, ..Core::default() };
        if self.eat("FROM")? {
            core.from = self.from()?;
        }
        if self.eat("WHERE")? {
            core.filter = Some(self.expr()?);
        }
        if self.eat_all(&["GROUP", "BY"])? {
            core.group = self.commas(Self::expr)?;
        }
        if self.eat("HAVING")? {
            core.having = Some(self.expr()?);
        }
        if self.is("WINDOW") {
            let (next, text) = self.peek()?;
            if matches!(next.kind, Kind::Word | Kind::Quoted) && !token::is_reserved(text) {
                self.advance()?;
                core.windows = self.commas(|p| {
                    let name = p.name()?;
                    p.expect("AS")?;
                    p.expect_sign("(")?;
                    let window = p.window()?;
                    p.expect_sign(")")?;
                    Ok((name, window))
                })?;
            }
        }
        Ok(core)
    }

    pub(super) fn result_columns(&mut self) -> Result<Vec<ResultColumn>> {
        self.commas(|p| {
            if p.eat_sign("*")? {
                return Ok(ResultColumn::All(None));
            }
            if matches!(p.token.kind, Kind::Word | Kind::Quoted) && p.is_name() {
                let (dot, text) = p.peek()?;
                if text == "." && token::next(p.sql, dot.end).is_ok_and(|t| &p.sql[t.start..t.end] == "*") {
                    let table = p.name()?;
                    p.advance()?;
                    p.advance()?;
                    return Ok(ResultColumn::All(Some(table)));
                }
            }
            let start = p.token.start;
            let expr = p.expr()?;
            let text = p.sql[start..p.last_end].to_owned();
            let alias = p.alias(&[])?;
            Ok(ResultColumn::Expr { expr, alias, text })
        })
    }

    /// `AS name`, or a name alone if it is none of the words that can follow.
    fn alias(&mut self, not: &[&str]) -> Result<Option<String>> {
        if self.eat("AS")? {
            return self.name().map(Some);
        }
        let after = ["WINDOW", "INDEXED"];
        let is_plain = self.is_name()
            && !(self.token.kind == Kind::Word && token::is_join_word(self.text()))
            && !not.iter().any(|w| self.is(w));
        if !is_plain || after.iter().any(|w| self.is(w)) && self.follows_clause()? {
            return Ok(None);
        }
        self.name().map(Some)
    }

    fn follows_clause(&self) -> Result<bool> {
        let (next, text) = self.peek()?;
        Ok(match next.kind {
            Kind::Word | Kind::Quoted => !token::is_reserved(text) || text.eq_ignore_ascii_case("BY"),
            _ => false,
        })
    }

    pub(super) fn from(&mut self) -> Result<Vec<FromItem>> {
        let mut out = vec![self.source_item()?];
        loop {
            let mut join = Join::Inner;
            let mut natural = false;
            if !self.eat_sign(",")? {
                let mut words = Vec::new();
                while self.token.kind == Kind::Word && token::is_join_word(self.text()) {
                    words.push(self.text().to_ascii_uppercase());
                    self.advance()?;
                }
                if words.is_empty() && !self.is("JOIN") {
                    return Ok(out);
                }
                let text = words.join(" ");
                let has = |w: &str| words.iter().any(|x| x == w);
                natural = has("NATURAL");
                join = match (has("LEFT"), has("RIGHT"), has("FULL")) {
                    (true, true, _) | (.., true) => Join::Full,
                    (true, ..) => Join::Left,
                    (_, true, _) => Join::Right,
                    _ if has("CROSS") => Join::Cross,
                    _ => Join::Inner,
                };
                let is_outer = matches!(join, Join::Left | Join::Right | Join::Full);
                if words.len() > 3 || is_outer && (has("INNER") || has("CROSS")) || has("OUTER") && !is_outer
                {
                    return Err(Error::sql(format!("unknown join type: {text}")));
                }
                self.expect("JOIN")?;
            }
            let mut item = self.source_item()?;
            (item.join, item.natural) = (join, natural);
            if self.eat("ON")? {
                item.on = Some(self.expr()?);
            } else if self.eat("USING")? {
                item.using = self.list(Self::name)?;
            }
            if natural && (item.on.is_some() || !item.using.is_empty()) {
                return Err(Error::sql("a NATURAL join may not have an ON or USING clause"));
            }
            out.push(item);
        }
    }

    fn source_item(&mut self) -> Result<FromItem> {
        if !self.is_sign("(") {
            let mut item = self.table_item()?;
            item.alias = self.alias(&["NOT"])?;
            let hint = self.index_hint()?;
            if let Source::Table { hint: own, .. } = &mut item.source {
                *own = hint;
            }
            return Ok(item);
        }
        self.advance()?;
        let source = if self.is_select() {
            Source::Select(Box::new(self.select()?))
        } else {
            let mut items = self.deeper(Self::from)?;
            if items.len() == 1 { items.remove(0).source } else { Source::Join(items) }
        };
        self.expect_sign(")")?;
        let alias = self.alias(&[])?;
        Ok(FromItem { alias, ..FromItem::of(source) })
    }

    /// `schema.table`, with the arguments of a table function.
    pub(super) fn table_item(&mut self) -> Result<FromItem> {
        let (schema, name) = self.full_table_name()?;
        let mut args = None;
        if self.eat_sign("(")? {
            args = Some(if self.is_sign(")") { Vec::new() } else { self.commas(Self::expr)? });
            self.expect_sign(")")?;
        }
        Ok(FromItem::of(Source::Table { schema, name, args, hint: None }))
    }

    pub(super) fn index_hint(&mut self) -> Result<Option<IndexHint>> {
        if self.is("INDEXED") && self.peek()?.1.eq_ignore_ascii_case("BY") {
            self.eat_all(&["INDEXED", "BY"])?;
            return Ok(Some(IndexHint::Use(self.name()?)));
        }
        if self.is("NOT") && self.peek()?.1.eq_ignore_ascii_case("INDEXED") {
            self.eat_all(&["NOT", "INDEXED"])?;
            return Ok(Some(IndexHint::NoIndex));
        }
        Ok(None)
    }
}

impl FromItem {
    pub fn of(source: Source) -> FromItem {
        FromItem { source, alias: None, join: Join::Inner, natural: false, on: None, using: Vec::new() }
    }
}
