//! The boxes of an MP4 file, and what they say about a stream.

use super::super::reader::{Bytes, Reader};
use super::super::{Pictures, Result, Sound, Tags, Track, flac, ogg};
use super::{Part, Stream, table};
use crate::codec::{Codec, Colors};
use crate::pcm::Sample;

pub type Box4 = [u8; 4];

pub struct Place {
    pub name: Box4,
    pub start: u64,
    pub end: u64,
}

/// The box at a place of the file. `None` at the end.
pub fn at(r: &mut Reader, place: u64) -> Result<Option<Place>> {
    let head = r.up_to(place, 16)?;
    let Some(name) = head.get(4..8).and_then(|n| n.first_chunk()) else { return Ok(None) };
    let mut b = Bytes(&head);
    let (short, _) = (b.u32(), b.u32());
    let (used, size) = match short {
        1 => (16, b.u64()),
        // It goes on to the end of the file.
        0 => (8, r.size().map_or(u64::MAX, |s| s - place)),
        n => (8, n.into()),
    };
    if size < used {
        return Ok(None);
    }
    Ok(Some(Place { name: *name, start: place + used, end: place.saturating_add(size) }))
}

/// The boxes inside of a block.
pub fn children(mut block: &[u8]) -> impl Iterator<Item = Part<'_>> {
    std::iter::from_fn(move || {
        let head = block.first_chunk::<8>()?;
        let mut size = Bytes(head).u32() as usize;
        let mut used = 8;
        if size == 1 {
            size = usize::try_from(Bytes(block.get(8..16)?).u64()).ok()?;
            used = 16;
        } else if size == 0 {
            size = block.len();
        }
        if size < used {
            return None;
        }
        let (one, rest) = block.split_at(size.min(block.len()));
        block = rest;
        Some(([head[4], head[5], head[6], head[7]], one.get(used..).unwrap_or_default()))
    })
}

fn find<'a>(block: &'a [u8], path: &[&Box4]) -> Option<&'a [u8]> {
    path.iter().try_fold(block, |b, name| children(b).find(|c| c.0 == **name).map(|c| c.1))
}

const CODE: [u8; 4] = [0, 0, 0, 1];

/// The headers of H.264 with start codes, and the bytes of the length in front of units.
pub fn avc_config(b: &[u8]) -> Option<(Vec<Vec<u8>>, usize)> {
    let length_size = usize::from(b.get(4)? & 3) + 1;
    let mut rest = Bytes(b.get(5..)?);
    let mut group = |mask: u8| {
        let count = rest.u8() & mask;
        let mut out = Vec::new();
        for _ in 0..count {
            let size = rest.u16();
            out.extend(CODE);
            out.extend(rest.take(size.into()));
        }
        out
    };
    Some((vec![group(31), group(255)], length_size))
}

/// The same for H.265, whose headers are one part.
pub fn hevc_config(b: &[u8]) -> Option<(Vec<Vec<u8>>, usize)> {
    let length_size = usize::from(b.get(21)? & 3) + 1;
    let mut rest = Bytes(b.get(22..)?);
    let mut out = Vec::new();
    for _ in 0..rest.u8() {
        rest.u8();
        for _ in 0..rest.u16() {
            let size = rest.u16();
            out.extend(CODE);
            out.extend(rest.take(size.into()));
            if rest.is_empty() {
                break;
            }
        }
    }
    Some((vec![out], length_size))
}

/// The number of a kind of sound, and the header for its decoder.
fn sound_config(b: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut rest = Bytes(b.get(4..)?);
    let (mut kind, mut config) = (0, Vec::new());
    while !rest.is_empty() {
        let tag = rest.u8();
        let mut size = 0;
        for _ in 0..4 {
            let b = rest.u8();
            size = size << 7 | usize::from(b & 0x7f);
            if b & 0x80 == 0 {
                break;
            }
        }
        match tag {
            3 => {
                rest.u16();
                let flags = rest.u8();
                if flags & 0x80 != 0 {
                    rest.u16();
                }
                if flags & 0x40 != 0 {
                    let text = rest.u8();
                    rest.take(text.into());
                }
                if flags & 0x20 != 0 {
                    rest.u16();
                }
            }
            4 => {
                kind = rest.u8();
                rest.take(12);
            }
            5 => config = rest.take(size).to_vec(),
            _ => {
                rest.take(size);
            }
        }
    }
    (kind != 0).then_some((kind, config))
}

/// Reads the kind of a stream with sound.
fn sound(name: &Box4, entry: &[u8], track: &mut Track) -> Option<()> {
    let mut b = Bytes(entry.get(8..)?);
    let version = b.u16();
    b.take(6);
    let (mut channels, mut bits) = (usize::from(b.u16()), u32::from(b.u16()));
    b.u32();
    let mut rate = b.u32() >> 16;
    let mut head = 28;
    let (mut float, mut big) = (false, true);
    if version == 1 {
        head += 16;
    } else if version == 2 {
        b.u32();
        rate = f64::from_bits(b.u64()) as u32;
        channels = b.u32() as usize;
        b.u32();
        bits = b.u32();
        let flags = b.u32();
        (float, big) = (flags & 1 != 0, flags & 2 != 0);
        head += 36;
    }
    let inner = entry.get(head..).unwrap_or_default();
    // Old files have the header one level deeper.
    let part = |want: &Box4| find(inner, &[want]).or_else(|| find(inner, &[b"wave", want]));
    let raw = |bits: u32, float: bool| {
        Some(Codec::Pcm(match (bits, float) {
            (8, _) => Sample::U8,
            (16, _) => Sample::I16,
            (24, _) => Sample::I24,
            (32, false) => Sample::I32,
            (32, true) => Sample::F32,
            _ => return None,
        }))
    };
    match name {
        b"mp4a" => {
            let (kind, config) = sound_config(part(b"esds")?)?;
            track.codec = match kind {
                0x40 | 0x66..=0x68 => Some(Codec::Aac),
                0x69 | 0x6b => Some(Codec::Mp3),
                0xdd => Some(Codec::Vorbis),
                _ => None,
            };
            track.config = if track.codec == Some(Codec::Vorbis) {
                ogg::vorbis_config(&config)?
            } else if config.is_empty() {
                vec![]
            } else {
                vec![config]
            };
        }
        b".mp3" => track.codec = Some(Codec::Mp3),
        b"Opus" => {
            // The same facts as in Ogg, with the highest byte first.
            let d = part(b"dOps")?;
            let mut head = b"OpusHead\x01".to_vec();
            head.push(*d.get(1)?);
            head.extend([*d.get(3)?, d[2], *d.get(7)?, d[6], d[5], d[4], *d.get(9)?, d[8]]);
            head.extend(d.get(10..)?);
            (rate, channels) = (48_000, d[1].into());
            track.config = ogg::opus_config(head);
            track.codec = Some(Codec::Opus);
        }
        b"fLaC" => {
            let info = part(b"dfLa")?.get(8..42)?;
            (rate, channels, bits, _) = flac::facts(info)?;
            track.config = vec![flac::header(info)];
            track.codec = Some(Codec::Flac);
        }
        b"samr" => (track.codec, rate, channels) = (Some(Codec::AmrNb), 8000, 1),
        b"sawb" => (track.codec, rate, channels) = (Some(Codec::AmrWb), 16_000, 1),
        b"alaw" => track.codec = Some(Codec::ALaw),
        b"ulaw" => track.codec = Some(Codec::MuLaw),
        b"sowt" => track.codec = raw(bits, false),
        b"lpcm" if !big => track.codec = raw(bits, float),
        b"ipcm" | b"fpcm" => {
            let p = part(b"pcmC")?;
            if p.get(4) == Some(&1) {
                track.codec = raw(p.get(5).copied().unwrap_or(16).into(), name == b"fpcm");
            }
        }
        b"ac-3" => track.mime = "audio/ac3".into(),
        b"ec-3" => track.mime = "audio/eac3".into(),
        b"alac" => track.mime = "audio/alac".into(),
        _ => {}
    }
    if rate == 0 || channels == 0 {
        return None;
    }
    track.sound = Some(Sound { rate, channels, bits, ..Sound::default() });
    Some(())
}

/// Reads the kind of a stream with pictures.
fn pictures(name: &Box4, entry: &[u8], track: &mut Track) -> Option<usize> {
    let mut size = Bytes(entry.get(24..)?);
    let (width, height) = (size.u16().into(), size.u16().into());
    let inner = entry.get(78..).unwrap_or_default();
    let mut length_size = 0;
    match name {
        b"avc1" | b"avc3" => {
            (track.config, length_size) = avc_config(find(inner, &[b"avcC"])?)?;
            track.codec = Some(Codec::H264);
        }
        b"hvc1" | b"hev1" => {
            (track.config, length_size) = hevc_config(find(inner, &[b"hvcC"])?)?;
            track.codec = Some(Codec::H265);
        }
        b"vp08" => track.codec = Some(Codec::Vp8),
        b"vp09" => track.codec = Some(Codec::Vp9),
        b"av01" => {
            track.config = vec![find(inner, &[b"av1C"])?.to_vec()];
            track.codec = Some(Codec::Av1);
        }
        b"mp4v" => track.mime = "video/mp4v-es".into(),
        b"s263" | b"h263" => track.mime = "video/3gpp".into(),
        b"dvh1" | b"dvhe" => track.mime = "video/dolby-vision".into(),
        _ => {}
    }
    let colors = find(inner, &[b"colr"]).and_then(|c| {
        let c = c.strip_prefix(b"nclx").or(c.strip_prefix(b"nclc"))?;
        let full = c.get(6).is_some_and(|b| b & 0x80 != 0);
        Some(Colors { primaries: *c.get(1)?, transfer: *c.get(3)?, matrix: *c.get(5)?, full })
    });
    track.picture = Some(Pictures { width, height, colors, ..Pictures::default() });
    Some(length_size)
}

/// Degrees to the right, from the matrix of a stream.
fn rotation(matrix: &[u8]) -> u32 {
    let mut b = Bytes(matrix);
    let n: [i32; 5] = std::array::from_fn(|_| b.u32() as i32);
    match (n[0].signum(), n[1].signum(), n[3].signum(), n[4].signum()) {
        (0, 1, -1, 0) => 90,
        (-1, 0, 0, -1) => 180,
        (0, -1, 1, 0) => 270,
        _ => 0,
    }
}

/// Reads a stream. `None` when it has nothing that can be played or named.
pub fn track(trak: &[u8], movie_scale: u32) -> Option<(Track, Stream)> {
    let head = find(trak, &[b"tkhd"])?;
    let wide = head.first() == Some(&1);
    let id = Bytes(head.get(if wide { 20 } else { 12 }..)?).u32();
    let matrix = head.get(if wide { 52 } else { 40 }..).unwrap_or_default();
    let mdhd = find(trak, &[b"mdia", b"mdhd"])?;
    let mut b = Bytes(mdhd.get(if mdhd[0] == 1 { 20 } else { 12 }..)?);
    let scale = b.u32().max(1);
    let duration = if mdhd[0] == 1 { b.u64() } else { b.u32().into() };
    let letters = b.u16();
    let language = (letters != 0)
        .then(|| [10, 5, 0].map(|s| char::from((letters >> s & 31) as u8 + 0x60)).iter().collect::<String>());
    let kind = find(trak, &[b"mdia", b"hdlr"])?.get(8..12)?;
    let stbl = find(trak, &[b"mdia", b"minf", b"stbl"])?;
    let (name, entry) = children(find(stbl, &[b"stsd"])?.get(8..)?).next()?;
    let micros = |steps: u64| (u128::from(steps) * 1_000_000 / u128::from(scale)) as i64;
    let mut track = Track {
        duration: (duration > 0).then(|| micros(duration)),
        language: language.filter(|l| l != "und").or_else(|| Some("und".into())),
        is_default: head.get(3).is_none_or(|flags| flags & 1 != 0),
        ..Track::default()
    };
    let mut length_size = 0;
    match kind {
        b"soun" => sound(&name, entry, &mut track)?,
        b"vide" => {
            length_size = pictures(&name, entry, &mut track)?;
            if let Some(p) = &mut track.picture {
                p.rotation = rotation(matrix);
            }
        }
        b"text" | b"sbtl" | b"subt" => {
            track.mime = match &name {
                b"wvtt" => "text/vtt",
                b"stpp" => "application/ttml+xml",
                _ => "text/3gpp-tt",
            }
            .into();
        }
        _ => return None,
    }
    match track.codec {
        Some(c) => track.mime = c.mime().into(),
        None if track.mime.is_empty() => {
            track.mime =
                format!("application/x-{}", String::from_utf8_lossy(&name).trim().to_ascii_lowercase());
        }
        None => {}
    }
    let mut shift = 0;
    if let Some(list) = find(trak, &[b"edts", b"elst"]) {
        let wide = list[0] == 1;
        let mut b = Bytes(list.get(8..).unwrap_or_default());
        while !b.is_empty() {
            let (length, start) =
                if wide { (b.u64(), b.u64() as i64) } else { (b.u32().into(), i64::from(b.u32() as i32)) };
            b.u32();
            if start >= 0 {
                shift += start;
                // The first frames of sound come only from the encoder.
                if let Some(s) = track.sound.as_mut().filter(|_| length > 0) {
                    s.delay = start as u32;
                    let whole = (u128::from(length) * u128::from(scale) / u128::from(movie_scale)) as u64;
                    s.padding = duration.saturating_sub(start as u64 + whole).min(1 << 16) as u32;
                }
                if length > 0 {
                    track.duration = Some((u128::from(length) * 1_000_000 / u128::from(movie_scale)) as i64);
                }
                break;
            }
            shift -= (i128::from(length) * i128::from(scale) / i128::from(movie_scale)) as i64;
        }
    }
    let stream = Stream {
        id,
        scale,
        shift,
        length_size,
        places: table::read(stbl),
        next: 0,
        defaults: table::Defaults::default(),
    };
    Some((track, stream))
}

/// The time in the header of a film, in seconds since 1970. Files count from 1904, and have 0 when nobody knew it.
pub fn made(header: &[u8]) -> Option<i64> {
    /// Seconds from 1904 to 1970.
    const AHEAD: i64 = 2_082_844_800;
    let mut b = Bytes(header.get(4..)?);
    let time = if header.first() == Some(&1) { b.u64() } else { u64::from(b.u32()) };
    i64::try_from(time).ok()?.checked_sub(AHEAD).filter(|time| *time > 0)
}

/// Texts about the file, in the two forms that programs use.
pub fn texts(udta: &[u8], tags: &mut Tags) {
    if let Some(place) = find(udta, &[b"\xa9xyz"]) {
        let text = place.get(4..).map(|t| String::from_utf8_lossy(t).trim().to_owned());
        // A phone hides the place from some apps with zeros.
        tags.location = text.filter(|text| text.starts_with(['+', '-']));
    }
    let Some(list) = find(udta, &[b"meta"]).and_then(|m| find(m.get(4..)?, &[b"ilst"])) else { return };
    for (name, item) in children(list) {
        let Some(data) = find(item, &[b"data"]).and_then(|d| d.get(8..)) else { continue };
        let text = || Some(String::from_utf8_lossy(data).into_owned()).filter(|t| !t.is_empty());
        let numbers = || {
            let (n, all) = (Bytes(data.get(2..)?).u16(), Bytes(data.get(4..)?).u16());
            (n > 0).then(|| if all > 0 { format!("{n}/{all}") } else { n.to_string() })
        };
        match &name {
            b"\xa9nam" => tags.title = text(),
            b"\xa9ART" => tags.artist = text(),
            b"\xa9alb" => tags.album = text(),
            b"aART" => tags.album_artist = text(),
            b"\xa9wrt" => tags.composer = text(),
            b"\xa9gen" => tags.genre = text(),
            b"\xa9day" => tags.date = text(),
            b"trkn" => tags.track_number = numbers(),
            b"disk" => tags.disc_number = numbers(),
            b"covr" => tags.cover = Some(data.to_vec()),
            _ => {}
        }
    }
}
