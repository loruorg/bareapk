//! Character sets: UTF-8, UTF-16, UTF-32, ASCII and Latin-1 in code, all others from the tables of the ICU data.

use std::sync::Arc;

use super::data::{Data, Package};
use super::{gb18030, jis};
use crate::hash::Map;

/// What a decoder found at the start of its input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// One or two units from so many bytes.
    Units([u16; 2], u8, u8),
    /// Longer texts that a table has for one code.
    Long(u32, u8),
    /// Bytes that set a state.
    Nothing(u8),
    /// The input ends inside of a character.
    More,
    Malformed(u8),
    Unmappable(u8),
}

/// How a character set works.
#[derive(Clone)]
pub(crate) enum Kind {
    Utf8,
    /// UTF-8 of the UTF-16 units.
    Cesu8,
    /// Big-endian or not, and whether a mark at the start decides. Without the mark the first one counts.
    Utf16 {
        big: bool,
        mark: bool,
    },
    Utf32 {
        big: bool,
        mark: bool,
    },
    /// All bytes up to a limit are the character with the same number.
    Direct(u16),
    Table(Arc<Table>),
    /// ISO-2022-JP with the table of EUC-JP.
    Jis(Arc<Table>),
}

fn from_char(c: u32, used: u8) -> Step {
    match char::from_u32(c) {
        None => Step::Malformed(used),
        Some(c) => {
            let mut u = [0; 2];
            let n = c.encode_utf16(&mut u).len();
            Step::Units(u, n as u8, used)
        }
    }
}

fn utf8(b: &[u8]) -> Step {
    let first = b[0];
    let (len, low, high) = match first {
        0..0x80 => return Step::Units([first.into(), 0], 1, 1),
        0xc2..=0xdf => (2, 0x80, 0xbf),
        0xe0 => (3, 0xa0, 0xbf),
        0xed => (3, 0x80, 0x9f),
        0xe1..=0xef => (3, 0x80, 0xbf),
        0xf0 => (4, 0x90, 0xbf),
        0xf1..=0xf3 => (4, 0x80, 0xbf),
        0xf4 => (4, 0x80, 0x8f),
        _ => return Step::Malformed(1),
    };
    let mut c = u32::from(first) & (0x7f >> len);
    for i in 1..len {
        let Some(next) = b.get(i).copied() else { return Step::More };
        let fits = if i == 1 { (low..=high).contains(&next) } else { next & 0xc0 == 0x80 };
        if !fits {
            return Step::Malformed(i as u8);
        }
        c = c << 6 | u32::from(next & 0x3f);
    }
    from_char(c, len as u8)
}

/// A unit is a character of up to three bytes, also the halves of a pair.
fn cesu8(b: &[u8]) -> Step {
    let half = |b: &[u8], low: u8| -> Result<u16, Step> {
        match b {
            [0xed, second, third, ..] if second & 0xf0 == low && third & 0xc0 == 0x80 => {
                Ok(0xd000 | u16::from(second & 0x3f) << 6 | u16::from(third & 0x3f))
            }
            [] | [0xed] => Err(Step::More),
            [0xed, second] if second & 0xf0 == low => Err(Step::More),
            _ => Err(Step::Malformed(1)),
        }
    };
    match b {
        [0xed, 0xa0..0xb0, ..] => {
            let first = match half(b, 0xa0) {
                Ok(first) => first,
                Err(step) => return step,
            };
            match half(&b[3..], 0xb0) {
                Ok(second) => Step::Units([first, second], 2, 6),
                Err(Step::More) => Step::More,
                Err(_) => Step::Malformed(3),
            }
        }
        [0xf0..=0xff, ..] => Step::Malformed(1),
        _ => utf8(b),
    }
}

fn utf16(b: &[u8], big: bool) -> Step {
    let unit = |i: usize| {
        let pair = [*b.get(i)?, *b.get(i + 1)?];
        Some(if big { u16::from_be_bytes(pair) } else { u16::from_le_bytes(pair) })
    };
    let Some(first) = unit(0) else { return Step::More };
    match first {
        0xd800..0xdc00 => match unit(2) {
            None => Step::More,
            Some(second @ 0xdc00..0xe000) => Step::Units([first, second], 2, 4),
            Some(_) => Step::Malformed(2),
        },
        0xdc00..0xe000 => Step::Malformed(2),
        _ => Step::Units([first, 0], 1, 2),
    }
}

fn utf32(b: &[u8], big: bool) -> Step {
    let Some(b) = b.first_chunk::<4>() else { return Step::More };
    from_char(if big { u32::from_be_bytes(*b) } else { u32::from_le_bytes(*b) }, 4)
}

/// A character set with a table, from a file `*.cnv`.
pub(crate) struct Table {
    pub min: u8,
    pub max: u8,
    pub substitute: Vec<u8>,
    states: Vec<[i32; 256]>,
    units: Vec<u16>,
    extension: Option<Extension>,
    /// Shift codes switch between one and two bytes.
    shifts: bool,
    is_gb18030: bool,
    reverse: std::sync::OnceLock<FromUnicode>,
}

#[derive(Default)]
struct FromUnicode {
    one: Map<u32, Vec<u8>>,
    /// Characters that a longer text with an entry of its own can start with.
    more: Map<Vec<u16>, Vec<u8>>,
}

struct Extension {
    /// Sections of the trie from bytes, and the texts that they name.
    trie: Vec<u32>,
    texts: Vec<u16>,
}

const EXT_CODE_POINTS: u32 = 0x1f_0000;
const EXT_ROUND_TRIP: u32 = 1 << 23;

impl Table {
    /// The error is the name of a table that is not there or not of a kind that this reads: this one, or one that it adds to.
    pub fn load(p: &Package, name: &str) -> Result<Table, String> {
        let bytes = p.table(name).ok_or(name)?;
        let body = Data(&bytes);
        let at = |i: usize| body.0.get(i).copied().unwrap_or(0);
        let size = body.u32(0) as usize;
        let (max, kind) = (at(71), at(69));
        let substitute = (0..usize::from(at(76)).min(4)).map(|i| at(72 + i)).collect();
        // Only the kind with state tables is in the platform's data, besides those that are written above.
        if kind != 2 {
            return Err(name.to_owned());
        }
        let d = body.from(size);
        let words = if at(size) == 5 { (d.u32(32) & 0x3f) as usize } else { 8 };
        let flags = d.u32(24);
        let extension = (flags >> 8 != 0).then(|| {
            let e = d.from((flags >> 8) as usize);
            let index = |i: usize| e.u32(i * 4) as usize;
            Extension {
                trie: (0..index(2)).map(|i| e.u32(index(1) + i * 4)).collect(),
                texts: (0..index(4)).map(|i| e.u16(index(3) + i * 2)).collect(),
            }
        });
        let output = flags & 0xff;
        if output == 14 {
            // This file only has additions to the table of another one, whose name follows its header.
            let base = String::from_utf8_lossy(d.text(words * 4)).into_owned();
            let base = Table::load(p, &base)?;
            return Ok(Table { substitute, extension, reverse: Default::default(), max, ..base });
        }
        let count = d.u32(4) as usize;
        let row = |s: usize| std::array::from_fn(|i| d.u32(words * 4 + (s * 256 + i) * 4) as i32);
        let units_at = d.u32(12) as usize;
        let units_end = (d.u32(16) as usize).max(units_at);
        // Without a table from Unicode, the place of the next part says where the units end.
        let ends = [d.u32(16), d.u32(20), flags >> 8].map(|e| e as usize);
        let end = ends.into_iter().filter(|e| *e > units_at).min().unwrap_or(units_end);
        Ok(Table {
            min: at(70),
            max,
            substitute,
            states: (0..count.min(128)).map(row).collect(),
            units: (units_at..end).step_by(2).map(|i| d.u16(i)).collect(),
            extension,
            shifts: output == 12,
            is_gb18030: name.contains("18030"),
            reverse: Default::default(),
        })
    }

    pub fn decode(&self, b: &[u8], state: &mut u8) -> Step {
        match (self.look_up(b, state), b.first_chunk::<4>()) {
            (Step::Unmappable(4), Some(code)) if self.is_gb18030 => {
                gb18030::decode(*code).map_or(Step::Unmappable(4), |c| from_char(c.into(), 4))
            }
            // Bytes behind the first one that could start a character are not part of the wrong ones.
            (Step::Malformed(used), _) => {
                let later = &b[1..usize::from(used).max(1)];
                let next = later.iter().position(|byte| self.can_start(usize::from(*state), *byte));
                Step::Malformed(next.map_or(used, |i| i as u8 + 1))
            }
            (step, _) => step,
        }
    }

    fn can_start(&self, state: usize, byte: u8) -> bool {
        match self.states.get(state).map(|t| t[usize::from(byte)] as u32) {
            Some(entry) if entry >> 31 == 0 => self.can_end((entry >> 24) as usize, 0),
            Some(entry) => entry >> 20 & 0xf != 7,
            None => false,
        }
    }

    /// True if some bytes in this state are the rest of a character.
    fn can_end(&self, state: usize, depth: usize) -> bool {
        let Some(row) = self.states.get(state).filter(|_| depth < 4) else { return false };
        let entries = || row.iter().map(|entry| *entry as u32);
        entries().any(|entry| entry >> 31 != 0 && entry >> 20 & 0xf != 7)
            || entries().any(|entry| entry >> 31 == 0 && self.can_end((entry >> 24) as usize, depth + 1))
    }

    /// What the table has for the start of `b`.
    fn look_up(&self, b: &[u8], state: &mut u8) -> Step {
        let (mut s, mut offset) = (usize::from(*state), 0usize);
        for (i, byte) in b.iter().enumerate() {
            let Some(entry) = self.states.get(s).map(|t| t[usize::from(*byte)]) else {
                return Step::Malformed(1);
            };
            let entry = entry as u32;
            if entry >> 31 == 0 {
                (s, offset) = ((entry >> 24) as usize, offset + (entry & 0xff_ffff) as usize);
                continue;
            }
            let used = i as u8 + 1;
            let next = (entry >> 24 & 0x7f) as u8;
            let value = entry & 0xf_ffff;
            let unit = |i: usize| self.units.get(i).copied().unwrap_or(0xffff);
            let short = offset + (value & 0xffff) as usize;
            let found = match entry >> 20 & 0xf {
                0 => from_char(value & 0xffff, used),
                1 => from_char(value + 0x1_0000, used),
                4 => match unit(short) {
                    0xffff => Step::Malformed(used),
                    0xfffe => Step::Unmappable(used),
                    u => Step::Units([u, 0], 1, used),
                },
                5 => match unit(short) {
                    u @ 0..0xd800 => Step::Units([u, 0], 1, used),
                    u @ 0xd800..0xe000 => Step::Units([u & 0xdbff, unit(short + 1)], 2, used),
                    0xe000 => Step::Units([unit(short + 1), 0], 1, used),
                    0xffff => Step::Malformed(used),
                    _ => Step::Unmappable(used),
                },
                7 => {
                    *state = next;
                    return Step::Malformed(used);
                }
                8 => {
                    *state = next;
                    return Step::Nothing(used);
                }
                _ => Step::Unmappable(used),
            };
            *state = next;
            return match found {
                Step::Unmappable(_) => self.extended(b, used).unwrap_or(found),
                other => other,
            };
        }
        Step::More
    }

    /// Looks bytes up in the additions of the table.
    fn extended(&self, b: &[u8], used: u8) -> Option<Step> {
        let e = self.extension.as_ref()?;
        let mut section = 0usize;
        let mut best = None;
        for (i, byte) in b.iter().enumerate().take(usize::from(self.max.max(used))) {
            let head = *e.trie.get(section)?;
            let (count, value) = ((head >> 24) as usize, head & 0xff_ffff);
            if i > 0 && value != 0 {
                best = Some((value, i as u8));
            }
            let rows = e.trie.get(section + 1..section + 1 + count)?;
            let Ok(row) = rows.binary_search_by_key(byte, |r| (r >> 24) as u8) else { break };
            let value = rows[row] & 0xff_ffff;
            if value & !EXT_ROUND_TRIP < EXT_CODE_POINTS {
                section = value as usize;
                continue;
            }
            best = Some((value, i as u8 + 1));
            break;
        }
        let (value, used) = best?;
        let value = value & !EXT_ROUND_TRIP;
        let code = value.checked_sub(EXT_CODE_POINTS)?;
        if code <= 0x10_ffff {
            return Some(from_char(code, used));
        }
        Some(Step::Long(value, used))
    }

    /// The bytes of a character.
    pub fn code_of(&self, c: char) -> Option<&[u8]> {
        self.reverse().one.get(&(c as u32)).map(Vec::as_slice)
    }

    #[cfg(test)]
    pub fn empty() -> Table {
        Table {
            min: 1,
            max: 2,
            substitute: Vec::new(),
            states: Vec::new(),
            units: Vec::new(),
            extension: None,
            shifts: false,
            is_gb18030: false,
            reverse: Default::default(),
        }
    }

    /// The text of a [`Step::Long`].
    pub fn long_text(&self, value: u32) -> &[u16] {
        let len = (value >> 18) as usize - 12;
        let at = (value & 0x3_ffff) as usize;
        self.extension.as_ref().and_then(|e| e.texts.get(at..at + len)).unwrap_or(&[])
    }

    /// The table for encoding is the one for decoding, turned around. Codes that only decode are left out.
    fn reverse(&self) -> &FromUnicode {
        self.reverse.get_or_init(|| {
            let mut f = FromUnicode::default();
            let mut code = Vec::new();
            for start in if self.shifts { 0..2 } else { 0..1 } {
                self.walk(start, &mut code, &mut |bytes, units, first| {
                    let mut chars = char::decode_utf16(units.iter().copied()).flatten();
                    let (Some(c), rest) = (chars.next(), chars.next()) else { return };
                    if rest.is_some() {
                        f.more.entry(units.to_vec()).or_insert_with(|| bytes.to_vec());
                    } else if first {
                        f.one.entry(c.into()).or_insert_with(|| bytes.to_vec());
                    }
                });
            }
            f
        })
    }

    /// Calls `add` with each code and its text, and whether the pair works in both directions.
    fn walk(&self, state: usize, code: &mut Vec<u8>, add: &mut impl FnMut(&[u8], &[u16], bool)) {
        if code.len() >= 4 {
            return;
        }
        for byte in 0..=255u8 {
            let Some(entry) = self.states.get(state).map(|t| t[usize::from(byte)] as u32) else { return };
            code.push(byte);
            if entry >> 31 == 0 {
                self.walk((entry >> 24) as usize, code, add);
            } else {
                let mut s = if self.shifts { code.len() as u8 - 1 } else { 0 };
                match self.look_up(code, &mut s) {
                    Step::Units(u, n, used) if usize::from(used) == code.len() => {
                        // Codes for private use characters that stand for one of the fallbacks do not come back.
                        add(code, &u[..usize::from(n)], !matches!(entry >> 20 & 0xf, 2 | 3));
                    }
                    Step::Long(v, used) if usize::from(used) == code.len() => {
                        add(code, self.long_text(v), true)
                    }
                    _ => {}
                }
            }
            code.pop();
        }
    }
}

const ISO_2022_JP: &str = "ISO_2022,locale=ja,version=0";
/// It has the characters for the one above.
const EUC_JP: &str = "euc-jp-2007";
/// The beginnings of the names of character sets that need no table. No platform has all of them.
const COMPUTED: [&str; 12] = [
    "BOCU",
    "CESU",
    "HZ",
    "IMAP",
    "ISCII",
    "ISO-8859-1",
    "ISO_2022",
    "LMBCS",
    "SCSU",
    "US-ASCII",
    "UTF-",
    "x11",
];

impl Kind {
    /// The character set for one of the names that ICU gives its converters.
    ///
    /// The error is the name of a table that is not there.
    pub fn open(p: &Package, name: &str) -> Result<Kind, String> {
        Ok(match name {
            "UTF-8" => Kind::Utf8,
            "CESU-8" => Kind::Cesu8,
            "UTF-16" => Kind::Utf16 { big: true, mark: true },
            "UTF-16BE" => Kind::Utf16 { big: true, mark: false },
            "UTF-16LE" => Kind::Utf16 { big: false, mark: false },
            "UTF-16LE,version=1" => Kind::Utf16 { big: false, mark: true },
            "UTF-32" => Kind::Utf32 { big: true, mark: true },
            "UTF-32BE" => Kind::Utf32 { big: true, mark: false },
            "UTF-32LE" => Kind::Utf32 { big: false, mark: false },
            "US-ASCII" => Kind::Direct(0x7f),
            "ISO-8859-1" => Kind::Direct(0xff),
            ISO_2022_JP => Kind::Jis(Arc::new(Table::load(p, EUC_JP)?)),
            _ => Kind::Table(Arc::new(Table::load(p, name)?)),
        })
    }

    /// Whether there is a character set for such a name. It reads no table, because a list of all sets asks for each.
    pub fn is_there(p: &Package, name: &str) -> bool {
        Self::table_of(name).map_or_else(|| Self::open(p, name).is_ok(), |table| p.has_table(table))
    }

    /// The table that a character set needs, if it needs one.
    pub fn table_of(name: &str) -> Option<&str> {
        match name {
            ISO_2022_JP => Some(EUC_JP),
            _ if COMPUTED.iter().any(|start| name.starts_with(start)) => None,
            _ => Some(name),
        }
    }

    /// True if each ASCII byte is its character, whatever was there before.
    pub fn keeps_ascii(&self) -> bool {
        match self {
            Kind::Utf8 | Kind::Cesu8 => true,
            Kind::Direct(max) => *max >= 0x7f,
            _ => false,
        }
    }

    /// Decodes the start of `b`, which is not empty.
    pub fn decode(&self, b: &[u8], state: &mut State) -> Step {
        match self {
            Kind::Utf8 => utf8(b),
            Kind::Cesu8 => cesu8(b),
            Kind::Utf16 { big, mark } => {
                let mut big = *big;
                if *mark {
                    if state.order == 0 {
                        let Some(first) = b.first_chunk::<2>() else { return Step::More };
                        state.order = match first {
                            [0xff, 0xfe] => 2,
                            [0xfe, 0xff] => 1,
                            _ => 2 - u8::from(big),
                        };
                        if matches!(first, [0xff, 0xfe] | [0xfe, 0xff]) {
                            return Step::Nothing(2);
                        }
                    }
                    big = state.order == 1;
                }
                utf16(b, big)
            }
            Kind::Utf32 { big, mark } => {
                let mut big = *big;
                if *mark {
                    if state.order == 0 {
                        let Some(first) = b.first_chunk::<4>() else { return Step::More };
                        state.order = if *first == [0xff, 0xfe, 0, 0] { 2 } else { 1 };
                        if matches!(first, [0xff, 0xfe, 0, 0] | [0, 0, 0xfe, 0xff]) {
                            return Step::Nothing(4);
                        }
                    }
                    big = state.order == 1;
                }
                utf32(b, big)
            }
            Kind::Direct(max) => {
                let c = u16::from(b[0]);
                if c <= *max { Step::Units([c, 0], 1, 1) } else { Step::Malformed(1) }
            }
            Kind::Table(t) => t.decode(b, &mut state.shift),
            Kind::Jis(t) => jis::decode(t, b, &mut state.shift),
        }
    }

    /// Encodes one character. False if the set does not have it.
    pub fn encode(&self, c: char, state: &mut State, out: &mut Vec<u8>) -> bool {
        match self {
            Kind::Utf8 => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            Kind::Cesu8 if c.is_ascii() => out.push(c as u8),
            Kind::Cesu8 => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.extend(bareapk_dex::mutf8::encode([*unit]));
                }
            }
            Kind::Utf16 { big, mark } => {
                let put = |u: &u16| if *big { u.to_be_bytes() } else { u.to_le_bytes() };
                if *mark && std::mem::take(&mut state.start) {
                    out.extend(put(&0xfeff));
                }
                out.extend(c.encode_utf16(&mut [0; 2]).iter().flat_map(put));
            }
            Kind::Utf32 { big, mark } => {
                // ICU writes a mark and then the text in the order of the phone's processor.
                if *mark && std::mem::take(&mut state.start) {
                    out.extend([0xff, 0xfe, 0, 0]);
                }
                out.extend(if *big && !*mark { (c as u32).to_be_bytes() } else { (c as u32).to_le_bytes() });
            }
            Kind::Direct(max) if c as u32 <= (*max).into() => out.push(c as u8),
            Kind::Direct(_) => return false,
            Kind::Table(t) => {
                let Some(code) = t.reverse().one.get(&(c as u32)) else {
                    let code = if t.is_gb18030 { gb18030::encode(c) } else { None };
                    out.extend(code.into_iter().flatten());
                    return code.is_some();
                };
                if t.shifts {
                    let wide = code.len() > 1;
                    if wide != (state.shift != 0) {
                        state.shift = wide.into();
                        out.push(if wide { 0x0e } else { 0x0f });
                    }
                }
                out.extend_from_slice(code);
            }
            Kind::Jis(t) => return jis::encode(t, c, &mut state.shift, out),
        }
        true
    }

    /// Writes what belongs to the end of a text, or in front of bytes that are no character.
    pub fn finish(&self, state: &mut State, out: &mut Vec<u8>) {
        if let Kind::Jis(_) = self {
            jis::finish(&mut state.shift, out);
        }
    }

    pub fn substitute(&self) -> Vec<u8> {
        match self {
            Kind::Utf8 | Kind::Cesu8 => "\u{fffd}".into(),
            Kind::Utf16 { big: false, .. } => vec![0xfd, 0xff],
            Kind::Utf16 { .. } => vec![0xff, 0xfd],
            Kind::Utf32 { big: false, .. } | Kind::Utf32 { mark: true, .. } => vec![0xfd, 0xff, 0, 0],
            Kind::Utf32 { .. } => vec![0, 0, 0xff, 0xfd],
            Kind::Direct(_) | Kind::Jis(_) => vec![0x1a],
            Kind::Table(t) => t.substitute.clone(),
        }
    }

    /// The smallest and largest number of bytes for a UTF-16 unit.
    pub fn sizes(&self) -> (u8, u8) {
        match self {
            Kind::Utf8 | Kind::Cesu8 => (1, 3),
            // An escape sequence and the character.
            Kind::Jis(_) => (1, 6),
            Kind::Utf16 { .. } => (2, 2),
            Kind::Utf32 { .. } => (4, 4),
            Kind::Direct(_) => (1, 1),
            Kind::Table(t) => (t.min, t.max),
        }
    }
}

/// What a converter remembers between two pieces of text.
#[derive(Clone, Default, Debug)]
pub(crate) struct State {
    /// Zero until the start of the text has shown the byte order, then 1 for big-endian and 2 for little-endian.
    order: u8,
    shift: u8,
    /// Nothing was written yet.
    start: bool,
    /// The start of a character whose rest has not come.
    pub bytes: Vec<u8>,
    pub high: Option<u16>,
    /// Output that did not fit.
    pub units: Vec<u16>,
}

impl State {
    pub fn new() -> State {
        State { start: true, ..State::default() }
    }
}

/// The table of names: `cnvalias.icu`. It is read in place.
pub(crate) struct Aliases {
    data: Data<'static>,
    /// Where the sections start: converters, tags, names, converters of names, lists by tag and converter, those lists,
    /// options, texts.
    starts: [usize; 8],
    converters: usize,
    tags: usize,
    names: usize,
}

/// The letters and digits of a name. Names are the same if these are, without leading zeros.
fn plain(name: &str) -> impl Iterator<Item = char> + '_ {
    let mut after_digit = false;
    let mut rest = name.chars().peekable();
    std::iter::from_fn(move || {
        while let Some(c) = rest.next() {
            if !c.is_ascii_alphanumeric() {
                after_digit = false;
                continue;
            }
            // A zero in front of another digit counts only inside of a number.
            if c == '0' && !after_digit && rest.peek().is_some_and(char::is_ascii_digit) {
                continue;
            }
            after_digit = c.is_ascii_digit();
            return Some(c.to_ascii_lowercase());
        }
        None
    })
}

impl Aliases {
    pub fn load(p: &'static Package) -> Option<Aliases> {
        let data = p.item("cnvalias.icu")?.body;
        let count = data.u32(0) as usize;
        let size = |section: usize| data.u32((section + 1) * 4) as usize;
        let mut starts = [(count + 1) * 4; 8];
        for i in 1..starts.len() {
            starts[i] = starts[i - 1] + if i <= count { size(i - 1) * 2 } else { 0 };
        }
        Some(Aliases { data, starts, converters: size(0), tags: size(1), names: size(2) })
    }

    fn word(&self, section: usize, i: usize) -> u16 {
        self.data.u16(self.starts[section] + i * 2)
    }

    fn text(&self, offset: u16) -> &'static str {
        let bytes = self.data.text(self.starts[7] + usize::from(offset) * 2);
        // All names of character sets are ASCII.
        std::str::from_utf8(bytes).unwrap_or_default()
    }

    /// The names of a converter in one standard, the usual one first.
    fn list(&self, tag: usize, converter: usize) -> impl Iterator<Item = &'static str> + '_ {
        let at = usize::from(self.word(4, tag * self.converters + converter));
        let count = if at == 0 { 0 } else { usize::from(self.word(5, at)) };
        (1..=count).map(move |i| self.word(5, at + i)).filter(|o| *o != 0).map(|o| self.text(o))
    }

    /// The converter for a name. Java puts `x-` in front of names that no standard has.
    pub fn converter(&self, name: &str) -> Option<&'static str> {
        self.known(name).or_else(|| self.known(name.strip_prefix("x-")?))
    }

    fn known(&self, name: &str) -> Option<&'static str> {
        // Of equal names, the last one counts.
        let found = (0..self.names).rev().find(|i| plain(self.text(self.word(2, *i))).eq(plain(name)))?;
        let index = usize::from(self.word(3, found) & 0xfff);
        (index < self.converters).then(|| self.text(self.word(0, index)))
    }

    /// The name that Java shows, and all other names.
    pub fn java_names(&self, converter: &str) -> Option<(String, Vec<String>)> {
        let i = self.converters().position(|c| c == converter)?;
        let first = |standard: &str| {
            let tag = (0..self.tags).find(|t| self.text(self.word(1, *t)) == standard)?;
            self.list(tag, i).next()
        };
        let mut all: Vec<&str> = Vec::new();
        for n in (0..self.tags).flat_map(|tag| self.list(tag, i)) {
            // Commas and the like are not allowed in names.
            let fits = n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:+".contains(c));
            if fits && !all.iter().any(|a| a.eq_ignore_ascii_case(n)) {
                all.push(n);
            }
        }
        let shown = first("MIME").or_else(|| first("IANA"));
        let shown = shown.or_else(|| all.iter().find(|a| a.starts_with("x-")).copied());
        let shown = shown.map_or_else(|| format!("x-{}", first("UTR22").unwrap_or(converter)), str::to_owned);
        Some((shown.clone(), all.into_iter().filter(|a| **a != shown).map(str::to_owned).collect()))
    }

    pub fn converters(&self) -> impl Iterator<Item = &'static str> + '_ {
        (0..self.converters).map(|i| self.text(self.word(0, i)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_stops_at_the_first_wrong_byte() {
        assert_eq!(utf8("\u{e9}".as_bytes()), Step::Units([0xe9, 0], 1, 2));
        assert_eq!(utf8("\u{1f600}x".as_bytes()), Step::Units([0xd83d, 0xde00], 2, 4));
        assert_eq!(utf8(&[0xe2, 0x82]), Step::More);
        assert_eq!(utf8(&[0xe2, 0x82, 0x41]), Step::Malformed(2));
        assert_eq!(utf8(&[0xed, 0xa0, 0x80]), Step::Malformed(1));
        assert_eq!(utf8(&[0xc0, 0x80]), Step::Malformed(1));
    }

    #[test]
    fn pairs_of_cesu8_are_two_characters() {
        let pair = [0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80];
        assert_eq!(cesu8(&pair), Step::Units([0xd83d, 0xde00], 2, 6));
        assert_eq!((cesu8(&pair[..5]), cesu8(&pair[..2])), (Step::More, Step::More));
        assert_eq!(cesu8(&[0xed, 0xa0, 0xbd, 0x41]), Step::Malformed(3));
        assert_eq!(cesu8("\u{1f600}".as_bytes()), Step::Malformed(1));
        assert_eq!(cesu8("\u{e9}".as_bytes()), Step::Units([0xe9, 0], 1, 2));
        let (mut state, mut out) = (State::new(), Vec::new());
        assert!(Kind::Cesu8.encode('\u{1f600}', &mut state, &mut out));
        assert_eq!(out, pair);
    }

    #[test]
    fn a_mark_says_the_order_of_what_follows() {
        let kind = Kind::Utf32 { big: true, mark: true };
        let (mut state, mut out) = (State::new(), Vec::new());
        assert!("a\u{666}".chars().all(|c| kind.encode(c, &mut state, &mut out)));
        assert_eq!(out, [0xff, 0xfe, 0, 0, 0x61, 0, 0, 0, 0x66, 0x06, 0, 0]);
    }

    #[test]
    fn each_set_in_the_list_opens() {
        let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
            eprintln!("skipped: BAREAPK_IMAGE is not set");
            return;
        };
        let package = Package::open(&std::path::Path::new(&image).join("icu")).unwrap();
        let package: &'static Package = Box::leak(Box::new(package));
        let aliases = Aliases::load(package).unwrap();
        for name in aliases.converters() {
            assert_eq!(Kind::is_there(package, name), Kind::open(package, name).is_ok(), "{name}");
        }
    }

    /// The file of a table as it lies beside a package.
    fn file_of(package: &Package, name: &str) -> Vec<u8> {
        let table = package.table(name).unwrap();
        // The end of a table in the package is not known, and none is longer.
        [&[32][..], &[0; 31], &table[..table.len().min(300_000)]].concat()
    }

    #[test]
    fn a_table_beside_the_package_is_the_same() {
        let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
            eprintln!("skipped: BAREAPK_IMAGE is not set");
            return;
        };
        let all = Package::open(&std::path::Path::new(&image).join("icu")).unwrap();
        let folder = std::env::temp_dir().join(format!("bareapk-tables-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("tables")).unwrap();
        std::fs::write(folder.join("icudt72l.dat"), crate::natives::icu::data::tests::package("a.res"))
            .unwrap();
        let small = Package::open(&folder).unwrap();
        let text = "a\u{6f22}\u{5b57}\u{3042}\u{30a2}";
        for name in ["ibm-943_P15A-2003", "ibm-1386_P100-2001"] {
            assert!(!small.has_table(name));
            assert_eq!(Kind::open(&small, name).err().as_deref(), Some(name));
            std::fs::write(folder.join(format!("tables/{name}.cnv")), file_of(&all, name)).unwrap();
            assert!(small.has_table(name));
            let bytes = |package: &Package| -> Vec<Vec<u8>> {
                let table = Table::load(package, name).unwrap();
                text.chars().map(|c| table.code_of(c).unwrap().to_vec()).collect()
            };
            assert_eq!(bytes(&small), bytes(&all), "{name}");
            let (one, other) = (Table::load(&small, name).unwrap(), Table::load(&all, name).unwrap());
            for code in bytes(&all) {
                assert_eq!(one.decode(&code, &mut 0), other.decode(&code, &mut 0), "{name} {code:x?}");
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn names_ignore_signs_and_leading_zeros() {
        assert!(plain("ISO_8859-01").eq(plain("iso88591")));
        assert!(plain("ibm-037").eq(plain("IBM37")));
        assert!(plain("cp100").ne(plain("cp1")));
    }
}
