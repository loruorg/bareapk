//! Libraries of the guest whose translations are in files, see [`cache`](super::cache).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use parking_lot::Mutex;

use super::cache::{HEAD, Head, Piece, Reader, Tables, Unit, write};

/// A file that nobody has used for this long goes away.
const UNUSED: Duration = Duration::from_secs(60 * 24 * 60 * 60);

/// Held while a thread of this process writes a file. Two of them can have regions for the same one, and the second must see what
/// the first has added.
static WRITES: Mutex<()> = Mutex::new(());

/// A file is made new when it gets more than one region for this many that it has.
const LEAST: usize = 16;

/// The part of a file that a session needs all the time.
pub enum Bytes {
    Own(Vec<u8>),
    #[cfg(target_os = "linux")]
    Shared(Pages),
}

/// Pages of a file in memory, which this value owns.
#[cfg(target_os = "linux")]
pub struct Pages(&'static [u8]);

#[cfg(target_os = "linux")]
impl Pages {
    /// # Safety
    /// The bytes are a whole mapping that nobody else knows, and the file never changes.
    pub unsafe fn new(bytes: &'static [u8]) -> Pages {
        Pages(bytes)
    }
}

#[cfg(target_os = "linux")]
impl Drop for Pages {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            // SAFETY: only this value leads to the mapping, and nobody can have borrowed it any more.
            unsafe { libc::munmap(self.0.as_ptr().cast_mut().cast(), self.0.len()) };
        }
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Own(b) => b,
            #[cfg(target_os = "linux")]
            Bytes::Shared(b) => b.0,
        }
    }
}

/// Code from a file, in memory where it can run.
struct Mapped {
    /// The start of the code, which is the start of a code memory.
    code: u64,
    head: Head,
    tables: Bytes,
    /// The file that it comes from. Another session can put a new one in its place, but this one stays as it is.
    file: Mutex<fs::File>,
}

impl Mapped {
    fn tables(&self) -> Tables<'_> {
        Tables::new(&self.head, &self.tables)
    }

    /// A place in the code, when the file is right about it.
    fn at(&self, offset: u32, len: u32) -> Option<u64> {
        let is_inside = offset as usize >= HEAD && offset as u64 + len as u64 <= self.head.code_len as u64;
        is_inside.then(|| self.code + offset as u64)
    }
}

/// A part of the memory of the guest with the code of a library.
pub struct Library {
    pub range: Range<u64>,
    /// The first address, as the program counter has it.
    pub first: u64,
    /// The number of the place at the start of the code memory that has the address of this library.
    pub slot: usize,
    path: PathBuf,
    key: [u8; 32],
    mapped: Option<Mapped>,
    /// Regions of the file that are not used, because the host does something else there.
    hidden: HashSet<u32>,
    /// Regions of this session that are in no file yet, and those that are.
    pub fresh: usize,
    saved: usize,
}

impl Library {
    /// `folder` has the files, and `key` names the library and everything that its translations depend on.
    pub fn new(range: Range<u64>, first: u64, slot: usize, folder: &Path, key: [u8; 32]) -> Library {
        let name: String = key[..16].iter().map(|b| format!("{b:02x}")).collect();
        Library {
            range,
            first,
            slot,
            path: folder.join(name + ".code"),
            key,
            mapped: None,
            hidden: HashSet::new(),
            fresh: 0,
            saved: 0,
        }
    }

    /// Takes the code out of the file, if there is one that fits. `map` gives the address of the code and the tables in
    /// memory, both from the file.
    pub fn open(&mut self, map: impl FnOnce(&fs::File, &Head) -> Option<(u64, Bytes)>) {
        let Ok(file) = fs::File::options().read(true).write(true).open(&self.path) else { return };
        let mut first = [0; 256];
        let head = (&file).read_exact(&mut first).ok().and_then(|()| {
            let len = file.metadata().ok()?.len();
            Head::read(&first, len, &self.key)
        });
        let Some(head) = head else { return };
        // The time tells which files are in use. When it cannot be set, the file is made again some day.
        let _ = file.set_modified(SystemTime::now());
        let Some((code, tables)) = map(&file, &head) else { return };
        self.mapped = Some(Mapped { code, head, tables, file: Mutex::new(file) });
    }

    /// Lets go of the file, and of the regions of this session. Nobody may run their code any more.
    #[cfg(target_os = "linux")]
    pub fn close(&mut self) {
        (self.mapped, self.fresh, self.saved) = (None, 0, 0);
    }

    /// The distance of a guest address from the first one, when it is in the library.
    pub fn offset(&self, pc: u64) -> Option<u32> {
        pc.checked_sub(self.first).filter(|d| *d < self.range.end - self.range.start).map(|d| d as u32)
    }

    /// Regions that a new file would have more than the one before, if they are worth it. A write makes the whole file new, and
    /// this session keeps the pages of the old one, so a few regions stay out.
    pub fn worth(&self) -> usize {
        let there = self.saved + self.mapped.as_ref().map_or(0, |m| m.tables().units().count());
        if self.fresh * LEAST > there { self.fresh } else { 0 }
    }

    /// Notes that so many new regions are in the file now.
    pub fn note_saved(&mut self, count: usize) {
        self.fresh = self.fresh.saturating_sub(count);
        self.saved += count;
    }

    /// The translation of a guest address.
    pub fn find(&self, pc: u64) -> Option<u64> {
        let (entry, m) = (self.offset(pc)?, self.mapped.as_ref()?);
        let u = m.tables().find(entry).filter(|_| !self.hidden.contains(&entry))?;
        m.at(u.code, u.code_len)
    }

    /// The guest addresses with a translation in the file.
    pub fn entries(&self) -> impl Iterator<Item = u64> + '_ {
        self.mapped.iter().flat_map(|m| m.tables().units()).map(|u| self.first + u.entry as u64)
    }

    /// Places of jumps in the code of the file that go to a guest address.
    pub fn sites(&self, pc: u64) -> impl Iterator<Item = u64> + '_ {
        let to = self.offset(pc);
        let m = self.mapped.as_ref().zip(to);
        m.into_iter().flat_map(|(m, to)| m.tables().links_to(to).filter_map(move |at| m.at(at, 4)))
    }

    /// Does not use the region at a guest address any more.
    pub fn hide(&mut self, pc: u64) {
        if let Some(entry) = self.offset(pc).filter(|_| self.mapped.is_some()) {
            self.hidden.insert(entry);
        }
    }

    /// The region with a place in the code: where its code begins, its guest address, and its state.
    pub fn at_code(&self, at: u64) -> Option<(u64, u64, Vec<u8>)> {
        let m = self.mapped.as_ref()?;
        let offset = at.checked_sub(m.code).filter(|o| *o < m.head.code_len as u64)? as u32;
        let has = |u: &Unit| u.code <= offset && offset - u.code < u.code_len;
        let u = m.tables().units().find(has)?;
        let mut state = vec![0; u.state_len as usize];
        let mut file = m.file.lock();
        file.seek(SeekFrom::Start(m.head.states() as u64 + u.state as u64)).ok()?;
        file.read_exact(&mut state).ok()?;
        Some((m.code + u.code as u64, self.first + u.entry as u64, state))
    }

    /// What is necessary to write the file, without this library.
    pub fn plan(&self) -> Plan {
        Plan { path: self.path.clone(), key: self.key, hidden: self.hidden.clone() }
    }
}

/// How to write the file of a library, for a thread that does it while others use the library.
pub struct Plan {
    path: PathBuf,
    key: [u8; 32],
    hidden: HashSet<u32>,
}

impl Plan {
    /// Writes a file with the regions of the old one and new ones, which win.
    pub fn write(&self, new: Vec<Piece>) -> io::Result<()> {
        let _turn = WRITES.lock();
        let mut all = BTreeMap::new();
        // What other sessions have written meanwhile stays too.
        if let Some(bytes) = fs::read(&self.path).ok()
            && let Some(r) = Reader::new(&bytes, &self.key)
        {
            all = r.pieces();
        }
        all.retain(|entry, _| !self.hidden.contains(entry));
        all.extend(new.into_iter().map(|p| (p.entry, p)));
        let bytes = write(&self.key, &all);
        drop(all);
        let folder = self.path.parent().ok_or(io::ErrorKind::NotFound)?;
        fs::create_dir_all(folder)?;
        tidy(folder);
        // Another session can read the file or write its own at any time. Sessions trust a file with the right length, so all
        // of it is on the disk before it gets its name.
        let temporary = self.path.with_extension(format!("{}.new", std::process::id()));
        let written = fs::File::create(&temporary)
            .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
            .and_then(|()| fs::rename(&temporary, &self.path));
        if written.is_err() {
            // Nothing is left of a file that did not become complete.
            let _ = fs::remove_file(&temporary);
        }
        written
    }
}

/// Deletes files that were not used for a long time.
fn tidy(folder: &Path) {
    let Ok(all) = fs::read_dir(folder) else { return };
    for file in all.flatten() {
        let used = file.metadata().and_then(|m| m.modified());
        let is_old = used.is_ok_and(|t| t.elapsed().is_ok_and(|age| age > UNUSED));
        if is_old && file.path().extension().is_some_and(|e| e == "code" || e == "new") {
            // Another session may have done it already.
            let _ = fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_threads_write_one_file() {
        const THREADS: u32 = 4;
        const TIMES: u32 = 10;
        let folder = std::env::temp_dir().join(format!("bareapk-files-{}", std::process::id()));
        let path = folder.join("a.code");
        let write = &|thread: u32| {
            for n in 0..TIMES {
                let entry = (thread * TIMES + n) * 0x100;
                let piece = Piece { entry, code: vec![1; 4000], near: vec![], links: vec![], state: vec![2] };
                let plan = Plan { path: path.clone(), key: [7; 32], hidden: HashSet::new() };
                plan.write(vec![piece]).unwrap();
            }
        };
        std::thread::scope(|scope| {
            for thread in 0..THREADS {
                scope.spawn(move || write(thread));
            }
        });
        let bytes = fs::read(&path).unwrap();
        let pieces = Reader::new(&bytes, &[7; 32]).unwrap().pieces();
        assert!(pieces.into_keys().eq((0..THREADS * TIMES).map(|n| n * 0x100)));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(&folder).unwrap();
    }
}
