//! Properties of characters from `uprops.icu`, `ucase.icu` and `ubidi.icu`.

use super::data::{Data, Package, Trie};

pub(crate) struct Props {
    main: Trie,
    more: Trie,
    vectors: Vec<u32>,
    columns: usize,
    pub(crate) script_extensions: Vec<u16>,
    case: Trie,
    exceptions: Vec<u16>,
    /// Characters whose case folding is several characters, with those characters.
    unfold: Vec<u16>,
    bidi: Trie,
    pub version: [u8; 4],
}

/// General categories by the numbers of ICU.
pub(crate) mod category {
    pub const UNASSIGNED: u8 = 0;
    pub const UPPER: u8 = 1;
    pub const TITLE: u8 = 3;
    pub const OTHER_LETTER: u8 = 5;
    pub const NONSPACING: u8 = 6;
    pub const ENCLOSING: u8 = 7;
    pub const SPACING: u8 = 8;
    pub const DECIMAL: u8 = 9;
    pub const LETTER_NUMBER: u8 = 10;
    pub const SPACE: u8 = 12;
    pub const PARAGRAPH: u8 = 14;
    pub const CONTROL: u8 = 15;
    pub const FORMAT: u8 = 16;
    pub const CONNECTOR: u8 = 22;
}

/// Bits of the second column of the property vectors.
pub(crate) mod binary {
    pub const WHITE_SPACE: u32 = 0;
    pub const ALPHABETIC: u32 = 8;
    pub const IDEOGRAPHIC: u32 = 9;
}

/// Which mapping of a character is wanted. The numbers are the slots of the exceptions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Case {
    Lower = 0,
    Fold = 1,
    Upper = 2,
    Title = 3,
}

const LOWER: u32 = 1;
const EXCEPTION: u32 = 8;
const HAS_DELTA: u16 = 1 << 4;
const HAS_CLOSURE: u16 = 1 << 6;
const HAS_FULL: u16 = 1 << 7;
const DOUBLE_SLOTS: u16 = 0x100;
const NO_SIMPLE_FOLD: u16 = 0x200;
const NEGATIVE_DELTA: u16 = 0x400;

impl Props {
    pub fn load(p: &Package) -> Option<Props> {
        let item = p.item("uprops.icu")?;
        let d = item.body;
        let index = |i: usize| d.u32(i * 4) as usize;
        let main = Trie::read(d.from(64))?;
        let more = Trie::read(d.from(index(3) * 4))?;
        let vectors = (index(4)..index(6)).map(|i| d.u32(i * 4)).collect();
        let script_extensions = (index(6) * 2..index(7) * 2).map(|i| d.u16(i * 2)).collect();
        let c = p.item("ucase.icu")?.body;
        let trie_size = c.u32(8) as usize;
        let after = 64 + trie_size;
        let words =
            |d: Data<'_>, at: usize, n: usize| (0..n).map(|i| d.u16(at + i * 2)).collect::<Vec<u16>>();
        let exceptions = words(c, after, c.u32(12) as usize);
        let unfold = words(c, after + exceptions.len() * 2, c.u32(16) as usize);
        Some(Props {
            main,
            more,
            vectors,
            columns: index(5),
            script_extensions,
            case: Trie::read(c.from(64))?,
            exceptions,
            unfold,
            bidi: Trie::read(p.item("ubidi.icu")?.body.from(64))?,
            version: item.version,
        })
    }

    pub fn category(&self, c: u32) -> u8 {
        (self.main.get(c) & 0x1f) as u8
    }

    /// True if the category is one of the bits in `mask`.
    pub fn is_in(&self, c: u32, mask: u32) -> bool {
        1 << self.category(c) & mask != 0
    }

    pub fn vector(&self, c: u32, column: usize) -> u32 {
        if column >= self.columns {
            return 0;
        }
        self.vectors.get(self.more.get(c) as usize + column).copied().unwrap_or(0)
    }

    pub fn has(&self, c: u32, bit: u32) -> bool {
        self.vector(c, 1) >> bit & 1 != 0
    }

    /// The value of a decimal digit.
    pub fn decimal(&self, c: u32) -> Option<u32> {
        let v = self.main.get(c) >> 6;
        (1..11).contains(&v).then(|| v - 1)
    }

    /// The numeric value. A fraction or a very large number is Some(None).
    pub fn number(&self, c: u32) -> Option<Option<i64>> {
        let v = i64::from(self.main.get(c) >> 6);
        Some(match v {
            0 => return None,
            1..11 => Some(v - 1),
            11..21 => Some(v - 11),
            21..0xb0 => Some(v - 21),
            0xb0..0x1e0 => {
                let (top, bottom) = ((v >> 4) - 12, (v & 0xf) + 1);
                (top % bottom == 0).then(|| top / bottom)
            }
            0x1e0..0x300 => {
                let (digit, zeros) = ((v >> 5) - 14, (v & 0x1f) + 2);
                10i64.checked_pow(zeros as u32).and_then(|p| p.checked_mul(digit))
            }
            0x300..0x324 => Some(((v >> 2) - 0xbf) * 60i64.pow((v & 3) as u32 + 1)),
            _ => None,
        })
    }

    pub fn direction(&self, c: u32) -> u8 {
        (self.bidi.get(c) & 0x1f) as u8
    }

    pub fn is_mirrored(&self, c: u32) -> bool {
        self.bidi.get(c) >> 12 & 1 != 0
    }

    pub fn is_white_space(&self, c: u32) -> bool {
        self.has(c, binary::WHITE_SPACE)
    }

    pub fn is_alphabetic(&self, c: u32) -> bool {
        self.has(c, binary::ALPHABETIC)
    }

    pub fn is_ideographic(&self, c: u32) -> bool {
        self.has(c, binary::IDEOGRAPHIC)
    }

    /// The case that the character has by itself, for `isLowerCase` and `isUpperCase`: 1 lower, 2 upper, 3 title.
    pub fn case_type(&self, c: u32) -> u32 {
        self.case.get(c) & 3
    }

    fn slot(&self, at: usize, word: u16, slot: u32) -> u32 {
        let i = (word & ((1 << slot) - 1) & 0xff).count_ones() as usize;
        let get = |i: usize| u32::from(self.exceptions.get(i).copied().unwrap_or(0));
        if word & DOUBLE_SLOTS == 0 {
            get(at + 1 + i)
        } else {
            get(at + 1 + i * 2) << 16 | get(at + 2 + i * 2)
        }
    }

    fn slots_end(at: usize, word: u16) -> usize {
        let n = (word & 0xff).count_ones() as usize;
        at + 1 + if word & DOUBLE_SLOTS == 0 { n } else { n * 2 }
    }

    /// The mapping to one character.
    pub fn map(&self, c: u32, to: Case) -> u32 {
        let props = self.case.get(c);
        let is_lower = props & 3 == LOWER;
        // Lower case and folding change upper and title case letters, the others change lower case letters.
        let changes = if matches!(to, Case::Lower | Case::Fold) { props & 2 != 0 } else { is_lower };
        if props & EXCEPTION == 0 {
            return if changes { c.wrapping_add_signed(i32::from(props as u16 as i16 >> 7)) } else { c };
        }
        let at = (props >> 4) as usize;
        let Some(word) = self.exceptions.get(at).copied() else { return c };
        if to == Case::Fold && word & NO_SIMPLE_FOLD != 0 {
            return c;
        }
        if word & HAS_DELTA != 0 && changes {
            let delta = self.slot(at, word, 4);
            return if word & NEGATIVE_DELTA != 0 { c - delta } else { c + delta };
        }
        // Without a mapping of its own, folding takes the lower case and title the upper case.
        let slots = match to {
            Case::Lower => [0, 0],
            Case::Fold => [1, 0],
            Case::Upper => [2, 2],
            Case::Title => [3, 2],
        };
        slots.iter().find(|s| word >> **s & 1 != 0).map_or(c, |s| self.slot(at, word, *s))
    }

    /// The mapping to several characters, if there is one.
    pub fn map_full(&self, c: u32, to: Case) -> Option<&[u16]> {
        let props = self.case.get(c);
        if props & EXCEPTION == 0 {
            return None;
        }
        let at = (props >> 4) as usize;
        let word = *self.exceptions.get(at)?;
        if word & HAS_FULL == 0 {
            return None;
        }
        let lengths = self.slot(at, word, 7);
        let mut start = Self::slots_end(at, word);
        for i in 0..to as u32 {
            start += (lengths >> (i * 4) & 0xf) as usize;
        }
        let len = (lengths >> (to as u32 * 4) & 0xf) as usize;
        self.exceptions.get(start..start + len).filter(|s| !s.is_empty())
    }

    /// All other characters that are equal to `c` without regard to case.
    pub fn case_closure(&self, c: u32, mut add: impl FnMut(u32)) {
        // Turkish letters are left alone, as in ICU: their case depends on the language.
        match c {
            0x49 => return add(0x69),
            0x69 => return add(0x49),
            0x130 | 0x131 => return,
            _ => {}
        }
        let props = self.case.get(c);
        if props & EXCEPTION == 0 {
            if props & 3 != 0 {
                let other = c.wrapping_add_signed(i32::from(props as u16 as i16 >> 7));
                if other != c {
                    add(other);
                }
            }
            return;
        }
        let at = (props >> 4) as usize;
        let Some(word) = self.exceptions.get(at).copied() else { return };
        for s in 0..4 {
            if word >> s & 1 != 0 {
                add(self.slot(at, word, s));
            }
        }
        if word & HAS_DELTA != 0 {
            let delta = self.slot(at, word, 4);
            add(if word & NEGATIVE_DELTA != 0 { c - delta } else { c + delta });
        }
        if word & HAS_CLOSURE != 0 {
            let len = (self.slot(at, word, 6) & 0xf) as usize;
            let mut start = Self::slots_end(at, word);
            if word & HAS_FULL != 0 {
                let lengths = self.slot(at, word, 7);
                start += (0..4).map(|i| (lengths >> (i * 4) & 0xf) as usize).sum::<usize>();
            }
            let units = self.exceptions.get(start..start + len).unwrap_or(&[]);
            char::decode_utf16(units.iter().copied()).flatten().for_each(|c| add(c.into()));
        }
    }

    /// Texts whose folding is the same as that of one character, for example `ss` and `ß`.
    pub fn unfold(&self, folded: &[u16], mut add: impl FnMut(u32)) {
        let [rows, width, text_width, ..] = self.unfold[..] else { return };
        let (width, text_width) = (usize::from(width), usize::from(text_width));
        for row in self.unfold.get(width..).unwrap_or(&[]).chunks_exact(width.max(1)).take(rows.into()) {
            let (text, chars) = row.split_at(text_width.min(row.len()));
            let len = text.iter().position(|u| *u == 0).unwrap_or(text.len());
            if text[..len] == *folded {
                let end = chars.iter().position(|u| *u == 0).unwrap_or(chars.len());
                char::decode_utf16(chars[..end].iter().copied()).flatten().for_each(|c| add(c.into()));
            }
        }
    }
}
