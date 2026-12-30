//! Distinguished names and general names as text.

use std::fmt::Write;

use super::der;

/// Short names of the attributes that OpenSSL knows and certificates have.
const ATTRIBUTES: [(&str, &str); 20] = [
    ("2.5.4.3", "CN"),
    ("2.5.4.4", "SN"),
    ("2.5.4.5", "serialNumber"),
    ("2.5.4.6", "C"),
    ("2.5.4.7", "L"),
    ("2.5.4.8", "ST"),
    ("2.5.4.9", "street"),
    ("2.5.4.10", "O"),
    ("2.5.4.11", "OU"),
    ("2.5.4.12", "title"),
    ("2.5.4.13", "description"),
    ("2.5.4.15", "businessCategory"),
    ("2.5.4.17", "postalCode"),
    ("2.5.4.41", "name"),
    ("2.5.4.42", "GN"),
    ("2.5.4.43", "initials"),
    ("2.5.4.46", "dnQualifier"),
    ("1.2.840.113549.1.9.1", "emailAddress"),
    ("0.9.2342.19200300.100.1.25", "DC"),
    ("0.9.2342.19200300.100.1.1", "UID"),
];

/// The text of an ASN.1 string of any kind.
pub(super) fn string(e: &der::Element<'_>) -> Option<String> {
    Some(match e.tag {
        // UTF8String, NumericString, PrintableString, IA5String, VisibleString.
        0x0c | 0x12 | 0x13 | 0x16 | 0x1a => std::str::from_utf8(e.body).ok()?.to_owned(),
        // TeletexString, which in practice is Latin-1.
        0x14 => e.body.iter().map(|b| char::from(*b)).collect(),
        // BMPString.
        0x1e => {
            let units: Vec<u16> =
                e.body.chunks(2).map(|c| c.iter().fold(0, |v, b| v << 8 | u16::from(*b))).collect();
            String::from_utf16(&units).ok()?
        }
        // UniversalString.
        0x1c => {
            let value = |c: &[u8]| char::from_u32(c.iter().fold(0, |v, b| v << 8 | u32::from(*b)));
            e.body.chunks(4).map(value).collect::<Option<String>>()?
        }
        _ => return None,
    })
}

fn escape(out: &mut String, text: &str) {
    let last = text.len().saturating_sub(1);
    for (i, b) in text.bytes().enumerate() {
        match b {
            b',' | b'+' | b'"' | b'\\' | b'<' | b'>' | b';' => {
                out.push('\\');
                out.push(b.into());
            }
            b'#' if i == 0 => out.push_str("\\#"),
            b' ' if i == 0 || i == last => out.push_str("\\ "),
            0x20..=0x7e => out.push(b.into()),
            _ => {
                let _ = write!(out, "\\{b:02X}");
            }
        }
    }
}

/// The relative names of a name, each with its attributes as type and value.
fn parts(name: &[u8]) -> Vec<Vec<(String, String)>> {
    let mut out = Vec::new();
    for set in der::Reader(name).sequence().unwrap_or(der::Reader(&[])) {
        let mut row = Vec::new();
        for pair in der::Reader(set.body) {
            let mut pair = der::Reader(pair.body);
            let (Some(oid), Some(value)) =
                (pair.want(der::OID).and_then(|o| der::oid_text(o.body)), pair.next())
            else {
                continue;
            };
            let known = ATTRIBUTES.iter().find(|a| a.0 == oid);
            let mut text = String::new();
            match (known, string(&value)) {
                (Some(_), Some(s)) => escape(&mut text, &s),
                _ => {
                    text.push('#');
                    value.whole.iter().for_each(|b| {
                        let _ = write!(text, "{b:02X}");
                    });
                }
            }
            row.push((known.map_or(oid, |k| k.1.to_owned()), text));
        }
        out.push(row);
    }
    out
}

fn join(rows: impl Iterator<Item = Vec<(String, String)>>, separator: &str) -> String {
    let row =
        |r: Vec<(String, String)>| r.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("+");
    rows.map(row).collect::<Vec<_>>().join(separator)
}

/// As RFC 2253 writes it: the last part first.
pub(super) fn rfc2253(name: &[u8]) -> String {
    join(parts(name).into_iter().rev(), ",")
}

/// In the order of the certificate, for people.
pub(super) fn one_line(name: &[u8]) -> String {
    join(parts(name).into_iter(), ", ")
}

/// The value of a general name (RFC 5280, 4.2.1.6) in the form that Java gives to its user.
pub(super) enum General {
    Text(String),
    Bytes(Vec<u8>),
}

/// The kind of a general name and its value. None for a value that is not valid.
pub(super) fn general(e: &der::Element<'_>) -> Option<(i32, General)> {
    let kind = i32::from(e.tag & 0x1f);
    let value = match kind {
        1 | 2 | 6 => {
            let text = std::str::from_utf8(e.body).ok()?;
            // A zero byte is an old trick to show one host and mean another.
            if text.contains('\0') {
                return None;
            }
            General::Text(text.to_owned())
        }
        4 => General::Text(rfc2253(der::Reader(e.body).next()?.whole)),
        7 => General::Text(match e.body.len() {
            4 => std::net::Ipv4Addr::from(<[u8; 4]>::try_from(e.body).ok()?).to_string(),
            16 => std::net::Ipv6Addr::from(<[u8; 16]>::try_from(e.body).ok()?).to_string(),
            _ => return None,
        }),
        8 => General::Text(der::oid_text(e.body)?),
        0 | 3 | 5 => General::Bytes(e.whole.to_vec()),
        _ => return None,
    };
    Some((kind, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_escaped() {
        let pair = |oid: &str, tag: u8, v: &[u8]| {
            let oid = der::wrap(der::OID, &[&der::oid_bytes(oid).unwrap()]);
            der::wrap(der::SEQUENCE, &[&oid, &der::wrap(tag, &[v])])
        };
        let set = |parts: &[&[u8]]| der::wrap(der::SET, parts);
        let name = der::wrap(
            der::SEQUENCE,
            &[
                &set(&[&pair("2.5.4.6", 0x13, b"US")]),
                &set(&[&pair("2.5.4.10", 0x0c, "Bäcker, Inc. ".as_bytes()), &pair("2.5.4.11", 0x13, b"#1")]),
                &set(&[&pair("1.2.3", 0x13, b"x")]),
                &set(&[&pair("2.5.4.3", 0x1e, &[0, 65, 0, 66])]),
            ],
        );
        assert_eq!(rfc2253(&name), "CN=AB,1.2.3=#130178,O=B\\C3\\A4cker\\, Inc.\\ +OU=\\#1,C=US");
        assert!(one_line(&name).starts_with("C=US, O="));
        assert_eq!(rfc2253(b"garbage"), "");
    }
}
