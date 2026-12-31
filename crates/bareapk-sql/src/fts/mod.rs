//! Full-text search: the tables `fts3` and `fts4`.

mod doclist;
mod functions;
mod index;
mod porter;
mod query;
mod segment;
mod tables;
mod tokenizer;

use std::sync::Arc;

use crate::error::{Error, OnConflict, Result, code};
use crate::exec::{Core, Exec};
use crate::parse::ast::CreateVirtual;
use crate::parse::token::unquote;
use crate::schema::Column;
use crate::value::Value;
use crate::virt::{Each, NewRow, Offer, OfferKind, VirtualPlan, VirtualTable};
use doclist::Documents;
pub(crate) use functions::register;
use query::{Found, Phrase};
use tables::Tables;
use tokenizer::{Diacritics, Tokenizer};

/// A word of a text in small letters and without the marks of its letters, and its place in the text in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

/// The words of a text, in a form in which a search can compare them.
pub fn words(text: &str) -> Vec<Word> {
    let cut = Tokenizer::Unicode { diacritics: Diacritics::RemoveAll, more: Vec::new(), less: Vec::new() };
    let word = |t: tokenizer::Token| Word {
        text: String::from_utf8_lossy(&t.text).into_owned(),
        start: t.start,
        end: t.end,
    };
    cut.tokens(text).into_iter().map(word).collect()
}

/// What the `CREATE VIRTUAL TABLE` says.
#[derive(Clone, Debug, Default)]
struct Options {
    name: String,
    columns: Vec<String>,
    is_fts4: bool,
    tokenizer: Tokenizer,
    /// `matchinfo=fts3` saves the table with the lengths of documents.
    has_sizes: bool,
    /// Lengths of the prefixes that have an index.
    prefixes: Vec<usize>,
    descending: bool,
    /// The table with the texts, an empty name for none, or None for a table of its own.
    content: Option<String>,
    language: Option<String>,
    not_indexed: Vec<usize>,
}

pub(crate) struct Fts {
    options: Arc<Options>,
}

/// The document at which a search is, for functions such as `snippet`.
struct Match {
    options: Arc<Options>,
    db: usize,
    rowid: i64,
    texts: Vec<Value>,
    phrases: Vec<Phrase>,
    /// For each phrase its documents.
    documents: Vec<Documents>,
}

/// The ways to the documents.
mod way {
    pub const ALL: i32 = 0;
    pub const ROW: i32 = 1;
    /// The column follows.
    pub const MATCH: i32 = 2;
}

/// The text of a list of names such as `prefix="2,4"`.
fn numbers(text: &str) -> Vec<usize> {
    text.split(',').filter_map(|n| n.trim().parse().ok()).filter(|n| *n > 0).collect()
}

impl Fts {
    pub fn connect(create: &CreateVirtual) -> Result<Fts> {
        let is_fts4 = create.module == "fts4";
        let mut options =
            Options { name: create.name.clone(), is_fts4, has_sizes: is_fts4, ..Options::default() };
        let mut not_indexed = Vec::new();
        for arg in &create.args {
            let lower = arg.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("tokenize")
                && rest.starts_with(|c: char| c == '=' || c.is_whitespace())
            {
                let own = arg["tokenize".len()..].trim_start();
                options.tokenizer = Tokenizer::parse(own.strip_prefix('=').unwrap_or(own).trim())?;
                continue;
            }
            if let (true, Some((key, value))) = (is_fts4, arg.split_once('=')) {
                let value = unquote(value.trim());
                match key.trim().to_ascii_lowercase().as_str() {
                    "matchinfo" if value.eq_ignore_ascii_case("fts3") => options.has_sizes = false,
                    "matchinfo" => return Err(Error::sql(format!("unrecognized matchinfo: {value}"))),
                    "prefix" => options.prefixes = numbers(&value),
                    "order" if value.eq_ignore_ascii_case("asc") => {}
                    "order" if value.eq_ignore_ascii_case("desc") => options.descending = true,
                    "order" => return Err(Error::sql(format!("unrecognized order: {value}"))),
                    "content" => options.content = Some(value),
                    "languageid" => options.language = Some(value),
                    "notindexed" => not_indexed.push(value),
                    // Functions of the program that make texts smaller.
                    "compress" | "uncompress" if value.is_empty() => {}
                    "compress" | "uncompress" => {
                        return Err(Error::sql(format!("no such function: {value}")));
                    }
                    other => return Err(Error::sql(format!("unrecognized parameter: {other}={value}"))),
                }
                continue;
            }
            let end = match arg.chars().next() {
                Some(quote @ ('"' | '\'' | '`')) => arg[1..].find(quote).map_or(arg.len(), |i| i + 2),
                Some('[') => arg.find(']').map_or(arg.len(), |i| i + 1),
                _ => arg.find(char::is_whitespace).unwrap_or(arg.len()),
            };
            options.columns.push(unquote(&arg[..end]));
        }
        if options.columns.is_empty() {
            options.columns.push("content".to_owned());
        }
        for name in not_indexed {
            let place = options.columns.iter().position(|c| c.eq_ignore_ascii_case(&name));
            options.not_indexed.push(place.ok_or_else(|| Error::sql(format!("no such column: {name}")))?);
        }
        Ok(Fts { options: Arc::new(options) })
    }

    /// The columns of a table with the texts, if the statement does not name them.
    pub fn with_columns(self, core: &Core, db: usize, create: &CreateVirtual) -> Fts {
        let named =
            create.args.iter().any(|a| !a.contains('=') && !a.to_ascii_lowercase().starts_with("tokenize"));
        let content = self.options.content.as_deref().filter(|c| !c.is_empty() && !named);
        let Some(table) = content.and_then(|c| core.dbs[db].schema.table(c)) else { return self };
        let is_text =
            |c: &&Column| self.options.language.as_ref().is_none_or(|l| !l.eq_ignore_ascii_case(&c.name));
        let columns = table.columns.iter().filter(is_text).map(|c| c.name.clone()).collect();
        Fts { options: Arc::new(Options { columns, ..(*self.options).clone() }) }
    }

    fn width(&self) -> usize {
        self.options.columns.len()
    }

    /// Runs `INSERT INTO t(t) VALUES ('optimize')` and the like.
    fn command(&self, core: &mut Core, db: usize, command: &str) -> Result<()> {
        self.flush(core, db)?;
        let options = self.options.clone();
        let tables = Tables::new(core, db, &options);
        let count = options.prefixes.len() as i64 + 1;
        match command {
            "optimize" => {
                for index in 0..count {
                    tables.optimize(core, index)?;
                }
            }
            "rebuild" => self.rebuild(core, db, &tables)?,
            "integrity-check" => {
                if !self.is_whole(core, &tables, count)? {
                    return Err(Error::corrupt());
                }
            }
            _ if command.starts_with("merge=") || command.starts_with("automerge=") => {
                // Lists become one when there are 16 of them, and more work in the background changes no result.
                if command.starts_with("merge=") {
                    for index in 0..count {
                        tables.optimize(core, index)?;
                    }
                }
            }
            _ => return Err(Error::sql("SQL logic error")),
        }
        Ok(())
    }

    /// The numbers of all documents.
    fn all(&self, core: &mut Core, tables: &Tables<'_>) -> Result<Vec<i64>> {
        let (table, column) = match self.options.content.as_deref() {
            None => (tables.name("_content"), "docid"),
            Some("") if self.options.has_sizes => (tables.name("_docsize"), "docid"),
            Some("") => return Ok(Vec::new()),
            Some(table) => {
                let place = crate::parse::token::quote_name(&tables.db_name);
                (format!("{place}.{}", crate::parse::token::quote_name(table)), "rowid")
            }
        };
        let order = if self.options.descending { " DESC" } else { "" };
        let rows = core.internal(&format!("SELECT {column} FROM {table} ORDER BY {column}{order}"), &[])?;
        Ok(rows.into_iter().map(|r| r[0].to_int()).collect())
    }

    fn rebuild(&self, core: &mut Core, db: usize, tables: &Tables<'_>) -> Result<()> {
        for end in ["_segments", "_segdir", "_docsize", "_stat"] {
            let exists = match end {
                "_docsize" => self.options.has_sizes,
                "_stat" => self.options.is_fts4,
                _ => true,
            };
            if exists {
                core.internal(&format!("DELETE FROM {}", tables.name(end)), &[])?;
            }
        }
        if self.options.content.as_deref() == Some("") {
            return Ok(());
        }
        for rowid in self.all(core, tables)? {
            if let Some(texts) = tables.content(core, rowid)? {
                self.add(core, db, rowid, &texts)?;
            }
        }
        self.flush(core, db)
    }

    /// Whether the index has exactly the words of all documents.
    fn is_whole(&self, core: &mut Core, tables: &Tables<'_>, _count: i64) -> Result<bool> {
        if self.options.content.as_deref() == Some("") {
            return Ok(true);
        }
        let mut words = tables.all_words(core, 0..segment::LEVELS)?;
        words.retain(|_, documents| {
            documents.retain(|_, places| !places.is_empty());
            !documents.is_empty()
        });
        let mut expected = segment::Words::new();
        for rowid in self.all(core, tables)? {
            let Some(texts) = tables.content(core, rowid)? else { continue };
            for (column, value) in texts.iter().take(self.width()).enumerate() {
                if self.options.not_indexed.contains(&column) || value.is_null() {
                    continue;
                }
                for (place, token) in
                    self.options.tokenizer.tokens(&value.to_text().text()).into_iter().enumerate()
                {
                    let places = expected.entry(token.text).or_default().entry(rowid).or_default();
                    places.push((column as u32, place as u32));
                }
            }
        }
        Ok(self.options.language.is_some() || words == expected)
    }

    /// Runs a search and gives the documents in order.
    fn search(
        &self,
        x: &mut Exec<'_>,
        db: usize,
        text: &str,
        column: Option<usize>,
        language: i64,
        each: &mut Each<'_>,
    ) -> Result<()> {
        self.flush(x.core, db)?;
        let options = self.options.clone();
        let tables = Tables::new(x.core, db, &options);
        let parsed = self.parse(text, column)?;
        let Some(query) = parsed.query else { return Ok(()) };
        let mut documents = Vec::with_capacity(parsed.phrases.len());
        for phrase in &parsed.phrases {
            documents.push(self.find_phrase(x.core, &tables, phrase, language)?);
        }
        let mut all = query.run(&mut Found { phrases: &parsed.phrases, documents: &mut documents });
        if options.descending {
            all.reverse();
        }
        let handle = x.core.matches.len();
        let state = Match {
            options: options.clone(),
            db,
            rowid: 0,
            texts: Vec::new(),
            phrases: parsed.phrases,
            documents,
        };
        x.core.matches.push(Some(Box::new(state)));
        for rowid in all {
            let texts = tables.content(x.core, rowid)?;
            if texts.is_none() && options.content.is_none() {
                return Err(Error::corrupt());
            }
            let texts = texts.unwrap_or_else(|| vec![Value::Null; self.width() + 1]);
            if let Some(state) = x.core.matches[handle].as_mut().and_then(|m| m.downcast_mut::<Match>()) {
                state.rowid = rowid;
                state.texts.clone_from(&texts);
            }
            let mut row = self.values(texts, rowid, Some(handle));
            if !each(x, rowid, &mut row)? {
                break;
            }
        }
        Ok(())
    }

    /// The columns of a row: the texts, the table itself, the number and the language.
    fn values(&self, mut texts: Vec<Value>, rowid: i64, handle: Option<usize>) -> Vec<Value> {
        let language = texts.pop().unwrap_or_default();
        // The table as a value leads functions to the current match.
        texts.push(handle.map_or(Value::Null, |h| Value::blob(&(h as u64).to_le_bytes())));
        texts.push(Value::Int(rowid));
        texts.push(language);
        texts
    }
}

impl VirtualTable for Fts {
    fn columns(&self) -> Vec<Column> {
        let hidden = |name: &str| Column { hidden: true, ..Column::plain(name, "") };
        let language = self.options.language.as_deref().unwrap_or("__langid");
        let texts = self.options.columns.iter().map(|c| Column::plain(c, ""));
        texts.chain([hidden(&self.options.name), hidden("docid"), hidden(language)]).collect()
    }

    fn plan(&self, offers: &[Offer]) -> Option<VirtualPlan> {
        let width = self.width();
        let is_match = |o: &Offer| o.kind == OfferKind::Match && o.column.is_some_and(|c| c <= width);
        let language = offers
            .iter()
            .position(|o| o.column == Some(width + 2) && o.kind == OfferKind::Equal && o.is_usable);
        if let Some(i) = offers.iter().position(is_match) {
            if !offers[i].is_usable {
                return None;
            }
            let args = std::iter::once(i).chain(language).collect();
            let column = offers[i].column.unwrap_or(width) as i32;
            let number = way::MATCH + column * 8 + if language.is_some() { 4 } else { 0 };
            return Some(VirtualPlan { number, args, is_exact: true, cost: 200.0, rows: 100.0 });
        }
        let is_row =
            |o: &Offer| o.kind == OfferKind::Equal && o.is_usable && o.column.is_none_or(|c| c == width + 1);
        if let Some(i) = offers.iter().position(is_row) {
            return Some(VirtualPlan {
                number: way::ROW,
                args: vec![i],
                is_exact: false,
                cost: 5.0,
                rows: 1.0,
            });
        }
        Some(VirtualPlan {
            number: way::ALL,
            args: Vec::new(),
            is_exact: false,
            cost: 5_000_000.0,
            rows: 1_000_000.0,
        })
    }

    fn scan(
        &self,
        x: &mut Exec<'_>,
        db: usize,
        plan: &VirtualPlan,
        args: &[Value],
        each: &mut Each<'_>,
    ) -> Result<()> {
        let options = self.options.clone();
        if plan.number & 3 == way::MATCH {
            if args[0].is_null() {
                return Ok(());
            }
            let column = Some((plan.number / 8) as usize).filter(|c| *c < self.width());
            let language = args.get(1).map_or(0, Value::to_int);
            return self.search(x, db, &args[0].to_text().text(), column, language, each);
        }
        let tables = Tables::new(x.core, db, &options);
        let rows = if plan.number == way::ROW { vec![args[0].to_int()] } else { self.all(x.core, &tables)? };
        for rowid in rows {
            let texts = match tables.content(x.core, rowid)? {
                Some(texts) => texts,
                None if plan.number == way::ALL => vec![Value::Null; self.width() + 1],
                None => continue,
            };
            let mut row = self.values(texts, rowid, None);
            if !each(x, rowid, &mut row)? {
                break;
            }
        }
        Ok(())
    }

    fn create(&self, core: &mut Core, db: usize) -> Result<()> {
        let options = self.options.clone();
        Tables::new(core, db, &options).create(core)
    }

    fn shadows(&self) -> Vec<&'static str> {
        vec!["_content", "_segments", "_segdir", "_docsize", "_stat"]
    }

    fn change(
        &self,
        x: &mut Exec<'_>,
        db: usize,
        old: Option<i64>,
        new: Option<NewRow>,
        action: Option<OnConflict>,
    ) -> Result<i64> {
        let core = &mut *x.core;
        let options = self.options.clone();
        let width = self.width();
        if let (None, Some(row)) = (old, &new)
            && !row.values[width].is_null()
        {
            let command = row.values[width].to_text().text().into_owned();
            self.command(core, db, &command)?;
            return Ok(core.last_rowid);
        }
        let tables = Tables::new(core, db, &options);
        if let Some(rowid) = old {
            self.forget(core, db, &tables, rowid)?;
        }
        let Some(row) = new else { return Ok(old.unwrap_or(0)) };
        // `docid` is another name of the row number.
        let docid = row.values[width + 1].clone();
        let given = if old.is_some() && docid.to_int() != old.unwrap_or(0) || row.rowid.is_none() {
            Some(docid).filter(|d| !d.is_null()).map(|d| d.to_int())
        } else {
            row.rowid
        };
        let rowid = match given {
            Some(rowid) => rowid,
            None => self.next_rowid(core, &tables)?,
        };
        if given.is_some() && old != Some(rowid) && self.has(core, &tables, rowid)? {
            match action {
                Some(OnConflict::Replace) => self.forget(core, db, &tables, rowid)?,
                Some(OnConflict::Ignore) => return Ok(core.last_rowid),
                _ => return Err(Error::new(code::CONSTRAINT, "constraint failed")),
            }
        }
        let mut texts: Vec<Value> = row.values[..width].to_vec();
        texts.push(Value::Int(row.values[width + 2].to_int()));
        if options.content.is_none() {
            let mut own = vec![Value::Int(rowid)];
            own.extend(texts.iter().take(width + usize::from(options.language.is_some())).cloned());
            tables.put(core, "_content", rowid, own)?;
        }
        self.add(core, db, rowid, &texts)?;
        Ok(rowid)
    }
}

impl Fts {
    fn forget(&self, core: &mut Core, db: usize, tables: &Tables<'_>, rowid: i64) -> Result<()> {
        if let Some(texts) = tables.content(core, rowid)? {
            self.remove(core, db, rowid, &texts)?;
        }
        if self.options.content.is_none() { tables.remove(core, "_content", rowid) } else { Ok(()) }
    }

    fn has(&self, core: &mut Core, tables: &Tables<'_>, rowid: i64) -> Result<bool> {
        match self.options.content {
            None => Ok(tables.row(core, "_content", rowid)?.is_some()),
            Some(_) if self.options.has_sizes => Ok(tables.row(core, "_docsize", rowid)?.is_some()),
            Some(_) => Ok(false),
        }
    }

    fn next_rowid(&self, core: &mut Core, tables: &Tables<'_>) -> Result<i64> {
        let end = if self.options.content.is_none() { "_content" } else { "_docsize" };
        if self.options.content.is_some() && !self.options.has_sizes {
            return Err(Error::new(code::MISMATCH, "datatype mismatch"));
        }
        let sql = format!("SELECT coalesce(max(docid), 0) + 1 FROM {}", tables.name(end));
        Ok(core.internal(&sql, &[])?[0][0].to_int())
    }
}
