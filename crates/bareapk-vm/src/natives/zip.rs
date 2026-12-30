//! ZIP archives, for DEX files inside of APKs and for `java.util.zip.ZipFile`.

/// Why an archive cannot be read. The texts are those that Android has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZipError {
    NoEnd,
    Directory,
    Entry,
    Method,
    Data,
}

impl std::fmt::Display for ZipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ZipError::NoEnd => "Invalid file",
            ZipError::Directory => "Invalid CEN header",
            ZipError::Entry => "Invalid LOC header (bad signature)",
            ZipError::Method => "Unsupported compression method",
            ZipError::Data => "Damaged compressed data",
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Entry {
    pub name: Vec<u8>,
    pub extra: Vec<u8>,
    pub comment: Vec<u8>,
    pub flags: u16,
    pub method: u16,
    /// DOS time and date.
    pub time: u32,
    pub crc: u32,
    pub compressed: u64,
    pub size: u64,
    pub header: u64,
}

/// The list at the end of an archive. The bytes of the archive stay with the caller.
#[derive(Default)]
pub(crate) struct Directory {
    pub entries: Vec<Entry>,
    pub comment: Vec<u8>,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

impl Directory {
    pub fn read(data: &[u8]) -> Result<Directory, ZipError> {
        let last = data.len().checked_sub(22).ok_or(ZipError::NoEnd)?;
        let is_end = |i: &usize| {
            data[*i..].starts_with(b"PK\x05\x06")
                && u16_at(data, i + 20).is_some_and(|n| i + 22 + usize::from(n) <= data.len())
        };
        let end = (last.saturating_sub(0xffff)..=last).rev().find(is_end).ok_or(ZipError::NoEnd)?;
        let read = || {
            let mut count = u64::from(u16_at(data, end + 10)?);
            let mut at = u64::from(u32_at(data, end + 16)?);
            // Archives with more than 65535 entries or 4 GB have a second record in front of this one.
            if let Some(locator) = end.checked_sub(20).filter(|l| data[*l..].starts_with(b"PK\x06\x07")) {
                let record = usize::try_from(u64_at(data, locator + 8)?).ok()?;
                if data.get(record..)?.starts_with(b"PK\x06\x06") {
                    count = u64_at(data, record + 32)?;
                    at = u64_at(data, record + 48)?;
                }
            }
            let mut at = usize::try_from(at).ok()?;
            let mut entries = Vec::with_capacity((count as usize).min(data.len() / 46));
            for _ in 0..count {
                let h = data.get(at..).filter(|h| h.starts_with(b"PK\x01\x02"))?;
                let sizes = [u16_at(h, 28)?, u16_at(h, 30)?, u16_at(h, 32)?].map(usize::from);
                let mut from = 46;
                let mut part = |n: usize| {
                    let p = h.get(from..from + n)?.to_vec();
                    from += n;
                    Some(p)
                };
                let (name, extra, comment) = (part(sizes[0])?, part(sizes[1])?, part(sizes[2])?);
                let mut e = Entry {
                    flags: u16_at(h, 8)?,
                    method: u16_at(h, 10)?,
                    time: u32_at(h, 12)?,
                    crc: u32_at(h, 16)?,
                    compressed: u32_at(h, 20)?.into(),
                    size: u32_at(h, 24)?.into(),
                    header: u32_at(h, 42)?.into(),
                    name,
                    extra,
                    comment,
                };
                e.widen();
                at += from;
                entries.push(e);
            }
            Some(entries)
        };
        let entries = read().ok_or(ZipError::Directory)?;
        Ok(Directory { entries, comment: data[end + 22..].to_vec() })
    }

    pub fn find(&self, name: &[u8]) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }
}

impl Entry {
    /// The bytes of the entry as they are in the file.
    pub fn stored<'a>(&self, archive: &'a [u8]) -> Result<&'a [u8], ZipError> {
        let read = || {
            let h =
                archive.get(usize::try_from(self.header).ok()?..).filter(|h| h.starts_with(b"PK\x03\x04"))?;
            let start = 30 + usize::from(u16_at(h, 26)?) + usize::from(u16_at(h, 28)?);
            h.get(start..start.checked_add(usize::try_from(self.compressed).ok()?)?)
        };
        read().ok_or(ZipError::Entry)
    }

    /// Writes the contents of the entry to memory that has exactly their size.
    pub fn unpack(&self, archive: &[u8], to: &mut [u8]) -> Result<(), ZipError> {
        let stored = self.stored(archive)?;
        match self.method {
            0 if stored.len() == to.len() => to.copy_from_slice(stored),
            8 => {
                let parts = std::iter::once(stored);
                let made = miniz_oxide::inflate::decompress_slice_iter_to_slice(to, parts, false, true);
                if made != Ok(to.len()) {
                    return Err(ZipError::Data);
                }
            }
            0 => return Err(ZipError::Data),
            _ => return Err(ZipError::Method),
        }
        Ok(())
    }

    /// Takes large numbers from the extra field, where the header has the largest 32-bit number.
    fn widen(&mut self) {
        let mut rest = &self.extra[..];
        while let (Some(id), Some(len)) = (u16_at(rest, 0), u16_at(rest, 2)) {
            let Some(body) = rest.get(4..4 + usize::from(len)) else { return };
            if id == 1 {
                let mut at = 0;
                for v in [&mut self.size, &mut self.compressed, &mut self.header] {
                    if *v == u64::from(u32::MAX) {
                        let Some(wide) = u64_at(body, at) else { return };
                        *v = wide;
                        at += 8;
                    }
                }
                return;
            }
            rest = &rest[4 + usize::from(len)..];
        }
    }
}
