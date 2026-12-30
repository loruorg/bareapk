//! Changes names in the texts of definitions.

use crate::parse::token::{Kind, next, quote_name};
use crate::parse::{Parser, TableName};
use crate::schema::same;

/// Puts a new name at some places of a text.
pub(super) fn replace_at(sql: &str, places: &[usize], new: &str, always: bool) -> String {
    let mut places = places.to_vec();
    places.sort_unstable();
    places.dedup();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut last = 0;
    for place in places {
        let Ok(token) = next(sql, place) else { continue };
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
