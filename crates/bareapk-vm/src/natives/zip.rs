//! ZIP archives, for DEX files inside of APKs and for `java.util.zip.ZipFile`.

use std::hash::{BuildHasher, BuildHasherDefault};

use crate::hash::NameHasher;

/// Why an archive cannot be read. The texts are those that Android has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZipError {
    NoEnd,
    Directory,
    /// Programs that read the list in another way could see another entry.
    Twice,
    Name,
    Entry,
    Method,
    Data,
}

impl std::fmt::Display for ZipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ZipError::NoEnd => "Invalid file",
            ZipError::Directory => "Invalid CEN header",
            ZipError::Twice => "Invalid CEN header (duplicate entry name)",
            ZipError::Name => "Invalid CEN header (NUL in entry name)",
            ZipError::Entry => "Invalid LOC header (bad signature)",
            ZipError::Method => "Unsupported compression method",
            ZipError::Data => "Damaged compressed data",
        })
    }
}

/// An entry with borrowed texts.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Entry<'a> {
    pub name: &'a [u8],
    pub extra: &'a [u8],
    pub comment: &'a [u8],
    pub flags: u16,
    pub method: u16,
    /// DOS time and date.
    pub time: u32,
    pub crc: u32,
    pub compressed: u64,
    pub size: u64,
    pub header: u64,
}

/// Where the entries of an archive are. The bytes of the archive stay with the caller, and an entry is read from them when
/// somebody asks for it, because an archive can have many thousands.
#[derive(Default)]
pub(crate) struct Directory {
    /// Start of the list at the end of the archive.
    start: usize,
    /// Places in the list.
    places: Vec<u32>,
    /// Open addressing table with numbers of entries plus one. 0 is free.
    slots: Vec<u32>,
    comment: std::ops::Range<usize>,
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
            let start = usize::try_from(at).ok()?;
            let (mut at, mut places) = (start, Vec::with_capacity((count as usize).min(data.len() / HEADER)));
            for _ in 0..count {
                places.push(u32::try_from(at - start).ok()?);
                at += Entry::read(data, at)?.1;
            }
            Some((start, places))
        };
        let (start, places) = read().ok_or(ZipError::Directory)?;
        let slots = vec![0; (places.len() * 4 / 3 + 1).next_power_of_two()];
        let mut directory = Directory { start, places, slots, comment: end + 22..data.len() };
        for i in 0..directory.places.len() {
            let name = directory.entry(data, i).map_or(&[][..], |e| e.name);
            if name.contains(&0) {
                return Err(ZipError::Name);
            }
            let slot = directory.slot(data, name);
            if directory.slots[slot] != 0 {
                return Err(ZipError::Twice);
            }
            directory.slots[slot] = i as u32 + 1;
        }
        Ok(directory)
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    /// The text at the end of the archive.
    pub fn comment<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        data.get(self.comment.clone()).unwrap_or_default()
    }

    /// The entry with a number. `data` is the archive that the directory was read from.
    pub fn entry<'a>(&self, data: &'a [u8], number: usize) -> Option<Entry<'a>> {
        Entry::read(data, self.start + *self.places.get(number)? as usize).map(|e| e.0)
    }

    pub fn entries<'a>(&self, data: &'a [u8]) -> impl Iterator<Item = Entry<'a>> {
        (0..self.len()).filter_map(move |i| self.entry(data, i))
    }

    /// The slot of a name, or the free one where it belongs. The table is never full.
    fn slot(&self, data: &[u8], name: &[u8]) -> usize {
        let mask = self.slots.len() - 1;
        let mut slot = BuildHasherDefault::<NameHasher>::default().hash_one(name) as usize & mask;
        while self.slots[slot] != 0
            && self.entry(data, self.slots[slot] as usize - 1).is_some_and(|e| e.name != name)
        {
            slot = (slot + 1) & mask;
        }
        slot
    }

    /// The number of the entry with a name.
    pub fn find(&self, data: &[u8], name: &[u8]) -> Option<usize> {
        // A directory that was never read has no table.
        if self.slots.is_empty() {
            return None;
        }
        (self.slots[self.slot(data, name)] as usize).checked_sub(1)
    }
}

/// Bytes of an entry of the list without its texts.
const HEADER: usize = 46;

impl<'a> Entry<'a> {
    /// The entry at a place of the archive, and how many bytes it takes there.
    fn read(data: &'a [u8], at: usize) -> Option<(Self, usize)> {
        let h = data.get(at..).filter(|h| h.starts_with(b"PK\x01\x02"))?;
        let sizes = [u16_at(h, 28)?, u16_at(h, 30)?, u16_at(h, 32)?].map(usize::from);
        let mut from = HEADER;
        let mut part = |n: usize| {
            let p = h.get(from..from + n)?;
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
        Some((e, from))
    }

    /// The bytes of the entry as they are in the file.
    pub fn stored<'b>(&self, archive: &'b [u8]) -> Result<&'b [u8], ZipError> {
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
                /// Less than zero for data without a header.
                const RAW: zlib_rs::InflateConfig = zlib_rs::InflateConfig { window_bits: -15 };
                let (size, mut spare) = (to.len(), [0]);
                // Without any room it does not tell that there is more.
                let to = if size == 0 { &mut spare } else { to };
                let (made, code) = zlib_rs::decompress_slice(to, stored, RAW);
                if code != zlib_rs::ReturnCode::Ok || made.len() != size {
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
        let mut rest = self.extra;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A list of empty entries with these names, without the entries themselves.
    fn list(names: &[&[u8]]) -> Vec<u8> {
        let mut data = Vec::new();
        for name in names {
            let mut head = [0; HEADER];
            head[..4].copy_from_slice(b"PK\x01\x02");
            head[28] = name.len() as u8;
            data.extend(head);
            data.extend(*name);
        }
        let mut end = [0; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[10] = names.len() as u8;
        data.extend(end);
        data
    }

    /// An archive with one entry of these packed bytes, and the entry.
    fn unpacked(packed: &[u8], size: usize) -> Result<Vec<u8>, ZipError> {
        let archive = [&b"PK\x03\x04"[..], &[0; 26], packed].concat();
        let entry = Entry {
            method: 8,
            compressed: packed.len() as u64,
            flags: 0,
            time: 0,
            crc: 0,
            size: size as u64,
            header: 0,
            name: b"",
            extra: b"",
            comment: b"",
        };
        let mut to = vec![1; size];
        entry.unpack(&archive, &mut to).map(|()| to)
    }

    #[test]
    fn entries_have_exactly_their_size() {
        let text: Vec<u8> = (0..200_000u32).flat_map(|n| (n / 7).wrapping_mul(n).to_le_bytes()).collect();
        for len in [0, 1, 300, text.len()] {
            let text = &text[..len];
            for level in [0, 1, 6, 9] {
                let packed = miniz_oxide::deflate::compress_to_vec(text, level);
                assert!(unpacked(&packed, len).is_ok_and(|t| t == text), "{len} {level}");
                assert!(unpacked(&packed, len + 1).is_err(), "{len} {level}: too short");
                assert!(len == 0 || unpacked(&packed, len - 1).is_err(), "{len} {level}: too long");
                assert!(unpacked(&packed[..packed.len() - 1], len).is_err(), "{len} {level}: cut off");
                // Some tools leave bytes behind the end.
                assert!(unpacked(&[&packed[..], b"more"].concat(), len).is_ok_and(|t| t == text));
            }
        }
        assert!(unpacked(&[7; 40], 100).is_err());
    }

    #[test]
    fn a_name_is_there_once_and_whole() {
        let good = list(&[b"one", b"two", b""]);
        let directory = Directory::read(&good).unwrap();
        assert_eq!((directory.len(), directory.find(&good, b"two")), (3, Some(1)));
        assert_eq!(Directory::read(&list(&[b"one", b"two", b"one"])).err(), Some(ZipError::Twice));
        assert_eq!(Directory::read(&list(&[b"one\0.dex"])).err(), Some(ZipError::Name));
    }
}
