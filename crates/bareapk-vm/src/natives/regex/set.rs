//! Sets of characters, and the sets that names in patterns stand for.

use std::sync::{Arc, Mutex};

use crate::hash::Map;
use crate::natives::icu::Icu;
use crate::natives::icu::chars::is_ignorable;
use crate::natives::icu::data::{Data, Package};
use crate::natives::icu::props::{Props, category as cat};

pub(super) const LAST: u32 = 0x10_ffff;
/// Tests name no single characters behind this one.
const PLAIN: u32 = 0x3000;

/// Ranges in order, without overlaps, with a bitmap for the first 256 characters.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Set {
    ranges: Vec<(u32, u32)>,
    low: [u64; 4],
}

impl Set {
    pub fn from_ranges(mut ranges: Vec<(u32, u32)>) -> Set {
        ranges.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (a, b) in ranges {
            match merged.last_mut() {
                Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        let mut low = [0; 4];
        for (a, b) in &merged {
            for c in *a..=(*b).min(255) {
                low[c as usize / 64] |= 1 << (c % 64);
            }
        }
        Set { ranges: merged, low }
    }

    /// All characters that pass a test. From [`PLAIN`] on, the test only looks at properties.
    pub fn from_test(p: &Props, test: impl Fn(u32) -> bool) -> Set {
        let mut ranges = Vec::new();
        let mut start = None;
        // The last block, if all of its characters have the same answer. Most of Unicode is empty or one large script.
        let mut last = None;
        for first in (0..=LAST).step_by(32) {
            let block = p.block(first);
            if first > PLAIN && last == Some(block) {
                continue;
            }
            let answers = (0..32).fold(0u32, |answers, i| answers | u32::from(test(first + i)) << i);
            for c in first..first + 32 {
                match (answers >> (c - first) & 1 != 0, start) {
                    (true, None) => start = Some(c),
                    (false, Some(s)) => {
                        ranges.push((s, c - 1));
                        start = None;
                    }
                    _ => {}
                }
            }
            last = matches!(answers, 0 | u32::MAX).then_some(block);
        }
        ranges.extend(start.map(|s| (s, LAST)));
        Set::from_ranges(ranges)
    }

    #[inline]
    pub fn has(&self, c: u32) -> bool {
        if c < 256 {
            return self.low[c as usize / 64] >> (c % 64) & 1 != 0;
        }
        let i = self.ranges.partition_point(|r| r.1 < c);
        self.ranges.get(i).is_some_and(|r| r.0 <= c)
    }

    pub fn ranges(&self) -> &[(u32, u32)] {
        &self.ranges
    }

    pub fn inverse(&self) -> Set {
        let mut ranges = Vec::new();
        let mut next = 0;
        for (a, b) in &self.ranges {
            if *a > next {
                ranges.push((next, a - 1));
            }
            next = b + 1;
        }
        if next <= LAST {
            ranges.push((next, LAST));
        }
        Set::from_ranges(ranges)
    }

    pub fn union(&self, other: &Set) -> Set {
        Set::from_ranges([&self.ranges[..], &other.ranges[..]].concat())
    }

    pub fn intersection(&self, other: &Set) -> Set {
        self.inverse().union(&other.inverse()).inverse()
    }

    /// Adds all characters that differ from one of the set only by case.
    pub fn close_case(&self, p: &Props) -> Set {
        let mut ranges = self.ranges.clone();
        for (a, b) in &self.ranges {
            // The rest of Unicode has no case. A set of everything is closed already.
            for c in *a..=(*b).min(0x1_ffff) {
                p.case_closure(c, |o| ranges.push((o, o)));
            }
        }
        Set::from_ranges(ranges)
    }
}

/// Sets by name, made when a pattern first uses them.
#[derive(Default)]
pub(crate) struct NamedSets {
    known: Mutex<Map<String, Option<Arc<Set>>>>,
    names: std::sync::OnceLock<PropertyNames>,
}

/// Names of scripts, blocks and categories from `pnames.icu`, in a form without case and separators.
#[derive(Default)]
struct PropertyNames {
    scripts: Map<String, u32>,
    blocks: Map<String, u32>,
    /// Bits of the general categories.
    categories: Map<String, u32>,
}

fn plain(name: &str) -> String {
    name.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).flat_map(char::to_lowercase).collect()
}

const SCRIPT: u32 = 0x100a;
const BLOCK: u32 = 0x1001;
const CATEGORY_MASK: u32 = 0x2000;

impl PropertyNames {
    fn load(p: &Package) -> PropertyNames {
        let Some(item) = p.item("pnames.icu") else { return PropertyNames::default() };
        let d = item.body;
        let maps = d.from(d.u32(0) as usize);
        let groups = d.from(d.u32(8) as usize);
        let word = |i: usize| maps.u32(i * 4);
        let of = |property: u32| -> Map<String, u32> {
            let mut out = Map::default();
            let mut at = 1;
            for _ in 0..word(0) {
                let (start, limit) = (word(at), word(at + 1));
                at += 2;
                if (start..limit).contains(&property) {
                    let map = word(at + (property - start) as usize * 2 + 1) as usize;
                    if map != 0 {
                        read_values(maps, groups, map + 1, &mut out);
                    }
                    return out;
                }
                at += (limit - start) as usize * 2;
            }
            out
        };
        PropertyNames { scripts: of(SCRIPT), blocks: of(BLOCK), categories: of(CATEGORY_MASK) }
    }
}

/// The names of the values of one property.
fn read_values(maps: Data<'_>, groups: Data<'_>, mut at: usize, out: &mut Map<String, u32>) {
    let word = |i: usize| maps.u32(i * 4);
    let mut add = |value: u32, group: u32| {
        let mut p = group as usize;
        if p == 0 {
            return;
        }
        let count = groups.0.get(p).copied().unwrap_or(0);
        p += 1;
        for _ in 0..count {
            let name = groups.text(p);
            p += name.len() + 1;
            if !name.is_empty() {
                out.insert(plain(&String::from_utf8_lossy(name)), value);
            }
        }
    };
    let ranges = word(at);
    at += 1;
    if ranges < 16 {
        for _ in 0..ranges {
            let (start, limit) = (word(at), word(at + 1));
            at += 2;
            for v in start..limit.min(start + 0x1000) {
                add(v, word(at));
                at += 1;
            }
        }
    } else {
        let n = (ranges - 16) as usize;
        for i in 0..n {
            add(word(at + i), word(at + n + i));
        }
    }
}

const MARK: u32 = 1 << cat::NONSPACING | 1 << cat::ENCLOSING | 1 << cat::SPACING;
const PUNCTUATION: u32 = 0x3078_0000 | 1 << cat::CONNECTOR | 1 << 23;

fn is_line_end(c: u32) -> bool {
    matches!(c, 0xa..=0xd | 0x85 | 0x2028 | 0x2029)
}

impl NamedSets {
    /// The set for a name in `\p{...}`, or for one of the letters `d w s h v`.
    pub fn get(&self, icu: &Icu, name: &str) -> Option<Arc<Set>> {
        if let Some(known) = self.known.lock().unwrap_or_else(|e| e.into_inner()).get(name) {
            return known.clone();
        }
        let made = self.make(icu, name).map(Arc::new);
        self.known.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), made.clone());
        made
    }

    fn make(&self, icu: &Icu, name: &str) -> Option<Set> {
        let p = &icu.props;
        // The names with one lower case letter are those of the escapes.
        match name {
            "d" => return Some(Set::from_test(p, |c| p.category(c) == cat::DECIMAL)),
            "w" => {
                let wanted = MARK | 1 << cat::DECIMAL | 1 << cat::CONNECTOR;
                return Some(Set::from_test(p, |c| {
                    p.is_alphabetic(c) || p.is_in(c, wanted) || matches!(c, 0x200c | 0x200d)
                }));
            }
            "s" => return Some(Set::from_test(p, |c| p.is_white_space(c))),
            "h" => return Some(Set::from_test(p, |c| c == 9 || p.category(c) == cat::SPACE)),
            "v" => return Some(Set::from_test(p, is_line_end)),
            _ => {}
        }
        let (name, value) = name.split_once(['=', ':']).map_or((name, None), |(n, v)| (n, Some(v)));
        let names = self.names.get_or_init(|| PropertyNames::load(icu.package));
        let script = |n: &str| {
            let code = *names.scripts.get(n)?;
            Some(Set::from_test(p, |c| script_of(p, c) == code))
        };
        let block = |n: &str| {
            let code = *names.blocks.get(n)?;
            Some(Set::from_test(p, |c| p.vector(c, 0) >> 8 & 0x1ff == code))
        };
        let category = |n: &str| {
            let mask = *names.categories.get(n)?;
            Some(Set::from_test(p, |c| p.is_in(c, mask)))
        };
        if let Some(v) = value {
            let v = plain(v);
            return match &*plain(name) {
                "script" | "sc" => script(&v),
                "block" | "blk" | "inblock" => block(&v),
                "generalcategory" | "gc" => category(&v),
                _ => None,
            };
        }
        if let Some(java) = name.strip_prefix("java") {
            return java_set(p, java);
        }
        let full = plain(name);
        if let Some(b) = name.strip_prefix("In").and_then(|n| block(&plain(n))) {
            return Some(b);
        }
        binary_set(p, &full).or_else(|| category(&full)).or_else(|| script(&full)).or_else(|| {
            let rest = full.strip_prefix("is")?;
            binary_set(p, rest).or_else(|| category(rest)).or_else(|| script(rest))
        })
    }
}

fn script_of(p: &Props, c: u32) -> u32 {
    let v = p.vector(c, 0) & 0x00f0_00ff;
    let code = v & 0xff;
    match v >> 20 {
        0 => code,
        // Characters of several scripts name a list, whose owner is "common" or "inherited".
        1 => 0,
        2 => 1,
        _ => u32::from(p.script_extensions.get(code as usize).copied().unwrap_or(0)),
    }
}

fn binary_set(p: &Props, name: &str) -> Option<Set> {
    let has = |bit: u32| Some(Set::from_test(p, |c| p.has(c, bit)));
    let graph = |c: u32| !p.is_white_space(c) && !matches!(p.category(c), 0 | cat::CONTROL | 18);
    match name {
        "all" | "any" => Some(Set::from_ranges(vec![(0, LAST)])),
        "ascii" => Some(Set::from_ranges(vec![(0, 0x7f)])),
        "assigned" => Some(Set::from_test(p, |c| p.category(c) != cat::UNASSIGNED)),
        "whitespace" | "space" | "wspace" => has(0),
        "dash" => has(1),
        "hyphen" => has(2),
        "quotationmark" | "qmark" => has(3),
        "terminalpunctuation" | "term" => has(4),
        "math" => has(5),
        "hexdigit" | "hex" => has(6),
        "asciihexdigit" | "ahex" => has(7),
        "alphabetic" | "alpha" => has(8),
        "ideographic" | "ideo" => has(9),
        "diacritic" | "dia" => has(10),
        "extender" | "ext" => has(11),
        "noncharactercodepoint" => has(12),
        "defaultignorablecodepoint" | "di" => has(19),
        "xidstart" => has(22),
        "xidcontinue" => has(23),
        "idstart" | "ids" => has(24),
        "idcontinue" | "idc" => has(25),
        "lowercase" | "lower" => Some(Set::from_test(p, |c| p.case_type(c) == 1)),
        "uppercase" | "upper" => Some(Set::from_test(p, |c| p.case_type(c) == 2)),
        "alnum" => Some(Set::from_test(p, |c| p.is_alphabetic(c) || p.category(c) == cat::DECIMAL)),
        "digit" => Some(Set::from_test(p, |c| p.category(c) == cat::DECIMAL)),
        "xdigit" => Some(Set::from_test(p, |c| p.has(c, 6) || p.category(c) == cat::DECIMAL)),
        "punct" => Some(Set::from_test(p, |c| p.is_in(c, PUNCTUATION))),
        "blank" => Some(Set::from_test(p, |c| c == 9 || p.category(c) == cat::SPACE)),
        "cntrl" => Some(Set::from_test(p, |c| p.category(c) == cat::CONTROL)),
        "graph" => Some(Set::from_test(p, graph)),
        "print" => Some(Set::from_test(p, |c| graph(c) || p.category(c) == cat::SPACE)),
        "word" => Some(Set::from_test(p, |c| {
            p.is_alphabetic(c) || p.is_in(c, MARK | 1 << cat::DECIMAL | 1 << cat::CONNECTOR)
        })),
        "latin1" => Some(Set::from_ranges(vec![(0, 0xff)])),
        _ => None,
    }
}

/// The tests of `java.lang.Character` by name.
fn java_set(p: &Props, name: &str) -> Option<Set> {
    let letters: u32 = (1 << (cat::OTHER_LETTER + 1)) - 2;
    let starts = letters | 1 << cat::CURRENCY | 1 << cat::CONNECTOR;
    let goes_on = 1 << cat::DECIMAL | 1 << cat::LETTER_NUMBER | 1 << cat::SPACING | 1 << cat::NONSPACING;
    let test: Box<dyn Fn(u32) -> bool + '_> = match name {
        "LowerCase" => Box::new(|c| p.case_type(c) == 1),
        "UpperCase" => Box::new(|c| p.case_type(c) == 2),
        "TitleCase" => Box::new(|c| p.category(c) == cat::TITLE),
        "Letter" => Box::new(move |c| p.is_in(c, letters)),
        "LetterOrDigit" => Box::new(move |c| p.is_in(c, letters | 1 << cat::DECIMAL)),
        "Digit" => Box::new(|c| p.category(c) == cat::DECIMAL),
        "Alphabetic" => Box::new(|c| p.is_alphabetic(c)),
        "Ideographic" => Box::new(|c| p.is_ideographic(c)),
        "Defined" => Box::new(|c| p.category(c) != cat::UNASSIGNED),
        "Mirrored" => Box::new(|c| p.is_mirrored(c)),
        "JavaIdentifierStart" => Box::new(move |c| p.is_in(c, starts)),
        "JavaIdentifierPart" => Box::new(move |c| p.is_in(c, starts | goes_on) || is_ignorable(p, c)),
        "UnicodeIdentifierStart" => Box::new(move |c| p.is_in(c, letters | 1 << cat::LETTER_NUMBER)),
        "UnicodeIdentifierPart" => {
            let wanted = letters | goes_on | 1 << cat::CONNECTOR;
            Box::new(move |c| p.is_in(c, wanted) || is_ignorable(p, c))
        }
        "IdentifierIgnorable" => Box::new(|c| is_ignorable(p, c)),
        "ValidCodePoint" => Box::new(|_| true),
        "SupplementaryCodePoint" => Box::new(|c| c > 0xffff),
        "ISOControl" => Box::new(|c| c < 0x20 || (0x7f..0xa0).contains(&c)),
        "SpaceChar" => Box::new(|c| p.is_in(c, 0x7000)),
        "Whitespace" => Box::new(|c| {
            p.is_in(c, 0x7000) && !matches!(c, 0xa0 | 0x2007 | 0x202f) || matches!(c, 9..=13 | 0x1c..=0x1f)
        }),
        _ => return None,
    };
    Some(Set::from_test(p, test))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_blocks_have_one_answer() {
        let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
            eprintln!("skipped: BAREAPK_IMAGE is not set");
            return;
        };
        let package = Package::open(&std::path::Path::new(&image).join("icu")).unwrap();
        let p = Props::load(Box::leak(Box::new(package))).unwrap();
        let tests: [&dyn Fn(u32) -> bool; 6] = [
            &|c| p.is_alphabetic(c),
            &|c| p.is_white_space(c) || c == 0x202f,
            &|c| p.category(c) != cat::UNASSIGNED,
            &|c| p.case_type(c) == 1,
            &|c| p.is_mirrored(c),
            &|c| script_of(&p, c) == 25,
        ];
        for (n, test) in tests.into_iter().enumerate() {
            let set = Set::from_test(&p, test);
            let wrong = (0..=LAST).find(|c| set.has(*c) != test(*c));
            assert_eq!(wrong, None, "test {n}");
            assert!(!set.ranges.is_empty());
        }
    }

    #[test]
    fn algebra_of_sets() {
        let a = Set::from_ranges(vec![(5, 10), (8, 20), (21, 22), (300, 400)]);
        assert_eq!(a.ranges(), [(5, 22), (300, 400)]);
        assert!(a.has(5) && a.has(22) && !a.has(23) && a.has(350) && !a.has(401));
        assert_eq!(a.inverse().inverse(), a);
        let b = Set::from_ranges(vec![(20, 310)]);
        assert_eq!(a.intersection(&b).ranges(), [(20, 22), (300, 310)]);
    }
}
