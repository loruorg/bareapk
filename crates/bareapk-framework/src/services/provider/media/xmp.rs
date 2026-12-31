//! What an XMP packet in a picture or a film says about the document, as columns of the table of files.

use std::ops::Range;

use bareapk_sql::Value;

use super::facts::{Facts, set};
use super::schema;

/// The largest packet that goes into the table. Apps often ask for all columns of all pictures.
const LARGEST: usize = 16 << 10;

/// Columns and the names of their values.
const NAMES: [(&str, &str); 3] = [
    ("document_id", "xmpMM:DocumentID"),
    ("instance_id", "xmpMM:InstanceID"),
    ("original_document_id", "xmpMM:OriginalDocumentID"),
];

/// The names of all values that tell a place begin with this.
const PLACE: &str = "exif:GPS";

pub(super) fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    let first = what.first()?;
    let mut from = 0;
    while let Some(at) = text.get(from..)?.iter().position(|byte| byte == first) {
        if text[from + at..].starts_with(what) {
            return Some(from + at);
        }
        from += at + 1;
    }
    None
}

/// The packet in the beginning of a file.
fn packet(head: &[u8]) -> Option<&str> {
    const END: &[u8] = b"</x:xmpmeta>";
    let rest = &head[find(head, b"<x:xmpmeta")?..];
    std::str::from_utf8(&rest[..find(rest, END)? + END.len()]).ok()
}

/// A value, which can stand as an attribute or as an element.
fn value<'a>(packet: &'a str, name: &str) -> Option<&'a str> {
    packet.match_indices(name).find_map(|(at, _)| {
        let rest = packet[at + name.len()..].trim_start();
        let text = if let Some(rest) = rest.strip_prefix('>') {
            rest.split('<').next()
        } else {
            let rest = rest.strip_prefix('=')?.trim_start();
            let quote = rest.chars().next().filter(|c| "\"'".contains(*c))?;
            rest[1..].split_once(quote).map(|(text, _)| text)
        };
        text.map(str::trim).filter(|text| !text.is_empty())
    })
}

/// Where a packet tells the place: each part with its name, and the value alone.
fn places(packet: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let (mut out, mut from) = (Vec::new(), 0);
    while let Some(at) = packet[from..].find(PLACE).map(|at| from + at) {
        let rest = &packet[at..];
        // An element goes to its end mark, an attribute to its second quote. A packet that breaks off has nothing behind it.
        let (whole, value) = if packet[..at].ends_with('<') {
            let start = rest.find('>').map_or(rest.len(), |open| open + 1);
            // An element without a value is its own end mark.
            let is_empty = rest[..start].ends_with("/>");
            let close = rest[start..].find("</").filter(|_| !is_empty).map_or(rest.len(), |at| start + at);
            let end = rest[close..].find('>').map_or(rest.len(), |end| close + end + 1);
            if is_empty { (at - 1..at + start, at..at) } else { (at - 1..at + end, at + start..at + close) }
        } else {
            let open = rest.find(['"', '\'']).unwrap_or(rest.len());
            let quote = rest[open..].chars().next();
            let start = open + quote.map_or(0, char::len_utf8);
            let close =
                quote.and_then(|quote| rest[start..].find(quote)).map_or(rest.len(), |end| start + end);
            (at..at + (close + 1).min(rest.len()), at + start..at + close)
        };
        from = whole.end;
        out.push((whole, value));
    }
    out
}

/// The packet without the values that tell where a picture was taken.
fn without_place(packet: &str) -> String {
    let (mut out, mut from) = (String::with_capacity(packet.len()), 0);
    for (whole, _) in places(packet) {
        out.push_str(&packet[from..whole.start]);
        from = whole.end;
    }
    out + &packet[from..]
}

/// Where in the beginning of a file its packet has the values that tell the place.
pub(super) fn places_in(head: &[u8]) -> Vec<Range<usize>> {
    let Some(packet) = packet(head) else { return Vec::new() };
    let start = packet.as_ptr() as usize - head.as_ptr() as usize;
    places(packet).into_iter().map(|(_, value)| start + value.start..start + value.end).collect()
}

/// Adds what the beginning of a file says. `kind` is the kind of the file.
pub(super) fn tell(head: &[u8], kind: i64, out: &mut Facts) {
    let Some(packet) = packet(head) else { return };
    for (column, name) in NAMES {
        if let Some(text) = value(packet, name) {
            set(out, column, text);
        }
    }
    // A camera can keep its raw format in a file with the ending of a usual one.
    if let Some(mime) = value(packet, "dc:format").filter(|mime| schema::media_type(mime) == kind) {
        set(out, "mime_type", mime);
    }
    if packet.len() <= LARGEST {
        set(out, "xmp", Value::Blob(without_place(packet).into_bytes().into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: &str = "<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:Description xmpMM:DocumentID=\"xmp.did:1\" \
        xmpMM:OriginalDocumentID = 'A7' exif:GPSLatitude=\"53,50.07N\" exif:Contrast=\"0\">\
        <xmpMM:InstanceID> xmp.iid:2 </xmpMM:InstanceID><exif:GPSLongitude>10,41E</exif:GPSLongitude>\
        <dc:format>image/dng</dc:format></rdf:Description></x:xmpmeta>";

    #[test]
    fn a_packet_tells_the_document() {
        let head = [b"\xff\xd8<x:", PACKET.as_bytes(), b"\xff\x00tail"].concat();
        let mut facts = Facts::new();
        tell(&head, schema::IMAGE, &mut facts);
        let of = |name: &str| facts.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()).unwrap();
        assert_eq!(of("document_id"), Value::from("xmp.did:1"));
        assert_eq!(of("instance_id"), Value::from("xmp.iid:2"));
        assert_eq!(of("original_document_id"), Value::from("A7"));
        assert_eq!(of("mime_type"), Value::from("image/dng"));
        let Value::Blob(kept) = of("xmp") else { panic!("the packet is not kept") };
        let kept = std::str::from_utf8(kept.bytes()).unwrap();
        assert!(kept.contains("exif:Contrast=\"0\"") && kept.contains("<dc:format>"));
        assert!(!kept.contains("GPS") && !kept.contains("53,50") && !kept.contains("10,41"));
        // A film does not get the type of a picture.
        let mut facts = Facts::new();
        tell(&head, schema::VIDEO, &mut facts);
        assert!(facts.iter().all(|(name, _)| *name != "mime_type"));
    }

    #[test]
    fn broken_packets_say_nothing() {
        for head in ["", "<x:xmpmeta", "<x:xmpmeta></x:xmpmet", "\u{e9}<x:xmpmeta>\u{e9}</x:xmpmeta>"] {
            let mut facts = Facts::new();
            tell(head.as_bytes(), schema::IMAGE, &mut facts);
            assert!(facts.iter().all(|(name, _)| *name == "xmp"));
        }
        assert_eq!(without_place("a <exif:GPSLatitude>5"), "a ");
        assert_eq!(without_place("a exif:GPSLatitude=\"5"), "a ");
        assert_eq!(without_place("<exif:GPSStatus/><b>c</b>"), "<b>c</b>");
        let of = |packet: &str| {
            places(packet).into_iter().map(|(_, at)| packet[at].to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(of(PACKET), ["53,50.07N", "10,41E"]);
        assert_eq!(of("exif:GPSLatitude=\"5"), ["5"]);
        assert_eq!(of("exif:GPSLatitude"), [""]);
        let head = [b"\xff\xd8", PACKET.as_bytes()].concat();
        let found: Vec<&[u8]> = places_in(&head).into_iter().map(|at| &head[at]).collect();
        assert_eq!(found, [&b"53,50.07N"[..], b"10,41E"]);
        assert_eq!(value("dc:format=", "dc:format"), None);
        assert_eq!(value("dc:format='", "dc:format"), None);
    }
}
