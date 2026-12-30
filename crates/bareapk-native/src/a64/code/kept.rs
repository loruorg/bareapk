//! The translations of libraries that are kept in files, see [`cache`](super::super::cache).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::Ordering;

use bareapk_os::fault::Context;

use super::super::cache::{HEAD, Head, MOST_LIBRARIES, Piece, Places, SLOTS};
use super::super::cpu::Cpu;
use super::super::files::{Bytes, Library, Plan};
use super::super::region::Region;
use super::super::x64::run::RAW;
use super::{ARENA, Code, State, Translation, code_memory_at, host};
use crate::abi::Abi;

/// What a file needs beside the code: places in it, and jumps with the guest addresses to which they go.
pub(super) type Kept = Box<(Places, Vec<(u32, u64)>)>;

impl Code {
    /// Notes that a range has the code of a library, and takes what a file in `folder` has for it. `key` names the library and
    /// the translator.
    pub fn open_library(&self, range: Range<u64>, folder: &Path, key: [u8; 32]) {
        if self.options.guest != Abi::Arm64 || self.options.default_nan || !self.is_on() {
            return;
        }
        let near = {
            let mut state = self.state.lock();
            // A place is never used again, because code of a library that is gone can still run.
            let slot = state.slots.len();
            let Some(near) = self.arena(&mut state).map(|a| a.base as u64) else { return };
            if slot == MOST_LIBRARIES {
                return;
            }
            state.slots.push(range.start);
            state.arenas.iter().for_each(|a| write_slot(a.base, slot, range.start));
            (near, slot)
        };
        let mut library = Library::new(range.clone(), near.1, folder, key);
        library.open(|file, head| {
            let (code, tables) = self.map(near.0, file, head)?;
            let (_, first) = host::Runtime::new(code as u64, self.options);
            host::write(code, &first);
            write_slot(code, 0, range.start);
            Some((code as u64, tables))
        });
        let mut all = self.libraries.write();
        all.retain(|l| l.range.end <= range.start || range.end <= l.range.start);
        all.push(library);
    }

    /// The library that has all of a region, if its translations are kept: its address, and the number of its place.
    pub(super) fn library_of(&self, region: &Region) -> Option<(u64, usize)> {
        // An operation that only this session knows has an address in the code.
        if !region.rare.is_empty() {
            return None;
        }
        let all = self.libraries.read();
        let inside = |l: &&Library| {
            region.blocks.iter().all(|b| l.range.start <= b.bytes.start && b.bytes.end <= l.range.end)
        };
        all.iter().find(inside).map(|l| (l.range.start, l.slot))
    }

    pub(super) fn find_kept(&self, pc: u64) -> Option<u64> {
        self.libraries.read().iter().find_map(|l| l.find(pc))
    }

    /// Lets jumps in the code of files go to the translation of a guest address, or to the runtime when there is none.
    pub(super) fn connect_kept(&self, pc: u64, entry: Option<u64>) {
        for l in self.libraries.read().iter() {
            for site in l.sites(pc) {
                match entry {
                    Some(entry) => host::connect(site, entry),
                    None => host::disconnect(site),
                }
            }
        }
    }

    /// Notes what a file needs of a new region of the library at `library`.
    pub(super) fn keep(&self, t: &Translation, start: u64, library: u64) -> Option<Kept> {
        if t.places.is_bound {
            return None;
        }
        self.libraries.write().iter_mut().find(|l| l.range.start == library)?.fresh += 1;
        self.wake_writer();
        let links = t.links.iter().map(|(site, to)| ((site - start) as u32, *to)).collect();
        Some(Box::new((t.places.clone(), links)))
    }

    /// The library in a range is gone or has other code now.
    pub(super) fn drop_kept(&self, range: &Range<u64>) -> bool {
        let is_hit = |l: &mut Library| range.start < l.range.end && l.range.start < range.end;
        let gone: Vec<Library> = self.libraries.write().extract_if(.., is_hit).collect();
        if gone.is_empty() {
            return false;
        }
        // The memory with the code stays, because a thread may still run it, but nothing leads there any more.
        let state = self.state.lock();
        for l in &gone {
            l.entries().for_each(|pc| self.disconnect(&state, pc));
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Takes the way to a translation from all jumps, except where another one has taken its place.
    fn disconnect(&self, state: &State, pc: u64) {
        if self.entries.read().contains_key(&pc) {
            return;
        }
        state.links.get(&pc).into_iter().flatten().for_each(|site| host::disconnect(*site));
        self.connect_kept(pc, None);
    }

    /// Forgets the translation of one guest address, in files too, because the host does something else there from now on.
    pub fn replace(&self, pc: u64) {
        self.libraries.write().iter_mut().for_each(|l| l.hide(pc));
        self.remove(pc..pc + 1);
        self.disconnect(&self.state.lock(), pc);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Regions that are in no file yet.
    pub fn fresh(&self) -> usize {
        self.libraries.read().iter().map(|l| l.fresh).sum()
    }

    /// The thread that gets a sign when there are regions for files.
    pub fn set_writer(&self, thread: std::thread::Thread) {
        // Only the first one counts.
        let _ = self.writer.set(thread);
    }

    pub fn wake_writer(&self) {
        if let Some(writer) = self.writer.get() {
            writer.unpark();
        }
    }

    /// What decides how code is translated, as a number.
    pub fn features(&self) -> u64 {
        host::features(self.options)
    }

    /// Writes the files of libraries with new regions.
    pub fn save(&self) -> std::io::Result<()> {
        let plans: Vec<(Range<u64>, Plan)> = self
            .libraries
            .read()
            .iter()
            .filter(|l| l.fresh > 0)
            .map(|l| (l.range.clone(), l.plan()))
            .collect();
        let mut result = Ok(());
        for (range, plan) in plans {
            let (starts, pieces) = self.pieces(&range);
            let count = pieces.len();
            let written = plan.write(pieces);
            if written.is_ok() {
                let mut state = self.state.lock();
                for start in starts {
                    if let Some(i) = state.regions.get_mut(&start) {
                        i.kept = None;
                    }
                }
                if let Some(l) = self.libraries.write().iter_mut().find(|l| l.range == range) {
                    l.fresh = l.fresh.saturating_sub(count);
                }
            }
            result = result.and(written);
        }
        result
    }

    /// The regions of this session for a library.
    fn pieces(&self, range: &Range<u64>) -> (Vec<u64>, Vec<Piece>) {
        let state = self.state.lock();
        let offset = |pc: u64| (pc - range.start) as u32;
        let (mut starts, mut all) = (vec![], vec![]);
        for (start, i) in &state.regions {
            let Some(kept) = i.kept.as_ref().filter(|_| !i.is_old && range.contains(&i.region.entry)) else {
                continue;
            };
            let (places, links) = &**kept;
            let len = (i.range.end - i.range.start) as usize;
            // SAFETY: the code of a region stays where it is. Other threads change distances in it, which do not count here.
            let mut code = unsafe { std::slice::from_raw_parts(*start as usize as *const u8, len) }.to_vec();
            for (at, _) in links {
                code[*at as usize..*at as usize + 4].fill(0);
            }
            for (at, raw) in &places.helped {
                code[*at as usize..*at as usize + 8].copy_from_slice(&(RAW | *raw as u64).to_le_bytes());
            }
            // A file has the address of its library in the first place.
            let mut near = places.near.clone();
            near.iter_mut().filter(|n| n.to as usize >= SLOTS).for_each(|n| n.to = SLOTS as u16);
            let mut words = vec![];
            i.region.to_words(range.start, &mut words);
            i.recovery.to_words(&mut words);
            starts.push(*start);
            all.push(Piece {
                entry: offset(i.region.entry),
                code,
                near,
                links: links
                    .iter()
                    .filter(|(_, to)| range.contains(to))
                    .map(|(at, to)| (*at, offset(*to)))
                    .collect(),
                state: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            });
        }
        (starts, all)
    }

    /// The same as for other regions after a fault in the code of a file.
    pub(super) fn recover_kept(&self, context: &mut Context<'_>, at: u64, cpu: &mut Cpu) -> bool {
        let all = self.libraries.read();
        let Some((l, (start, state))) = all.iter().find_map(|l| Some((l, l.at_code(at)?))) else {
            return false;
        };
        let mut words = state.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b));
        let Some(region) = Region::from_words(&mut words, l.range.start) else { return false };
        let Some(recovery) = host::Recovery::from_words(&mut words) else { return false };
        if recovery.places.iter().any(|p| p.index as usize >= region.pcs.len()) {
            return false;
        }
        host::recover(context, &recovery, &region, (at - start) as u32, cpu)
    }

    /// Brings code and tables of a file into memory. The code lies where jumps to and from the code memory at `near` reach.
    fn map(&self, near: u64, mut file: &File, head: &Head) -> Option<(*mut u8, Bytes)> {
        #[cfg(target_os = "linux")]
        if let Some(shared) = self.share(near, file, head) {
            return Some(shared);
        }
        let mut read = |at: usize, len: usize| {
            let mut bytes = vec![0; len];
            file.seek(SeekFrom::Start(at as u64)).ok()?;
            file.read_exact(&mut bytes).ok()?;
            Some(bytes)
        };
        let code = read(HEAD, head.code_len as usize)?;
        let tables = head.tables();
        let tables = read(tables.start, tables.len())?;
        let to = self.place_near(near, code.len(), |at| code_memory_at(at, code.len()))?;
        host::write(to, &code);
        Some((to, Bytes::Own(tables)))
    }

    /// Maps a file. Its pages belong to all sessions, except those that this one changes.
    #[cfg(target_os = "linux")]
    fn share(&self, near: u64, file: &File, head: &Head) -> Option<(*mut u8, Bytes)> {
        use std::os::fd::AsRawFd;
        let map = |at: u64, len: usize, protection: i32, flags: i32, offset: usize| {
            let flags = libc::MAP_PRIVATE | flags;
            // SAFETY: the call takes only addresses that nobody has.
            let p = unsafe {
                libc::mmap(at as *mut _, len, protection, flags, file.as_raw_fd(), offset as libc::off_t)
            };
            (p != libc::MAP_FAILED).then_some(p.cast::<u8>())
        };
        let tables = head.tables();
        let table = if tables.is_empty() {
            None
        } else {
            Some(map(0, tables.len(), libc::PROT_READ, 0, tables.start)?)
        };
        let all = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
        let len = head.code_len as usize;
        let code = self.place_near(near, len, |at| {
            let code = map(at, len, all, libc::MAP_FIXED_NOREPLACE, HEAD)?;
            if code.addr() as u64 != at {
                // An old kernel does not know the last flag and takes another address.
                // SAFETY: the mapping is from the line above.
                unsafe { libc::munmap(code.cast(), len) };
                return None;
            }
            Some(code)
        })?;
        // SAFETY: the pages stay as long as the process, and files with translations never change.
        let bytes = table.map_or(&[][..], |t| unsafe { std::slice::from_raw_parts(t, tables.len()) });
        Some((code, Bytes::Shared(bytes)))
    }

    /// Finds a place for `len` bytes to which jumps from the code memory at `near` reach. `take` says whether a place is free.
    fn place_near(&self, near: u64, len: usize, take: impl Fn(u64) -> Option<*mut u8>) -> Option<*mut u8> {
        // On both sides of the code memory, one behind the other. A large file takes more than one step.
        for k in self.places.load(Ordering::Relaxed) + 1..=2 * STEPS {
            let step = ARENA as u64 + k.div_ceil(2) * STEP;
            let at =
                if k % 2 == 0 { near + step } else { near.checked_sub(step + len as u64)? & !(STEP - 1) };
            if let Some(p) = take(at) {
                self.places.fetch_max(k, Ordering::Relaxed);
                return Some(p);
            }
        }
        None
    }
}

/// The distance from one place for a file to the next, and how many of them each side has. Jumps reach 2 GB.
const STEP: u64 = 8 << 20;
const STEPS: u64 = 200;

/// Writes the address of a library to its place at the start of a code memory.
pub(super) fn write_slot(memory: *mut u8, slot: usize, address: u64) {
    host::write(memory.wrapping_add(SLOTS + 8 * slot), &address.to_le_bytes());
}
