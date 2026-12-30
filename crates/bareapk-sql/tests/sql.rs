//! Runs the files in `tests/sql`. Each block has a name, statements, and the rows that the `sqlite3` program gives for
//! them. Where Android has another answer than that program, the block has the one of Android.

use std::fmt::Write;
use std::path::Path;

use bareapk_sql::{Connection, Value};

/// Runs statements until the first error, and writes the rows as `sqlite3` does.
fn run(connection: &mut Connection, mut sql: &str, out: &mut String) -> bareapk_sql::Result<()> {
    while let (Some(mut statement), end) = connection.prepare_first(sql)? {
        connection.run(&mut statement, &[], |row| {
            let row: Vec<String> =
                row.iter()
                    .map(|v| {
                        if matches!(v, Value::Null) { String::new() } else { v.to_text().text().into_owned() }
                    })
                    .collect();
            writeln!(out, "{}", row.join("|")).unwrap();
            Ok(true)
        })?;
        sql = &sql[end..];
    }
    Ok(())
}

fn check(name: &str) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sql").join(format!("{name}.txt"));
    let text = std::fs::read_to_string(&file).unwrap().replace("\r\n", "\n");
    let folder = std::env::temp_dir().join(format!("bareapk-sql-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut wrong = String::new();
    for (i, block) in text.split("\n====\n").enumerate() {
        let (title, rest) = block.split_once('\n').unwrap();
        let (sql, expected) = rest.split_once("\n----").unwrap();
        let path = folder.join(format!("{i}.db"));
        let mut connection = Connection::open(path.to_str().unwrap()).unwrap();
        // Nothing here is about the safety of the disk.
        connection.execute("PRAGMA synchronous = OFF").unwrap();
        let mut out = String::new();
        if let Err(e) = run(&mut connection, sql, &mut out) {
            writeln!(out, "ERROR {e}").unwrap();
        }
        // Rows that are only `NULL` are empty lines, and those at the ends do not count.
        let (out, expected) = (out.trim_matches('\n'), expected.trim_matches('\n'));
        if out != expected {
            writeln!(wrong, "{title}\n  expected {expected}\n  found    {out}").unwrap();
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn queries() {
    check("queries");
}

#[test]
fn changes() {
    check("changes");
}

#[test]
fn definitions() {
    check("definitions");
}

#[test]
fn functions() {
    check("functions");
}

#[test]
fn search() {
    check("search");
}

#[test]
fn errors() {
    check("errors");
}

#[test]
fn odd_queries() {
    check("odd");
}
