//! Texts and pictures in front of an MP3 or AAC file.

use super::Tags;

fn seven_bits(b: &[u8]) -> u32 {
    b.iter().fold(0, |n, b| n << 7 | u32::from(b & 0x7f))
}

/// Length of the tags at the start of a file, or zero.
pub fn length(head: &[u8]) -> u64 {
    match head.first_chunk::<10>() {
        Some(h) if h.starts_with(b"ID3") && h[3] < 0xff => {
            let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
            10 + u64::from(seven_bits(&h[6..])) + footer
        }
        _ => 0,
    }
}

fn text(kind: u8, bytes: &[u8]) -> String {
    let wide = |big: bool, b: &[u8]| {
        let units = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| if big { u16::from_be_bytes(*c) } else { u16::from_le_bytes(*c) });
        String::from_utf16_lossy(&units.take_while(|u| *u != 0).collect::<Vec<_>>())
    };
    match kind {
        1 if bytes.starts_with(&[0xfe, 0xff]) => wide(true, &bytes[2..]),
        1 => wide(false, bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes)),
        2 => wide(true, bytes),
        3 => String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or_default()).into_owned(),
        _ => bytes.iter().take_while(|b| **b != 0).map(|b| char::from(*b)).collect(),
    }
}

/// The picture in a frame: its kind, a type and a text come first.
fn picture(body: &[u8], old: bool) -> Option<Vec<u8>> {
    let (&kind, rest) = body.split_first()?;
    let rest = if old { rest.get(3..)? } else { &rest[rest.iter().position(|b| *b == 0)? + 1..] };
    let rest = rest.get(1..)?;
    let end = if kind == 1 || kind == 2 {
        2 * rest.as_chunks::<2>().0.iter().position(|c| *c == [0, 0])? + 2
    } else {
        rest.iter().position(|b| *b == 0)? + 1
    };
    Some(rest[end..].to_vec()).filter(|p| !p.is_empty())
}

/// Reads the tags at the start of `data`.
pub fn read(data: &[u8]) -> Tags {
    let mut tags = Tags::default();
    let end = (length(data) as usize).min(data.len());
    let Some(version) = data.get(3).copied().filter(|_| end > 10) else { return tags };
    let old = version == 2;
    let (name_size, head) = if old { (3, 6) } else { (4, 10) };
    let mut rest = &data[10..end];
    if data[5] & 0x40 != 0 && rest.len() > 4 {
        // A second header, which has nothing for us.
        let size = if version == 4 {
            seven_bits(&rest[..4])
        } else {
            u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) + 4
        };
        rest = rest.get(size as usize..).unwrap_or_default();
    }
    while rest.len() > head && rest[0] != 0 {
        let (name, after) = rest.split_at(name_size);
        let size = match version {
            2 => after[..3].iter().fold(0, |n, b| n << 8 | u32::from(*b)),
            4 => seven_bits(&after[..4]),
            _ => u32::from_be_bytes([after[0], after[1], after[2], after[3]]),
        } as usize;
        let Some(body) = rest.get(head..head + size) else { break };
        rest = &rest[head + size..];
        let read = || body.split_first().map(|(kind, t)| text(*kind, t)).filter(|t| !t.is_empty());
        match name {
            b"TIT2" | b"TT2" => tags.title = read(),
            b"TPE1" | b"TP1" => tags.artist = read(),
            b"TALB" | b"TAL" => tags.album = read(),
            b"TPE2" | b"TP2" => tags.album_artist = read(),
            b"TCOM" | b"TCM" => tags.composer = read(),
            b"TCON" | b"TCO" => tags.genre = read(),
            b"TYER" | b"TDRC" | b"TYE" => tags.date = read(),
            b"TRCK" | b"TRK" => tags.track_number = read(),
            b"TPOS" | b"TPA" => tags.disc_number = read(),
            b"APIC" | b"PIC" if tags.cover.is_none() => tags.cover = picture(body, old),
            _ => {}
        }
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_of_all_kinds() {
        let mut body = Vec::new();
        let mut add = |name: &[u8], data: &[u8]| {
            body.extend(name);
            body.extend((data.len() as u32).to_be_bytes());
            body.extend([0, 0]);
            body.extend(data);
        };
        add(b"TIT2", b"\0Caf\xe9");
        add(b"TPE1", b"\x01\xff\xfeZ\0o\0\xeb\0");
        add(b"TALB", "\u{3}Straße".as_bytes());
        add(b"APIC", b"\0image/png\0\x03\0\x89PNG");
        body.extend([0; 20]);
        let mut file = b"ID3\x03\0\0\0\0\0".to_vec();
        file.push(body.len() as u8);
        file.extend(&body);
        let tags = read(&file);
        assert_eq!(length(&file), 10 + body.len() as u64);
        assert_eq!(tags.title.as_deref(), Some("Café"));
        assert_eq!(tags.artist.as_deref(), Some("Zoë"));
        assert_eq!(tags.album.as_deref(), Some("Straße"));
        assert_eq!(tags.cover.as_deref(), Some(&b"\x89PNG"[..]));
        assert_eq!(read(&file[..30]).title.as_deref(), Some("Café"));
    }
}
