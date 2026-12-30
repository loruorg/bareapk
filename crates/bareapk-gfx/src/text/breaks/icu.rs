//! The ICU data file of the platform: a package of small files, and the resource tables in some of them.

use crate::text::font::FontSource;

/// A package such as `icudt72l.dat`. Its list of files is sorted and stays in the file.
#[derive(Clone, Debug)]
pub struct IcuData {
    source: FontSource,
    /// Where the list starts, and how many files it has.
    list: usize,
    count: usize,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The length of the header in front of each file.
fn header(b: &[u8], at: usize) -> Option<usize> {
    (b.get(at + 2..at + 4)? == [0xda, 0x27]).then_some(u16_at(b, at)? as usize)
}

impl IcuData {
    /// `None` when the bytes are no package for little endian computers.
    pub fn new(source: FontSource) -> Option<IcuData> {
        let b = source.bytes();
        let list = header(b, 0)?;
        let count = u32_at(b, list)? as usize;
        // The last entry is there, and with it all others.
        (count <= b.len() / 8 && b.len() >= list + 4 + count * 8).then_some(())?;
        Some(IcuData { source, list, count })
    }

    /// The name of a file without the name of the package, and where its header starts.
    fn entry(&self, i: usize) -> Option<(&[u8], usize)> {
        let b = self.source.bytes();
        let row = self.list + 4 + i * 8;
        let name = b.get(self.list + u32_at(b, row)? as usize..)?;
        let name = &name[..name.iter().position(|c| *c == 0)?];
        let short = name.iter().position(|c| *c == b'/').map_or(name, |at| &name[at + 1..]);
        Some((short, self.list + u32_at(b, row + 4)? as usize))
    }

    /// The content of a file without its header.
    pub fn file(&self, name: &str) -> Option<&[u8]> {
        let (mut low, mut high) = (0, self.count);
        while low < high {
            let middle = usize::midpoint(low, high);
            let (found, at) = self.entry(middle)?;
            match found.cmp(name.as_bytes()) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => {
                    let b = self.source.bytes();
                    let next = if middle + 1 < self.count { self.entry(middle + 1)?.1 } else { b.len() };
                    return b.get(at + header(b, at)?..next);
                }
            }
        }
        None
    }

    /// The text at a path of keys in a resource file, for example `brkitr/ja.res`, `boundaries`, `line`.
    pub fn text(&self, file: &str, path: &[&str]) -> Option<String> {
        let r = Resources { b: self.file(file)? };
        let mut item = u32_at(r.b, 0)?;
        for key in path {
            item = r.get(item, key)?;
        }
        r.text(item)
    }
}

/// A compiled resource bundle.
struct Resources<'a> {
    b: &'a [u8],
}

impl Resources<'_> {
    /// Where the part with 16 bit numbers starts.
    fn short(&self, i: usize) -> Option<u16> {
        let keys_end = u32_at(self.b, 8)? as usize * 4;
        u16_at(self.b, keys_end + i * 2)
    }

    fn key(&self, at: usize, key: &str) -> bool {
        self.b.get(at..at + key.len()).is_some_and(|k| k == key.as_bytes())
            && self.b.get(at + key.len()) == Some(&0)
    }

    fn get(&self, item: u32, key: &str) -> Option<u32> {
        const STRING_V2: u32 = 6 << 28;
        let (kind, at) = (item >> 28, (item & 0x0fff_ffff) as usize);
        match kind {
            2 => {
                let at = at * 4;
                let n = u16_at(self.b, at)? as usize;
                let i = (0..n)
                    .find(|i| u16_at(self.b, at + 2 + i * 2).is_some_and(|k| self.key(k as usize, key)))?;
                let values = at + (2 + n * 2).next_multiple_of(4);
                u32_at(self.b, values + i * 4)
            }
            5 => {
                let n = self.short(at)? as usize;
                let i = (0..n).find(|i| self.short(at + 1 + i).is_some_and(|k| self.key(k as usize, key)))?;
                Some(STRING_V2 | self.short(at + 1 + n + i)? as u32)
            }
            _ => None,
        }
    }

    fn text(&self, item: u32) -> Option<String> {
        let (kind, at) = (item >> 28, (item & 0x0fff_ffff) as usize);
        let units: Vec<u16> = match kind {
            0 => {
                let n = u32_at(self.b, at * 4)? as usize;
                (0..n.min(1 << 16)).map(|i| u16_at(self.b, at * 4 + 4 + i * 2)).collect::<Option<_>>()?
            }
            6 => {
                let first = self.short(at)?;
                // A half pair at the start tells the length. Other texts end with zero.
                let (from, len) = match first {
                    0xdc00..=0xdfee => (at + 1, Some(first as usize & 0x3ff)),
                    0xdfef..=0xdffe => {
                        (at + 2, Some((first as usize - 0xdfef) << 16 | self.short(at + 1)? as usize))
                    }
                    0xdfff => {
                        (at + 3, Some((self.short(at + 1)? as usize) << 16 | self.short(at + 2)? as usize))
                    }
                    _ => (at, None),
                };
                match len {
                    Some(n) => (0..n.min(1 << 16)).map(|i| self.short(from + i)).collect::<Option<_>>()?,
                    None => (from..).map_while(|i| self.short(i).filter(|c| *c != 0)).collect(),
                }
            }
            _ => return None,
        };
        String::from_utf16(&units).ok()
    }
}
