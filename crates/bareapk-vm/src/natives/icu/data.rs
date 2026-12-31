//! The ICU data file of the image and the parts that all users of it share.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// Little-endian numbers of a file. Places outside of it read as zero, so damaged data gives wrong answers and no
/// crash.
#[derive(Clone, Copy)]
pub(crate) struct Data<'a>(pub &'a [u8]);

impl<'a> Data<'a> {
    #[inline]
    pub fn u8(&self, i: usize) -> u8 {
        self.0.get(i).copied().unwrap_or(0)
    }

    #[inline]
    pub fn u16(&self, i: usize) -> u16 {
        self.0.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    }

    #[inline]
    pub fn u32(&self, i: usize) -> u32 {
        self.0.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn from(&self, i: usize) -> Data<'a> {
        Data(self.0.get(i..).unwrap_or(&[]))
    }

    /// `n` numbers with 16 bits. They stay in the file when it has them at an even address, which is usual.
    pub fn words(&self, i: usize, n: usize) -> Cow<'a, [u16]> {
        let there = self.0.get(i..).and_then(|b| b.get(..n * 2));
        match there.map(bytemuck::try_cast_slice) {
            Some(Ok(words)) if cfg!(target_endian = "little") => Cow::Borrowed(words),
            _ => (0..n).map(|k| self.u16(i + k * 2)).collect(),
        }
    }

    /// The same for numbers with 32 bits.
    pub fn longs(&self, i: usize, n: usize) -> Cow<'a, [u32]> {
        let there = self.0.get(i..).and_then(|b| b.get(..n * 4));
        match there.map(bytemuck::try_cast_slice) {
            Some(Ok(longs)) if cfg!(target_endian = "little") => Cow::Borrowed(longs),
            _ => (0..n).map(|k| self.u32(i + k * 4)).collect(),
        }
    }

    /// Bytes up to a zero.
    pub fn text(&self, i: usize) -> &'a [u8] {
        let rest = self.0.get(i..).unwrap_or(&[]);
        &rest[..rest.iter().position(|b| *b == 0).unwrap_or(rest.len())]
    }
}

/// The file `icudt*.dat`: named items, sorted by name.
pub(crate) struct Package {
    bytes: bareapk_mem::MappedFile,
    /// Start of the table of contents.
    toc: usize,
    count: usize,
    /// `icudt72l/`, in front of each name.
    prefix: Vec<u8>,
    /// The folder with tables of character sets that are not in the package.
    tables: PathBuf,
}

impl Package {
    pub fn open(folder: &Path) -> std::io::Result<Package> {
        let damaged = || std::io::Error::other("the ICU data file is damaged");
        // A Mac puts `._name` beside each file that it copies to a disk of another system.
        let is_copy = |p: &Path| p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"._"));
        let is_data = |p: &Path| p.extension().is_some_and(|e| e == "dat") && !is_copy(p);
        let path = std::fs::read_dir(folder)?
            .filter_map(|e| Some(e.ok()?.path()))
            .find(|p| is_data(p))
            .ok_or_else(|| std::io::Error::other(format!("{} has no ICU data file", folder.display())))?;
        // Files of the image do not change while a runtime uses them.
        let bytes = bareapk_mem::MappedFile::open(path)?;
        let d = Data(&bytes);
        let toc = usize::from(d.u16(0));
        if d.0.get(12..16) != Some(b"CmnD") {
            return Err(damaged());
        }
        let count = d.u32(toc) as usize;
        let first = d.text(toc + d.u32(toc + 4) as usize);
        let end = first.iter().position(|b| *b == b'/').ok_or_else(damaged)?;
        let prefix = first[..=end].to_vec();
        Ok(Package { toc, count, prefix, tables: folder.join("tables"), bytes })
    }

    /// The number in the name of the package: 72 for `icudt72l`.
    pub fn major(&self) -> String {
        self.prefix.iter().filter(|b| b.is_ascii_digit()).map(|b| *b as char).collect()
    }

    fn entry(&self, i: usize) -> (&[u8], usize) {
        let d = Data(&self.bytes);
        let row = self.toc + 4 + i * 8;
        (d.text(self.toc + d.u32(row) as usize), self.toc + d.u32(row + 4) as usize)
    }

    /// An item with its header.
    pub fn item(&self, name: &str) -> Option<Item<'_>> {
        let (mut low, mut high) = (0, self.count);
        while low < high {
            let middle = (low + high) / 2;
            let (full, at) = self.entry(middle);
            match full.get(self.prefix.len()..).unwrap_or(b"").cmp(name.as_bytes()) {
                std::cmp::Ordering::Equal => {
                    let d = Data(self.bytes.get(at..)?);
                    let header = usize::from(d.u16(0));
                    let version = d.0.get(20..24)?.try_into().ok()?;
                    return Some(Item { body: d.from(header), version });
                }
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        None
    }
}

impl Package {
    /// The table of a character set, without its header. A platform for a browser has the large ones in files of their own, so
    /// that only those who use one wait for it.
    pub fn table(&self, name: &str) -> Option<Cow<'_, [u8]>> {
        let file = format!("{name}.cnv");
        if let Some(item) = self.item(&file) {
            return Some(Cow::Borrowed(item.body.0));
        }
        let mut bytes = std::fs::read(self.tables.join(file)).ok()?;
        let header = usize::from(Data(&bytes).u16(0)).min(bytes.len());
        bytes.drain(..header);
        Some(Cow::Owned(bytes))
    }

    /// Whether there is a table. It reads none.
    pub fn has_table(&self, name: &str) -> bool {
        let file = format!("{name}.cnv");
        self.item(&file).is_some() || self.tables.join(file).is_file()
    }
}

pub(crate) struct Item<'a> {
    /// What follows the header.
    pub body: Data<'a>,
    /// The version of the contents, for example that of Unicode.
    pub version: [u8; 4],
}

/// A map from characters to 16-bit or 32-bit values.
pub(crate) struct Trie {
    index: Cow<'static, [u16]>,
    /// Empty if the values are behind the index in the same table.
    data: Cow<'static, [u32]>,
    high_start: u32,
    high_value: u32,
}

impl Trie {
    /// Reads a serialized trie. None if it is not one.
    pub fn read(d: Data<'static>) -> Option<Trie> {
        if d.u32(0) != 0x5472_6932 {
            return None;
        }
        let wide = d.u16(4) & 0xf == 1;
        let index_len = usize::from(d.u16(6));
        let data_len = usize::from(d.u16(8)) << 2;
        let high_start = u32::from(d.u16(14)) << 11;
        let words = if wide { index_len } else { index_len + data_len };
        let index = d.words(16, words);
        let data = if wide { d.longs(16 + index_len * 2, data_len) } else { Cow::default() };
        let last = data_len.checked_sub(4)?;
        let high_value = if wide { *data.get(last)? } else { (*index.get(index_len + last)?).into() };
        Some(Trie { index, data, high_start, high_value })
    }

    /// The number of a block of 32 characters. Those with the same number have the same values. None behind the last block.
    #[inline]
    pub fn block(&self, c: u32) -> Option<usize> {
        let at = |i: usize| usize::from(self.index.get(i).copied().unwrap_or(0));
        Some(match c {
            0..0xd800 | 0xdc00..=0xffff => at((c >> 5) as usize),
            // Lead surrogates as code points have a place of their own.
            0xd800..0xdc00 => at((c >> 5) as usize + 320),
            _ if c >= self.high_start => return None,
            _ => at(at(2080 + (c >> 11) as usize) + (c >> 5 & 0x3f) as usize),
        })
    }

    #[inline]
    pub fn get(&self, c: u32) -> u32 {
        let Some(block) = self.block(c) else { return self.high_value };
        let i = (block << 2) + (c & 0x1f) as usize;
        if self.data.is_empty() {
            self.index.get(i).copied().unwrap_or(0).into()
        } else {
            self.data.get(i).copied().unwrap_or(0)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A data file with one item, which is empty.
    pub fn package(name: &str) -> Vec<u8> {
        let mut out = vec![32, 0, 0xda, 0x27, 20, 0, 0, 0, 0, 0, 2, 0];
        out.extend(b"CmnD");
        out.resize(32, 0);
        let name = [b"icudt72l/", name.as_bytes(), &[0]].concat();
        for number in [1, 12, 12 + name.len() as u32] {
            out.extend(number.to_le_bytes());
        }
        out.extend(name);
        out.extend([32, 0]);
        out.resize(out.len() + 30, 0);
        out
    }

    #[test]
    fn an_item_is_found_by_its_name() {
        let folder = std::env::temp_dir().join(format!("bareapk-package-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("icudt72l.dat"), package("one.res")).unwrap();
        let p = Package::open(&folder).unwrap();
        assert!(p.item("one.res").is_some() && p.item("other.res").is_none());
        assert!(p.table("one").is_none() && !p.has_table("one"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
