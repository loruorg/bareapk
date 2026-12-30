//! Runs the statements of standard input on a database, and prints the rows as the `sqlite3` program does.
//!
//! `shell FILE` reads SQL. `shell FILE --blocks` reads blocks with a name, each for a new file in the folder `FILE`,
//! or for a new database in memory if that is empty.

use std::io::{Read, Write};

use bareapk_sql::{Connection, Error, Value};

fn text(value: &Value) -> Vec<u8> {
    match value {
        Value::Null => Vec::new(),
        Value::Blob(b) => b.bytes().to_vec(),
        other => other.to_text().bytes().to_vec(),
    }
}

/// Runs all statements until the first error.
fn run(connection: &mut Connection, mut sql: &str, out: &mut Vec<u8>) -> Result<(), Error> {
    while let (Some(mut statement), end) = connection.prepare_first(sql)? {
        connection.run(&mut statement, &[], |row| {
            let row: Vec<Vec<u8>> = row.iter().map(text).collect();
            out.extend(row.join(&b'|'));
            out.push(b'\n');
            Ok(true)
        })?;
        sql = &sql[end..];
    }
    Ok(())
}

fn open_and_run(path: &str, sql: &str, out: &mut Vec<u8>) {
    let result = Connection::open(path).and_then(|mut connection| run(&mut connection, sql, out));
    if let Err(e) = result {
        out.extend(format!("ERROR {e}\n").bytes());
    }
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_default();
    let is_blocks = std::env::args().nth(2).is_some_and(|a| a == "--blocks");
    let mut sql = String::new();
    std::io::stdin().read_to_string(&mut sql).expect("standard input is text");
    let mut out = Vec::new();
    if is_blocks {
        for (i, block) in sql.split("\n====\n").enumerate() {
            let (name, block) = block.split_once('\n').unwrap_or((block, ""));
            out.extend(format!("#### {name}\n").bytes());
            let path = if path.is_empty() { String::new() } else { format!("{path}/{i}.db") };
            open_and_run(&path, block, &mut out);
        }
    } else {
        open_and_run(&path, &sql, &mut out);
    }
    std::io::stdout().write_all(&out).expect("standard output is open");
}
