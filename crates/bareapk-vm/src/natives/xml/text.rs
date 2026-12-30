//! Characters and pieces of text of XML documents.

use super::parser::{Error, INVALID, numbered};

pub(super) fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '_' | ':') || c as u32 >= 0xc0 && !matches!(c, '\u{d7}' | '\u{f7}')
}

pub(super) fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || matches!(c, '-' | '.' | '\u{b7}')
}

pub(super) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

pub(super) fn is_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

/// Text with the ends of lines that XML wants, if all characters are allowed.
pub(super) fn lines(text: &str) -> Result<String, Error> {
    if !text.chars().all(is_char) {
        return Err(INVALID);
    }
    Ok(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.to_owned() })
}

/// Replaces the numbered references in the value of an entity. Those with names wait until it is used.
pub(super) fn numbers(text: &str) -> Result<String, Error> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(n) = rest.find("&#") {
        out.push_str(&rest[..n]);
        let end = rest[n..].find(';').ok_or(INVALID)? + n;
        let c = numbered(&rest[n + 2..end])?;
        // These two would be markup if they came back as themselves.
        match c {
            '&' => out.push_str("&#38;"),
            '<' => out.push_str("&#60;"),
            c => out.push(c),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The place of the `>` that ends a tag. None if it is not there yet.
pub(super) fn end_of_tag(text: &str) -> Result<Option<usize>, Error> {
    let mut quote = None;
    for (i, b) in text.bytes().enumerate().skip(1) {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return Ok(Some(i)),
            (_, b'<') => return Err(INVALID),
            (Some(q), b) if q == b => quote = None,
            _ => {}
        }
    }
    Ok(None)
}

/// The place of the `>` that ends a document type, which can have declarations in brackets.
pub(super) fn end_of_type(text: &str) -> Option<usize> {
    let mut at = 0;
    let mut inside = false;
    while at < text.len() {
        let rest = &text[at..];
        at += match rest.as_bytes()[0] {
            b'>' if !inside => return Some(at),
            b'[' => {
                inside = true;
                1
            }
            b']' => {
                inside = false;
                1
            }
            q @ (b'"' | b'\'') => rest[1..].find(char::from(q))? + 2,
            b'<' if rest.starts_with("<!--") => rest[4..].find("-->")? + 7,
            b'<' if rest.starts_with("<?") => rest.find("?>")? + 2,
            _ => rest.chars().next()?.len_utf8(),
        };
    }
    None
}

pub(super) fn end_of_declaration(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, b) in text.bytes().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return Some(i),
            (Some(q), b) if q == b => quote = None,
            _ => {}
        }
    }
    None
}
