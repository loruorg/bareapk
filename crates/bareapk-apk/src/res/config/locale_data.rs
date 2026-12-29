//! Which of two regions fits a requested locale better, and which script a locale has.

use std::sync::LazyLock;

use super::tables::{LIKELY_SCRIPTS, PARENTS, REPRESENTATIVE};

pub(super) type Script = [u8; 4];
pub(super) type Code = [u8; 2];

const ROOT: u32 = 0;
const US_SPANISH: u32 = 0x6573_5553;
const MEXICAN_SPANISH: u32 = 0x6573_4d58;
const LATIN_AMERICAN_SPANISH: u32 = 0x6573_a424;
const ENGLISH: u32 = 0x656e_0000;
const INTERNATIONAL_ENGLISH: u32 = 0x656e_8400;

static SCRIPTS: LazyLock<Vec<(u32, Script)>> = LazyLock::new(|| {
    let pairs = LIKELY_SCRIPTS.iter().flat_map(|(script, locales)| locales.iter().map(|l| (*l, **script)));
    let mut out: Vec<_> = pairs.collect();
    out.sort_unstable();
    out
});

fn pack(language: Code, region: Code) -> u32 {
    u32::from_be_bytes([language[0], language[1], region[0], region[1]])
}

/// The script of a locale. Zeros when nobody knows it.
pub(super) fn likely_script(language: Code, region: Code) -> Script {
    let find = |key: u32| SCRIPTS.binary_search_by_key(&key, |(l, _)| *l).ok().map(|n| SCRIPTS[n].1);
    if language[0] == 0 {
        return [0; 4];
    }
    find(pack(language, region)).or_else(|| find(pack(language, [0; 2]))).unwrap_or_default()
}

fn parent(locale: u32, script: Script) -> u32 {
    if locale & 0xffff == 0 {
        return ROOT;
    }
    PARENTS
        .iter()
        .find(|(s, _)| **s == script)
        .and_then(|(_, map)| map.binary_search_by_key(&locale, |(child, _)| *child).ok().map(|n| map[n].1))
        .unwrap_or(locale & 0xffff_0000)
}

/// A locale and its parents up to the language. Ends early at a member of `stop` and gives its index.
fn ancestors(locale: u32, script: Script, stop: &[u32]) -> (Vec<u32>, Option<usize>) {
    let mut out = Vec::with_capacity(4);
    let mut at = locale;
    loop {
        out.push(at);
        if let Some(index) = stop.iter().position(|s| *s == at) {
            return (out, Some(index));
        }
        at = parent(at, script);
        if at == ROOT {
            return (out, None);
        }
    }
}

fn is_special_spanish(locale: u32) -> bool {
    matches!(locale, US_SPANISH | MEXICAN_SPANISH)
}

/// Positive when `left` is better for the request, negative when `right` is.
pub(super) fn compare_regions(left: Code, right: Code, language: Code, script: Script, region: Code) -> i64 {
    if left == right {
        return 0;
    }
    let (mut left, mut right) = (pack(language, left), pack(language, right));
    // Without `es-419`, the locales `es-US` and `es-MX` stand for it.
    match (is_special_spanish(left), is_special_spanish(right)) {
        (true, false) if right != LATIN_AMERICAN_SPANISH => left = LATIN_AMERICAN_SPANISH,
        (false, true) if left != LATIN_AMERICAN_SPANISH => right = LATIN_AMERICAN_SPANISH,
        _ => {}
    }
    let (request, seen) = ancestors(pack(language, region), script, &[left, right]);
    match seen {
        Some(0) => return 1,
        Some(_) => return -1,
        None => {}
    }
    let distance = |locale: u32| {
        let (way, shared) = ancestors(locale, script, &request);
        way.len() as i64 + shared.map_or(-1, |n| n as i64) - 1
    };
    let nearer = distance(right) - distance(left);
    if nearer != 0 {
        return nearer;
    }
    let representative = |locale: u32| {
        REPRESENTATIVE.iter().any(|(s, locales)| **s == script && locales.binary_search(&locale).is_ok())
    };
    match (representative(left), representative(right)) {
        (true, false) => 1,
        (false, true) => -1,
        _ => i64::from(right) - i64::from(left),
    }
}

/// Whether readers of a region expect the English of the United States more than international English.
pub(super) fn is_close_to_us_english(region: Code) -> bool {
    let (_, seen) = ancestors(pack(*b"en", region), *b"Latn", &[ENGLISH, INTERNATIONAL_ENGLISH]);
    seen == Some(0)
}
