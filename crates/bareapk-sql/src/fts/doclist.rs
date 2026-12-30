//! Which documents have a word, and at which places in them.

use std::collections::BTreeMap;

use crate::error::{Error, Result};

/// Reads a number. Its low bits come first, unlike in the rest of the file. Gives also its length, or 0 if the data ends
/// in it.
pub(super) fn varint(data: &[u8]) -> (u64, usize) {
    let mut out = 0u64;
    for (i, byte) in data.iter().take(10).enumerate() {
        out |= u64::from(byte & 0x7f).checked_shl(i as u32 * 7).unwrap_or(0);
        if byte & 0x80 == 0 {
            return (out, i + 1);
        }
    }
    (0, 0)
}

pub(super) fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v > 0x7f {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// The places of a word in a document: column and number of the word. No places mean that the document was deleted.
pub(super) type Places = Vec<(u32, u32)>;

/// The documents of a word in the order of their numbers.
pub(super) type Documents = BTreeMap<i64, Places>;

/// Writes places: words of column 0, then for each other column a 1 and its number, and a 0 at the end.
fn write_places(places: &Places, out: &mut Vec<u8>) {
    let (mut column, mut last) = (0, 0);
    for (own, place) in places {
        if *own != column {
            out.push(1);
            put_varint(out, u64::from(*own));
            (column, last) = (*own, 0);
        }
        put_varint(out, u64::from(place - last) + 2);
        last = *place;
    }
    out.push(0);
}

/// Writes the documents of a word. Their numbers are differences.
pub(super) fn write(documents: &Documents, descending: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut last: Option<i64> = None;
    let mut one = |(document, places): (&i64, &Places)| {
        let difference = match last {
            None => *document,
            Some(last) if descending => last.wrapping_sub(*document),
            Some(last) => document.wrapping_sub(last),
        };
        put_varint(&mut out, difference as u64);
        write_places(places, &mut out);
        last = Some(*document);
    };
    if descending {
        documents.iter().rev().for_each(&mut one)
    } else {
        documents.iter().for_each(&mut one)
    }
    out
}

/// Adds the documents of a list. Those that are known already are newer and stay.
pub(super) fn read(mut data: &[u8], descending: bool, out: &mut Documents) -> Result<()> {
    let mut last: Option<i64> = None;
    let number = |data: &mut &[u8]| {
        let (value, len) = varint(data);
        *data = &data[len..];
        if len == 0 { Err(Error::corrupt()) } else { Ok(value) }
    };
    while !data.is_empty() {
        let difference = number(&mut data)? as i64;
        let document = match last {
            None => difference,
            Some(last) if descending => last.wrapping_sub(difference),
            Some(last) => last.wrapping_add(difference),
        };
        last = Some(document);
        let (mut places, mut column, mut place) = (Places::new(), 0, 0u32);
        loop {
            match number(&mut data)? {
                0 => break,
                1 => (column, place) = (number(&mut data)? as u32, 0),
                more => {
                    place = place.wrapping_add((more - 2) as u32);
                    places.push((column, place));
                }
            }
        }
        out.entry(document).or_insert(places);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_come_back() {
        let mut documents = Documents::new();
        documents.insert(-5, vec![(0, 0), (0, 300), (2, 1)]);
        documents.insert(7, vec![(1, 4)]);
        documents.insert(9, Vec::new());
        for descending in [false, true] {
            let mut back = Documents::new();
            read(&write(&documents, descending), descending, &mut back).unwrap();
            assert_eq!(back, documents);
        }
        assert!(read(&[1, 2], false, &mut Documents::new()).is_err());
    }
}
