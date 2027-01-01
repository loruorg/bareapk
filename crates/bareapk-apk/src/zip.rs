//! ZIP archives as Android reads them.
//!
//! The central directory is the authority. The encryption flag and the version fields are ignored, and a compression
//! method other than deflate is read as stored, because the platform does the same and some packers depend on it.

use bytes::Bytes;

use crate::{Error, Result, crc, le};

const WHAT: &str = "ZIP archive";

const EOCD: u32 = 0x0605_4b50;
const EOCD_LEN: usize = 22;
const EOCD64: u32 = 0x0606_4b50;
const EOCD64_LOCATOR: u32 = 0x0706_4b50;
const EOCD64_LOCATOR_LEN: usize = 20;
const CENTRAL: u32 = 0x0201_4b50;
const CENTRAL_LEN: usize = 46;
const LOCAL: u32 = 0x0403_4b50;
const LOCAL_LEN: usize = 30;
const FLAG_DESCRIPTOR: u16 = 1 << 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Stored,
    Deflated,
}

/// One file of an archive.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    name_at: u32,
    name_len: u16,
    /// General purpose flags of the central directory.
    pub flags: u16,
    pub method: Method,
    /// The method number as written in the archive.
    pub raw_method: u16,
    pub crc32: u32,
    pub compressed_len: u64,
    pub len: u64,
    pub header_at: u64,
    /// MS-DOS time (low half) and date (high half).
    pub modified: u32,
}

/// An open archive. Clones share the data.
#[derive(Clone, Debug)]
pub struct Archive {
    data: Bytes,
    /// First byte of the central directory. Name positions count from here.
    directory_at: u64,
    directory: Bytes,
    entries: std::sync::Arc<Index>,
}

/// Where the entries are. An entry is read when somebody asks for it, because an APK can have many thousands.
#[derive(Debug)]
struct Index {
    count: usize,
    /// Open addressing table with the places of the entries in the directory, plus one. 0 is free.
    slots: Vec<u32>,
}

fn hash(name: &[u8]) -> usize {
    name.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
        as usize
}

impl Archive {
    pub fn new(data: Bytes) -> Result<Self> {
        let end = End::find(&data)?;
        let bad = |detail: String| Error::malformed(WHAT, detail);
        let directory_end = end.directory_at.checked_add(end.directory_len);
        if directory_end.is_none_or(|e| e > end.at) {
            return Err(bad(format!(
                "the central directory ({} bytes at {}) runs into its end record at {}",
                end.directory_len, end.directory_at, end.at
            )));
        }
        let directory =
            data.slice(end.directory_at as usize..(end.directory_at + end.directory_len) as usize);
        let index = Index::read(&directory, end.count, end.directory_at)?;
        Ok(Self { data, directory_at: end.directory_at, directory, entries: std::sync::Arc::new(index) })
    }

    /// Opens a file of the host.
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Self::new(crate::map_file(path)?)
    }

    /// The bytes of the whole archive.
    pub fn data(&self) -> &Bytes {
        &self.data
    }

    /// Position of the central directory in the file.
    pub fn directory_at(&self) -> u64 {
        self.directory_at
    }

    /// All entries in the order of the central directory.
    pub fn entries(&self) -> Entries<'_> {
        Entries { archive: self, at: 0, left: self.entries.count }
    }

    /// Name of an entry of this archive. Names are bytes; Android expects UTF-8 but does not check.
    pub fn name_bytes(&self, entry: &Entry) -> &[u8] {
        let at = entry.name_at as usize;
        self.directory.get(at..at + usize::from(entry.name_len)).unwrap_or_default()
    }

    pub fn name(&self, entry: &Entry) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(self.name_bytes(entry))
    }

    /// Type and permissions of a file, as Unix has them. None when the archive was made on another system.
    pub fn unix_mode(&self, entry: &Entry) -> Option<u32> {
        // In the header before the name, byte 5 is the system of the maker and bytes 40 and 41 are the mode.
        let header = (entry.name_at as usize).checked_sub(CENTRAL_LEN)?;
        let header = self.directory.get(header..entry.name_at as usize)?;
        const UNIX: u8 = 3;
        (header[5] == UNIX).then(|| u32::from(u16::from_le_bytes([header[40], header[41]])))
    }

    pub fn find(&self, name: &str) -> Option<Entry> {
        self.find_bytes(name.as_bytes())
    }

    pub fn find_bytes(&self, name: &[u8]) -> Option<Entry> {
        let at = self.entries.find(&self.directory, name)?;
        // All entries were read once when the archive was opened.
        Entry::read(&self.directory, at).ok().map(|(entry, _)| entry)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// Position of the contents of an entry in the file. Checks the local header as Android does.
    pub fn content_at(&self, entry: &Entry) -> Result<u64> {
        let bad = |detail: &str| Error::malformed(WHAT, format!("{}: {detail}", self.name(entry)));
        let at = usize::try_from(entry.header_at).map_err(|_| bad("local header is too far away"))?;
        if entry.header_at + LOCAL_LEN as u64 > self.directory_at {
            return Err(bad("local header lies behind the contents"));
        }
        let header = self.data.get(at..at + LOCAL_LEN).ok_or_else(|| bad("local header is cut off"))?;
        if le::u32(header, 0) != Some(LOCAL) {
            return Err(bad("local header has no signature"));
        }
        let field16 = |o| le::u16(header, o).unwrap_or_default();
        let field32 = |o| le::u32(header, o).unwrap_or_default();
        let (name_len, extra_len) = (usize::from(field16(26)), usize::from(field16(28)));
        let name_at = at + LOCAL_LEN;
        if self.data.get(name_at..name_at + name_len) != Some(self.name_bytes(entry)) {
            return Err(bad("the local header has another name"));
        }
        if field16(6) & FLAG_DESCRIPTOR == 0 {
            let small = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
            let (compressed, len) = (field32(18), field32(22));
            let same = |local: u32, central: u64| local == small(central) || local == u32::MAX;
            if field32(14) != entry.crc32 || !same(compressed, entry.compressed_len) || !same(len, entry.len)
            {
                return Err(bad("the local header has other sizes"));
            }
        }
        let content = (name_at + name_len + extra_len) as u64;
        if content.checked_add(self.stored_len(entry)).is_none_or(|end| end > self.directory_at) {
            return Err(bad("contents are cut off"));
        }
        Ok(content)
    }

    fn stored_len(&self, entry: &Entry) -> u64 {
        match entry.method {
            Method::Deflated => entry.compressed_len,
            Method::Stored => entry.len,
        }
    }

    /// The bytes of an entry as they are in the file, without a copy.
    pub fn raw(&self, entry: &Entry) -> Result<Bytes> {
        let at = self.content_at(entry)? as usize;
        Ok(self.data.slice(at..at + self.stored_len(entry) as usize))
    }

    /// The contents of an entry. A stored entry is not copied.
    pub fn read(&self, entry: &Entry) -> Result<Bytes> {
        let raw = self.raw(entry)?;
        match entry.method {
            Method::Stored => Ok(raw),
            Method::Deflated => {
                let bad = |detail: String| Error::malformed(WHAT, format!("{}: {detail}", self.name(entry)));
                // A deflate stream grows at most 1032 times, so a larger number is a lie that must not cost memory.
                if entry.len > (raw.len() as u64).saturating_mul(1032) {
                    return Err(bad(format!("{} bytes cannot hold {}", raw.len(), entry.len)));
                }
                let out = miniz_oxide::inflate::decompress_to_vec_with_limit(&raw, entry.len as usize)
                    .map_err(|e| bad(format!("deflate stream: {e}")))?;
                if out.len() as u64 != entry.len {
                    return Err(bad(format!("holds {} bytes instead of {}", out.len(), entry.len)));
                }
                Ok(Bytes::from(out))
            }
        }
    }

    /// The contents of an entry that stays in use for long. They are mapped where the system can do that, also when they are
    /// compressed.
    pub fn map(&self, entry: &Entry) -> Result<Bytes> {
        if entry.method == Method::Stored {
            return self.raw(entry);
        }
        #[cfg(target_family = "wasm")]
        return self.read(entry);
        #[cfg(not(target_family = "wasm"))]
        {
            let len = usize::try_from(entry.len).unwrap_or(usize::MAX);
            let unpack = || self.read(entry).map(Vec::from);
            bareapk_mem::unpacked(&self.name(entry), entry.crc32, len, unpack).map(Bytes::from_owner)
        }
    }

    /// The contents of an entry, compared with their checksum.
    pub fn read_checked(&self, entry: &Entry) -> Result<Bytes> {
        let data = self.read(entry)?;
        let found = crc::crc32(&data);
        if found != entry.crc32 {
            return Err(Error::malformed(
                WHAT,
                format!("{}: checksum is {found:08x}, not {:08x}", self.name(entry), entry.crc32),
            ));
        }
        Ok(data)
    }

    /// Writes the contents of an entry piece by piece and compares their checksum, for a file that would need much memory.
    pub fn unpack(&self, entry: &Entry, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        use miniz_oxide::inflate::stream::{InflateState, inflate};
        use miniz_oxide::{DataFormat, MZFlush, MZStatus};
        const PIECE: usize = 256 << 10;
        let raw = self.raw(entry).map_err(std::io::Error::other)?;
        let bad = |detail: &str| {
            std::io::Error::other(Error::malformed(WHAT, format!("{}: {detail}", self.name(entry))))
        };
        let (mut found, mut len) = (0, 0);
        let mut write = |data: &[u8]| {
            found = crc::crc32_more(found, data);
            len += data.len() as u64;
            out.write_all(data)
        };
        match entry.method {
            Method::Stored => raw.chunks(PIECE).try_for_each(&mut write)?,
            Method::Deflated => {
                let mut state = InflateState::new_boxed(DataFormat::Raw);
                let (mut input, mut buffer) = (&raw[..], vec![0; PIECE]);
                loop {
                    let step = inflate(&mut state, input, &mut buffer, MZFlush::None);
                    input = &input[step.bytes_consumed..];
                    write(&buffer[..step.bytes_written])?;
                    match step.status {
                        Ok(MZStatus::StreamEnd) => break,
                        Ok(_) if step.bytes_consumed + step.bytes_written > 0 => {}
                        _ => return Err(bad("damaged deflate stream")),
                    }
                }
            }
        }
        if (found, len) != (entry.crc32, entry.len) {
            return Err(bad("its size or its checksum is wrong"));
        }
        Ok(())
    }

    pub fn read_name(&self, name: &str) -> Result<Bytes> {
        self.read(&self.find(name).ok_or_else(|| Error::not_found("ZIP entry", name))?)
    }

    /// Whether the contents can be mapped in place: stored, and on a multiple of `align` bytes.
    pub fn is_mappable(&self, entry: &Entry, align: u64) -> Result<bool> {
        Ok(entry.method == Method::Stored && self.content_at(entry)?.is_multiple_of(align))
    }

    /// Stored entries that miss their alignment: `.so` files need `page` bytes, others need 4.
    pub fn misaligned(&self, page: u64) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        for entry in self.entries().filter(|e| e.method == Method::Stored && e.len > 0) {
            let align = if self.name_bytes(&entry).ends_with(b".so") { page } else { 4 };
            if !self.content_at(&entry)?.is_multiple_of(align) {
                out.push(entry);
            }
        }
        Ok(out)
    }
}

/// The entries of an archive, one after the other.
#[derive(Clone, Debug)]
pub struct Entries<'a> {
    archive: &'a Archive,
    at: usize,
    left: usize,
}

impl Iterator for Entries<'_> {
    type Item = Entry;

    fn next(&mut self) -> Option<Entry> {
        self.left = self.left.checked_sub(1)?;
        // All entries were read once when the archive was opened.
        let (entry, next) = Entry::read(&self.archive.directory, self.at).ok()?;
        self.at = next;
        Some(entry)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Entries<'_> {}

/// Why an entry of the central directory cannot be read.
enum Flaw {
    Cut,
    Signature,
}

impl Index {
    fn read(directory: &[u8], count: u64, directory_at: u64) -> Result<Self> {
        let cut =
            |n: usize| Error::malformed(WHAT, format!("central directory ends in entry {n} of {count}"));
        // Each entry takes at least CENTRAL_LEN bytes, so the count of a damaged file cannot reserve too much.
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        if count > directory.len() / CENTRAL_LEN || directory.len() >= u32::MAX as usize {
            return Err(cut(directory.len() / CENTRAL_LEN));
        }
        let mut index = Self { count, slots: vec![0; (count * 4 / 3 + 1).next_power_of_two()] };
        let mut at = 0;
        for n in 0..count {
            let (entry, next) = Entry::read(directory, at).map_err(|flaw| match flaw {
                Flaw::Cut => cut(n),
                Flaw::Signature => {
                    Error::malformed(WHAT, format!("entry {n} of the central directory has no signature"))
                }
            })?;
            if entry.header_at >= directory_at {
                return Err(Error::malformed(WHAT, format!("entry {n} starts behind the central directory")));
            }
            index.add(directory, at)?;
            at = next;
        }
        Ok(index)
    }

    /// The slot of a name, or the free one where it belongs. The table is never full.
    fn slot(&self, directory: &[u8], name: &[u8]) -> usize {
        let mask = self.slots.len() - 1;
        let mut slot = hash(name) & mask;
        while self.slots[slot] != 0 && name_at(directory, self.slots[slot] as usize - 1) != name {
            slot = (slot + 1) & mask;
        }
        slot
    }

    fn add(&mut self, directory: &[u8], at: usize) -> Result<()> {
        let name = name_at(directory, at);
        let slot = self.slot(directory, name);
        if self.slots[slot] != 0 {
            let name = String::from_utf8_lossy(name).into_owned();
            return Err(Error::malformed(WHAT, format!("two entries have the name {name}")));
        }
        self.slots[slot] = at as u32 + 1;
        Ok(())
    }

    fn find(&self, directory: &[u8], name: &[u8]) -> Option<usize> {
        (self.slots[self.slot(directory, name)] as usize).checked_sub(1)
    }
}

/// The name of the entry at a place of the directory.
fn name_at(directory: &[u8], at: usize) -> &[u8] {
    let len = usize::from(le::u16(directory, at + 28).unwrap_or_default());
    directory.get(at + CENTRAL_LEN..at + CENTRAL_LEN + len).unwrap_or_default()
}

impl Entry {
    /// The entry at a place of the central directory, and the place of the next one.
    fn read(directory: &[u8], at: usize) -> std::result::Result<(Self, usize), Flaw> {
        let header = directory.get(at..at + CENTRAL_LEN).ok_or(Flaw::Cut)?;
        if le::u32(header, 0) != Some(CENTRAL) {
            return Err(Flaw::Signature);
        }
        let field16 = |o| le::u16(header, o).unwrap_or_default();
        let field32 = |o| le::u32(header, o).unwrap_or_default();
        let (name_len, extra_len, comment_len) = (field16(28), field16(30), field16(32));
        let extra_at = at + CENTRAL_LEN + usize::from(name_len);
        let next = extra_at + usize::from(extra_len) + usize::from(comment_len);
        if next > directory.len() {
            return Err(Flaw::Cut);
        }
        let raw_method = field16(10);
        let mut entry = Self {
            name_at: (at + CENTRAL_LEN) as u32,
            name_len,
            flags: field16(8),
            method: if raw_method == 8 { Method::Deflated } else { Method::Stored },
            raw_method,
            crc32: field32(16),
            compressed_len: field32(20).into(),
            len: field32(24).into(),
            header_at: field32(42).into(),
            modified: field32(12),
        };
        entry.read_zip64(&directory[extra_at..extra_at + usize::from(extra_len)]);
        Ok((entry, next))
    }

    /// Takes the 64-bit sizes from the extra field, for each 32-bit field that is full.
    fn read_zip64(&mut self, mut extra: &[u8]) {
        while let (Some(tag), Some(len)) = (le::u16(extra, 0), le::u16(extra, 2)) {
            let end = (4 + usize::from(len)).min(extra.len());
            if tag == 1 {
                let mut at = 4;
                for field in [&mut self.len, &mut self.compressed_len, &mut self.header_at] {
                    if *field == u64::from(u32::MAX) {
                        let Some(value) = le::u64(&extra[..end], at) else { return };
                        *field = value;
                        at += 8;
                    }
                }
                return;
            }
            extra = &extra[end..];
        }
    }

    pub fn is_dir(&self, archive: &Archive) -> bool {
        archive.name_bytes(self).ends_with(b"/")
    }
}

/// What the end records say about the central directory.
struct End {
    at: u64,
    count: u64,
    directory_len: u64,
    directory_at: u64,
}

impl End {
    fn find(data: &[u8]) -> Result<Self> {
        let bad = |detail: &str| Error::malformed(WHAT, detail.to_owned());
        let last = data.len().checked_sub(EOCD_LEN).ok_or_else(|| bad("shorter than its end record"))?;
        let first = last.saturating_sub(usize::from(u16::MAX));
        let at = (first..=last)
            .rev()
            .find(|&at| le::u32(data, at) == Some(EOCD))
            .ok_or_else(|| bad("no end record; this is not a ZIP file"))?;
        let field16 = |o| le::u16(data, at + o).unwrap_or_default();
        let field32 = |o| le::u32(data, at + o).unwrap_or_default();
        let mut end = Self {
            at: at as u64,
            count: field16(10).into(),
            directory_len: field32(12).into(),
            directory_at: field32(16).into(),
        };
        let full = field16(10) == u16::MAX || field32(12) == u32::MAX || field32(16) == u32::MAX;
        if full
            && let Some(locator) = at.checked_sub(EOCD64_LOCATOR_LEN)
            && le::u32(data, locator) == Some(EOCD64_LOCATOR)
        {
            let at64 = le::u64(data, locator + 8).unwrap_or_default();
            let start = usize::try_from(at64).map_err(|_| bad("64-bit end record is too far away"))?;
            if at64 >= locator as u64 || le::u32(data, start) != Some(EOCD64) {
                return Err(bad("64-bit end record is missing"));
            }
            let field = |o| le::u64(data, start + o).ok_or_else(|| bad("64-bit end record is cut off"));
            end = Self { at: at64, count: field(32)?, directory_len: field(40)?, directory_at: field(48)? };
        }
        Ok(end)
    }
}

#[cfg(test)]
mod tests;
