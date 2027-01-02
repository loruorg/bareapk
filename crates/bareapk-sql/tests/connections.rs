//! Several connections to one file, in one thread and in several.

use std::path::PathBuf;
use std::time::Duration;

use bareapk_sql::{Connection, Value, code};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("bareapk-sql-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn open(&self) -> Connection {
        let mut connection = Connection::open(self.0.join("a.db").to_str().unwrap()).unwrap();
        connection.set_busy_timeout(Duration::from_secs(20));
        connection.execute("PRAGMA synchronous = OFF").unwrap();
        connection
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn number(connection: &mut Connection, sql: &str) -> i64 {
    connection.query(sql, &[]).unwrap()[0][0].to_int()
}

#[test]
fn a_reader_sees_changes_after_their_commit() {
    for mode in ["WAL", "TRUNCATE"] {
        let folder = Folder::new(&format!("see-{mode}"));
        let (mut one, mut two) = (folder.open(), folder.open());
        one.execute(&format!("PRAGMA journal_mode = {mode}")).unwrap();
        assert_eq!(number(&mut two, "SELECT count(*) FROM sqlite_master"), 0);
        one.execute("CREATE TABLE t(a); INSERT INTO t VALUES (1)").unwrap();
        assert_eq!(number(&mut two, "SELECT count(*) FROM t"), 1);
        one.execute("BEGIN; INSERT INTO t VALUES (2)").unwrap();
        assert_eq!(number(&mut two, "SELECT count(*) FROM t"), 1, "{mode}");
        one.execute("COMMIT").unwrap();
        assert_eq!(number(&mut two, "SELECT count(*) FROM t"), 2);
        // The plan of the statement was made before the table had a second column.
        let mut all = two.prepare("SELECT * FROM t WHERE a = 1").unwrap();
        one.execute("ALTER TABLE t ADD b DEFAULT 'x'").unwrap();
        assert_eq!(two.rows(&mut all, &[]).unwrap(), [[Value::Int(1), "x".into()]]);
        two.execute("INSERT INTO t VALUES (3, 'y')").unwrap();
        assert_eq!(number(&mut one, "SELECT sum(a) FROM t"), 6);
    }
}

#[test]
fn memory_can_be_released_at_any_time() {
    let folder = Folder::new("release");
    let mut one = folder.open();
    one.execute("CREATE TABLE t(a, b); BEGIN").unwrap();
    for i in 0..2000 {
        one.execute(&format!("INSERT INTO t VALUES ({i}, 'some text that takes room {i}')")).unwrap();
        // Pages that no file has yet stay.
        if i % 500 == 0 {
            one.release_memory();
        }
    }
    one.execute("COMMIT").unwrap();
    assert_eq!(number(&mut one, "SELECT sum(a) FROM t"), 1999 * 1000);
    assert!(one.release_memory() > 50_000);
    assert_eq!(one.release_memory(), 0);
    assert_eq!(number(&mut one, "SELECT count(DISTINCT b) FROM t"), 2000);
}

#[test]
fn what_changes_nothing_takes_no_lock() {
    let folder = Folder::new("nothing");
    let (mut one, mut two) = (folder.open(), folder.open());
    one.execute("PRAGMA journal_mode = WAL; CREATE TABLE t(a); CREATE INDEX i ON t(a); BEGIN IMMEDIATE")
        .unwrap();
    two.set_busy_timeout(Duration::ZERO);
    two.execute(
        "CREATE TABLE IF NOT EXISTS t(b); CREATE INDEX IF NOT EXISTS i ON t(a); DROP TABLE IF EXISTS u;
         DROP VIEW IF EXISTS v; DROP TRIGGER IF EXISTS w",
    )
    .unwrap();
    assert_eq!(two.execute("CREATE TABLE u(a)").unwrap_err().code & 0xff, code::BUSY);
    one.execute("COMMIT").unwrap();
    two.execute("CREATE TABLE u(a)").unwrap();
}

#[test]
fn a_second_writer_waits_or_gets_an_error() {
    let folder = Folder::new("wait");
    let (mut one, mut two) = (folder.open(), folder.open());
    one.execute("CREATE TABLE t(a); BEGIN IMMEDIATE; INSERT INTO t VALUES (1)").unwrap();
    two.set_busy_timeout(Duration::from_millis(30));
    let error = two.execute("INSERT INTO t VALUES (2)").unwrap_err();
    assert_eq!((error.code, error.message.as_str()), (code::BUSY, "database is locked"));
    one.execute("COMMIT").unwrap();
    two.execute("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!(number(&mut one, "SELECT count(*) FROM t"), 2);
}

#[test]
fn the_page_size_needs_no_lock() {
    let folder = Folder::new("size");
    let mut one = folder.open();
    one.execute("PRAGMA page_size = 8192; CREATE TABLE t(a); BEGIN EXCLUSIVE; INSERT INTO t VALUES (1)")
        .unwrap();
    let mut two = Connection::open(folder.0.join("a.db").to_str().unwrap()).unwrap();
    two.set_busy_timeout(Duration::ZERO);
    assert_eq!(number(&mut two, "PRAGMA page_size"), 8192);
    one.execute("COMMIT").unwrap();
    assert_eq!(number(&mut two, "SELECT count(*) FROM t"), 1);
}

#[test]
fn many_threads_lose_nothing() {
    for mode in ["WAL", "DELETE"] {
        let folder = Folder::new(&format!("threads-{mode}"));
        let mut first = folder.open();
        first
            .execute(&format!("PRAGMA journal_mode = {mode}; CREATE TABLE t(a INTEGER PRIMARY KEY, b)"))
            .unwrap();
        std::thread::scope(|s| {
            for thread in 0..4 {
                let folder = &folder;
                s.spawn(move || {
                    let mut own = folder.open();
                    for i in 0..60 {
                        own.execute(&format!("INSERT INTO t(b) VALUES ({})", thread * 1000 + i)).unwrap();
                        let count = number(&mut own, "SELECT count(*) FROM t");
                        assert!(count > i, "{count} rows after {i} of my own");
                    }
                });
            }
        });
        assert_eq!(number(&mut first, "SELECT count(*) FROM t"), 240, "{mode}");
        assert_eq!(first.query("PRAGMA integrity_check", &[]).unwrap(), [[Value::from("ok")]]);
    }
}

#[test]
fn a_statement_ends_when_somebody_asks() {
    let mut connection = Connection::open("").unwrap();
    let interrupt = connection.interrupt();
    let other = interrupt.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        other.set();
    });
    let endless = "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c) SELECT count(*) FROM c";
    assert_eq!(connection.query(endless, &[]).unwrap_err().code, code::INTERRUPT);
    thread.join().unwrap();
    interrupt.clear();
    assert_eq!(number(&mut connection, "SELECT 7"), 7);
}

#[test]
fn an_owner_that_is_gone_leaves_nothing_half_done() {
    for mode in ["WAL", "TRUNCATE"] {
        let folder = Folder::new(&format!("gone-{mode}"));
        let (mut gone, mut other) = (folder.open(), folder.open());
        gone.execute(&format!("PRAGMA journal_mode = {mode}; CREATE TABLE t(a); INSERT INTO t VALUES (1)"))
            .unwrap();
        gone.execute("BEGIN IMMEDIATE; UPDATE t SET a = 2; INSERT INTO t VALUES (3)").unwrap();
        gone.abandon();
        // The lock is free at once.
        other.set_busy_timeout(Duration::ZERO);
        other.execute("INSERT INTO t VALUES (4)").unwrap();
        // This one was the next step of the change that was undone.
        let late = gone.execute("INSERT INTO t VALUES (5)").unwrap_err();
        assert_eq!(late.kind(), code::INTERRUPT);
        assert!(gone.query("SELECT a FROM t", &[]).is_err());
        drop(gone);
        assert_eq!(number(&mut other, "SELECT sum(a) FROM t"), 5, "{mode}");
    }
}
