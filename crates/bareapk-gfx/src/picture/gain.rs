//! Gain maps in JPEG files: a second picture behind the first one, with its numbers as XMP.

use std::io::Write;
use std::sync::Arc;

use super::{DecodeOptions, Orientation, Target};
use crate::bitmap::Bitmap;
use crate::gain::{GainInfo, GainMap};
use crate::geom::IRect;
use crate::raster::PixelFormat;

const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const PARTS: &[u8] = b"MPF\0";
const NUMBERS: &str = "http://ns.adobe.com/hdr-gain-map/1.0/";

/// The segments of a JPEG file before its pixels: the mark, the place of the content, the content.
fn segments(b: &[u8]) -> impl Iterator<Item = (u8, usize, &[u8])> {
    const SCAN: u8 = 0xda;
    let mut at = 2;
    std::iter::from_fn(move || {
        let head = b.get(at..at + 4).filter(|h| h[0] == 0xff && h[1] != SCAN)?;
        let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let content = b.get(at + 4..at + 2 + length)?;
        let found = (head[1], at + 4, content);
        at += 2 + length;
        Some(found)
    })
}

fn xmp(b: &[u8]) -> Option<&str> {
    let text =
        segments(b).find_map(|(mark, _, content)| content.strip_prefix(XMP).filter(|_| mark == 0xe1))?;
    std::str::from_utf8(text).ok()
}

/// The numbers behind a name, as an attribute or as an element with one or three values.
fn numbers(xmp: &str, prefix: &str, name: &str) -> Option<[f32; 3]> {
    let name = format!("{prefix}:{name}");
    let mut rest = xmp;
    loop {
        rest = &rest[rest.find(&name)? + name.len()..];
        let text = rest.trim_start();
        let value = if let Some(value) = text.strip_prefix('=') {
            let value = value.trim_start();
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            value[1..].split(quote).next()?
        } else if let Some(value) = text.strip_prefix('>') {
            value.split(&format!("</{name}")).next()?
        } else {
            continue;
        };
        let words = value.split(|c: char| c == '<' || c == '>' || c.is_whitespace() || c == ',');
        let found: Vec<f32> = words.filter_map(|w| w.parse().ok()).collect();
        return match found[..] {
            [v] => Some([v; 3]),
            [r, g, b] => Some([r, g, b]),
            _ => None,
        };
    }
}

fn read_numbers(xmp: &str) -> Option<GainInfo> {
    let (before, _) = xmp.split_once(NUMBERS)?;
    let prefix = before.rsplit_once("xmlns:")?.1.split('=').next()?.trim();
    let get = |name: &str| numbers(xmp, prefix, name);
    let or = |name: &str, usual: f32| get(name).unwrap_or([usual; 3]);
    Some(GainInfo {
        ratio_min: or("GainMapMin", 0.0).map(f32::exp2),
        ratio_max: get("GainMapMax")?.map(f32::exp2),
        // The file has the gamma for writing the map.
        gamma: or("Gamma", 1.0).map(|g| 1.0 / g),
        epsilon_sdr: or("OffsetSDR", 1.0 / 64.0),
        epsilon_hdr: or("OffsetHDR", 1.0 / 64.0),
        display_sdr: or("HDRCapacityMin", 0.0)[0].exp2(),
        display_hdr: get("HDRCapacityMax")?[0].exp2(),
    })
}

/// The files that the index of parts names, without the first one.
fn listed_parts(b: &[u8]) -> Option<Vec<&[u8]>> {
    const ENTRIES: u32 = 0xb002;
    let (_, at, content) = segments(b).find(|(mark, _, c)| *mark == 0xe2 && c.starts_with(PARTS))?;
    let (base, index) = (at + PARTS.len(), &content[PARTS.len()..]);
    let little = index.starts_with(b"II");
    let word = |at: usize, size: usize| -> Option<u32> {
        let bytes = index.get(at..at.checked_add(size)?)?;
        let join = |all: u32, v: &u8| all << 8 | u32::from(*v);
        Some(if little { bytes.iter().rev().fold(0, join) } else { bytes.iter().fold(0, join) })
    };
    let list = word(4, 4)? as usize;
    let entry =
        (0..word(list, 2)? as usize).map(|i| list + 2 + i * 12).find(|e| word(*e, 2) == Some(ENTRIES))?;
    let (count, from) = (word(entry + 4, 4)? as usize / 16, word(entry + 8, 4)? as usize);
    let part = |i: usize| {
        let size = word(from + i * 16 + 4, 4)? as usize;
        let start = base.checked_add(word(from + i * 16 + 8, 4)? as usize)?;
        b.get(start..start.checked_add(size)?.min(b.len()))
    };
    Some((1..count.min(16)).filter_map(part).collect())
}

/// The gain map of a JPEG file: the file inside of the file, and its numbers.
fn find(b: &[u8]) -> Option<(&[u8], GainInfo)> {
    let fits = |part: &&[u8]| part.starts_with(&[0xff, 0xd8, 0xff]);
    let read = |part: &'_ [u8]| xmp(part).and_then(read_numbers);
    let listed = listed_parts(b).unwrap_or_default();
    if let Some(found) = listed.into_iter().filter(fits).find_map(|part| Some((part, read(part)?))) {
        return Some(found);
    }
    // Without an index the list of items says how long the map at the end is.
    let list = xmp(b)?.split_once("\"GainMap\"")?.1;
    let length = numbers(list.split("/>").next()?, "Item", "Length")?[0] as usize;
    let part = b.get(b.len().checked_sub(length)?..).filter(fits)?;
    Some((part, read(part)?))
}

/// A map that is the same part of the whole as the picture, with the same scale.
fn made(map: Bitmap, info: GainInfo) -> Arc<GainMap> {
    Arc::new(GainMap::new(Some(map), info))
}

/// The format for the bitmap of a map: shades of gray need only alpha.
fn options(file: &super::PictureInfo) -> DecodeOptions {
    let format = if file.gray { PixelFormat::Alpha8 } else { PixelFormat::Rgba8888 };
    DecodeOptions { format: Some(format), exact: true, ..DecodeOptions::default() }
}

/// The part of a map for a part of a picture.
pub(super) fn part_of_map(part: &IRect, picture: (u32, u32), map: (u32, u32)) -> IRect {
    let k = (map.0 as f32 / picture.0 as f32, map.1 as f32 / picture.1 as f32);
    IRect::new(
        (part.left as f32 * k.0).floor() as i32,
        (part.top as f32 * k.1).floor() as i32,
        (part.right as f32 * k.0).ceil() as i32,
        (part.bottom as f32 * k.1).ceil() as i32,
    )
}

/// Decodes the gain map of a file with the sample size and the region of its picture.
pub(super) fn decode(b: &[u8], size: (u32, u32), o: &DecodeOptions) -> Option<Arc<GainMap>> {
    let (file, info) = find(b)?;
    let map = super::inspect(file).ok()?;
    let own = (map.width, map.height);
    let region =
        o.region.map(|r| part_of_map(&r, size, own).intersect(&IRect::new(0, 0, own.0 as i32, own.1 as i32)));
    let o = DecodeOptions { sample: o.sample, region, ..options(&map) };
    Some(made(super::decode_alone(file, &map, &o).ok()?.bitmap, info))
}

/// Decodes the gain map of a file for a picture that goes to `target`, turned by `turn`. `size` is the one of the
/// upright picture in the file.
pub(super) fn decode_to(
    b: &[u8],
    size: (u32, u32),
    turn: Orientation,
    target: &Target,
) -> Option<Arc<GainMap>> {
    let (file, info) = find(b)?;
    let map = super::inspect(file).ok()?;
    let own = if turn.swaps() { (map.height, map.width) } else { (map.width, map.height) };
    let scaled =
        |own: u32, target: u32, size: u32| ((own as f32 * target as f32 / size as f32).round() as u32).max(1);
    let (width, height) = (scaled(own.0, target.width, size.0), scaled(own.1, target.height, size.1));
    let whole = IRect::new(0, 0, width as i32, height as i32);
    let crop = target
        .crop
        .map(|c| part_of_map(&c, (target.width, target.height), (width, height)).intersect(&whole))
        .filter(|c| !c.is_empty());
    let to = Target { width, height, crop };
    Some(made(super::target::decode_turned(file, &map, turn, &to, &options(&map)).ok()?.bitmap, info))
}

fn joined(values: [f32; 3]) -> String {
    let [r, g, b] = values.map(|v| (v * 1e6).round() / 1e6);
    if r == g && g == b { r.to_string() } else { format!("{r}, {g}, {b}") }
}

/// Writes one value as an attribute, and three as a list, which only an element can have.
fn write_numbers(i: &GainInfo) -> String {
    let all = [
        ("GainMapMin", i.ratio_min.map(f32::log2)),
        ("GainMapMax", i.ratio_max.map(f32::log2)),
        ("Gamma", i.gamma.map(|g| 1.0 / g)),
        ("OffsetSDR", i.epsilon_sdr),
        ("OffsetHDR", i.epsilon_hdr),
        ("HDRCapacityMin", [i.display_sdr.log2(); 3]),
        ("HDRCapacityMax", [i.display_hdr.log2(); 3]),
    ];
    let (mut attributes, mut elements) = (String::new(), String::new());
    for (name, values) in all {
        let text = joined(values);
        if text.contains(',') {
            let items: String = text.split(", ").map(|v| format!("<rdf:li>{v}</rdf:li>")).collect();
            elements += &format!("<hdrgm:{name}><rdf:Seq>{items}</rdf:Seq></hdrgm:{name}>");
        } else {
            attributes += &format!(" hdrgm:{name}=\"{text}\"");
        }
    }
    packet(&format!(
        "<rdf:Description xmlns:hdrgm=\"{NUMBERS}\" hdrgm:Version=\"1.0\"{attributes} \
         hdrgm:BaseRenditionIsHDR=\"False\">{elements}</rdf:Description>"
    ))
}

fn packet(description: &str) -> String {
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         {description}</rdf:RDF></x:xmpmeta>"
    )
}

/// The list of the two files for the XMP of the first one.
fn write_list(length: usize) -> String {
    const ITEMS: &str = "http://ns.google.com/photos/1.0/container/";
    let item = |what: &str, length: &str| {
        format!(
            "<rdf:li rdf:parseType=\"Resource\"><Container:Item Item:Semantic=\"{what}\" \
             Item:Mime=\"image/jpeg\"{length}/></rdf:li>"
        )
    };
    let items = item("Primary", "") + &item("GainMap", &format!(" Item:Length=\"{length}\""));
    packet(&format!(
        "<rdf:Description xmlns:Container=\"{ITEMS}\" xmlns:Item=\"{ITEMS}item/\" xmlns:hdrgm=\"{NUMBERS}\" \
         hdrgm:Version=\"1.0\"><Container:Directory><rdf:Seq>{items}</rdf:Seq></Container:Directory>\
         </rdf:Description>"
    ))
}

/// The index of two parts, with their sizes and the place of the second one, counted from the start of the index.
fn write_index(sizes: [u32; 2], second: u32) -> Vec<u8> {
    const PRIMARY: u32 = 0x3_0000;
    let mut out = PARTS.to_vec();
    out.extend(b"MM\0*\0\0\0\x08\0\x03");
    out.extend(b"\xb0\0\0\x07\0\0\0\x040100");
    out.extend(b"\xb0\x01\0\x04\0\0\0\x01\0\0\0\x02");
    out.extend(b"\xb0\x02\0\x07\0\0\0\x20\0\0\0\x32");
    out.extend([0; 4]);
    for word in [PRIMARY, sizes[0], 0, 0, 0, sizes[1], second, 0] {
        out.extend(word.to_be_bytes());
    }
    out
}

/// Writes a JPEG file with a gain map. `jpeg` writes a bitmap with segments: their numbers and contents.
pub(super) fn encode(
    b: &Bitmap,
    gain: &GainMap,
    jpeg: impl Fn(&Bitmap, &[(u8, Vec<u8>)]) -> Option<Vec<u8>>,
    out: &mut dyn Write,
) -> Option<()> {
    let with_mark = |text: String| [XMP, text.as_bytes()].concat();
    let second = jpeg(&gain.bitmap()?, &[(1, with_mark(write_numbers(&gain.info())))])?;
    let empty = write_index([0; 2], 0);
    let mut first = jpeg(b, &[(1, with_mark(write_list(second.len()))), (2, empty.clone())])?;
    let at = first.windows(empty.len()).position(|w| w == empty)?;
    let sizes = [u32::try_from(first.len()).ok()?, u32::try_from(second.len()).ok()?];
    let start = sizes[0] - (at + PARTS.len()) as u32;
    first[at..at + empty.len()].copy_from_slice(&write_index(sizes, start));
    out.write_all(&first).ok()?;
    out.write_all(&second).ok()
}

#[cfg(test)]
mod tests {
    use super::super::{EncodeFormat, decode_with, encode};
    use super::*;
    use crate::bitmap::ImageInfo;
    use crate::color::Color;

    #[test]
    fn a_file_keeps_its_map() {
        let info = GainInfo {
            ratio_max: [4.0, 2.0, 8.0],
            gamma: [0.5; 3],
            epsilon_sdr: [0.25; 3],
            display_hdr: 5.0,
            ..GainInfo::default()
        };
        for format in [PixelFormat::Alpha8, PixelFormat::Rgba8888] {
            let map = Bitmap::new(ImageInfo::rgba(16, 8).with_format(format)).unwrap();
            map.erase(Color::WHITE);
            let mut b = Bitmap::new(ImageInfo::rgba(64, 32)).unwrap();
            b.gain = Some(made(map, info));
            let mut file = Vec::new();
            assert!(encode(&b, EncodeFormat::Jpeg(90), &mut file));
            let again = decode_with(&file, &DecodeOptions::default()).unwrap();
            let gain = again.gain.unwrap();
            let (map, got) = (gain.bitmap().unwrap(), gain.info());
            assert_eq!((map.width(), map.height(), map.info().format), (16, 8, format));
            let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
            assert!(near(got.ratio_max, info.ratio_max) && near(got.gamma, info.gamma), "{got:?}");
            assert!(near(got.epsilon_sdr, info.epsilon_sdr) && (got.display_hdr - 5.0).abs() < 1e-3);
            // A quarter of the picture has a quarter of the map.
            let region = Some(IRect::new(32, 0, 64, 16));
            let part = decode_with(&file, &DecodeOptions { region, ..DecodeOptions::default() }).unwrap();
            let map = part.gain.unwrap().bitmap().unwrap();
            assert_eq!((map.width(), map.height()), (8, 4));
        }
    }

    #[test]
    fn numbers_as_attributes_and_elements() {
        let text = "a xmlns:g=\"http://ns.adobe.com/hdr-gain-map/1.0/\" g:GainMapMax='2' g:HDRCapacityMax=\"1\">\
                    <g:Gamma><rdf:Seq><rdf:li>1</rdf:li><rdf:li>2</rdf:li><rdf:li>4</rdf:li></rdf:Seq></g:Gamma>";
        let i = read_numbers(text).unwrap();
        assert_eq!((i.ratio_max, i.gamma, i.display_hdr), ([4.0; 3], [1.0, 0.5, 0.25], 2.0));
        assert!(read_numbers("nothing").is_none());
    }
}
