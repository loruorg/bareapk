//! The container of HEIF and AVIF files: items, their properties, and how they refer to each other.

use super::{FileFormat, Orientation, icc};
use crate::color::ColorSpace;

pub(super) fn detect(b: &[u8]) -> Option<FileFormat> {
    if b.get(4..8)? != b"ftyp" {
        return None;
    }
    let len = (u32::from_be_bytes(b.get(..4)?.try_into().ok()?) as usize).min(b.len()).max(12);
    let brands = b.get(8..len)?.as_chunks::<4>().0;
    let has = |names: &[&[u8; 4]]| brands.iter().any(|x| names.contains(&x));
    if has(&[b"avif", b"avis"]) {
        Some(FileFormat::Avif)
    } else if has(&[b"heic", b"heix", b"hevc", b"hevx", b"mif1", b"msf1"]) {
        Some(FileFormat::Heif)
    } else {
        None
    }
}

/// The content of the boxes in a range, with their names.
fn boxes(b: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = b;
    std::iter::from_fn(move || {
        let len = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let name: [u8; 4] = rest.get(4..8)?.try_into().ok()?;
        let (from, len) = match len {
            0 => (8, rest.len()),
            1 => (16, u64::from_be_bytes(rest.get(8..16)?.try_into().ok()?) as usize),
            n => (8, n),
        };
        let content = rest.get(from..len.min(rest.len()))?;
        rest = rest.get(len..).unwrap_or(&[]);
        Some((name, content))
    })
}

fn find<'a>(b: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(b).find(|x| &x.0 == name).map(|x| x.1)
}

struct Reader<'a>(&'a [u8], usize);

impl Reader<'_> {
    fn number(&mut self, bytes: usize) -> Option<u64> {
        let v = self.0.get(self.1..self.1 + bytes)?.iter().fold(0u64, |v, b| v << 8 | u64::from(*b));
        self.1 += bytes;
        Some(v)
    }
}

/// How the numbers of a picture become colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Coding {
    /// `MatrixCoefficients` of H.273.
    pub matrix: u16,
    /// Black is zero and white is the largest number.
    pub full: bool,
}

/// Its kind, the item that has it, and the items that it names.
type Reference = ([u8; 4], u32, Vec<u32>);

/// An open file.
pub(super) struct Container<'a> {
    bytes: &'a [u8],
    meta: &'a [u8],
    properties: Vec<([u8; 4], &'a [u8])>,
    /// Items and the numbers of their properties, in the order of the file.
    owned: Vec<(u32, Vec<usize>)>,
    kinds: Vec<(u32, [u8; 4])>,
    references: Vec<Reference>,
    pub main: u32,
}

impl<'a> Container<'a> {
    pub fn open(bytes: &'a [u8]) -> Option<Container<'a>> {
        // The first four bytes of these boxes are version and flags.
        let meta = find(bytes, b"meta")?.get(4..)?;
        let main = find(meta, b"pitm")?;
        let main = Reader(main, 4).number(if main.first()? == &0 { 2 } else { 4 })? as u32;
        let iprp = find(meta, b"iprp")?;
        let properties = boxes(find(iprp, b"ipco")?).collect();
        let owned = owned_properties(find(iprp, b"ipma")?)?;
        let kinds = find(meta, b"iinf").map(kinds).unwrap_or_default();
        let references = find(meta, b"iref").and_then(references).unwrap_or_default();
        Some(Container { bytes, meta, properties, owned, kinds, references, main })
    }

    pub fn kind(&self, item: u32) -> Option<[u8; 4]> {
        self.kinds.iter().find(|k| k.0 == item).map(|k| k.1)
    }

    fn all_properties(&self, item: u32) -> impl Iterator<Item = &([u8; 4], &'a [u8])> {
        let owned = self.owned.iter().find(|o| o.0 == item).map_or(&[][..], |o| &o.1);
        owned.iter().filter_map(|i| self.properties.get(*i))
    }

    pub fn property(&self, item: u32, name: &[u8; 4]) -> Option<&'a [u8]> {
        self.all_properties(item).find(|p| &p.0 == name).map(|p| p.1)
    }

    /// Width and height of an item.
    pub fn size(&self, item: u32) -> Option<(u32, u32)> {
        let mut r = Reader(self.property(item, b"ispe")?, 4);
        Some((r.number(4)? as u32, r.number(4)? as u32))
    }

    /// The parts of a picture that is a grid.
    pub fn parts(&self, item: u32) -> &[u32] {
        self.references.iter().find(|r| &r.0 == b"dimg" && r.1 == item).map_or(&[], |r| &r.2)
    }

    /// The picture that holds the alpha of another one.
    pub fn alpha(&self, item: u32) -> Option<u32> {
        let is_alpha = |id: u32| {
            let name = self.property(id, b"auxC").unwrap_or_default();
            [&b":alpha"[..], b":auxid:1"].iter().any(|end| name.windows(end.len()).any(|w| w == *end))
        };
        let holders = self.references.iter().filter(|r| &r.0 == b"auxl" && r.2.contains(&item));
        holders.map(|r| r.1).find(|id| is_alpha(*id))
    }

    /// Bits for each channel of an item that is one frame.
    pub fn depth(&self, item: u32) -> u8 {
        if let Some(record) = self.property(item, b"hvcC") {
            return 8 + (record.get(17).copied().unwrap_or(0) & 7);
        }
        match self.property(item, b"av1C").and_then(|r| r.get(2)) {
            Some(flags) if flags & 0x60 == 0x60 => 12,
            Some(flags) if flags & 0x40 != 0 => 10,
            _ => 8,
        }
    }

    /// The colour space, from a profile or from numbers.
    pub fn space(&self, item: u32) -> ColorSpace {
        let of = |c: &[u8]| match c.get(..4)? {
            b"rICC" | b"prof" => icc::parse(&c[4..]),
            b"nclx" => {
                let mut r = Reader(c, 4);
                ColorSpace::from_code_points(r.number(2)? as u16, r.number(2)? as u16)
            }
            _ => None,
        };
        let mut spaces = self.all_properties(item).filter(|p| &p.0 == b"colr").filter_map(|p| of(p.1));
        spaces.next().unwrap_or(ColorSpace::SRGB)
    }

    pub fn coding(&self, item: u32) -> Option<Coding> {
        let is_numbers = |p: &&([u8; 4], &[u8])| &p.0 == b"colr" && p.1.starts_with(b"nclx");
        let mut r = Reader(self.all_properties(item).find(is_numbers)?.1, 8);
        Some(Coding { matrix: r.number(2)? as u16, full: r.number(1)? & 0x80 != 0 })
    }

    /// How the picture is turned to be upright.
    pub fn orientation(&self) -> Orientation {
        let mut out = Orientation::default();
        for (name, content) in self.all_properties(self.main) {
            let value = content.first().copied().unwrap_or(0);
            match name {
                b"irot" => (0..value & 3).for_each(|_| out = out.turned_left()),
                b"imir" => out = out.mirrored(value & 1 == 1),
                _ => {}
            }
        }
        out
    }

    /// The item with the EXIF data.
    pub fn exif(&self) -> Option<Vec<u8>> {
        self.data(self.kinds.iter().find(|k| &k.1 == b"Exif")?.0)
    }

    /// The bytes of an item, collected from all of its places.
    pub fn data(&self, item: u32) -> Option<Vec<u8>> {
        let iloc = find(self.meta, b"iloc")?;
        let version = *iloc.first()?;
        let mut r = Reader(iloc, 4);
        let sizes = r.number(2)?;
        let size = |shift: u32| (sizes >> shift & 15) as usize;
        let index = if version > 0 { size(0) } else { 0 };
        let (offset, length, base) = (size(12), size(8), size(4));
        for _ in 0..r.number(if version < 2 { 2 } else { 4 })? {
            let id = r.number(if version < 2 { 2 } else { 4 })?;
            let method = if version > 0 { r.number(2)? & 15 } else { 0 };
            r.number(2)?;
            let base = r.number(base)?;
            let mut out = Vec::new();
            for _ in 0..r.number(2)? {
                r.number(index)?;
                let from = base.checked_add(r.number(offset)?)? as usize;
                let len = r.number(length)? as usize;
                if id == u64::from(item) {
                    let source = if method == 1 { find(self.meta, b"idat")? } else { self.bytes };
                    let end = if len == 0 { source.len() } else { from.checked_add(len)? };
                    // Files that end too early give what is there.
                    out.extend_from_slice(source.get(from..end.min(source.len()))?);
                }
            }
            if id == u64::from(item) {
                return Some(out);
            }
        }
        None
    }
}

fn owned_properties(ipma: &[u8]) -> Option<Vec<(u32, Vec<usize>)>> {
    let (wide_id, wide_index) = (ipma.first()? > &0, ipma.get(3)? & 1 == 1);
    let mut r = Reader(ipma, 4);
    let mut out = Vec::new();
    for _ in 0..r.number(4)? {
        let id = r.number(if wide_id { 4 } else { 2 })? as u32;
        let mut mine = Vec::new();
        for _ in 0..r.number(1)? {
            let v = if wide_index { r.number(2)? & 0x7fff } else { r.number(1)? & 0x7f };
            // Zero stands for no property.
            mine.extend((v as usize).checked_sub(1));
        }
        out.push((id, mine));
    }
    Some(out)
}

fn kinds(iinf: &[u8]) -> Vec<(u32, [u8; 4])> {
    let start = if iinf.first() == Some(&0) { 6 } else { 8 };
    let kind = |infe: &[u8]| {
        let wide = *infe.first()? > 2;
        let mut r = Reader(infe, 4);
        let id = r.number(if wide { 4 } else { 2 })? as u32;
        r.number(2)?;
        Some((id, infe.get(r.1..r.1 + 4)?.try_into().ok()?))
    };
    boxes(iinf.get(start..).unwrap_or_default()).filter_map(|b| kind(b.1)).collect()
}

fn references(iref: &[u8]) -> Option<Vec<Reference>> {
    let id = if iref.first()? == &0 { 2 } else { 4 };
    let one = |(kind, content): ([u8; 4], &[u8])| {
        let mut r = Reader(content, 0);
        let from = r.number(id)? as u32;
        let count = r.number(2)?;
        Some((kind, from, (0..count).map_while(|_| r.number(id).map(|v| v as u32)).collect()))
    };
    Some(boxes(iref.get(4..)?).filter_map(one).collect())
}

/// The form of a grid: columns, rows, width and height.
pub(super) fn grid(data: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let size = if data.get(1)? & 1 == 1 { 4 } else { 2 };
    let mut r = Reader(data, 2);
    let (rows, columns) = (r.number(1)? as u32 + 1, r.number(1)? as u32 + 1);
    Some((columns, rows, r.number(size)? as u32, r.number(size)? as u32))
}
