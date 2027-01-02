//! The translations of libraries that are kept in files, see [`cache`](super::super::cache).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::Ordering;

use bareapk_os::fault::Context;

use super::super::cache::{HEAD, Head, MOST_LIBRARIES, Piece, Places, SLOTS};
use super::super::cpu::Cpu;
#[cfg(target_os = "linux")]
use super::super::files::Pages;
use super::super::files::{Bytes, Library, Plan};
use super::super::region::Region;
use super::super::x64::run::RAW;
use super::{Code, State, Translation, host, range};
use crate::abi::Abi;

/// What a file needs beside the code: places in it, and jumps with the guest addresses to which they go, counted from the start
/// of the library, or [`ELSEWHERE`].
pub(super) type Kept = Box<(Places, Vec<(u32, u32)>)>;

/// In the place of the distance to code outside of the library.
const ELSEWHERE: u32 = u32::MAX;

/// True for guests whose translations hold no address that changes from one session to the next, except that of the library.
pub fn is_kept(guest: Abi) -> bool {
    guest != Abi::X86_64
}

impl Code {
    /// Notes that a range has the code of a library, and takes what a file in `folder` has for it. `key` names the library and
    /// the translator.
    pub fn open_library(&self, range: Range<u64>, folder: &Path, key: [u8; 32]) {
        if !is_kept(self.options.guest) || self.options.default_nan || !self.is_on() {
            return;
        }
        let begin = self.pc_of(range.start);
        let slot = {
            let mut state = self.state.lock();
            // A place is never used again, because code of a library that is gone can still run.
            let slot = state.slots.len();
            if slot == MOST_LIBRARIES || self.arena(&mut state).is_none() {
                return;
            }
            state.slots.push(begin);
            state.arenas.iter().for_each(|a| write_slot(a.base, slot, begin));
            slot
        };
        let mut library = Library::new(range.clone(), begin, slot, folder, key);
        self.open_file(&mut library);
        let mut all = self.libraries.write();
        all.retain(|l| l.range.end <= range.start || range.end <= l.range.start);
        all.push(library);
    }

    fn open_file(&self, library: &mut Library) {
        let begin = library.first;
        library.open(|file, head| {
            let (code, tables) = self.map(file, head)?;
            let (_, first) = host::Runtime::new(code as u64, self.options);
            host::write(code, &first);
            write_slot(code, 0, begin);
            Some((code as u64, tables))
        });
    }

    /// Takes the newest files of all libraries in the place of those that they have. Nobody may run code of them, also not of
    /// libraries that are gone.
    #[cfg(target_os = "linux")]
    pub(super) fn open_again(&self) {
        let mut all = self.libraries.write();
        all.iter_mut().for_each(Library::close);
        if self.range().is_none_or(range::CodeRange::empty_files) {
            all.iter_mut().for_each(|library| self.open_file(library));
        }
    }

    /// A place in this program as the program counter of the guest has it.
    fn pc_of(&self, place: u64) -> u64 {
        if self.options.guest.is_wide() { place } else { place as u32 as u64 }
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
        all.iter().find(inside).map(|l| (l.first, l.slot))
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
        let links = {
            let mut all = self.libraries.write();
            let l = all.iter_mut().find(|l| l.first == library)?;
            l.fresh += 1;
            let distance = |to: u64| l.offset(to).unwrap_or(ELSEWHERE);
            t.links.iter().map(|(site, to)| ((site - start) as u32, distance(*to))).collect()
        };
        self.wake_writer();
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
        state.links.to(pc).for_each(host::disconnect);
        self.connect_kept(pc, None);
    }

    /// Forgets the translation of one guest address, in files too, because the host does something else there from now on.
    pub fn replace(&self, pc: u64) {
        // The last bit of an address can name the instruction set.
        let both = [self.pc_of(pc), self.pc_of(pc) | 1];
        self.libraries.write().iter_mut().for_each(|l| both.iter().for_each(|pc| l.hide(*pc)));
        self.remove(pc..pc + 1);
        let state = self.state.lock();
        both.iter().for_each(|pc| self.disconnect(&state, *pc));
        drop(state);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Regions that are in no file yet, where they are worth a write.
    pub fn fresh(&self) -> usize {
        self.libraries.read().iter().map(Library::worth).sum()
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
            .filter(|l| l.worth() > 0)
            .map(|l| (l.first..l.first + (l.range.end - l.range.start), l.plan()))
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
                if let Some(l) = self.libraries.write().iter_mut().find(|l| l.first == range.start) {
                    l.note_saved(count);
                }
            }
            result = result.and(written);
        }
        result
    }

    /// The regions of this session for a library, whose addresses are as the program counter has them.
    fn pieces(&self, range: &Range<u64>) -> (Vec<u64>, Vec<Piece>) {
        let state = self.state.lock();
        let (mut starts, mut all) = (vec![], vec![]);
        for (start, i) in &state.regions {
            let Some(kept) = i.kept.as_ref().filter(|_| !i.is_old && range.contains(&i.entry)) else {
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
            starts.push(*start);
            all.push(Piece {
                entry: (i.entry - range.start) as u32,
                code,
                near,
                links: links.iter().filter(|(_, to)| *to != ELSEWHERE).copied().collect(),
                state: i.recovery.notes.to_vec(),
            });
        }
        (starts, all)
    }

    /// The same as for other regions after a fault in the code of a file.
    pub(super) fn recover_kept(&self, context: &mut Context<'_>, at: u64, cpu: &mut Cpu) -> bool {
        let all = self.libraries.read();
        let Some((start, entry, notes)) = all.iter().find_map(|l| l.at_code(at)) else { return false };
        host::recover(context, &notes, entry, (at - start) as u32, cpu)
    }

    /// Brings code and tables of a file into memory.
    fn map(&self, mut file: &File, head: &Head) -> Option<(*mut u8, Bytes)> {
        let to = self.range()?.file(head.code_len as usize)?;
        #[cfg(target_os = "linux")]
        if let Some(tables) = share(to, file, head) {
            return Some((to, tables));
        }
        let mut read = |at: usize, len: usize| {
            let mut bytes = vec![0; len];
            file.seek(SeekFrom::Start(at as u64)).ok()?;
            file.read_exact(&mut bytes).ok()?;
            Some(bytes)
        };
        let code = read(HEAD, head.code_len as usize)?;
        let tables = read(head.tables().start, head.tables().len())?;
        if !range::open(to, code.len()) {
            return None;
        }
        host::write(to, &code);
        Some((to, Bytes::Own(tables)))
    }
}

/// Maps the code of a file to addresses for it, and its tables somewhere. The pages belong to all sessions, except those that
/// this one changes.
#[cfg(target_os = "linux")]
fn share(to: *mut u8, file: &File, head: &Head) -> Option<Bytes> {
    use std::os::fd::AsRawFd;
    let map = |at: *mut u8, len: usize, protection: i32, flags: i32, offset: usize| {
        let (flags, offset) = (libc::MAP_PRIVATE | flags, offset as libc::off_t);
        // SAFETY: the addresses belong to the range for code, and nobody uses them yet, or the system chooses new ones.
        let p = unsafe { libc::mmap(at.cast(), len, protection, flags, file.as_raw_fd(), offset) };
        (p != libc::MAP_FAILED).then_some(p.cast::<u8>())
    };
    let tables = head.tables();
    let bytes = if tables.is_empty() {
        &[][..]
    } else {
        let p = map(std::ptr::null_mut(), tables.len(), libc::PROT_READ, 0, tables.start)?;
        // SAFETY: the pages stay as long as their owner below, and files with translations never change.
        unsafe { std::slice::from_raw_parts(p, tables.len()) }
    };
    let all = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    map(to, head.code_len as usize, all, libc::MAP_FIXED, HEAD)?;
    // SAFETY: the mapping was made above, and files with translations never change.
    Some(Bytes::Shared(unsafe { Pages::new(bytes) }))
}

/// Writes the address of a library to its place at the start of a code memory.
pub(super) fn write_slot(memory: *mut u8, slot: usize, address: u64) {
    host::write(memory.wrapping_add(SLOTS + 8 * slot), &address.to_le_bytes());
}
