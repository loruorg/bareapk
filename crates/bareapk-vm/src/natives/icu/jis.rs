//! ISO-2022-JP, which mail in Japanese has. All its bytes are ASCII, and escape sequences switch between the sets of
//! characters. The table is that of EUC-JP, which has the same codes with the highest bit set.

use super::convert::{Step, Table};

const ASCII: u8 = 0;
/// ASCII with two other signs.
const ROMAN: u8 = 1;
/// JIS X 0208, two bytes for each character.
const WIDE: u8 = 2;

const TO_ASCII: &[u8; 3] = b"\x1b(B";
/// The first row for each set is the one to write.
const ESCAPES: [(&[u8; 3], u8); 4] =
    [(TO_ASCII, ASCII), (b"\x1b(J", ROMAN), (b"\x1b$B", WIDE), (b"\x1b$@", WIDE)];

/// Where the Roman set differs from ASCII.
const SIGNS: [(u8, char); 2] = [(0x5c, '\u{a5}'), (0x7e, '\u{203e}')];

pub(super) fn decode(table: &Table, b: &[u8], set: &mut u8) -> Step {
    let one = |c: u16| Step::Units([c, 0], 1, 1);
    match *b {
        [0x1b, ..] => {
            if let Some((_, to)) = ESCAPES.iter().find(|(e, _)| b.starts_with(*e)) {
                *set = *to;
                return Step::Nothing(3);
            }
            let can_come = ESCAPES.iter().any(|(e, _)| e.starts_with(b));
            if can_come { Step::More } else { Step::Malformed(1) }
        }
        // A line ends the characters with two bytes, also without an escape sequence.
        [c @ (b'\r' | b'\n'), ..] => {
            *set = ASCII;
            one(c.into())
        }
        [c @ ..0x20, ..] => one(c.into()),
        [0x80..=0xff, ..] => Step::Malformed(1),
        [a, ref rest @ ..] if *set == WIDE => match rest {
            [] => Step::More,
            [z @ 0x21..0x7f, ..] if (0x21..0x7f).contains(&a) => {
                match table.decode(&[a | 0x80, z | 0x80], &mut 0) {
                    step @ Step::Units(_, _, 2) => step,
                    _ => Step::Unmappable(2),
                }
            }
            _ => Step::Malformed(1),
        },
        [c, ..] => {
            let sign = SIGNS.iter().find(|s| *set == ROMAN && s.0 == c);
            one(sign.map_or(c.into(), |s| s.1 as u16))
        }
        [] => Step::More,
    }
}

fn switch(to: u8, set: &mut u8, out: &mut Vec<u8>) {
    if *set != to {
        *set = to;
        out.extend(ESCAPES.iter().find(|(_, s)| *s == to).map_or(TO_ASCII, |(e, _)| *e));
    }
}

pub(super) fn encode(table: &Table, c: char, set: &mut u8, out: &mut Vec<u8>) -> bool {
    if let Some((byte, _)) = SIGNS.iter().find(|s| s.1 == c) {
        switch(ROMAN, set, out);
        out.push(*byte);
        return true;
    }
    if c.is_ascii() {
        let is_shared = !SIGNS.iter().any(|s| char::from(s.0) == c) && !matches!(c, '\r' | '\n');
        if *set != ROMAN || !is_shared {
            switch(ASCII, set, out);
        }
        out.push(c as u8);
        return true;
    }
    let Some([a @ 0xa1..=0xff, z @ 0xa1..=0xff]) = table.code_of(c) else { return false };
    switch(WIDE, set, out);
    out.extend([a & 0x7f, z & 0x7f]);
    true
}

/// A text ends with ASCII.
pub(super) fn finish(set: &mut u8, out: &mut Vec<u8>) {
    switch(ASCII, set, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_switch_the_set() {
        let table = Table::empty();
        let mut set = ASCII;
        assert_eq!(decode(&table, b"\x1b$B", &mut set), Step::Nothing(3));
        assert_eq!(set, WIDE);
        assert_eq!(decode(&table, b"\x1b(", &mut set), Step::More);
        assert_eq!(decode(&table, b"\x1b(X", &mut set), Step::Malformed(1));
        assert_eq!(decode(&table, b"$", &mut set), Step::More);
        assert_eq!(decode(&table, b"\n", &mut set), Step::Units([0x0a, 0], 1, 1));
        assert_eq!(set, ASCII);
        assert_eq!(decode(&table, b"\x1b(J", &mut set), Step::Nothing(3));
        assert_eq!(decode(&table, b"\\", &mut set), Step::Units([0xa5, 0], 1, 1));
        let mut out = Vec::new();
        assert!("a~".chars().all(|c| encode(&table, c, &mut set, &mut out)));
        finish(&mut set, &mut out);
        assert_eq!(out, b"a\x1b(B~");
        assert!(!encode(&table, '\u{e9}', &mut set, &mut out));
    }
}
