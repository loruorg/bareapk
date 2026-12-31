//! Key character maps: which character a key gives with which modifiers. The files are those of the platform.

use std::collections::BTreeMap;

use super::names::NAMES;

pub(crate) const SHIFT: i32 = 0x1;
pub(crate) const ALT: i32 = 0x2;
const SYM: i32 = 0x4;
const FUNCTION: i32 = 0x8;
const ALT_LEFT: i32 = 0x10;
const ALT_RIGHT: i32 = 0x20;
const SHIFT_LEFT: i32 = 0x40;
const SHIFT_RIGHT: i32 = 0x80;
const CTRL: i32 = 0x1000;
const CTRL_LEFT: i32 = 0x2000;
const CTRL_RIGHT: i32 = 0x4000;
const META: i32 = 0x1_0000;
const META_LEFT: i32 = 0x2_0000;
const META_RIGHT: i32 = 0x4_0000;
const CAPS_LOCK: i32 = 0x10_0000;
const NUM_LOCK: i32 = 0x20_0000;
const SCROLL_LOCK: i32 = 0x40_0000;

const MODIFIERS: [(&str, i32); 19] = [
    ("base", 0),
    ("shift", SHIFT),
    ("lshift", SHIFT_LEFT),
    ("rshift", SHIFT_RIGHT),
    ("alt", ALT),
    ("lalt", ALT_LEFT),
    ("ralt", ALT_RIGHT),
    ("ctrl", CTRL),
    ("lctrl", CTRL_LEFT),
    ("rctrl", CTRL_RIGHT),
    ("meta", META),
    ("lmeta", META_LEFT),
    ("rmeta", META_RIGHT),
    ("sym", SYM),
    ("fn", FUNCTION),
    ("capslock", CAPS_LOCK),
    ("numlock", NUM_LOCK),
    ("scrolllock", SCROLL_LOCK),
    ("altgr", ALT_RIGHT),
];

/// Modifiers with two keys: any, left, right, and the code of the left key. The code of the right key follows it.
const PAIRS: [(i32, i32, i32, i32); 4] = [
    (SHIFT, SHIFT_LEFT, SHIFT_RIGHT, 59),
    (ALT, ALT_LEFT, ALT_RIGHT, 57),
    (CTRL, CTRL_LEFT, CTRL_RIGHT, 113),
    (META, META_LEFT, META_RIGHT, 117),
];
/// Modifiers with one key and its code.
const SINGLES: [(i32, i32); 5] =
    [(CAPS_LOCK, 115), (NUM_LOCK, 143), (SCROLL_LOCK, 116), (SYM, 63), (FUNCTION, 119)];

/// `KeyCharacterMap.getKeyboardType`.
const KINDS: [(&str, i32); 5] =
    [("NUMERIC", 1), ("PREDICTIVE", 2), ("ALPHA", 3), ("FULL", 4), ("SPECIAL_FUNCTION", 5)];

#[derive(Clone, Default, PartialEq, Debug)]
struct Behavior {
    meta: i32,
    character: u16,
    fallback: i32,
}

#[derive(Clone, Default, PartialEq, Debug)]
struct Entry {
    label: u16,
    number: u16,
    /// In the order of the file. The last one that fits counts.
    behaviors: Vec<Behavior>,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct KeyMap {
    pub kind: i32,
    keys: BTreeMap<i32, Entry>,
}

/// One press or release that a text needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stroke {
    pub code: i32,
    pub down: bool,
    pub meta: i32,
}

pub(crate) fn code_of(name: &str) -> Option<i32> {
    NAMES.iter().position(|n| *n == name).map(|i| i as i32)
}

pub(crate) fn name_of(code: i32) -> Option<&'static str> {
    NAMES.get(usize::try_from(code).ok()?).copied()
}

/// If a key with these modifiers does what `wanted` describes. Ctrl, Alt and Meta must be the same, the others need to be
/// there.
fn fits(meta: i32, wanted: i32) -> bool {
    if meta & wanted != wanted {
        return false;
    }
    let mut left_over = 0;
    for (any, left, right, _) in &PAIRS[1..] {
        let mut extra = meta & !wanted & (any | left | right);
        if wanted & any != 0 {
            extra &= !(left | right);
        } else if wanted & (left | right) != 0 {
            extra &= !any;
        }
        left_over |= extra;
    }
    left_over == 0
}

/// The character of `'a'`, `'\n'` or `'\u00e7'`.
fn character(token: &str) -> Option<u16> {
    let inner = token.strip_prefix('\'')?.strip_suffix('\'')?;
    if let Some(escaped) = inner.strip_prefix('\\') {
        return match escaped {
            "n" => Some(10),
            "t" => Some(9),
            "\\" => Some(92),
            "'" => Some(39),
            "\"" => Some(34),
            _ => u16::from_str_radix(escaped.strip_prefix('u')?, 16).ok(),
        };
    }
    let mut units = inner.encode_utf16();
    units.next().filter(|_| units.next().is_none())
}

/// The words of a value. A character in quotes can be a blank or `#`.
fn tokens(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() && !rest.starts_with('#') {
        let end = if let Some(inner) = rest.strip_prefix('\'') {
            // The quote that ends it is not the one behind a backslash.
            let from = if inner.starts_with('\\') { 3 } else { 2 };
            rest.char_indices().skip(from).find(|(_, c)| *c == '\'').map_or(rest.len(), |(i, _)| i + 1)
        } else {
            rest.find(char::is_whitespace).unwrap_or(rest.len())
        };
        out.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    out
}

impl Entry {
    /// A key that names no character for telephone numbers has the digit that it types, or else such a sign.
    fn find_number(&mut self) {
        let typed = || self.behaviors.iter().rev().filter_map(|b| char::from_u32(b.character.into()));
        if self.number == 0 {
            let digit = typed().find(char::is_ascii_digit);
            let sign = || typed().find(|c| "()#*-+,.':;/".contains(*c));
            self.number = digit.or_else(sign).map_or(0, |c| c as u16);
        }
    }
}

impl KeyMap {
    /// Reads a `.kcm` file. Lines that make no sense are left out.
    pub fn parse(text: &str) -> KeyMap {
        let mut out = KeyMap { kind: 4, keys: BTreeMap::new() };
        let mut key = None;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if let Some(kind) = line.strip_prefix("type ") {
                out.kind = KINDS.iter().find(|(n, _)| *n == kind.trim()).map_or(out.kind, |(_, k)| *k);
            } else if let Some(name) = line.strip_prefix("key ") {
                key = code_of(name.trim_end_matches('{').trim());
                if let Some(code) = key {
                    out.keys.insert(code, Entry::default());
                }
            } else if line == "}" {
                if let Some(entry) = key.take().and_then(|k| out.keys.get_mut(&k)) {
                    entry.find_number();
                }
            } else if let (Some((names, value)), Some(entry)) =
                (line.split_once(':'), key.and_then(|k| out.keys.get_mut(&k)))
            {
                entry.add(names, &tokens(value));
            }
        }
        out
    }

    fn behavior(&self, code: i32, meta: i32) -> Option<&Behavior> {
        self.keys.get(&code)?.behaviors.iter().rev().find(|b| fits(meta, b.meta))
    }

    pub fn character(&self, code: i32, meta: i32) -> u16 {
        self.behavior(code, meta).map_or(0, |b| b.character)
    }

    pub fn label(&self, code: i32) -> u16 {
        self.keys.get(&code).map_or(0, |k| k.label)
    }

    pub fn number(&self, code: i32) -> u16 {
        self.keys.get(&code).map_or(0, |k| k.number)
    }

    /// The key that takes the place of one that the app did not handle, with the modifiers that stay.
    pub fn fallback(&self, code: i32, meta: i32) -> Option<(i32, i32)> {
        let behavior = self.behavior(code, meta).filter(|b| b.fallback != 0)?;
        Some((behavior.fallback, meta & !behavior.meta))
    }

    /// The one of `wanted` that the key can give: with these modifiers if possible, else the most general one.
    pub fn best(&self, code: i32, wanted: &[u16], meta: i32) -> u16 {
        let Some(key) = self.keys.get(&code) else { return 0 };
        let able =
            || key.behaviors.iter().rev().filter(|b| b.character != 0 && wanted.contains(&b.character));
        able().find(|b| b.meta & meta == b.meta).or_else(|| able().next_back()).map_or(0, |b| b.character)
    }

    /// The strokes that type a text, or None if a character is on no key.
    pub fn strokes(&self, text: &[u16]) -> Option<Vec<Stroke>> {
        let mut out = Vec::new();
        for c in text {
            let on_key = |k: &Entry| k.behaviors.iter().find(|b| b.character == *c).map(|b| b.meta);
            let (code, meta) = self.keys.iter().find_map(|(code, key)| Some((*code, on_key(key)?)))?;
            let mut held = 0;
            let modifiers = modifier_keys(meta);
            for (code, bits) in &modifiers {
                held |= bits;
                out.push(Stroke { code: *code, down: true, meta: held });
            }
            out.push(Stroke { code, down: true, meta: held });
            out.push(Stroke { code, down: false, meta: held });
            for (code, bits) in modifiers.iter().rev() {
                held &= !bits;
                out.push(Stroke { code: *code, down: false, meta: held });
            }
        }
        Some(out)
    }
}

/// The keys to hold for a set of modifiers, each with the bits that it sets.
fn modifier_keys(meta: i32) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    for (bit, code) in SINGLES {
        if meta & bit != 0 {
            out.push((code, bit));
        }
    }
    for (any, left, right, code) in PAIRS {
        if meta & left != 0 || meta & (any | right) == any {
            out.push((code, left | any));
        }
        if meta & right != 0 {
            out.push((code + 1, right | any));
        }
    }
    out
}

impl Entry {
    fn add(&mut self, names: &str, value: &[&str]) {
        let mut made = Behavior::default();
        let mut words = value.iter();
        while let Some(word) = words.next() {
            match *word {
                "none" => {}
                "fallback" => made.fallback = words.next().and_then(|w| code_of(w)).unwrap_or(0),
                "replace" => {
                    words.next();
                }
                other => made.character = character(other).unwrap_or(0),
            }
        }
        for name in names.split(',').map(str::trim) {
            match name {
                "label" => self.label = made.character,
                "number" => self.number = made.character,
                _ => {
                    let bit = |m: &str| MODIFIERS.iter().find(|(n, _)| *n == m.trim()).map(|(_, b)| *b);
                    let meta = name.split('+').try_fold(0, |all, m| Some(all | bit(m)?));
                    if let Some(meta) = meta {
                        self.behaviors.push(Behavior { meta, ..made.clone() });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "
type FULL
key A {
    label:              'A'
    number:             '2'
    base:               'a'
    shift, capslock:    'A'
    shift+capslock:     'a'
    alt:                '\\u00e7'
}
key 3 {
    base:               '3'
    shift:              '#'
}
key ESCAPE {
    base:               none
    alt, meta:          fallback HOME
}
key NUMPAD_ENTER {
    base:               '\\n' fallback ENTER
}
";

    #[test]
    fn finds_characters() {
        let map = KeyMap::parse(TEXT);
        assert_eq!(map.kind, 4);
        let of = |meta| char::from_u32(map.character(29, meta).into()).unwrap();
        assert_eq!(
            [of(0), of(SHIFT | SHIFT_LEFT), of(CAPS_LOCK), of(SHIFT | CAPS_LOCK)],
            ['a', 'A', 'A', 'a']
        );
        assert_eq!([of(ALT), of(CTRL)], ['ç', '\0']);
        assert_eq!((map.label(29), map.number(29)), (65, 50));
        assert_eq!(map.character(10, SHIFT), 35);
        assert_eq!((map.number(10), map.number(111)), (51, 0));
        assert_eq!(map.fallback(111, ALT | ALT_LEFT | SHIFT), Some((3, ALT_LEFT | SHIFT)));
        assert_eq!(map.fallback(111, 0), None);
        assert_eq!((map.character(160, 0), map.fallback(160, 0)), (10, Some((66, 0))));
        assert_eq!(map.best(29, &[65, 97], 0), 97);
        assert_eq!(map.best(29, &[65], 0), 65);
    }

    #[test]
    fn types_text() {
        let map = KeyMap::parse(TEXT);
        let shift = SHIFT | SHIFT_LEFT;
        let expected = [(59, true, shift), (29, true, shift), (29, false, shift), (59, false, 0)];
        let made = map.strokes(&[65]).unwrap();
        assert_eq!(made.iter().map(|s| (s.code, s.down, s.meta)).collect::<Vec<_>>(), expected);
        assert_eq!(map.strokes(&[0x4e2d]), None);
    }
}
