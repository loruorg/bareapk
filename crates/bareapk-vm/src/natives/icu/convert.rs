//! Character sets: UTF-8, UTF-16, UTF-32, ASCII and Latin-1 in code, all others from the tables of the ICU data.

use std::sync::Arc;

use super::data::{Data, Package};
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
    /// Big-endian or not, and whether a mark at the start decides.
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
    pub fn load(p: &Package, name: &str) -> Option<Table> {
        let body = p.item(&format!("{name}.cnv"))?.body;
        let at = |i: usize| body.0.get(i).copied().unwrap_or(0);
        let size = body.u32(0) as usize;
        let (max, kind) = (at(71), at(69));
        let substitute = (0..usize::from(at(76)).min(4)).map(|i| at(72 + i)).collect();
        // Only the kind with state tables is in the platform's data, besides those that are written above.
        if kind != 2 {
            return None;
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
            return Some(Table { substitute, extension, reverse: Default::default(), max, ..base });
        }
        let count = d.u32(4) as usize;
        let row = |s: usize| std::array::from_fn(|i| d.u32(words * 4 + (s * 256 + i) * 4) as i32);
        let units_at = d.u32(12) as usize;
        let units_end = (d.u32(16) as usize).max(units_at);
        // Without a table from Unicode, the place of the next part says where the units end.
        let ends = [d.u32(16), d.u32(20), flags >> 8].map(|e| e as usize);
        let end = ends.into_iter().filter(|e| *e > units_at).min().unwrap_or(units_end);
        Some(Table {
            min: at(70),
            max,
            substitute,
            states: (0..count.min(128)).map(row).collect(),
            units: (units_at..end).step_by(2).map(|i| d.u16(i)).collect(),
            extension,
            shifts: output == 12,
            reverse: Default::default(),
        })
    }

    fn decode(&self, b: &[u8], state: &mut u8) -> Step {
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
                7 => return Step::Malformed(used),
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
                match self.decode(code, &mut s) {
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

impl Kind {
    /// The character set for one of the names that ICU gives its converters.
    pub fn open(p: &Package, name: &str) -> Option<Kind> {
        Some(match name {
            "UTF-8" => Kind::Utf8,
            "UTF-16" => Kind::Utf16 { big: true, mark: true },
            "UTF-16BE" => Kind::Utf16 { big: true, mark: false },
            "UTF-16LE" => Kind::Utf16 { big: false, mark: false },
            "UTF-32" => Kind::Utf32 { big: true, mark: true },
            "UTF-32BE" => Kind::Utf32 { big: true, mark: false },
            "UTF-32LE" => Kind::Utf32 { big: false, mark: false },
            "US-ASCII" => Kind::Direct(0x7f),
            "ISO-8859-1" => Kind::Direct(0xff),
            _ => Kind::Table(Arc::new(Table::load(p, name)?)),
        })
    }

    /// Decodes the start of `b`, which is not empty.
    pub fn decode(&self, b: &[u8], state: &mut State) -> Step {
        match self {
            Kind::Utf8 => utf8(b),
            Kind::Utf16 { big, mark } => {
                let mut big = *big;
                if *mark {
                    if state.order == 0 {
                        let Some(first) = b.first_chunk::<2>() else { return Step::More };
                        state.order = if *first == [0xff, 0xfe] { 2 } else { 1 };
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
        }
    }

    /// Encodes one character. False if the set does not have it.
    pub fn encode(&self, c: char, state: &mut State, out: &mut Vec<u8>) -> bool {
        match self {
            Kind::Utf8 => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            Kind::Utf16 { big, mark } => {
                if *mark && std::mem::take(&mut state.start) {
                    out.extend([0xfe, 0xff]);
                }
                let put = |u: &u16| if *big { u.to_be_bytes() } else { u.to_le_bytes() };
                out.extend(c.encode_utf16(&mut [0; 2]).iter().flat_map(put));
            }
            Kind::Utf32 { big, mark } => {
                if *mark && std::mem::take(&mut state.start) {
                    out.extend([0, 0, 0xfe, 0xff]);
                }
                out.extend(if *big { (c as u32).to_be_bytes() } else { (c as u32).to_le_bytes() });
            }
            Kind::Direct(max) if c as u32 <= (*max).into() => out.push(c as u8),
            Kind::Direct(_) => return false,
            Kind::Table(t) => {
                let Some(code) = t.reverse().one.get(&(c as u32)) else { return false };
                if t.shifts {
                    let wide = code.len() > 1;
                    if wide != (state.shift != 0) {
                        state.shift = wide.into();
                        out.push(if wide { 0x0e } else { 0x0f });
                    }
                }
                out.extend_from_slice(code);
            }
        }
        true
    }

    pub fn substitute(&self) -> Vec<u8> {
        match self {
            Kind::Utf8 => "\u{fffd}".into(),
            Kind::Utf16 { big: false, .. } => vec![0xfd, 0xff],
            Kind::Utf16 { .. } => vec![0xff, 0xfd],
            Kind::Utf32 { big: false, .. } => vec![0xfd, 0xff, 0, 0],
            Kind::Utf32 { .. } => vec![0, 0, 0xff, 0xfd],
            Kind::Direct(_) => vec![0x1a],
            Kind::Table(t) => t.substitute.clone(),
        }
    }

    /// The smallest and largest number of bytes for a UTF-16 unit.
    pub fn sizes(&self) -> (u8, u8) {
        match self {
            Kind::Utf8 => (1, 3),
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

/// The table of names: `cnvalias.icu`.
pub(crate) struct Aliases {
    converters: Vec<String>,
    /// Each name with letters and digits only, with its converter.
    names: Map<String, usize>,
    /// Names by converter and standard.
    standards: Vec<(String, Vec<Vec<String>>)>,
}

/// Names are the same if their letters and numbers are, without leading zeros.
fn plain(name: &str) -> String {
    let mut out = String::new();
    let mut after_digit = false;
    let mut rest = name.chars().peekable();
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
        out.push(c.to_ascii_lowercase());
    }
    out
}

impl Aliases {
    pub fn load(p: &Package) -> Option<Aliases> {
        let d: Data<'_> = p.item("cnvalias.icu")?.body;
        let count = d.u32(0) as usize;
        let sizes: Vec<usize> = (1..=count).map(|i| d.u32(i * 4) as usize).collect();
        let mut starts = vec![(count + 1) * 4];
        for s in &sizes {
            starts.push(starts.last()? + s * 2);
        }
        let word = |section: usize, i: usize| d.u16(starts[section] + i * 2);
        let text =
            |offset: u16| String::from_utf8_lossy(d.text(starts[7] + usize::from(offset) * 2)).into_owned();
        let converters: Vec<String> = (0..sizes[0]).map(|i| text(word(0, i))).collect();
        let mut names = Map::default();
        for i in 0..sizes[2] {
            names.insert(plain(&text(word(2, i))), usize::from(word(3, i) & 0xfff));
        }
        let tags: Vec<String> = (0..sizes[1]).map(|i| text(word(1, i))).collect();
        let list = |tag: usize, converter: usize| -> Vec<String> {
            let at = usize::from(word(4, tag * converters.len() + converter));
            if at == 0 {
                return Vec::new();
            }
            (1..=usize::from(word(5, at))).map(|i| word(5, at + i)).filter(|o| *o != 0).map(text).collect()
        };
        let standards = tags
            .iter()
            .enumerate()
            .map(|(t, n)| (n.clone(), (0..converters.len()).map(|c| list(t, c)).collect()))
            .collect();
        Some(Aliases { converters, names, standards })
    }

    fn index(&self, name: &str) -> Option<usize> {
        self.names.get(&plain(name)).copied().filter(|i| *i < self.converters.len())
    }

    /// The converter for a name.
    pub fn converter(&self, name: &str) -> Option<&str> {
        self.index(name).map(|i| &*self.converters[i])
    }

    /// The name that Java shows, and all other names.
    pub fn java_names(&self, converter: &str) -> Option<(String, Vec<String>)> {
        let i = self.converters.iter().position(|c| c == converter)?;
        let of = |tag: &str| self.standards.iter().find(|s| s.0 == tag).map_or(&[][..], |s| &s.1[i][..]);
        let mut all: Vec<String> = Vec::new();
        for n in self.standards.iter().flat_map(|s| &s.1[i]) {
            // Commas and the like are not allowed in names.
            let fits = n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:+".contains(c));
            if fits && !all.iter().any(|a| a.eq_ignore_ascii_case(n)) {
                all.push(n.clone());
            }
        }
        let shown = of("MIME").first().or(of("IANA").first()).cloned();
        let shown = shown.or_else(|| all.iter().find(|a| a.starts_with("x-")).cloned());
        let shown = shown.unwrap_or_else(|| format!("x-{}", of("UTR22").first().map_or(converter, |n| n)));
        all.retain(|a| *a != shown);
        Some((shown, all))
    }

    pub fn converters(&self) -> &[String] {
        &self.converters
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
    fn names_ignore_signs_and_leading_zeros() {
        assert_eq!(plain("ISO_8859-01"), plain("iso88591"));
        assert_eq!(plain("ibm-037"), plain("IBM37"));
        assert_ne!(plain("cp100"), plain("cp1"));
    }
}
