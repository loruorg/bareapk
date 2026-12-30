//! Encodings of documents.

/// The text of a document. The encodings that matter for files of apps are known here.
pub(super) fn decode(body: &[u8], mime: &str, default: &str) -> String {
    let named = |text: &str| {
        let rest = text.to_ascii_lowercase();
        let at = rest.find("charset=")? + 8;
        let end = |c: char| !(c.is_ascii_alphanumeric() || "-_:.".contains(c));
        let name = rest[at..].trim_start_matches(['"', '\'']);
        Some(name.split(end).next().unwrap_or_default().to_owned())
    };
    if let Some(rest) = body.strip_prefix(b"\xef\xbb\xbf") {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let wide = |body: &[u8], little: bool| {
        let unit = |p: &[u8]| {
            if little { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) }
        };
        String::from_utf16_lossy(&body.chunks_exact(2).map(unit).collect::<Vec<_>>())
    };
    if let Some(rest) = body.strip_prefix(b"\xff\xfe") {
        return wide(rest, true);
    }
    if let Some(rest) = body.strip_prefix(b"\xfe\xff") {
        return wide(rest, false);
    }
    let start = String::from_utf8_lossy(&body[..body.len().min(1024)]);
    let name = named(mime).or_else(|| named(&start)).unwrap_or_else(|| default.to_ascii_lowercase());
    let is_latin =
        matches!(name.as_str(), "iso-8859-1" | "latin1" | "windows-1252" | "us-ascii" | "ascii" | "cp1252");
    // A text that says that it is of the old kind and is one of the new kind is found often.
    if !is_latin || std::str::from_utf8(body).is_ok() {
        return String::from_utf8_lossy(body).into_owned();
    }
    const HIGH: [u16; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152,
        0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122,
        0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    let units = body
        .iter()
        .map(|b| if (0x80..0xa0).contains(b) { HIGH[usize::from(b - 0x80)] } else { u16::from(*b) });
    String::from_utf16_lossy(&units.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(decode(b"\xef\xbb\xbfa", "text/html", "utf-8"), "a");
        assert_eq!(decode(b"\xff\xfea\0", "text/html", "utf-8"), "a");
        assert_eq!(decode(b"caf\xe9 \x80", "text/html; charset=ISO-8859-1", "utf-8"), "café €");
        assert_eq!(
            decode("<meta charset=latin1>é".as_bytes(), "text/html", "utf-8"),
            "<meta charset=latin1>é"
        );
        assert_eq!(
            decode(b"<meta charset=\"windows-1252\">\xfc", "", "utf-8"),
            "<meta charset=\"windows-1252\">ü"
        );
    }
}
