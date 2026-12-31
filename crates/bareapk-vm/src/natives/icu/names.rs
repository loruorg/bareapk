//! Names of characters, from the file `unames.icu`.
//!
//! The names of 32 characters are one group, with their lengths in front. Bytes of a name stand for words from a table, for
//! themselves, or announce a second byte. Ideographs and Hangul syllables have rules in place of names.

use super::data::{Data, Package};

/// Characters in a group.
const GROUP: u32 = 32;
/// In the table of words: the byte stands for itself, and the word has two bytes.
const ITSELF: u16 = 0xffff;
const TWO_BYTES: u16 = 0xfffe;

/// The name of a character as Unicode has it. None if it has none, or if the data is damaged.
pub fn name(p: &Package, c: u32) -> Option<String> {
    let d = p.item("unames.icu")?.body;
    let [words, groups, names, rules] = [0, 4, 8, 12].map(|at| d.u32(at) as usize);
    let text = by_rule(d, rules, c).or_else(|| listed(d, words, groups, names, c));
    // Control characters have no name of their own. For other ones Java code makes one from the block.
    let is_control = matches!(c, 0..0x20 | 0x7f..0xa0);
    text.filter(|text| !text.is_empty()).or_else(|| is_control.then(|| format!("<control-{c:04X}>")))
}

fn by_rule(d: Data<'_>, rules: usize, c: u32) -> Option<String> {
    let mut at = rules + 4;
    for _ in 0..d.u32(rules).min(1000) {
        let (first, last, kind, count) = (d.u32(at), d.u32(at + 4), d.u8(at + 8), usize::from(d.u8(at + 9)));
        if !(first..=last).contains(&c) {
            at += usize::from(d.u16(at + 10));
            continue;
        }
        let mut out = Vec::new();
        if kind == 0 {
            out.extend(d.text(at + 12));
            out.extend(format!("{c:0count$X}").bytes());
            return String::from_utf8(out).ok();
        }
        // The number of the character has one digit for each part of the name, and each place has its own base.
        let bases: Vec<u32> = (0..count).map(|i| d.u16(at + 12 + i * 2).into()).collect();
        let mut digits = vec![0; count];
        let mut rest = c - first;
        for (digit, base) in digits.iter_mut().zip(&bases).skip(1).rev() {
            *digit = rest.checked_rem(*base)?;
            rest /= base;
        }
        *digits.first_mut()? = rest;
        let mut part = at + 12 + count * 2;
        out.extend(d.text(part));
        part += out.len() + 1;
        for (digit, base) in digits.iter().zip(&bases) {
            for n in 0..*base {
                let word = d.text(part);
                part += word.len() + 1;
                if n == *digit {
                    out.extend(word);
                }
            }
        }
        return String::from_utf8(out).ok();
    }
    None
}

fn listed(d: Data<'_>, words: usize, groups: usize, names: usize, c: u32) -> Option<String> {
    // Rows of three numbers, sorted by the first.
    let row = |i: usize| groups + 2 + i * 6;
    let (mut low, mut high) = (0, usize::from(d.u16(groups)));
    while low < high {
        let middle = (low + high) / 2;
        if u32::from(d.u16(row(middle))) < c / GROUP { low = middle + 1 } else { high = middle }
    }
    if low >= usize::from(d.u16(groups)) || u32::from(d.u16(row(low))) != c / GROUP {
        return None;
    }
    let mut at = names + (usize::from(d.u16(row(low) + 2)) << 16 | usize::from(d.u16(row(low) + 4)));
    // Lengths below 12 have four bits. Others have eight: two ones, then six bits that count from 12.
    let mut half = false;
    let mut next = |at: &mut usize| {
        let byte = d.u8(*at);
        half = !half;
        if half {
            return byte >> 4;
        }
        *at += 1;
        byte & 15
    };
    let mut lengths = [0usize; GROUP as usize];
    for length in &mut lengths {
        let bits = next(&mut at);
        *length = if bits < 12 { bits.into() } else { usize::from((bits & 3) << 4 | next(&mut at)) + 12 };
    }
    if half {
        at += 1;
    }
    let line = (c % GROUP) as usize;
    at += lengths[..line].iter().sum::<usize>();
    let bytes: Vec<u8> = (at..at + lengths[line]).map(|i| d.u8(i)).collect();
    let count = usize::from(d.u16(16));
    let word = |i: usize| if i < count { d.u16(18 + i * 2) } else { ITSELF };
    let mut out = Vec::new();
    let mut bytes = bytes.into_iter();
    while let Some(b) = bytes.next() {
        let place = match word(b.into()) {
            TWO_BYTES => word(usize::from(b) << 8 | usize::from(bytes.next()?)),
            place => place,
        };
        match place {
            // Other names of the character follow.
            ITSELF if b == b';' => break,
            ITSELF => out.push(b),
            place => out.extend(d.text(words + usize::from(place))),
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_by_list_and_by_rule() {
        let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
            eprintln!("skipped: BAREAPK_IMAGE is not set");
            return;
        };
        let p = Package::open(&std::path::Path::new(&image).join("icu")).unwrap();
        for (c, want) in [
            (0x41, Some("LATIN CAPITAL LETTER A")),
            (0x1f600, Some("GRINNING FACE")),
            (0xffff, None),
            (0x0a, Some("<control-000A>")),
            (0x4e00, Some("CJK UNIFIED IDEOGRAPH-4E00")),
            (0x2a6df, Some("CJK UNIFIED IDEOGRAPH-2A6DF")),
            (0xac00, Some("HANGUL SYLLABLE GA")),
            (0xd7a3, Some("HANGUL SYLLABLE HIH")),
            (0xd4db, Some("HANGUL SYLLABLE PWILH")),
            (0x10_ffff, None),
        ] {
            assert_eq!(name(&p, c).as_deref(), want, "{c:x}");
        }
    }
}
