//! Resource bundles: trees of texts, numbers and lists for each language.

use super::data::{Data, Package};

/// An opened file `*.res`.
#[derive(Clone, Copy)]
pub(crate) struct Bundle<'a> {
    data: Data<'a>,
    root: u32,
    keys_top: usize,
    /// Keys at lower places are in this file, the others are shared. Zero if it has none of its own.
    own_keys: usize,
    pool_strings: u32,
    pool_strings16: u32,
    /// Keys and texts that the bundles of a folder share.
    pool: Option<Pool<'a>>,
}

#[derive(Clone, Copy)]
struct Pool<'a> {
    data: Data<'a>,
    keys: usize,
    units: usize,
}

/// A value in a bundle.
#[derive(Clone, Copy)]
pub(crate) struct Node<'a> {
    bundle: Bundle<'a>,
    res: u32,
}

impl<'a> Bundle<'a> {
    pub fn open(p: &'a Package, folder: &str, name: &str) -> Option<Bundle<'a>> {
        let data = p.item(&format!("{folder}{name}.res"))?.body;
        let indexes = data.u32(4);
        let attributes = if indexes & 0xff > 5 { data.u32(4 + 5 * 4) } else { 0 };
        let pool = if attributes & 4 != 0 {
            let data = p.item(&format!("{folder}pool.res"))?.body;
            Some(Pool {
                data,
                keys: (1 + (data.u32(4) & 0xff) as usize) * 4,
                units: data.u32(8) as usize * 4,
            })
        } else {
            None
        };
        let keys_top = data.u32(8) as usize * 4;
        Some(Bundle {
            data,
            root: data.u32(0),
            keys_top,
            own_keys: if keys_top > (1 + (indexes & 0xff) as usize) * 4 { keys_top } else { 0 },
            pool_strings: indexes >> 8 | (attributes & 0xf000) << 12,
            pool_strings16: attributes >> 16,
            pool,
        })
    }

    pub fn root(self) -> Node<'a> {
        Node { bundle: self, res: self.root }
    }

    fn key16(&self, offset: u16) -> &'a [u8] {
        let offset = usize::from(offset);
        match self.pool {
            Some(p) if offset >= self.own_keys => p.data.text(p.keys + offset - self.own_keys),
            _ => self.data.text(offset),
        }
    }

    fn key32(&self, offset: u32) -> &'a [u8] {
        match self.pool {
            Some(p) if offset >> 31 != 0 => p.data.text(p.keys + (offset & 0x7fff_ffff) as usize),
            _ => self.data.text(offset as usize),
        }
    }

    /// The value for one of the short references in 16-bit lists, which only name texts.
    fn wide(&self, r: u16) -> u32 {
        let r = u32::from(r);
        6 << 28 | if r < self.pool_strings16 { r } else { r - self.pool_strings16 + self.pool_strings }
    }
}

impl<'a> Node<'a> {
    fn kind(&self) -> u32 {
        self.res >> 28
    }

    fn offset(&self) -> usize {
        (self.res & 0x0fff_ffff) as usize
    }

    fn with(&self, res: u32) -> Node<'a> {
        Node { bundle: self.bundle, res }
    }

    /// The place of a list: its number of entries, where they start, and whether they have 16 bits.
    fn list(&self) -> Option<(usize, usize, bool)> {
        let (d, b) = (self.bundle.data, &self.bundle);
        let words = self.offset() * 4;
        let units = b.keys_top + self.offset() * 2;
        Some(match self.kind() {
            2 if self.offset() != 0 => {
                let n = usize::from(d.u16(words));
                (n, words + (n + 2) / 2 * 4, false)
            }
            4 if self.offset() != 0 => {
                let n = d.u32(words) as usize;
                (n, words + 4 + n * 4, false)
            }
            5 => {
                let n = usize::from(d.u16(units));
                (n, units + 2 + n * 2, true)
            }
            8 if self.offset() != 0 => (d.u32(words) as usize, words + 4, false),
            9 => (d.u16(units).into(), units + 2, true),
            2 | 4 | 8 => (0, 0, false),
            _ => return None,
        })
    }

    pub fn len(&self) -> usize {
        self.list().map_or(0, |l| l.0)
    }

    pub fn at(&self, i: usize) -> Option<Node<'a>> {
        let (n, start, short) = self.list()?;
        let d = self.bundle.data;
        (i < n).then(|| {
            self.with(if short { self.bundle.wide(d.u16(start + i * 2)) } else { d.u32(start + i * 4) })
        })
    }

    pub fn key(&self, i: usize) -> &'a [u8] {
        let (b, d) = (&self.bundle, self.bundle.data);
        match self.kind() {
            2 => b.key16(d.u16(self.offset() * 4 + 2 + i * 2)),
            4 => b.key32(d.u32(self.offset() * 4 + 4 + i * 4)),
            5 => b.key16(d.u16(b.keys_top + self.offset() * 2 + 2 + i * 2)),
            _ => b"",
        }
    }

    pub fn get(&self, name: &str) -> Option<Node<'a>> {
        let (mut low, mut high) = (0, self.len());
        while low < high {
            let middle = (low + high) / 2;
            match self.key(middle).cmp(name.as_bytes()) {
                std::cmp::Ordering::Equal => return self.at(middle),
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        None
    }

    pub fn iter(self) -> impl Iterator<Item = (&'a [u8], Node<'a>)> {
        (0..self.len()).filter_map(move |i| Some((self.key(i), self.at(i)?)))
    }

    fn long_text(&self, at: usize) -> String {
        let n = self.bundle.data.u32(at) as usize;
        units(self.bundle.data, at + 4, n.min(1 << 20))
    }

    pub fn text(&self) -> Option<String> {
        let b = &self.bundle;
        let i = self.offset();
        match self.kind() {
            0 if i == 0 => Some(String::new()),
            0 => Some(self.long_text(i * 4)),
            6 => {
                let (d, at) = match b.pool {
                    Some(p) if (i as u32) < b.pool_strings => (p.data, p.units + i * 2),
                    _ => (b.data, b.keys_top + (i - b.pool_strings.min(i as u32) as usize) * 2),
                };
                let first = d.u16(at);
                Some(match first {
                    0xdc00..0xdfef => units(d, at + 2, usize::from(first & 0x3ff)),
                    0xdfef..0xdfff => {
                        units(d, at + 4, usize::from(first - 0xdfef) << 16 | usize::from(d.u16(at + 2)))
                    }
                    0xdfff => units(d, at + 6, usize::from(d.u16(at + 2)) << 16 | usize::from(d.u16(at + 4))),
                    _ => {
                        let n = (0..1 << 16).find(|i| d.u16(at + i * 2) == 0).unwrap_or(0);
                        units(d, at, n)
                    }
                })
            }
            _ => None,
        }
    }
}

fn units(d: Data<'_>, at: usize, n: usize) -> String {
    char::decode_utf16((0..n).map(|i| d.u16(at + i * 2))).map(|c| c.unwrap_or('\u{fffd}')).collect()
}

/// The names of the bundles to ask for a locale, the best first: `de_AT`, `de`, `root`.
pub(crate) fn chain(p: &Package, folder: &str, locale: &str) -> Vec<String> {
    let mut name = locale.replace('-', "_");
    let mut names = Vec::new();
    while !name.is_empty() && names.len() < 8 {
        let bundle = Bundle::open(p, folder, &name);
        let special = |key: &str| bundle.and_then(|b| b.root().get(key)?.text());
        if let Some(other) = special("%%ALIAS") {
            name = other;
            continue;
        }
        if bundle.is_some() {
            names.push(name.clone());
        }
        name = match special("%%Parent") {
            Some(parent) => parent,
            None => name.rsplit_once('_').map_or(String::new(), |(n, _)| n.to_string()),
        };
        if name == "root" {
            break;
        }
    }
    names.push("root".into());
    names
}

/// Looks a text up in the bundles of a locale and those that it falls back to.
pub(crate) fn find_text(p: &Package, folder: &str, locale: &str, path: &[&str]) -> Option<String> {
    chain(p, folder, locale).iter().find_map(|name| {
        let mut node = Bundle::open(p, folder, name)?.root();
        for key in path {
            node = node.get(key)?;
        }
        node.text()
    })
}
