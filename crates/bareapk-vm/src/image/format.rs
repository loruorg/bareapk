//! The file of a start image: a head, then sections that start at multiples of 64 KB.
//!
//! All numbers are little-endian. The head has 4096 bytes:
//!
//! | Offset | Bytes | Contents |
//! |---|---|---|
//! | 0 | 8 | `BareVMi` and a zero |
//! | 8 | 4 | version of the format |
//! | 12 | 4 | number of sections |
//! | 16 | 32 | the [`Key`] |
//! | 48 | 32 | digest of the file with machine code, or zeros if the image has no entries into code |
//! | 80 | 8 | length of that file |
//! | 88 | 8 | length of this file |
//! | 128 | 32 for each | sections: kind, place, length, checksum (4 bytes each), offset in the file (8), zeros (8) |
//! | 4092 | 4 | CRC-32 of everything before |
//!
//! A session checks the head and the lengths. The checksums of the sections are for the maker, who reads the file again
//! before it gets its name: a session that computed them would touch every page.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use bareapk_os::patiently;

const MAGIC: &[u8; 8] = b"BareVMi\0";
/// Changes with each change of this format or of the structures in the sections.
pub const VERSION: u32 = 1;
const HEAD: usize = 4096;
const FIRST_SECTION: usize = 128;
const SECTION: usize = 32;
const MOST_SECTIONS: usize = (HEAD - 4 - FIRST_SECTION) / SECTION;
/// Sections start at multiples of this, in the file and in memory. Windows maps files at this grain, and no page is larger.
pub const ALIGN: u32 = 0x1_0000;

/// Names all that the contents depend on: the platform, the program, the processor and the settings of the maker. It is a
/// SHA-256 digest.
pub type Key = [u8; 32];

/// The file with machine code that the methods in an image have entries into.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Code {
    pub digest: [u8; 32],
    pub length: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Kind {
    /// Places of the things that the runtime looks for first.
    Roots = 1,
    /// Classes, methods, fields and names.
    Classes = 2,
    /// What the indexes in the DEX files stand for.
    Resolved = 3,
    /// Small objects.
    Heap = 4,
    /// Objects that have pages of their own.
    Large = 5,
    /// A bit for each object of the heap section.
    Starts = 6,
    /// Hash tables for the names of classes and for strings.
    Names = 7,
    /// Methods and fields of an app, whose classes lie in a section of their own.
    Members = 8,
}

impl Kind {
    fn of(n: u32) -> Option<Kind> {
        use Kind::*;
        [Roots, Classes, Resolved, Heap, Large, Starts, Names, Members].into_iter().find(|k| *k as u32 == n)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Section {
    pub kind: Kind,
    /// Where it goes, as an offset in the memory range of the runtime.
    pub place: u32,
    pub length: u32,
    pub checksum: u32,
    /// Where it lies in the file.
    pub offset: u64,
}

/// Why a file is not used. In each case it is made again.
#[derive(Debug)]
pub enum Refused {
    Io(io::Error),
    /// It is from another platform, program or processor, or from another version of the format.
    Old,
    /// The text names the part.
    Damaged(&'static str),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Io(e) => write!(f, "the start image cannot be read: {e}"),
            Refused::Old => f.write_str("the start image is for another platform or program"),
            Refused::Damaged(part) => write!(f, "the start image is damaged: {part}"),
        }
    }
}

impl std::error::Error for Refused {}

impl From<io::Error> for Refused {
    fn from(e: io::Error) -> Self {
        Refused::Io(e)
    }
}

/// A checked head.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Head {
    pub code: Option<Code>,
    pub sections: Vec<Section>,
}

impl Head {
    pub fn section(&self, kind: Kind) -> Option<&Section> {
        self.sections.iter().find(|s| s.kind == kind)
    }
}

/// An open file whose head was checked.
#[derive(Debug)]
pub struct ImageFile {
    pub file: File,
    pub head: Head,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

fn digest_at(b: &[u8], at: usize) -> [u8; 32] {
    std::array::from_fn(|i| b.get(at + i).copied().unwrap_or(0))
}

fn read_head(b: &[u8; HEAD], key: &Key, file_length: u64) -> Result<Head, Refused> {
    if &b[..8] != MAGIC {
        return Err(Refused::Damaged("it does not begin as one"));
    }
    if u32_at(b, 8) != VERSION {
        return Err(Refused::Old);
    }
    if crc32fast::hash(&b[..HEAD - 4]) != u32_at(b, HEAD - 4) {
        return Err(Refused::Damaged("the head"));
    }
    if digest_at(b, 16) != *key {
        return Err(Refused::Old);
    }
    if u64_at(b, 88) != file_length {
        return Err(Refused::Damaged("its length"));
    }
    let count = u32_at(b, 12) as usize;
    if count > MOST_SECTIONS {
        return Err(Refused::Damaged("the number of sections"));
    }
    let mut sections: Vec<Section> = Vec::with_capacity(count);
    for i in 0..count {
        let at = FIRST_SECTION + i * SECTION;
        let s = Section {
            kind: Kind::of(u32_at(b, at)).ok_or(Refused::Damaged("the kind of a section"))?,
            place: u32_at(b, at + 4),
            length: u32_at(b, at + 8),
            checksum: u32_at(b, at + 12),
            offset: u64_at(b, at + 16),
        };
        let aligned = s.place.is_multiple_of(ALIGN) && s.offset.is_multiple_of(ALIGN.into());
        let in_file = s.offset >= HEAD as u64
            && s.offset.checked_add(s.length.into()).is_some_and(|end| end <= file_length);
        if !aligned || !in_file || s.place.checked_add(s.length).is_none() {
            return Err(Refused::Damaged("the place of a section"));
        }
        let apart = |a: &Section, b: &Section| a.place + a.length <= b.place || b.place + b.length <= a.place;
        if sections.iter().any(|o| o.kind == s.kind || !apart(o, &s)) {
            return Err(Refused::Damaged("two sections in one place"));
        }
        sections.push(s);
    }
    let digest = digest_at(b, 48);
    let code = (digest != [0; 32]).then(|| Code { digest, length: u64_at(b, 80) });
    Ok(Head { code, sections })
}

/// Opens an image and checks its head. The contents of the sections are not read.
pub fn open(path: &Path, key: &Key) -> Result<ImageFile, Refused> {
    // A maker can put another one in its place at this moment.
    let mut file = patiently(|| File::open(path))?;
    let length = file.metadata()?.len();
    let mut head = [0; HEAD];
    match file.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Err(Refused::Damaged("its length")),
        Err(e) => return Err(e.into()),
    }
    Ok(ImageFile { head: read_head(&head, key, length)?, file })
}

impl ImageFile {
    /// Compares each section with its checksum. That reads the whole file.
    pub fn check_contents(&mut self) -> Result<(), Refused> {
        let mut buffer = vec![0; ALIGN as usize];
        for s in &self.head.sections {
            self.file.seek(SeekFrom::Start(s.offset))?;
            let mut hash = crc32fast::Hasher::new();
            let mut left = s.length as usize;
            while left > 0 {
                let part = &mut buffer[..left.min(ALIGN as usize)];
                self.file.read_exact(part)?;
                hash.update(part);
                left -= part.len();
            }
            if hash.finalize() != s.checksum {
                return Err(Refused::Damaged("the contents of a section"));
            }
        }
        Ok(())
    }
}

/// One section for [`write`]: its kind, its place, and its bytes.
pub type Part<'a> = (Kind, u32, &'a [u8]);

fn invalid(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}

/// Writes an image under a name of its own, reads it again, and then gives it its real name in one step. So nobody sees half
/// a file, and of two makers that work at the same time the last one wins with a complete file.
pub fn write(path: &Path, key: &Key, code: Option<Code>, parts: &[Part<'_>]) -> Result<(), Refused> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = path.file_name().ok_or_else(|| invalid("the start image needs a file name"))?;
    let mut own = name.to_os_string();
    own.push(format!(".{}-{}.new", bareapk_mem::process_id(), NEXT.fetch_add(1, Relaxed)));
    let own: PathBuf = path.with_file_name(own);
    let done = write_new(&own, key, code, parts)
        .and_then(|()| open(&own, key)?.check_contents())
        .and_then(|()| give_name(&own, path, key));
    if done.is_err() {
        // The first error counts. A file that stays behind has a name that nobody opens.
        let _ = std::fs::remove_file(&own);
    }
    done
}

fn give_name(own: &Path, path: &Path, key: &Key) -> Result<(), Refused> {
    // Windows keeps the name of a file that a session has mapped. If that file is a good one, it does the same service.
    let is_good = || open(path, key).and_then(|mut there| there.check_contents()).is_ok();
    patiently(|| std::fs::rename(own, path).or_else(|e| if is_good() { Ok(()) } else { Err(e) }))?;
    if own.exists() {
        patiently(|| std::fs::remove_file(own))?;
    }
    Ok(())
}

fn write_new(path: &Path, key: &Key, code: Option<Code>, parts: &[Part<'_>]) -> Result<(), Refused> {
    if parts.len() > MOST_SECTIONS {
        return Err(invalid("too many sections").into());
    }
    let mut head = [0u8; HEAD];
    let mut put = |at: usize, bytes: &[u8]| head[at..at + bytes.len()].copy_from_slice(bytes);
    let mut end = u64::from(ALIGN);
    let mut offsets = Vec::with_capacity(parts.len());
    for (i, (kind, place, bytes)) in parts.iter().enumerate() {
        let length = u32::try_from(bytes.len()).map_err(|_| invalid("a section over 4 GB"))?;
        let row = FIRST_SECTION + i * SECTION;
        for (n, v) in [*kind as u32, *place, length, crc32fast::hash(bytes)].into_iter().enumerate() {
            put(row + n * 4, &v.to_le_bytes());
        }
        put(row + 16, &end.to_le_bytes());
        offsets.push(end);
        end = (end + u64::from(length)).next_multiple_of(ALIGN.into());
    }
    put(0, MAGIC);
    put(8, &VERSION.to_le_bytes());
    put(12, &(parts.len() as u32).to_le_bytes());
    put(16, key);
    if let Some(code) = code {
        put(48, &code.digest);
        put(80, &code.length.to_le_bytes());
    }
    put(88, &end.to_le_bytes());
    let checksum = crc32fast::hash(&head[..HEAD - 4]);
    head[HEAD - 4..].copy_from_slice(&checksum.to_le_bytes());
    let mut file = File::create_new(path)?;
    file.write_all(&head)?;
    for ((_, _, bytes), offset) in parts.iter().zip(offsets) {
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)?;
    }
    // The last page is complete, so that a mapping of it never ends inside of the file's last block.
    file.set_len(end)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Key = [7; 32];

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("bareapk-image-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample(path: &Path) {
        let (classes, heap) = (vec![1; 70_000], vec![2; 5]);
        let code = Code { digest: [9; 32], length: 12 };
        let parts: [Part<'_>; 3] = [
            (Kind::Classes, 0x10_0000, &classes),
            (Kind::Heap, 0x1000_0000, &heap),
            (Kind::Starts, 0x2000_0000, &[3; 8]),
        ];
        write(path, &KEY, Some(code), &parts).unwrap();
    }

    #[test]
    fn comes_back_as_written() {
        let folder = Folder::new("whole");
        let path = folder.0.join("image");
        sample(&path);
        let mut image = open(&path, &KEY).unwrap();
        image.check_contents().unwrap();
        assert_eq!(image.head.code, Some(Code { digest: [9; 32], length: 12 }));
        let heap = image.head.section(Kind::Heap).unwrap();
        assert_eq!((heap.place, heap.length, heap.offset), (0x1000_0000, 5, 0x3_0000));
        assert!(image.head.section(Kind::Names).is_none());
        assert!(matches!(open(&path, &[8; 32]), Err(Refused::Old)));
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1, "no other file stays");
    }

    #[test]
    fn damage_is_found() {
        let folder = Folder::new("damaged");
        let path = folder.0.join("image");
        sample(&path);
        let good = std::fs::read(&path).unwrap();
        // Each byte of the head counts, also those that are zero.
        let head: [u8; HEAD] = good[..HEAD].try_into().unwrap();
        assert!(read_head(&head, &KEY, good.len() as u64).is_ok());
        for at in 0..HEAD {
            let mut bad = head;
            bad[at] ^= 0x10;
            assert!(read_head(&bad, &KEY, good.len() as u64).is_err(), "byte {at}");
        }
        for length in [0, 1, HEAD - 1, HEAD, good.len() - 1] {
            std::fs::write(&path, &good[..length]).unwrap();
            assert!(matches!(open(&path, &KEY), Err(Refused::Damaged(_))), "{length} bytes");
        }
        let mut bad = good.clone();
        bad[0x1_0000 + 65_000] ^= 1;
        std::fs::write(&path, &bad).unwrap();
        assert!(open(&path, &KEY).unwrap().check_contents().is_err());
    }

    #[test]
    fn sections_do_not_overlap() {
        let folder = Folder::new("overlap");
        let path = folder.0.join("image");
        let bytes = vec![0; 0x1_0001];
        let wrong: [&[Part<'_>]; 3] = [
            &[(Kind::Classes, 0x10_0000, &bytes), (Kind::Names, 0x11_0000, &bytes)],
            &[(Kind::Classes, 0x10_0000, &bytes), (Kind::Classes, 0x20_0000, &bytes)],
            &[(Kind::Classes, 0x10_0001, &bytes)],
        ];
        for parts in wrong {
            assert!(write(&path, &KEY, None, parts).is_err());
            assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 0);
        }
    }

    #[test]
    fn makers_do_not_disturb_each_other() {
        let folder = Folder::new("many");
        let path = folder.0.join("image");
        sample(&path);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| (0..8).for_each(|_| sample(&path)));
            }
            s.spawn(|| {
                for _ in 0..200 {
                    open(&path, &KEY).unwrap().check_contents().unwrap();
                }
            });
        });
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1);
    }
}
