use std::collections::BTreeMap;
use std::sync::Arc;

use super::check::Check;
use super::cursor::Cursor;
use super::journal::JournalMode;
use super::pager::{Pager, header};
use super::record::{Encoding, KeyOrder, KeyPart, encode};
use super::{btree, u32_at};
use crate::value::{Collation, Value};
use crate::vfs::{HostFiles, OpenMode, Vfs};

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
}

fn record(values: &[Value]) -> Vec<u8> {
    let mut out = Vec::new();
    encode(values.iter(), Encoding::Utf8, &mut out);
    out
}

fn folder(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("bareapk-sql-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn open(files: &Arc<dyn Vfs>, path: &str) -> Pager {
    Pager::open(files.clone(), path, OpenMode::Create, Arc::default()).unwrap()
}

fn check(pager: &mut Pager, roots: &[u32]) {
    let mut check = Check::new(pager, 20);
    check.free_list().unwrap();
    check.tree(1).unwrap();
    roots.iter().for_each(|r| check.tree(*r).unwrap());
    check.unused().unwrap();
    assert_eq!(check.problems, Vec::<String>::new());
}

type Model = BTreeMap<i64, Vec<u8>>;

fn compare(pager: &mut Pager, table: u32, index: u32, model: &Model) {
    let mut cursor = Cursor::new(table);
    let mut valid = cursor.first(pager).unwrap();
    for (rowid, data) in model {
        assert!(valid);
        assert_eq!((cursor.rowid(), cursor.payload(pager, 9).unwrap()), (*rowid, &data[..]));
        valid = cursor.next(pager).unwrap();
    }
    assert!(!valid);
    let mut valid = cursor.last(pager).unwrap();
    for rowid in model.keys().rev() {
        assert!(valid && cursor.rowid() == *rowid);
        valid = cursor.previous(pager).unwrap();
    }
    assert!(!valid);
    let mut cursor = Cursor::new(index);
    let (mut entries, mut valid) = (0, cursor.first(pager).unwrap());
    while valid {
        entries += 1;
        valid = cursor.next(pager).unwrap();
    }
    assert_eq!(entries, model.len());
    let mut back = 0;
    let mut valid = cursor.last(pager).unwrap();
    while valid {
        back += 1;
        valid = cursor.previous(pager).unwrap();
    }
    assert_eq!(back, model.len());
}

fn exercise(path: &str, mode: JournalMode, page_size: usize, seed: u64) {
    let files: Arc<dyn Vfs> = Arc::new(HostFiles);
    let mut pager = open(&files, path);
    pager.sync = 0;
    pager.auto_checkpoint = 50;
    pager.set_empty_page_size(page_size);
    pager.set_journal_mode(mode).unwrap();
    pager.begin_write().unwrap();
    let (table, index) =
        (btree::create(&mut pager, true).unwrap(), btree::create(&mut pager, false).unwrap());
    let order = KeyOrder {
        parts: vec![KeyPart { collation: Collation::NoCase, descending: true }, KeyPart::default()],
        encoding: Encoding::Utf8,
    };
    for (i, (kind, name, root, sql)) in [
        ("table", "t", table, "CREATE TABLE t(a)"),
        ("index", "i", index, "CREATE INDEX i ON t(a COLLATE nocase DESC)"),
    ]
    .into_iter()
    .enumerate()
    {
        let row = [kind.into(), name.into(), "t".into(), Value::Int(root.into()), sql.into()];
        btree::insert_row(&mut pager, 1, i as i64 + 1, &record(&row)).unwrap();
    }
    pager.commit().unwrap();
    let mut random = Random(seed);
    let mut model = Model::new();
    let mut keys: BTreeMap<i64, Value> = BTreeMap::new();
    for round in 0..60 {
        pager.begin_write().unwrap();
        let saved = (model.clone(), keys.clone());
        let savepoint = pager.savepoint();
        let grows = random.below(3) > 0;
        for _ in 0..random.below(150) {
            let rowid =
                if random.below(4) == 0 { model.len() as i64 + 1000 } else { random.below(2000) as i64 };
            if let Some(key) = keys.remove(&rowid) {
                assert!(btree::delete_key(&mut pager, index, &[key, Value::Int(rowid)], &order).unwrap());
            }
            if grows || random.below(4) == 0 {
                let len = match random.below(20) {
                    0 => random.below(20000),
                    1..=4 => random.below(1500),
                    _ => random.below(60),
                } as usize;
                let text: String = (0..len).map(|_| char::from(b'A' + random.below(52) as u8)).collect();
                let key = Value::from(text);
                let data = record(std::slice::from_ref(&key));
                btree::insert_row(&mut pager, table, rowid, &data).unwrap();
                let entry = [key.clone(), Value::Int(rowid)];
                btree::insert_key(&mut pager, index, &record(&entry), &entry, &order).unwrap();
                model.insert(rowid, data);
                keys.insert(rowid, key);
            } else {
                assert_eq!(
                    btree::delete_row(&mut pager, table, rowid).unwrap(),
                    model.remove(&rowid).is_some()
                );
            }
        }
        match random.below(6) {
            0 => {
                pager.rollback();
                (model, keys) = saved;
            }
            1 => {
                pager.rollback_to(savepoint);
                pager.commit().unwrap();
                (model, keys) = saved;
            }
            _ => pager.commit().unwrap(),
        }
        if round % 10 == 9 && !path.is_empty() {
            drop(pager);
            pager = open(&files, path);
            pager.sync = 0;
            pager.auto_checkpoint = 50;
        }
        pager.begin_read().unwrap();
        check(&mut pager, &[table, index]);
        compare(&mut pager, table, index, &model);
        for (rowid, key) in keys.iter().take(20) {
            let mut cursor = Cursor::new(index);
            assert!(cursor.seek_key(&mut pager, &[key.clone(), Value::Int(*rowid)], &order, false).unwrap());
            let entry = record(&[key.clone(), Value::Int(*rowid)]);
            assert_eq!(cursor.payload(&mut pager, 9).unwrap(), entry);
            assert!(Cursor::new(table).seek_row(&mut pager, *rowid).unwrap());
        }
        pager.end();
    }
    pager.begin_write().unwrap();
    btree::clear(&mut pager, table).unwrap();
    super::vacuum::drop_root(&mut pager, index).unwrap();
    check(&mut pager, &[table]);
    let head = pager.page(1).unwrap();
    assert!(u32_at(&head, header::FREE_COUNT) > 0);
    pager.rollback();
}

#[test]
fn trees_hold_what_goes_in() {
    exercise("", JournalMode::Memory, 512, 7);
    exercise("", JournalMode::Memory, 4096, 8);
    exercise("", JournalMode::Memory, 65536, 9);
}

/// Entries often come in their order, at the end of a tree or in the middle of it. Then most pages get full, and few cells move.
#[test]
fn entries_in_order_fill_pages() {
    const COUNT: i64 = 6000;
    let files: Arc<dyn Vfs> = Arc::new(HostFiles);
    let mut pager = open(&files, "");
    pager.set_empty_page_size(1024);
    pager.begin_write().unwrap();
    let (table, index) =
        (btree::create(&mut pager, true).unwrap(), btree::create(&mut pager, false).unwrap());
    let order = KeyOrder::default();
    let mut model = Model::new();
    let mut bytes = 0;
    for (from, name) in [(0, "a"), (2 * COUNT, "z"), (COUNT, "m")] {
        for rowid in from..from + COUNT {
            let entry = [Value::from(name), Value::Int(rowid)];
            let data = record(&entry);
            bytes += 2 * data.len() + 8;
            btree::insert_row(&mut pager, table, rowid, &data).unwrap();
            btree::insert_key(&mut pager, index, &data, &entry, &order).unwrap();
            model.insert(rowid, data);
        }
        compare(&mut pager, table, index, &model);
    }
    check(&mut pager, &[table, index]);
    let pages = pager.count() as usize;
    assert!(pages * 1024 < bytes * 5 / 4, "{pages} pages for {bytes} bytes");
    pager.rollback();
}

#[test]
fn files_hold_what_goes_in() {
    let folder = folder("trees");
    for (i, (name, mode)) in JournalMode::ALL.iter().map(|(m, n)| (n, *m)).enumerate() {
        let path = folder.join(format!("{name}.db"));
        exercise(path.to_str().unwrap(), mode, if i % 2 == 0 { 1024 } else { 4096 }, i as u64 + 1);
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn readers_keep_what_they_saw() {
    let folder = folder("readers");
    let path = folder.join("a.db");
    let path = path.to_str().unwrap();
    let files: Arc<dyn Vfs> = Arc::new(HostFiles);
    let mut one = open(&files, path);
    assert_eq!(one.set_journal_mode(JournalMode::Wal).unwrap(), JournalMode::Wal);
    let mut two = open(&files, path);
    one.begin_write().unwrap();
    btree::insert_row(&mut one, 1, 1, &record(&["a".into()])).unwrap();
    one.commit().unwrap();
    let count = |p: &mut Pager| super::cursor::count(p, 1).unwrap();
    two.begin_read().unwrap();
    assert_eq!(count(&mut two), 1);
    one.begin_write().unwrap();
    btree::insert_row(&mut one, 1, 2, &record(&["b".into()])).unwrap();
    one.commit().unwrap();
    assert_eq!(count(&mut two), 1);
    assert!(one.checkpoint(true, true).unwrap().0);
    assert_eq!(two.begin_write().unwrap_err().code, crate::code::BUSY_SNAPSHOT);
    two.end();
    two.begin_read().unwrap();
    assert_eq!(count(&mut two), 2);
    two.end();
    assert_eq!(one.checkpoint(true, true).unwrap(), (false, 0, 0));
    assert_eq!(one.set_journal_mode(JournalMode::Truncate).unwrap(), JournalMode::Truncate);
    two.begin_read().unwrap();
    assert_eq!(count(&mut two), 2);
    one.begin_write().unwrap();
    btree::insert_row(&mut one, 1, 3, &record(&["c".into()])).unwrap();
    assert_eq!(one.commit().unwrap_err().code, crate::code::BUSY);
    two.end();
    one.commit().unwrap();
    two.begin_read().unwrap();
    assert_eq!(count(&mut two), 3);
    std::fs::remove_dir_all(folder).unwrap();
}
