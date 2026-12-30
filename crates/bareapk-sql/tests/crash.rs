//! Power failures at any moment: what was committed stays, and the file is never broken.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};

use bareapk_sql::{Connection, File, Flags, OpenMode, Value, Vfs};

/// Numbers that look random and are the same in each run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
}

enum Change {
    Write(u64, Vec<u8>),
    Len(u64),
}

#[derive(Default)]
struct Content {
    /// What is on the disk for sure.
    disk: Vec<u8>,
    /// What the system has not written yet.
    waiting: Vec<Change>,
}

fn apply(bytes: &mut Vec<u8>, change: &Change) {
    match change {
        Change::Write(at, new) => {
            let end = *at as usize + new.len();
            if bytes.len() < end {
                bytes.resize(end, 0);
            }
            bytes[*at as usize..end].copy_from_slice(new);
        }
        Change::Len(len) => bytes.resize(*len as usize, 0),
    }
}

impl Content {
    fn now(&self) -> Vec<u8> {
        let mut bytes = self.disk.clone();
        self.waiting.iter().for_each(|c| apply(&mut bytes, c));
        bytes
    }
}

#[derive(Default)]
struct Disk {
    files: HashMap<String, Arc<Mutex<Content>>>,
    /// Writes until the power goes.
    left: u64,
}

/// Files in memory whose last writes can get lost.
#[derive(Clone)]
struct Power(Arc<Mutex<Disk>>);

struct OpenFile(Arc<Mutex<Content>>, Power);

fn off() -> io::Error {
    io::Error::other("the power is off")
}

impl Power {
    fn step(&self) -> io::Result<()> {
        let mut disk = self.0.lock().unwrap();
        disk.left = disk.left.checked_sub(1).ok_or_else(off)?;
        Ok(())
    }

    /// The disk after the failure: of the writes that waited, any can be there, some only in part.
    fn fail(&self, random: &mut Random) {
        let mut disk = self.0.lock().unwrap();
        let mut names: Vec<String> = disk.files.keys().cloned().collect();
        names.sort();
        for name in names {
            let mut content = disk.files[&name].lock().unwrap();
            let waiting = std::mem::take(&mut content.waiting);
            for change in waiting {
                match (random.below(4), change) {
                    (0, _) => {}
                    (1, Change::Write(at, bytes)) => {
                        // Sectors are written as a whole.
                        for (i, sector) in bytes.chunks(512).enumerate().filter(|_| random.below(2) == 0) {
                            apply(&mut content.disk, &Change::Write(at + i as u64 * 512, sector.to_vec()));
                        }
                    }
                    (_, change) => apply(&mut content.disk, &change),
                }
            }
        }
        disk.left = u64::MAX;
    }
}

impl Vfs for Power {
    fn open(&self, path: &str, mode: OpenMode) -> io::Result<Arc<dyn File>> {
        let mut disk = self.0.lock().unwrap();
        if !disk.files.contains_key(path) {
            if mode != OpenMode::Create {
                return Err(io::ErrorKind::NotFound.into());
            }
            disk.files.insert(path.to_owned(), Arc::default());
        }
        Ok(Arc::new(OpenFile(disk.files[path].clone(), self.clone())))
    }

    fn delete(&self, path: &str) -> io::Result<()> {
        self.step()?;
        self.0.lock().unwrap().files.remove(path);
        Ok(())
    }

    fn exists(&self, path: &str) -> bool {
        self.0.lock().unwrap().files.contains_key(path)
    }

    fn full_path(&self, path: &str) -> String {
        path.to_owned()
    }
}

impl File for OpenFile {
    fn read(&self, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let bytes = self.0.lock().unwrap().now();
        let rest = bytes.get(at as usize..).unwrap_or_default();
        let len = rest.len().min(buffer.len());
        buffer[..len].copy_from_slice(&rest[..len]);
        Ok(len)
    }

    fn write(&self, at: u64, bytes: &[u8]) -> io::Result<()> {
        self.1.step()?;
        self.0.lock().unwrap().waiting.push(Change::Write(at, bytes.to_vec()));
        Ok(())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.1.step()?;
        self.0.lock().unwrap().waiting.push(Change::Len(len));
        Ok(())
    }

    fn len(&self) -> io::Result<u64> {
        Ok(self.0.lock().unwrap().now().len() as u64)
    }

    fn sync(&self) -> io::Result<()> {
        self.1.step()?;
        let mut content = self.0.lock().unwrap();
        content.disk = content.now();
        content.waiting.clear();
        Ok(())
    }
}

fn open(power: &Power) -> Connection {
    let mut connection = Connection::open_with(Arc::new(power.clone()), "a.db", Flags::default()).unwrap();
    connection.execute("PRAGMA synchronous = FULL; PRAGMA wal_autocheckpoint = 8").unwrap();
    connection
}

fn number(connection: &mut Connection, sql: &str) -> i64 {
    connection.query(sql, &[]).unwrap()[0][0].to_int()
}

/// Moves amounts between accounts until the power goes. Gives how many moves were committed.
fn work(connection: &mut Connection, random: &mut Random, mut done: i64) -> i64 {
    loop {
        let (from, to, amount) = (random.below(50), random.below(50), random.below(100));
        let text = "x".repeat(random.below(3000) as usize);
        let sql = format!(
            "BEGIN IMMEDIATE;
             UPDATE account SET amount = amount - {amount} WHERE id = {from};
             UPDATE account SET amount = amount + {amount}, note = '{text}' WHERE id = {to};
             INSERT INTO move(note) VALUES ('{text}');
             DELETE FROM move WHERE id = {done} - 20;
             UPDATE counter SET n = n + 1;
             COMMIT"
        );
        if connection.execute(&sql).is_err() {
            return done;
        }
        done += 1;
    }
}

fn run(mode: &str, vacuum: u8, seed: u64) {
    let mut random = Random(seed * 7919 + 1);
    let power = Power(Arc::new(Mutex::new(Disk { left: u64::MAX, ..Disk::default() })));
    let mut connection = open(&power);
    connection
        .execute(&format!(
            "PRAGMA auto_vacuum = {vacuum}; PRAGMA journal_mode = {mode};
             CREATE TABLE account(id INTEGER PRIMARY KEY, amount INT, note TEXT);
             CREATE INDEX by_note ON account(note);
             CREATE TABLE move(id INTEGER PRIMARY KEY, note TEXT);
             CREATE TABLE counter(n INT);
             INSERT INTO counter VALUES (0);
             WITH RECURSIVE c(n) AS (SELECT 0 UNION ALL SELECT n + 1 FROM c WHERE n < 49)
             INSERT INTO account SELECT n, 1000, '' FROM c"
        ))
        .unwrap();
    let mut done = 0;
    for round in 0..12 {
        power.0.lock().unwrap().left = random.below(120);
        done = work(&mut connection, &mut random, done);
        drop(connection);
        power.fail(&mut random);
        connection = open(&power);
        let context = format!("{mode}, seed {seed}, round {round}");
        assert_eq!(
            connection.query("PRAGMA integrity_check", &[]).unwrap(),
            [[Value::from("ok")]],
            "{context}"
        );
        assert_eq!(number(&mut connection, "SELECT sum(amount) FROM account"), 50_000, "{context}");
        let found = number(&mut connection, "SELECT n FROM counter");
        // The last commit can be there although its answer was an error.
        assert!(found == done || found == done + 1, "{context}: {found} of {done}");
        done = found;
    }
}

#[test]
fn delete_journal_survives() {
    (1..40).for_each(|seed| run("DELETE", (seed % 3) as u8, seed));
}

#[test]
fn truncate_journal_survives() {
    (40..80).for_each(|seed| run("TRUNCATE", (seed % 3) as u8, seed));
}

#[test]
fn persistent_journal_survives() {
    (80..120).for_each(|seed| run("PERSIST", (seed % 3) as u8, seed));
}

#[test]
fn log_survives() {
    (120..160).for_each(|seed| run("WAL", (seed % 3) as u8, seed));
}
