//! HEIF and AVIF files. The container is read here. The pictures inside are single frames of a video, so a video
//! decoder has to be given with [`set_still_decoder`].

use std::sync::RwLock;

use super::{FileFormat, PictureError, PictureInfo, Pixels, Raw, icc};
use crate::color::ColorSpace;

/// Decodes one frame. The arguments are the configuration record (`hvcC` or `av1C`) and the data of the frame. The
/// result has width, height, and red, green, blue and alpha for each pixel.
pub type StillDecoder = fn(FileFormat, &[u8], &[u8]) -> Result<(u32, u32, Vec<u8>), String>;

static DECODER: RwLock<Option<StillDecoder>> = RwLock::new(None);

/// Gives the video decoder for HEIF and AVIF files to this crate.
pub fn set_still_decoder(d: StillDecoder) {
    *DECODER.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(d);
}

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

/// The main picture of a file.
struct Item<'a> {
    width: u32,
    height: u32,
    config: &'a [u8],
    data: Vec<u8>,
    space: ColorSpace,
    alpha: bool,
}

fn main_item(b: &[u8]) -> Option<Item<'_>> {
    // The first four bytes of these boxes are version and flags.
    let meta = find(b, b"meta")?.get(4..)?;
    let pitm = find(meta, b"pitm")?;
    let mut r = Reader(pitm, 4);
    let main = r.number(if pitm.first()? == &0 { 2 } else { 4 })?;
    let iprp = find(meta, b"iprp")?;
    let properties: Vec<([u8; 4], &[u8])> = boxes(find(iprp, b"ipco")?).collect();
    let ipma = find(iprp, b"ipma")?;
    let (wide_id, wide_index) = (ipma.first()? > &0, ipma.get(3)? & 1 == 1);
    let mut r = Reader(ipma, 4);
    let mut mine = Vec::new();
    for _ in 0..r.number(4)? {
        let id = r.number(if wide_id { 4 } else { 2 })?;
        for _ in 0..r.number(1)? {
            let v = if wide_index { r.number(2)? & 0x7fff } else { r.number(1)? & 0x7f };
            if id == main {
                mine.extend((v as usize).checked_sub(1).and_then(|i| properties.get(i)).copied());
            }
        }
    }
    let get = |name: &[u8; 4]| mine.iter().find(|p| &p.0 == name).map(|p| p.1);
    let ispe = get(b"ispe")?;
    let mut r = Reader(ispe, 4);
    let (width, height) = (r.number(4)? as u32, r.number(4)? as u32);
    let colr = get(b"colr");
    let space = colr
        .and_then(|c| match c.get(..4)? {
            b"rICC" | b"prof" => icc::parse(&c[4..]),
            b"nclx" => (c.get(4..6)? == [0, 12]).then_some(ColorSpace::DISPLAY_P3),
            _ => None,
        })
        .unwrap_or(ColorSpace::SRGB);
    // A second picture that refers to this one holds the alpha.
    let alpha =
        find(meta, b"iref").and_then(|r| r.get(4..)).is_some_and(|r| boxes(r).any(|x| &x.0 == b"auxl"));
    let data = extents(b, meta, main).unwrap_or_default();
    Some(Item {
        width,
        height,
        config: get(b"hvcC").or_else(|| get(b"av1C")).unwrap_or(&[]),
        data,
        space,
        alpha,
    })
}

/// The bytes of an item, collected from all of its places.
fn extents(b: &[u8], meta: &[u8], item: u64) -> Option<Vec<u8>> {
    let iloc = find(meta, b"iloc")?;
    let version = *iloc.first()?;
    let mut r = Reader(iloc, 4);
    let sizes = r.number(2)?;
    let size = |shift: u32| (sizes >> shift & 15) as usize;
    let (offset, length, base, index) = (size(12), size(8), size(4), if version > 0 { size(0) } else { 0 });
    for _ in 0..r.number(if version < 2 { 2 } else { 4 })? {
        let id = r.number(if version < 2 { 2 } else { 4 })?;
        let method = if version > 0 { r.number(2)? & 15 } else { 0 };
        r.number(2)?;
        let base = r.number(base)?;
        let mut out = Vec::new();
        for _ in 0..r.number(2)? {
            r.number(index)?;
            let (from, len) = ((base + r.number(offset)?) as usize, r.number(length)? as usize);
            if id == item {
                let source = if method == 1 { find(meta, b"idat")? } else { b };
                let end = if len == 0 { source.len() } else { from.checked_add(len)? };
                out.extend_from_slice(source.get(from..end)?);
            }
        }
        if id == item {
            return Some(out);
        }
    }
    None
}

pub(super) fn info(b: &[u8], format: FileFormat) -> Result<PictureInfo, PictureError> {
    let i = main_item(b).ok_or_else(|| PictureError::Broken(format, "there is no main picture".into()))?;
    Ok(PictureInfo {
        format,
        width: i.width,
        height: i.height,
        has_alpha: i.alpha,
        deep: false,
        gray: false,
        space: i.space,
        animated: false,
    })
}

pub(super) fn decode(b: &[u8], format: FileFormat) -> Result<Raw, PictureError> {
    let i = main_item(b).ok_or_else(|| PictureError::Broken(format, "there is no main picture".into()))?;
    let decoder = *DECODER.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(d) = decoder else {
        let what = if format == FileFormat::Avif { "AV1 pictures" } else { "HEVC pictures" };
        return Err(PictureError::Unsupported(format, what));
    };
    if i.config.is_empty() {
        return Err(PictureError::Unsupported(format, "pictures made of tiles"));
    }
    let (width, height, pixels) =
        d(format, i.config, &i.data).map_err(|e| PictureError::Broken(format, e))?;
    if pixels.len() as u64 != width as u64 * height as u64 * 4 {
        return Err(PictureError::Broken(format, "the decoder gave a wrong count of pixels".into()));
    }
    Ok(Raw { width, height, pixels: Pixels::Bytes(pixels), has_alpha: i.alpha, space: i.space, flaw: None })
}
