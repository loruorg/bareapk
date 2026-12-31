//! People as vCards, the files in which programs hand them to each other.

use bareapk_sql::Value;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::super::rows::{Row, text_of};
use super::schema::{
    EMAIL, EVENT, IM, NAME, NICKNAME, NOTE, ORGANIZATION, PHONE, PHOTO, POSTAL, SIP, WEBSITE,
};

/// Bytes of a line of a picture.
const LINE: usize = 72;

/// A value in which only plain signs stand as they are.
fn quoted(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'=' | 0..=31 | 127.. => out += &format!("={byte:02X}"),
            _ => out.push(char::from(byte)),
        }
    }
    out
}

/// Signs with a meaning in a value of several parts.
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace(';', "\\;")
}

/// `parts` are the parts of one value.
fn line(out: &mut String, name: &str, parts: &[String]) {
    if parts.iter().all(String::is_empty) {
        return;
    }
    let value = parts.iter().map(|p| escaped(p)).collect::<Vec<_>>().join(";");
    let is_plain = value.bytes().all(|b| (32..127).contains(&b));
    if is_plain {
        *out += &format!("{name}:{value}\r\n");
    } else {
        let value = quoted(&value.replace("\r\n", "\n").replace('\n', "\r\n"));
        *out += &format!("{name};CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:{value}\r\n");
    }
}

fn number(row: &Row, column: &str) -> i64 {
    text_of(row, column).and_then(|t| t.parse().ok()).unwrap_or(0)
}

/// The name of a kind that somebody has made up.
fn own_kind(row: &Row) -> Option<String> {
    let label: String =
        text_of(row, "data3")?.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    (!label.is_empty()).then(|| format!(";X-{label}"))
}

fn phone_kind(row: &Row) -> String {
    let known = match number(row, "data2") {
        0 => return own_kind(row).unwrap_or_else(|| ";VOICE".into()),
        1 => ";HOME",
        2 => ";CELL",
        3 => ";WORK",
        4 => ";WORK;FAX",
        5 => ";HOME;FAX",
        6 => ";PAGER",
        12 => ";PREF",
        13 => ";FAX",
        17 => ";WORK;CELL",
        18 => ";WORK;PAGER",
        _ => ";VOICE",
    };
    known.into()
}

fn place_kind(row: &Row) -> String {
    match number(row, "data2") {
        1 => ";HOME".into(),
        2 => ";WORK".into(),
        4 if text_of(row, "mimetype").as_deref() == Some(EMAIL) => ";CELL".into(),
        0 => own_kind(row).unwrap_or_default(),
        _ => String::new(),
    }
}

/// The card of the person that all rows are about.
pub(super) fn card(rows: &[Row], with_photo: bool) -> String {
    let mut out = String::from("BEGIN:VCARD\r\nVERSION:2.1\r\n");
    let shown = rows.first().and_then(|row| text_of(row, "display_name")).unwrap_or_default();
    let is = |row: &&Row, kind: &str| text_of(row, "mimetype").as_deref() == Some(kind);
    let parts = |row: &Row, columns: &[&str]| -> Vec<String> {
        columns.iter().map(|c| text_of(row, c).unwrap_or_default()).collect()
    };
    match rows.iter().find(|row| is(row, NAME)) {
        Some(name) => line(&mut out, "N", &parts(name, &["data3", "data2", "data5", "data4", "data6"])),
        None => {
            line(&mut out, "N", &[shown.clone(), String::new(), String::new(), String::new(), String::new()])
        }
    }
    line(&mut out, "FN", std::slice::from_ref(&shown));
    for row in rows {
        let value = parts(row, &["data1"]);
        match text_of(row, "mimetype").as_deref() {
            Some(NICKNAME) => line(&mut out, "X-NICKNAME", &value),
            Some(PHONE) => line(&mut out, &format!("TEL{}", phone_kind(row)), &value),
            Some(EMAIL) => line(&mut out, &format!("EMAIL{}", place_kind(row)), &value),
            Some(POSTAL) => {
                // Box, more, street, city, region, code, country.
                let mut all = parts(row, &["data5", "data6", "data4", "data7", "data8", "data9", "data10"]);
                if all.iter().all(String::is_empty) {
                    all[2].clone_from(&value[0]);
                }
                line(&mut out, &format!("ADR{}", place_kind(row)), &all);
            }
            Some(ORGANIZATION) => {
                let mut firm = parts(row, &["data1", "data5"]);
                firm.retain(|part| !part.is_empty());
                line(&mut out, "ORG", &firm);
                line(&mut out, "TITLE", &parts(row, &["data4"]));
            }
            Some(WEBSITE) => line(&mut out, "URL", &value),
            Some(NOTE) => line(&mut out, "NOTE", &value),
            Some(SIP) => line(&mut out, "X-SIP", &value),
            Some(IM) => {
                const NAMES: [&str; 8] =
                    ["AIM", "MSN", "YAHOO", "SKYPE-USERNAME", "QQ", "GOOGLE-TALK", "ICQ", "JABBER"];
                let name = usize::try_from(number(row, "data5")).ok().and_then(|at| NAMES.get(at));
                if let Some(name) = name {
                    line(&mut out, &format!("X-{name}"), &value);
                }
            }
            // `Event.TYPE_BIRTHDAY`.
            Some(EVENT) if number(row, "data2") == 3 => line(&mut out, "BDAY", &value),
            Some(PHOTO) if with_photo => {
                let bytes = row.iter().find(|(name, _)| name == "data15").map(|(_, value)| value);
                if let Some(Value::Blob(bytes)) = bytes.filter(|b| !b.to_text().is_empty()) {
                    out += "PHOTO;ENCODING=BASE64;JPEG:";
                    let text = STANDARD.encode(bytes.bytes());
                    let (first, rest) = text.split_at(text.len().min(LINE - 27));
                    out += first;
                    for part in rest.as_bytes().chunks(LINE - 1) {
                        out += "\r\n ";
                        out += &String::from_utf8_lossy(part);
                    }
                    out += "\r\n\r\n";
                }
            }
            _ => {}
        }
    }
    out + "END:VCARD\r\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_card() {
        let row = |values: &[(&str, &str)]| -> Row {
            values.iter().map(|(n, v)| ((*n).to_owned(), Value::from(*v))).collect()
        };
        let rows = [
            row(&[("display_name", "Zoë Kay"), ("mimetype", NAME), ("data2", "Zoë"), ("data3", "Kay")]),
            row(&[("mimetype", PHONE), ("data1", "030 1"), ("data2", "2")]),
            row(&[("mimetype", EMAIL), ("data1", "z@x.org"), ("data2", "0"), ("data3", "Club 1")]),
            row(&[("mimetype", ORGANIZATION), ("data1", "A;B"), ("data4", "Boss")]),
            row(&[("mimetype", POSTAL), ("data1", "Main St")]),
        ];
        let expected = "BEGIN:VCARD\r\nVERSION:2.1\r\n\
                        N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Kay;Zo=C3=AB;;;\r\n\
                        FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Zo=C3=AB Kay\r\n\
                        TEL;CELL:030 1\r\nEMAIL;X-Club1:z@x.org\r\nORG:A\\;B\r\nTITLE:Boss\r\n\
                        ADR:;;Main St;;;;\r\nEND:VCARD\r\n";
        assert_eq!(card(&rows, true), expected);
    }

    #[test]
    fn a_picture_has_short_lines() {
        let photo = vec![
            ("mimetype".to_owned(), Value::from(PHOTO)),
            ("data15".to_owned(), Value::Blob(vec![7u8; 100].into())),
        ];
        let text = card(std::slice::from_ref(&photo), true);
        assert!(text.contains("PHOTO;ENCODING=BASE64;JPEG:Bwc") && text.lines().all(|l| l.len() <= LINE));
        assert!(!card(&[photo], false).contains("PHOTO"));
    }
}
