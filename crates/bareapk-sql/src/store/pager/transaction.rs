//! How a transaction changes the database: its savepoints, its commit and the way to the file.

use super::{Access, LIBRARY_VERSION, Page, Pager, Savepoint, add_note, header};
use crate::error::{Error, Result};
use crate::store::{journal, put_u32, u32_at, vacuum};
use crate::vfs::File;

impl Pager {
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
            vacuum::before_commit(self)?;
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
    pub(super) fn sorted_changes(&self) -> Vec<(u32, Page)> {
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
}

pub(super) fn write_pages<'a>(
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
