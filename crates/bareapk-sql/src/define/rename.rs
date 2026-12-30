//! Changes names in the texts of definitions.

use crate::parse::ast::Statement;
use crate::parse::token::{Kind, next, quote_name, unquote};
use crate::parse::{Parser, TableName};
use crate::schema::same;

/// Puts a new name at the places of a text where the old one is.
pub(super) fn replace_at(sql: &str, places: &[usize], (old, new): (&str, &str), always: bool) -> String {
    let mut places = places.to_vec();
    places.sort_unstable();
    places.dedup();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut last = 0;
    for place in places {
        let Ok(token) = next(sql, place) else { continue };
        if token.start < last || !same(&unquote(&sql[token.start..token.end]), old) {
            continue;
        }
        out += &sql[last..token.start];
        // SQLite puts names of tables in quotes always, and those of columns only if they were.
        if token.kind == Kind::Word && !always {
            out += &quote_name(new);
        } else {
            out += &format!("\"{}\"", new.replace('"', "\"\""));
        }
        last = token.end;
    }
    out + &sql[last..]
}

/// The places of a table name in a definition.
pub(super) fn table_places(sql: &str, name: &str) -> Vec<usize> {
    let Ok(mut parser) = Parser::new(sql) else { return Vec::new() };
    if parser.whole().is_err() {
        return Vec::new();
    }
    places(&parser.table_names, name)
}

/// As [`table_places`], but only what `RENAME TO` has always changed: the name of the table itself, that in `ON`, and with
/// `keys` those in foreign keys.
pub(super) fn main_places(sql: &str, name: &str, keys: bool) -> Vec<usize> {
    let Ok(mut parser) = Parser::new(sql) else { return Vec::new() };
    let Ok(statement) = parser.whole() else { return Vec::new() };
    let mut names = std::mem::take(&mut parser.table_names);
    names.retain(|n| n.is_source);
    match statement {
        Statement::CreateTable(_) if keys => {}
        Statement::CreateView(_) => names.clear(),
        _ => names.truncate(1),
    }
    places(&names, name)
}

/// The places of column names in lists, such as those of keys.
pub(super) fn column_places(sql: &str, name: &str) -> Vec<usize> {
    let Ok(mut parser) = Parser::new(sql) else { return Vec::new() };
    if parser.whole().is_err() {
        return Vec::new();
    }
    places(&parser.column_names, name)
}

fn places(names: &[TableName], name: &str) -> Vec<usize> {
    names.iter().filter(|n| same(&n.name, name)).map(|n| n.at).collect()
}

/// The texts of the columns and constraints in a `CREATE TABLE`: where each starts and ends.
pub(super) fn parts(sql: &str) -> Vec<(usize, usize)> {
    let (mut at, mut depth, mut start) = (0, 0, 0);
    let mut out = Vec::new();
    while let Ok(token) = next(sql, at) {
        if token.kind == Kind::End {
            break;
        }
        match &sql[token.start..token.end] {
            "(" => {
                depth += 1;
                if depth == 1 {
                    start = token.end;
                }
            }
            ")" => {
                depth -= 1;
                if depth == 0 {
                    out.push((start, token.start));
                    break;
                }
            }
            "," if depth == 1 => {
                out.push((start, token.start));
                start = token.end;
            }
            _ => {}
        }
        at = token.end;
    }
    out
}
