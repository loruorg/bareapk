//! The pages of one database for one connection: its cache, its transaction and its savepoints.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use super::journal::{self, JournalMode};
use super::shared::{Inner, Patience, Shared};
use super::wal::Wal;
use super::{put_u16, put_u32, u16_at, u32_at};
use crate::error::{Error, Result, code};
use crate::vfs::{File, OpenMode, Vfs};

pub(crate) type Page = Arc<[u8]>;

/// Spreads page numbers. They need no protection against chosen keys.
#[derive(Default)]
pub(crate) struct PageHasher(u64);

impl Hasher for PageHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|b| self.write_u32(self.0 as u32 ^ u32::from(*b)));
    }

    fn write_u32(&mut self, n: u32) {
        self.0 = u64::from(n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

pub(crate) type PageMap<T> = HashMap<u32, T, BuildHasherDefault<PageHasher>>;

/// Places in the header of the file, which is in page 1.
pub(crate) mod header {
    pub const PAGE_SIZE: usize = 16;
    pub const WRITE_VERSION: usize = 18;
    pub const RESERVED: usize = 20;
    pub const CHANGES: usize = 24;
    pub const PAGE_COUNT: usize = 28;
    pub const FREE_LIST: usize = 32;
    pub const FREE_COUNT: usize = 36;
    pub const SCHEMA_COOKIE: usize = 40;
    pub const SCHEMA_FORMAT: usize = 44;
    pub const CACHE_SIZE: usize = 48;
    pub const LARGEST_ROOT: usize = 52;
    pub const ENCODING: usize = 56;
    pub const USER_VERSION: usize = 60;
    pub const INCREMENTAL: usize = 64;
    pub const APPLICATION: usize = 68;
    pub const VALID_FOR: usize = 92;
    pub const LIBRARY: usize = 96;
}

/// The version of SQLite whose features this crate has.
pub(crate) const LIBRARY_VERSION: u32 = 3_039_002;
const TITLE: &[u8; 16] = b"SQLite format 3\0";
/// The most pages that a file gets, unless `PRAGMA max_page_count` says another number, and the highest such number.
const MOST_PAGES: u32 = 0x3fff_ffff;
const LIMIT_OF_PAGES: u32 = u32::MAX - 1;
/// The size of a new file with the index of a log.
const INDEX_FILE: usize = 32 << 10;
/// SQLite keeps this place for locks, so its page has no content.
const LOCK_BYTE: u64 = 0x4000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Access {
    None,
    Read,
    Write,
}

#[derive(Default)]
struct Savepoint {
    /// Pages as they were. None is a page that did not exist.
    pages: PageMap<Option<Page>>,
    count: u32,
    notes: PageMap<Note>,
}

/// What a changed page is, for the map of an auto-vacuum database.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Note {
    /// Its entry in the map: what it is and which page points to it.
    pub own: Option<(u8, u32)>,
    /// It points to other pages.
    pub is_node: bool,
    /// Older notes do not count.
    pub is_new: bool,
}

pub(crate) struct Pager {
    vfs: Arc<dyn Vfs>,
    /// Empty for a database in memory.
    path: String,
    file: Option<Arc<dyn File>>,
    shared: Arc<Shared>,
    id: u64,
    pub read_only: bool,
    pub page_size: usize,
    /// Bytes of a page that hold content.
    pub usable: usize,
    /// Changed pages, and all pages of a database in memory.
    changed: PageMap<Page>,
    /// Pages as they are in the file. Those in `old` go when `young` is full.
    young: PageMap<Page>,
    old: PageMap<Page>,
    cache_size: usize,
    /// `PRAGMA cache_size`: pages, or KiB if it is negative.
    pub cache_setting: i64,
    /// The page size that `VACUUM` gives the file.
    pub new_page_size: Option<usize>,
    count: u32,
    /// `PRAGMA max_page_count`.
    max_pages: u32,
    savepoints: Vec<Savepoint>,
    access: Access,
    /// The last frame of the log that this transaction sees.
    wal_last: Option<u32>,
    seen: u64,
    stamp: [u8; 16],
    pub mode: JournalMode,
    pub sync: u8,
    pub auto_checkpoint: u32,
    pub busy: Duration,
    pub interrupted: Arc<AtomicBool>,
    /// Counts the changes of others.
    pub data_version: i64,
    /// Another number after each change of a page, so that cursors know if theirs are old.
    pub edition: u64,
    /// 0 is off, 1 is at each commit, 2 is on request.
    pub auto_vacuum: u8,
    /// Settings for a file that is still empty.
    pub new_auto_vacuum: u8,
    /// What `VACUUM` changes the file to.
    pub next_auto_vacuum: Option<u8>,
    pub new_encoding: u32,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn page_size_in(head: &[u8]) -> usize {
    match u16_at(head, header::PAGE_SIZE) {
        1 => 65536,
        size => size,
    }
}

impl Pager {
    /// Opens a file, or a database in memory if the path is empty.
    pub fn open(
        vfs: Arc<dyn Vfs>,
        path: &str,
        mode: OpenMode,
        interrupted: Arc<AtomicBool>,
    ) -> Result<Pager> {
        let mut read_only = mode == OpenMode::Read;
        let (full, file) = if path.is_empty() {
            (String::new(), None)
        } else {
            let cannot = |_| Error::new(code::CANTOPEN, "unable to open database file");
            let full = vfs.full_path(path);
            let file = match vfs.open(&full, mode) {
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && !read_only => {
                    read_only = true;
                    vfs.open(&full, OpenMode::Read).map_err(cannot)?
                }
                other => other.map_err(cannot)?,
            };
            (full, Some(file))
        };
        let shared = match &file {
            Some(file) => Shared::of(&vfs, &full, file.identity()),
            None => Arc::default(),
        };
        shared.lock().connections += 1;
        Ok(Pager {
            mode: if file.is_some() { JournalMode::Delete } else { JournalMode::Memory },
            vfs,
            path: full,
            file,
            shared,
            id: next_id(),
            read_only,
            page_size: 4096,
            usable: 4096,
            changed: PageMap::default(),
            young: PageMap::default(),
            old: PageMap::default(),
            cache_size: 500,
            cache_setting: -2000,
            new_page_size: None,
            count: 0,
            max_pages: MOST_PAGES,
            savepoints: Vec::new(),
            access: Access::None,
            wal_last: None,
            seen: u64::MAX,
            stamp: [0; 16],
            sync: 2,
            auto_checkpoint: 1000,
            busy: Duration::ZERO,
            interrupted,
            data_version: 1,
            edition: 0,
            auto_vacuum: 0,
            new_auto_vacuum: 0,
            next_auto_vacuum: None,
            new_encoding: 1,
        })
    }

    pub fn set_cache_size(&mut self, setting: i64) {
        self.cache_setting = setting;
        let pages =
            if setting < 0 { setting.unsigned_abs() * 1024 / self.page_size as u64 } else { setting as u64 };
        self.cache_size = usize::try_from(pages).unwrap_or(usize::MAX).max(32);
    }

    pub fn is_memory(&self) -> bool {
        self.file.is_none()
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn access(&self) -> Access {
        self.access
    }

    pub fn count(&self) -> u32 {
        self.count
    }

    pub fn is_wal(&self) -> bool {
        self.wal_last.is_some() || self.file.is_some() && self.shared.lock().wal.is_some()
    }

    fn side_file(&self, end: &str) -> String {
        format!("{}{end}", self.path)
    }

    /// Makes the file in which other programs share the index of the log. The index of this one is in memory, and zeros say
    /// that the next program has to make it from the log.
    fn make_index_file(&self) {
        if !self.read_only
            && let Ok(file) = self.vfs.open(&self.side_file("-shm"), OpenMode::Create)
        {
            // Nothing depends on it here, so a full disk is no reason to stop.
            let _ = file.write(0, &[0; INDEX_FILE]);
        }
    }

    /// The most pages that the file may have.
    pub fn max_pages(&self) -> u32 {
        self.max_pages.max(self.count)
    }

    /// Sets the most pages, but never less than there are.
    pub fn set_max_pages(&mut self, count: i64) {
        self.max_pages = u32::try_from(count).unwrap_or(LIMIT_OF_PAGES).clamp(1, LIMIT_OF_PAGES);
    }

    fn wait<R>(&mut self, mut ready: impl FnMut(&mut Pager, &mut Inner) -> Result<Option<R>>) -> Result<R> {
        let (shared, interrupted) = (self.shared.clone(), self.interrupted.clone());
        let patience = Patience { time: self.busy, interrupted: &interrupted };
        shared.wait_for(patience, |inner| ready(self, inner))
    }

    /// Starts to read. What this connection sees does not change until [`Pager::end`].
    pub fn begin_read(&mut self) -> Result<()> {
        if self.access != Access::None {
            return Ok(());
        }
        let Some(file) = self.file.clone() else {
            self.access = Access::Read;
            return Ok(());
        };
        self.wait(|own, inner| {
            if inner.pending {
                return Ok(None);
            }
            own.attach(inner, &*file).map(Some)
        })?;
        self.access = Access::Read;
        if let Err(e) = self.read_header() {
            self.end();
            return Err(e);
        }
        Ok(())
    }

    /// Finds the state of the file and takes part in it as a reader.
    fn attach(&mut self, inner: &mut Inner, file: &dyn File) -> Result<()> {
        if !inner.ready {
            journal::recover(&*self.vfs, &self.side_file("-journal"), file)?;
            inner.ready = true;
        }
        if inner.wal.is_none() {
            let mut head = [0; 100];
            let len = file.read(0, &mut head)?;
            if len >= 16 && head[..16] != *TITLE || len > 0 && len < 100 {
                return Err(Error::new(code::NOTADB, "file is not a database"));
            }
            if len > 0 {
                self.set_page_size(&head)?;
                if head[header::WRITE_VERSION + 1] == 2 {
                    let mode = if self.read_only { OpenMode::Read } else { OpenMode::Create };
                    let path = self.side_file("-wal");
                    let wal = match self.vfs.open(&path, mode) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                        other => Some(other?),
                    };
                    if let Some(wal) = wal {
                        inner.wal = Some(Wal::open(wal, self.page_size)?);
                        inner.version += 1;
                        self.make_index_file();
                    }
                }
            }
            if head[24..40] != self.stamp {
                self.stamp.copy_from_slice(&head[24..40]);
                self.seen = u64::MAX;
            }
        }
        if let Some(wal) = &mut inner.wal {
            let last = if wal.copied == wal.last { 0 } else { wal.last };
            wal.readers.insert(self.id, last);
            self.wal_last = Some(last);
            self.mode = JournalMode::Wal;
        } else {
            self.wal_last = None;
            if self.mode == JournalMode::Wal {
                self.mode = JournalMode::Delete;
            }
            inner.readers.push(self.id);
        }
        if self.seen != inner.version {
            self.seen = inner.version;
            self.forget();
        }
        Ok(())
    }

    /// Drops the pages that can be read from the file again. Gives their bytes.
    pub fn release_memory(&mut self) -> usize {
        let pages = self.young.len() + self.old.len();
        self.young = PageMap::default();
        self.old = PageMap::default();
        pages * self.page_size
    }

    /// Drops the clean pages, because the file has other content now.
    fn forget(&mut self) {
        self.young.clear();
        self.old.clear();
        self.data_version += 1;
    }

    /// The size of the pages, without a lock: it never changes while others use the file.
    pub fn known_page_size(&self) -> Result<usize> {
        let mut head = [0; 100];
        match &self.file {
            Some(file) if self.access == Access::None && file.read(0, &mut head)? == head.len() => {
                if head[..16] != *TITLE {
                    return Err(Error::new(code::NOTADB, "file is not a database"));
                }
                Ok(page_size_in(&head))
            }
            _ => Ok(self.page_size),
        }
    }

    fn set_page_size(&mut self, head: &[u8]) -> Result<()> {
        let size = page_size_in(head);
        let reserved = usize::from(head[header::RESERVED]);
        if !size.is_power_of_two() || size < 512 || size - reserved < 480 {
            return Err(Error::new(code::NOTADB, "file is not a database"));
        }
        if head[header::WRITE_VERSION + 1] > 2 {
            return Err(Error::new(code::NOTADB, "file is not a database"));
        }
        if head[header::WRITE_VERSION] > 2 {
            self.read_only = true;
        }
        if size != self.page_size {
            self.young.clear();
            self.old.clear();
        }
        (self.page_size, self.usable) = (size, size - reserved);
        Ok(())
    }

    fn read_header(&mut self) -> Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let len = file.len()?;
        if len == 0 && self.wal_last.unwrap_or(0) == 0 {
            self.count = 0;
            self.auto_vacuum = self.new_auto_vacuum;
            return Ok(());
        }
        self.count = u32::MAX;
        let head = self.page(1)?;
        let (count, changes, valid) = (
            u32_at(&head, header::PAGE_COUNT),
            u32_at(&head, header::CHANGES),
            u32_at(&head, header::VALID_FOR),
        );
        self.count = if count > 0 && (changes == valid || self.wal_last.is_some()) {
            count
        } else {
            u32::try_from(len / self.page_size as u64).unwrap_or(u32::MAX)
        };
        self.auto_vacuum = match (u32_at(&head, header::LARGEST_ROOT), u32_at(&head, header::INCREMENTAL)) {
            (0, _) => 0,
            (_, 0) => 1,
            _ => 2,
        };
        Ok(())
    }

    /// Starts to change. Others can read, and only this connection writes.
    pub fn begin_write(&mut self) -> Result<()> {
        if self.access == Access::Write {
            // A file that was empty is empty again after its first change was undone.
            return if self.count == 0 { self.write_first_page() } else { Ok(()) };
        }
        if self.read_only {
            return Err(Error::new(code::READONLY, "attempt to write a readonly database"));
        }
        let was_reading = self.access == Access::Read;
        match self.file.clone() {
            Some(file) => self.wait(|own, inner| {
                if !was_reading {
                    // While it waits, this connection is no reader, or the writer would wait for it.
                    if inner.pending || inner.writer.is_some() {
                        return Ok(None);
                    }
                    own.attach(inner, &*file)?;
                } else if inner.version != own.seen {
                    // What this transaction has read is out of date, and waiting does not help.
                    return Err(Error::new(code::BUSY_SNAPSHOT, "database is locked"));
                } else if inner.writer.is_some() {
                    // In rollback mode the other one waits for this reader, so only one of them can wait.
                    return if inner.wal.is_some() {
                        Ok(None)
                    } else {
                        Err(Error::new(code::BUSY, "database is locked"))
                    };
                }
                inner.writer = Some(own.id);
                Ok(Some(()))
            })?,
            None => self.begin_read()?,
        }
        if !was_reading {
            self.access = Access::Read;
            if let Err(e) = self.read_header() {
                self.end();
                return Err(e);
            }
        }
        self.access = Access::Write;
        self.savepoints.push(Savepoint { count: self.count, ..Savepoint::default() });
        if self.count == 0 {
            self.write_first_page()?;
        }
        Ok(())
    }

    fn write_first_page(&mut self) -> Result<()> {
        self.extend(1)?;
        let (page_size, usable) = (self.page_size, self.usable);
        let (auto_vacuum, encoding) = (self.new_auto_vacuum, self.new_encoding);
        self.auto_vacuum = auto_vacuum;
        let page = self.page_mut(1)?;
        page[..16].copy_from_slice(TITLE);
        put_u16(page, header::PAGE_SIZE, if page_size == 65536 { 1 } else { page_size });
        page[header::WRITE_VERSION] = 1;
        page[header::WRITE_VERSION + 1] = 1;
        page[header::RESERVED] = (page_size - usable) as u8;
        page[21..24].copy_from_slice(&[64, 32, 32]);
        put_u32(page, header::SCHEMA_FORMAT, 4);
        put_u32(page, header::LARGEST_ROOT, u32::from(auto_vacuum > 0));
        put_u32(page, header::INCREMENTAL, u32::from(auto_vacuum == 2));
        put_u32(page, header::ENCODING, encoding);
        super::node::clear(&mut page[..usable], 100, super::node::Kind::TableLeaf);
        Ok(())
    }

    /// The content of a page.
    #[inline]
    pub fn page(&mut self, number: u32) -> Result<Page> {
        if let Some(page) = self.changed.get(&number) {
            return Ok(page.clone());
        }
        if let Some(page) = self.young.get(&number) {
            return Ok(page.clone());
        }
        self.load(number)
    }

    #[cold]
    fn load(&mut self, number: u32) -> Result<Page> {
        if number == 1 && self.count == 0 {
            // A file without content reads as a schema without rows.
            let mut page: Page = std::iter::repeat_n(0, self.page_size).collect();
            super::node::clear(
                &mut Arc::make_mut(&mut page)[..self.usable],
                100,
                super::node::Kind::TableLeaf,
            );
            return Ok(page);
        }
        let page = match self.old.remove(&number) {
            Some(page) => page,
            None => {
                let Some(file) = self.file.clone().filter(|_| number > 0 && number <= self.count) else {
                    return Err(Error::corrupt());
                };
                let frame = match self.wal_last {
                    Some(last) if last > 0 => {
                        let inner = self.shared.lock();
                        inner.wal.as_ref().and_then(|w| Some(w.page_of(w.find(number, last)?)))
                    }
                    _ => None,
                };
                let mut page: Page = std::iter::repeat_n(0, self.page_size).collect();
                let bytes = Arc::make_mut(&mut page);
                let read = match frame {
                    Some((wal, at)) => wal.read(at, bytes)?,
                    None => file.read(u64::from(number - 1) * self.page_size as u64, bytes)?,
                };
                // A page behind the end of the file is empty. It was added by a change that did not write it.
                if read == 0 && number == 1 {
                    return Err(Error::corrupt());
                }
                page
            }
        };
        self.remember(number, page.clone());
        Ok(page)
    }

    fn remember(&mut self, number: u32, page: Page) {
        if self.young.len() >= (self.cache_size / 2).max(16) {
            self.old = std::mem::take(&mut self.young);
        }
        self.young.insert(number, page);
    }

    /// The content of a page, to change it. The savepoint keeps the page as it was.
    pub fn page_mut(&mut self, number: u32) -> Result<&mut [u8]> {
        if self.access != Access::Write {
            return Err(Error::new(code::READONLY, "attempt to write a readonly database"));
        }
        self.edition += 1;
        let Some(savepoint) = self.savepoints.last() else { return Err(Error::corrupt()) };
        if !savepoint.pages.contains_key(&number) {
            let page = self.page(number)?;
            if !self.changed.contains_key(&number) {
                self.young.remove(&number);
                self.changed.insert(number, page.clone());
            }
            if let Some(savepoint) = self.savepoints.last_mut() {
                savepoint.pages.insert(number, Some(page));
            }
        }
        self.changed.get_mut(&number).map(Arc::make_mut).ok_or_else(Error::corrupt)
    }

    /// Adds an empty page at the end.
    pub fn extend(&mut self, number: u32) -> Result<()> {
        if number > self.max_pages {
            return Err(Error::new(code::FULL, "database or disk is full"));
        }
        self.count = number;
        if let Some(savepoint) = self.savepoints.last_mut() {
            savepoint.pages.entry(number).or_insert(None);
        }
        self.changed.insert(number, std::iter::repeat_n(0, self.page_size).collect());
        Ok(())
    }

    /// Cuts the last pages off.
    pub fn cut(&mut self, count: u32) -> Result<()> {
        for number in count + 1..=self.count {
            let page = self.page(number)?;
            self.changed.remove(&number);
            self.young.remove(&number);
            if let Some(savepoint) = self.savepoints.last_mut() {
                savepoint.pages.entry(number).or_insert(Some(page));
            }
        }
        self.count = count;
        Ok(())
    }

    /// Remembers what a changed page is.
    pub fn note(&mut self, number: u32, note: Note) {
        if self.auto_vacuum > 0
            && let Some(savepoint) = self.savepoints.last_mut()
        {
            add_note(&mut savepoint.notes, number, note);
        }
    }

    /// What the changed pages are.
    pub fn all_notes(&self) -> PageMap<Note> {
        let mut out = PageMap::default();
        for savepoint in &self.savepoints {
            savepoint.notes.iter().for_each(|(number, note)| add_note(&mut out, *number, *note));
        }
        out
    }

    /// Forgets notes about pages that the file does not have any more.
    pub fn forget_notes_after(&mut self, last: u32) {
        self.savepoints.iter_mut().for_each(|s| s.notes.retain(|number, _| *number <= last));
    }

    /// The page that must stay unused because of its place in the file.
    pub fn lock_page(&self) -> u32 {
        (LOCK_BYTE / self.page_size as u64) as u32 + 1
    }

    /// Starts a part of the transaction that can be undone alone. Gives its number.
    pub fn savepoint(&mut self) -> usize {
        self.savepoints.push(Savepoint { count: self.count, ..Savepoint::default() });
        self.savepoints.len() - 1
    }

    /// Undoes everything since a savepoint, which stays.
    pub fn rollback_to(&mut self, savepoint: usize) {
        self.edition += 1;
        while self.savepoints.len() > savepoint {
            let Some(last) = self.savepoints.pop() else { break };
            for (number, page) in last.pages {
                match page {
                    Some(page) => self.changed.insert(number, page),
                    None => self.changed.remove(&number),
                };
            }
            self.count = last.count;
        }
        self.savepoints.push(Savepoint { count: self.count, ..Savepoint::default() });
    }

    /// Makes the changes since a savepoint a part of what is around it.
    pub fn release(&mut self, savepoint: usize) {
        while self.savepoints.len() > savepoint.max(1) {
            let Some(last) = self.savepoints.pop() else { break };
            let Some(outer) = self.savepoints.last_mut() else { break };
            last.notes.into_iter().for_each(|(number, note)| add_note(&mut outer.notes, number, note));
            if outer.pages.is_empty() && outer.count == last.count {
                outer.pages = last.pages;
                continue;
            }
            for (number, page) in last.pages {
                let is_new = number > outer.count;
                outer.pages.entry(number).or_insert(if is_new { None } else { page });
            }
        }
    }

    /// Makes the transaction permanent and ends it.
    pub fn commit(&mut self) -> Result<()> {
        if self.access != Access::Write {
            self.end();
            return Ok(());
        }
        self.release(0);
        let has_changes =
            self.savepoints.first().is_some_and(|s| !s.pages.is_empty() || s.count != self.count);
        if has_changes {
            super::vacuum::before_commit(self)?;
            self.stamp_header()?;
        }
        if let (Some(file), true) = (self.file.clone(), has_changes) {
            if self.wal_last.is_some() {
                self.commit_to_wal(&*file)?;
            } else {
                self.commit_to_file(&*file)?;
            }
        }
        self.savepoints.clear();
        self.end();
        Ok(())
    }

    fn stamp_header(&mut self) -> Result<()> {
        let count = self.count;
        let head = self.page(1)?;
        let same_count = u32_at(&head, header::PAGE_COUNT) == count;
        if self.wal_last.is_some() && same_count && !self.savepoints[0].pages.contains_key(&1) {
            return Ok(());
        }
        let changes = u32_at(&head, header::CHANGES).wrapping_add(1);
        drop(head);
        let head = self.page_mut(1)?;
        put_u32(head, header::CHANGES, changes);
        put_u32(head, header::PAGE_COUNT, count);
        put_u32(head, header::VALID_FOR, changes);
        put_u32(head, header::LIBRARY, LIBRARY_VERSION);
        Ok(())
    }

    /// The changed pages in the order of the file.
    fn sorted_changes(&self) -> Vec<(u32, Page)> {
        let mut pages: Vec<(u32, Page)> = self.changed.iter().map(|(n, p)| (*n, p.clone())).collect();
        pages.sort_unstable_by_key(|(n, _)| *n);
        pages
    }

    fn commit_to_wal(&mut self, file: &dyn File) -> Result<()> {
        let mut pages = self.sorted_changes();
        if pages.is_empty() {
            pages.push((1, self.page(1)?));
        }
        let shared = self.shared.clone();
        let mut inner = shared.lock();
        let inner = &mut *inner;
        let Some(wal) = inner.wal.as_mut() else { return Err(Error::corrupt()) };
        wal.append(pages.iter().map(|(n, p)| (*n, &**p)), self.count, self.sync)?;
        inner.version += 1;
        self.seen = inner.version;
        wal.readers.remove(&self.id);
        inner.writer = None;
        if self.auto_checkpoint > 0 && wal.last.saturating_sub(wal.copied) >= self.auto_checkpoint {
            // The change is safe in the log. A checkpoint that fails is tried again with the next change.
            let _ = wal.checkpoint(file, self.sync > 0);
        }
        self.keep_clean();
        Ok(())
    }

    /// Changed pages are what the file has now.
    fn keep_clean(&mut self) {
        for (number, page) in std::mem::take(&mut self.changed) {
            self.remember(number, page);
        }
    }

    fn commit_to_file(&mut self, file: &dyn File) -> Result<()> {
        self.wait(|own, inner| {
            inner.pending = true;
            Ok(inner.readers.iter().all(|r| *r == own.id).then_some(()))
        })
        .inspect_err(|_| {
            self.shared.lock().pending = false;
            self.shared.wake();
        })?;
        let result = self.write_file(file);
        let mut inner = self.shared.lock();
        inner.pending = false;
        if result.is_ok() {
            inner.version += 1;
            self.seen = inner.version;
        }
        drop(inner);
        self.shared.wake();
        if result.is_ok() {
            if let Some(head) = self.changed.get(&1) {
                self.stamp.copy_from_slice(&head[24..40]);
            }
            self.keep_clean();
        }
        result
    }

    fn write_file(&mut self, file: &dyn File) -> Result<()> {
        let first = &self.savepoints[0];
        let mut old: Vec<(u32, &[u8])> = first
            .pages
            .iter()
            .filter_map(|(n, p)| Some((*n, &**p.as_ref()?)))
            .filter(|(n, _)| *n <= first.count)
            .collect();
        old.sort_unstable_by_key(|(n, _)| *n);
        let old_count = first.count;
        let path = self.side_file("-journal");
        let journal = journal::write(
            &*self.vfs,
            &path,
            self.mode,
            self.sync,
            self.page_size,
            old_count,
            old.into_iter(),
        )?;
        let pages = self.sorted_changes();
        let result = write_pages(file, self.page_size, pages.iter().map(|(n, p)| (*n, &**p)), self.count)
            .and_then(|()| if self.sync > 0 { Ok(file.sync()?) } else { Ok(()) })
            .and_then(|()| match &journal {
                Some(journal) => journal::finish(&*self.vfs, &path, self.mode, self.sync, &**journal),
                None => Ok(()),
            });
        if result.is_err() && journal.is_some() {
            // If this fails also, the next connection does it.
            let done = journal::recover(&*self.vfs, &path, file).is_ok();
            self.shared.lock().ready = done;
        }
        result
    }

    /// Undoes the transaction and ends it.
    pub fn rollback(&mut self) {
        if self.access == Access::Write {
            self.rollback_to(0);
            self.savepoints.clear();
            if self.file.is_some() {
                self.keep_clean();
            }
        }
        self.end();
    }

    /// Stops to read or write. Changes must be committed or undone before.
    pub fn end(&mut self) {
        self.edition += 1;
        self.savepoints.clear();
        if self.file.is_some() && self.access != Access::None || self.wal_last.is_some() {
            let mut inner = self.shared.lock();
            inner.readers.retain(|r| *r != self.id);
            if inner.writer == Some(self.id) {
                inner.writer = None;
            }
            if let Some(wal) = &mut inner.wal {
                wal.readers.remove(&self.id);
            }
            drop(inner);
            self.shared.wake();
        }
        self.wal_last = None;
        self.access = Access::None;
    }

    /// Copies the log to the database file. Gives (busy, frames in the log, frames copied) as the pragma does.
    pub fn checkpoint(&mut self, truncate: bool, wait: bool) -> Result<(bool, i64, i64)> {
        self.begin_read()?;
        self.end();
        let Some(file) = self.file.clone() else { return Ok((false, -1, -1)) };
        let sync = self.sync > 0;
        let step = |inner: &mut Inner| -> Result<(bool, i64, i64)> {
            let Some(wal) = inner.wal.as_mut() else { return Ok((false, -1, -1)) };
            let mut done = wal.checkpoint(&*file, sync)?;
            let state = (i64::from(wal.last), i64::from(wal.copied));
            if wait {
                done &= wal.readers.values().all(|r| *r == 0) && inner.writer.is_none();
            }
            if done && truncate {
                wal.truncate()?;
                return Ok((false, 0, 0));
            }
            Ok((wait && !done, state.0, state.1))
        };
        let waited = self.wait(|_, inner| Ok(Some(step(inner)?).filter(|(busy, ..)| !busy || !wait)));
        match waited {
            Err(e) if e.code == code::BUSY => step(&mut self.shared.lock()),
            other => other,
        }
    }

    /// Changes between rollback journals and the write-ahead log. Must be outside of a transaction.
    pub fn set_journal_mode(&mut self, mode: JournalMode) -> Result<JournalMode> {
        if self.is_memory() {
            if matches!(mode, JournalMode::Off | JournalMode::Memory) {
                self.mode = mode;
            }
            return Ok(self.mode);
        }
        self.begin_read()?;
        let is_wal = self.wal_last.is_some();
        if (mode == JournalMode::Wal) == is_wal {
            self.end();
            if mode != JournalMode::Persist && self.mode == JournalMode::Persist {
                self.vfs.delete(&self.side_file("-journal"))?;
            }
            self.mode = mode;
            return Ok(mode);
        }
        self.end();
        if self.read_only {
            return Ok(self.mode);
        }
        if is_wal {
            let file = self.file.clone().ok_or_else(Error::corrupt)?;
            let path = self.side_file("-wal");
            self.wait(|own, inner| {
                let Some(wal) = inner.wal.as_mut() else { return Ok(Some(())) };
                if !wal.readers.is_empty() || inner.writer.is_some() || !wal.checkpoint(&*file, true)? {
                    return Ok(None);
                }
                inner.wal = None;
                file.write(header::WRITE_VERSION as u64, &[1, 1])?;
                file.sync()?;
                inner.version += 1;
                own.vfs.delete(&path)?;
                own.vfs.delete(&own.side_file("-shm"))?;
                Ok(Some(()))
            })?;
            self.mode = mode;
            return Ok(mode);
        }
        self.begin_write()?;
        self.page_mut(1)?[header::WRITE_VERSION..header::WRITE_VERSION + 2].fill(2);
        if let Err(e) = self.commit() {
            self.rollback();
            return Err(e);
        }
        self.mode = JournalMode::Wal;
        self.begin_read()?;
        self.end();
        Ok(self.mode)
    }

    /// Puts the content of another database in place of this one, for `VACUUM`. Ends the transaction.
    pub fn replace(&mut self, mut other: Pager) -> Result<()> {
        self.begin_write()?;
        let pages = other.count;
        if other.page_size == self.page_size && other.usable == self.usable {
            for number in 1..=pages {
                let page = other.page(number)?;
                if number > self.count {
                    self.extend(number)?;
                }
                self.page_mut(number)?.copy_from_slice(&page);
            }
            self.cut(pages.min(self.count))?;
            return self.commit();
        }
        if self.wal_last.is_some() {
            return Err(Error::sql("cannot change the page size in WAL mode"));
        }
        for number in 1..=self.count {
            self.page_mut(number)?;
        }
        let old_count = self.count;
        let new: Vec<(u32, Page)> = (1..=pages).map(|n| Ok((n, other.page(n)?))).collect::<Result<_>>()?;
        if let Some(file) = self.file.clone() {
            self.wait(|own, inner| Ok(inner.readers.iter().all(|r| *r == own.id).then_some(())))?;
            let path = self.side_file("-journal");
            let mut old: Vec<(u32, Page)> = self.sorted_changes();
            old.truncate(old_count as usize);
            let old = old.iter().map(|(n, p)| (*n, &**p));
            let journal =
                journal::write(&*self.vfs, &path, self.mode, self.sync, self.page_size, old_count, old)?;
            write_pages(&*file, other.page_size, new.iter().map(|(n, p)| (*n, &**p)), pages)?;
            file.sync()?;
            if let Some(journal) = journal {
                journal::finish(&*self.vfs, &path, self.mode, self.sync, &*journal)?;
            }
            self.shared.lock().version += 1;
            self.changed.clear();
            self.forget();
            self.seen = u64::MAX;
        } else {
            self.changed = new.into_iter().collect();
        }
        (self.page_size, self.usable, self.count) = (other.page_size, other.usable, pages);
        self.end();
        Ok(())
    }

    /// Changes the page size of a database that has no pages yet.
    pub fn set_empty_page_size(&mut self, size: usize) {
        if self.count == 0 && self.access != Access::Write {
            (self.page_size, self.usable) = (size, size);
        }
    }
}

fn add_note(notes: &mut PageMap<Note>, number: u32, note: Note) {
    let old = notes.entry(number).or_default();
    *old = if note.is_new {
        note
    } else {
        Note { own: note.own.or(old.own), is_node: note.is_node || old.is_node, is_new: old.is_new }
    };
}

fn write_pages<'a>(
    file: &dyn File,
    page_size: usize,
    pages: impl Iterator<Item = (u32, &'a [u8])>,
    count: u32,
) -> Result<()> {
    // Neighbours go to the file together.
    let (mut start, mut run): (u64, Vec<u8>) = (0, Vec::new());
    for (number, page) in pages {
        let at = u64::from(number - 1) * page_size as u64;
        if !run.is_empty() && (at != start + run.len() as u64 || run.len() >= 1 << 20) {
            file.write(start, &run)?;
            run.clear();
        }
        if run.is_empty() {
            start = at;
        }
        run.extend_from_slice(page);
    }
    if !run.is_empty() {
        file.write(start, &run)?;
    }
    let len = u64::from(count) * page_size as u64;
    if file.len()? != len {
        file.set_len(len)?;
    }
    Ok(())
}

impl Drop for Pager {
    fn drop(&mut self) {
        self.rollback();
        let mut inner = self.shared.lock();
        inner.connections -= 1;
        if inner.connections > 0 || self.read_only {
            return;
        }
        let Some(file) = &self.file else { return };
        // A log that cannot be copied stays, and the next connection reads it.
        if let Some(mut wal) = inner.wal.take()
            && wal.checkpoint(&**file, self.sync > 0).unwrap_or(false)
        {
            drop(wal);
            let _ = self.vfs.delete(&self.side_file("-wal"));
            let _ = self.vfs.delete(&self.side_file("-shm"));
        }
    }
}
