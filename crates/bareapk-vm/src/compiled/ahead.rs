//! Files with machine code that was made ahead of time. All sessions map the same file, and none of them writes to it. One
//! belongs to the platform, and another one to the app.
//!
//! Each lies at its [`Part`] in the memory of a runtime, so the offsets in it are right as they are. All numbers
//! are little-endian. The head has 4096 bytes:
//!
//! | Offset | Bytes | Contents |
//! |---|---|---|
//! | 0 | 8 | `BareCOD` and a zero |
//! | 8 | 4 | version of the format |
//! | 12 | 4 | number of units |
//! | 16 | 32 | the key: what the code depends on |
//! | 48 | 32 | SHA-256 of the contents behind the head |
//! | 80 | 8 | length of the file |
//! | 88 | 4 | length of the head and the contents |
//! | 92 | 4 | number of cells that the code uses |
//! | 96 | 8 | where the notes about calls start, and their length |
//! | 4092 | 4 | CRC-32 of everything before |
//!
//! Then come the [`Unit`]s in the order of their code, their tables, the notes, the code, and the signature that macOS wants.
//! The notes tell what earlier code of the methods has [seen](super::feedback), so that a later file can have code that is as
//! good. They are words: a method, its number of calls, and for each call its path and its classes, both with their lengths.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::*};

use bareapk_os::patiently;
use sha2::{Digest, Sha256};

use super::feedback::{Path as Calls, Seen};
use super::{CallSite, Inlined, Link, LinkTarget, Probe, Unit, signature};
use crate::Vm;
use crate::class::{Kind, Method};
use crate::hash::Map;
use crate::mem::space::{
    CELLS_APP, CELLS_RUN, CELLS_START, CODE_APP, CODE_RUN, CODE_START, LEAVE, Source, Space,
};
use crate::mem::sys;

const MAGIC: &[u8; 8] = b"BareCOD\0";
/// Changes with each change of this format, of [`Unit`] and of its tables.
const VERSION: u32 = 8;
const HEAD: usize = 4096;
/// Code starts at multiples of this.
const ALIGN: usize = 32;

/// Whose code a file has. Each has a place of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Platform,
    App,
}

impl Part {
    fn code(self) -> std::ops::Range<u32> {
        match self {
            Part::Platform => CODE_START..CODE_APP,
            Part::App => CODE_APP..CODE_RUN,
        }
    }

    /// True if code of the file can lie at an offset.
    pub fn has(self, offset: u32) -> bool {
        self.code().contains(&offset)
    }

    fn source(self) -> Source {
        match self {
            Part::Platform => Source::StartImage,
            Part::App => Source::AppImage,
        }
    }

    /// The words in which the code remembers something.
    pub fn cells(self) -> std::ops::Range<u32> {
        match self {
            Part::Platform => CELLS_START..CELLS_APP,
            Part::App => CELLS_APP..CELLS_RUN,
        }
    }

    /// The number of the unit for a piece, which its code needs before the file exists.
    pub fn unit_number(self, index: usize) -> u32 {
        self.code().start + (HEAD + index * size_of::<Unit>()) as u32
    }

    fn room(self) -> usize {
        self.code().len()
    }

    /// The bytes of code after which a file gets no more. Behind that, there is room for the tables and one large method.
    pub fn most_code(self) -> usize {
        self.room() / 2
    }
}

/// Names a file by its contents. The start image has it, because its methods have entries into the code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Digest32 {
    pub digest: [u8; 32],
    pub length: u64,
}

/// Why a file with code is not used.
#[derive(Debug)]
pub enum Refused {
    Io(io::Error),
    /// It is for another processor, platform or program, or belongs to another start image.
    Other,
    Damaged,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Io(e) => write!(f, "the file with machine code cannot be used: {e}"),
            Refused::Other => f.write_str("the file with machine code belongs to something else"),
            Refused::Damaged => f.write_str("the file with machine code is damaged"),
        }
    }
}

impl std::error::Error for Refused {}

impl From<io::Error> for Refused {
    fn from(e: io::Error) -> Refused {
        Refused::Io(e)
    }
}

/// The machine code of one method for the file.
pub struct Piece {
    pub method: &'static Method,
    pub bytes: Vec<u8>,
    pub inlined: Vec<Inlined>,
    pub calls: Vec<CallSite>,
    pub links: Vec<Link>,
    pub probes: Vec<Probe>,
    /// Where the code counts, or zero.
    pub counter: u32,
    /// See [`MachineCode::has_loop`](super::MachineCode::has_loop).
    pub has_loop: bool,
    /// What the code builds on, by the numbers of the classes. None if no earlier code of the method has run often.
    pub seen: Option<Vec<(Calls, Vec<u32>)>>,
    /// The app's classes that the code names, by their numbers.
    pub names: Vec<u32>,
}

/// Mapped code.
pub(crate) struct Ahead {
    units: &'static [Unit],
    notes: &'static [u32],
}

fn words(out: &mut Vec<u8>, words: &[u32]) {
    words.iter().for_each(|w| out.extend(w.to_le_bytes()));
}

/// The contents of a file with these pieces.
fn build(part: Part, key: &[u8; 32], pieces: &[Piece], cells: u32) -> Result<Vec<u8>, Refused> {
    let first = part.code().start;
    let mut tables = Vec::new();
    let tables_at = HEAD + pieces.len() * size_of::<Unit>();
    let table = |tables: &mut Vec<u8>| first + (tables_at + tables.len()) as u32;
    let mut places = Vec::with_capacity(pieces.len());
    for p in pieces {
        let inlined = table(&mut tables);
        p.inlined.iter().for_each(|i| words(&mut tables, &[i.method, i.pc, i.caller]));
        let calls = table(&mut tables);
        p.calls.iter().for_each(|c| words(&mut tables, &[c.back, c.site, c.landing]));
        let probes = table(&mut tables);
        p.probes.iter().for_each(|x| words(&mut tables, &[x.site, x.cells]));
        let names = table(&mut tables);
        words(&mut tables, &p.names);
        places.push((inlined, calls, probes, names));
    }
    let notes = tables.len();
    for (method, seen) in pieces.iter().filter_map(|p| Some((p.method, p.seen.as_ref()?))) {
        words(&mut tables, &[method.id, seen.len() as u32]);
        for (path, classes) in seen {
            words(&mut tables, &[path.len() as u32]);
            path.iter().for_each(|(method, pc)| words(&mut tables, &[*method, *pc]));
            words(&mut tables, &[classes.len() as u32]);
            words(&mut tables, classes);
        }
    }
    let notes = [(tables_at + notes) as u32, (tables.len() - notes) as u32];
    // The code has pages of its own, so that what stack traces need does not lie between.
    let mut entry = (tables_at + tables.len()).next_multiple_of(sys::PAGE);
    let mut out = vec![0; HEAD];
    let mut entries = Vec::with_capacity(pieces.len());
    for (p, (inlined, calls, probes, names)) in pieces.iter().zip(places) {
        let (at, size) = (first + entry as u32, p.bytes.len() as u32);
        let counts = (p.inlined.len() as u32, p.calls.len() as u32);
        // The order of the fields of `Unit`.
        let probes = [probes, p.probes.len() as u32, p.counter, p.has_loop.into()];
        words(&mut out, &[p.method.id, at, size, inlined, counts.0, calls, counts.1]);
        words(&mut out, &probes);
        words(&mut out, &[names, p.names.len() as u32]);
        words(&mut out, &[0, 0, 0]);
        entries.push(entry);
        entry = (entry + p.bytes.len()).next_multiple_of(ALIGN);
    }
    debug_assert_eq!(out.len(), tables_at);
    if entry > part.room() {
        return Err(io::Error::other("there is too much code for one file").into());
    }
    out.extend(tables);
    let with_code = pieces.iter().zip(&entries).filter(|(p, _)| !p.bytes.is_empty());
    let known: Map<u32, u32> = with_code.map(|(p, at)| (p.method.id, first + *at as u32)).collect();
    for (p, entry) in pieces.iter().zip(entries) {
        out.resize(entry, 0);
        out.extend(&p.bytes);
        let start = first + entry as u32;
        for link in &p.links {
            let target = match link.target {
                LinkTarget::Own => start,
                LinkTarget::Code(at) => at,
                // The compiler can refuse a method after others have named it.
                LinkTarget::Method(number) => known.get(&number).copied().unwrap_or(LEAVE),
            };
            link.apply(&mut out[entry..], start, target);
        }
    }
    out.resize(out.len().next_multiple_of(sys::PAGE), 0);
    let contents = out.len();
    let signature = if cfg!(target_vendor = "apple") { signature::space_for(contents) } else { 0 };
    let digest: [u8; 32] = Sha256::digest(&out[HEAD..]).into();
    let mut head = Vec::with_capacity(HEAD);
    head.extend(MAGIC);
    words(&mut head, &[VERSION, pieces.len() as u32]);
    head.extend(key);
    head.extend(digest);
    head.extend(((contents + signature) as u64).to_le_bytes());
    words(&mut head, &[contents as u32, cells]);
    words(&mut head, &notes);
    head.resize(HEAD - 4, 0);
    let checksum = crc32fast::hash(&head);
    words(&mut head, &[checksum]);
    out[..HEAD].copy_from_slice(&head);
    if signature != 0 {
        out.extend(signature::sign(&out));
        debug_assert_eq!(out.len(), contents + signature);
    }
    Ok(out)
}

/// Writes a file with these pieces, in the order of their units. Nobody sees half a file, because it gets its name last.
pub fn write(
    part: Part,
    path: &Path,
    key: &[u8; 32],
    pieces: &[Piece],
    cells: u32,
) -> Result<Digest32, Refused> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let bytes = build(part, key, pieces, cells)?;
    let mut own = path.as_os_str().to_owned();
    own.push(format!(".{}-{}.new", bareapk_mem::process_id(), NEXT.fetch_add(1, Relaxed)));
    let work = || -> io::Result<()> {
        let mut file = File::create_new(&own)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        // Windows keeps the name of a file that somebody has mapped. If it is the same file, it does the same service.
        let is_there = || std::fs::read(path).is_ok_and(|there| there == bytes);
        patiently(|| std::fs::rename(&own, path).or_else(|e| if is_there() { Ok(()) } else { Err(e) }))
    };
    let done = work();
    // It is gone when it got its name. Else it has one that nobody opens, and the error of the work counts.
    let _ = std::fs::remove_file(&own);
    done?;
    Ok(Head::read(part, &bytes)?.name)
}

struct Head {
    units: usize,
    key: [u8; 32],
    name: Digest32,
    contents: usize,
    cells: u32,
    /// Where the notes start, and how many bytes they have.
    notes: (usize, usize),
}

impl Head {
    fn read(part: Part, b: &[u8]) -> Result<Head, Refused> {
        let word = |at: usize| u32::from_le_bytes(std::array::from_fn(|i| b[at + i]));
        if b.len() < HEAD || &b[..8] != MAGIC || crc32fast::hash(&b[..HEAD - 4]) != word(HEAD - 4) {
            return Err(Refused::Damaged);
        }
        if word(8) != VERSION {
            return Err(Refused::Other);
        }
        let head = Head {
            units: word(12) as usize,
            key: std::array::from_fn(|i| b[16 + i]),
            name: Digest32 {
                digest: std::array::from_fn(|i| b[48 + i]),
                length: u64::from(word(80)) | u64::from(word(84)) << 32,
            },
            contents: word(88) as usize,
            cells: word(92),
            notes: (word(96) as usize, word(100) as usize),
        };
        let fits = head.contents.is_multiple_of(sys::PAGE)
            && head.contents <= part.room()
            && head.contents as u64 <= head.name.length
            && head.units.checked_mul(size_of::<Unit>()).is_some_and(|n| n + HEAD <= head.contents)
            && head.notes.0.is_multiple_of(4)
            && head.notes.0 + head.notes.1 <= head.contents
            && head.cells as usize <= part.cells().len() / 8;
        if fits { Ok(head) } else { Err(Refused::Damaged) }
    }
}

/// Whether a file with this name has all that its maker wrote. That reads the whole file, so a session does not ask.
pub(crate) fn is_whole(part: Part, path: &Path, key: &[u8; 32], name: Digest32) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    let Ok(head) = Head::read(part, &bytes) else { return false };
    let Some((contents, signature)) = bytes.split_at_checked(head.contents) else { return false };
    head.key == *key
        && head.name == name
        && bytes.len() as u64 == name.length
        && Sha256::digest(&contents[HEAD..])[..] == name.digest
        // macOS maps no code whose signature is wrong.
        && (cfg!(not(target_vendor = "apple")) || signature == signature::sign(contents))
}

/// Maps a file with machine code to its place, which nobody has used before. `key` is what the code must have been made for, and
/// `name` the file that an image belongs to, if there is one. `is_listed` says that a profiler wants to read it.
pub(crate) fn map(
    space: &Space,
    part: Part,
    path: &Path,
    key: &[u8; 32],
    name: Option<Digest32>,
    is_listed: bool,
) -> Result<Ahead, Refused> {
    let mut file = patiently(|| sys::open_code(path))?;
    let mut bytes = [0; HEAD];
    file.read_exact(&mut bytes)?;
    let head = Head::read(part, &bytes)?;
    if head.key != *key || name.is_some_and(|n| n != head.name) {
        return Err(Refused::Other);
    }
    if file.metadata()?.len() != head.name.length {
        return Err(Refused::Damaged);
    }
    let to = space.at(part.code().start);
    let cells = (head.cells as usize * 8).next_multiple_of(sys::PAGE);
    let signature = head.name.length as usize - head.contents;
    if space.map_code(part.code().start, &file, head.contents, signature, is_listed)? {
        space.note_mapped(to, head.contents);
    }
    space.note_area(part.code().start, head.contents as u32, part.source());
    if cells > 0 {
        // SAFETY: the same for the cells of the file.
        unsafe { sys::commit(space.at(part.cells().start), cells)? };
        space.note_area(part.cells().start, cells as u32, Source::Memory);
        space.note_change();
    }
    // SAFETY: the head was checked, so the table lies in the file. `Unit` is made of words that can have any value.
    let units = unsafe { std::slice::from_raw_parts(to.add(HEAD).cast::<Unit>(), head.units) };
    // SAFETY: the same for the notes.
    let notes = unsafe { std::slice::from_raw_parts(to.add(head.notes.0).cast(), head.notes.1 / 4) };
    Ok(Ahead { units, notes })
}

impl Vm {
    /// Maps a file with machine code to its place. The first one for each part counts. `key` is what the code must have been
    /// made for, and `name` the file that an image belongs to, if there is one. Methods do not use the code before they get
    /// their entries.
    pub fn map_ahead(
        &self,
        part: Part,
        path: &Path,
        key: &[u8; 32],
        name: Option<Digest32>,
    ) -> Result<(), Refused> {
        if self.ahead[part as usize].get().is_none() {
            let ahead = map(self.space(), part, path, key, name, self.listing.is_some())?;
            let _ = self.ahead[part as usize].set(ahead);
        }
        Ok(())
    }

    /// Lets the methods of the mapped file use its code. A start image has methods that do so already. Code that was made for
    /// an app takes the place of the platform's, and waits for the [classes that it names](super::kept).
    pub fn enter_ahead(&self, part: Part) {
        let units = self.units_ahead(part);
        self.list_ahead(part);
        if part == Part::App {
            let there: std::collections::HashSet<u32> = self.classes().iter().map(|c| c.id).collect();
            return self.wait_for_classes(units.iter(), |id| there.contains(&id));
        }
        for unit in units {
            let method = self.method_at(unit.method);
            // A method that the compiler refused has a unit without code.
            if method.kind() == Kind::Bytecode as u8 && unit.size.load(Relaxed) != 0 {
                self.enter(method, unit);
            }
        }
    }

    /// Lets the methods of the start image use the code of the image of an app. Those of the app do so already.
    pub(crate) fn enter_app_image(&self) {
        let end = self.space().image_end();
        self.wait_for_classes(self.units_ahead(Part::App).iter().filter(|u| u.method < end), |_| true);
    }

    pub(super) fn units_ahead(&self, part: Part) -> &'static [Unit] {
        self.ahead[part as usize].get().map_or(&[], |a| a.units)
    }
}

impl Vm {
    /// The methods with code in a mapped file.
    pub fn methods_ahead(&self, part: Part) -> Vec<&'static Method> {
        self.units_ahead(part)
            .iter()
            .filter(|u| u.size.load(Relaxed) != 0)
            .map(|u| self.method_at(u.method))
            .collect()
    }

    /// What the code of a mapped file builds on, by the numbers of the methods. It has all methods that ran often.
    pub fn seen_ahead(&self, part: Part) -> Vec<(u32, Vec<Seen>)> {
        let mut words = self.ahead[part as usize].get().map_or(&[][..], |a| a.notes).iter().copied();
        let mut out = Vec::new();
        let mut read = || {
            let (method, calls) = (words.next()?, words.next()?);
            let call = |_| {
                let steps = words.next()?;
                let path = (0..steps).map(|_| Some((words.next()?, words.next()?))).collect::<Option<_>>()?;
                let count = words.next()?;
                let classes = (0..count).map(|_| words.next().map(|id| self.class_at_number(id)));
                Some((path, classes.collect::<Option<_>>()?))
            };
            Some((method, (0..calls).map(call).collect::<Option<_>>()?))
        };
        while let Some(one) = read() {
            out.push(one);
        }
        out
    }

    /// The code of a method in a mapped file, also when the method has newer code.
    pub fn code_ahead(&self, part: Part, method: &Method) -> Option<u32> {
        let now = self.unit_at(method.unit.load(Acquire))?;
        let entries = [Some(now), self.unit_at(now.before)].into_iter().flatten();
        entries.map(|u| u.entry.load(Relaxed)).find(|at| part.has(*at))
    }

    /// The unit of a mapped file whose code has the last start before an offset.
    pub(super) fn ahead_before(&self, offset: u32) -> Option<&'static Unit> {
        let part = if offset <= CODE_APP { Part::Platform } else { Part::App };
        self.ahead[part as usize].get()?.before(offset)
    }
}

impl Ahead {
    /// The last unit whose code starts before an offset.
    pub fn before(&self, offset: u32) -> Option<&'static Unit> {
        let n = self.units.partition_point(|u| u.entry.load(Relaxed) < offset);
        self.units.get(n.checked_sub(1)?)
    }
}
