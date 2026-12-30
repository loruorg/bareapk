//! Runs the statements of standard input on a database, and prints the rows as the `sqlite3` program does.
//!
//! `shell FILE` reads SQL. `shell FILE --blocks` reads blocks with a name, each for a new file in the folder `FILE`,
//! or for a new database in memory if that is empty. `--steps` is for programs that read each value.

use std::io::{Read, Write};

use bareapk_sql::{Connection, Error, Value};

fn text(value: &Value) -> Vec<u8> {
    match value {
        Value::Null => Vec::new(),
        Value::Blob(b) => b.bytes().to_vec(),
        other => other.to_text().bytes().to_vec(),
    }
}

/// Runs statements that each end with a line `====`. Values end with a zero byte, and `NULL` is a byte 1.
fn steps(connection: &mut Connection, sql: &str, out: &mut Vec<u8>) {
    for (i, step) in sql.split("\n====\n").enumerate() {
        out.extend(format!("#### {i}\n").bytes());
        let result = connection.prepare(step).and_then(|mut statement| {
            connection.run(&mut statement, &[], |row| {
                for value in row {
                    if matches!(value, Value::Null) {
                        out.push(1)
                    } else {
                        out.extend(text(value))
                    }
                    out.push(0);
                }
                Ok(true)
            })
        });
        if let Err(e) = result {
            out.extend(format!("ERROR {e}").bytes());
        }
        out.push(b'\n');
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
    if std::env::args().nth(2).is_some_and(|a| a == "--steps") {
        match Connection::open(&path) {
            Ok(mut connection) => steps(&mut connection, &sql, &mut out),
            Err(e) => out.extend(format!("ERROR {e}\n").bytes()),
        }
    } else if is_blocks {
        for (i, block) in sql.split("\n====\n").enumerate() {
            let (name, block) = block.split_once('\n').unwrap_or((block, ""));
            out.extend(format!("#### {name}\n").bytes());
            let path = if path.is_empty() { String::new() } else { format!("{path}/{i}.db") };
            open_and_run(&path, block, &mut out);
            std::io::stdout().write_all(&out).expect("standard output is open");
            out.clear();
        }
    } else {
        open_and_run(&path, &sql, &mut out);
    }
    std::io::stdout().write_all(&out).expect("standard output is open");
}
