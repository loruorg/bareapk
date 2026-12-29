//! Hyphens: where words can be divided and what is written there.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use icu_properties::CodePointMapData;
use icu_properties::props::{JoiningType, Script};

use super::font::FontSource;
use super::locale::{German, Locale};
use super::unicode::script;

/// What is added at the start of a line, `Paint.START_HYPHEN_EDIT_*`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum StartEdit {
    #[default]
    None = 0,
    InsertHyphen = 1,
    InsertJoiner = 2,
}

/// What is added at the end of a line, `Paint.END_HYPHEN_EDIT_*`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum EndEdit {
    #[default]
    None = 0,
    ReplaceWithHyphen = 1,
    InsertHyphen = 2,
    InsertArmenianHyphen = 3,
    InsertMaqaf = 4,
    InsertCanadianHyphen = 5,
    InsertJoinerAndHyphen = 6,
}

const HYPHEN: u32 = 0x2010;
const JOINER: u32 = 0x200d;

impl StartEdit {
    pub fn from_index(i: u32) -> Option<StartEdit> {
        [StartEdit::None, StartEdit::InsertHyphen, StartEdit::InsertJoiner].get(i as usize).copied()
    }

    pub(super) fn chars(self) -> &'static [u32] {
        match self {
            StartEdit::None => &[],
            StartEdit::InsertHyphen => &[HYPHEN],
            StartEdit::InsertJoiner => &[JOINER],
        }
    }
}

impl EndEdit {
    pub fn from_index(i: u32) -> Option<EndEdit> {
        use EndEdit::*;
        [
            None,
            ReplaceWithHyphen,
            InsertHyphen,
            InsertArmenianHyphen,
            InsertMaqaf,
            InsertCanadianHyphen,
            InsertJoinerAndHyphen,
        ]
        .get(i as usize)
        .copied()
    }

    pub(super) fn chars(self) -> &'static [u32] {
        match self {
            EndEdit::None => &[],
            EndEdit::ReplaceWithHyphen | EndEdit::InsertHyphen => &[HYPHEN],
            EndEdit::InsertArmenianHyphen => &[0x58a],
            EndEdit::InsertMaqaf => &[0x5be],
            EndEdit::InsertCanadianHyphen => &[0x1400],
            EndEdit::InsertJoinerAndHyphen => &[JOINER, HYPHEN],
        }
    }
}

/// What is added at both ends of a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HyphenEdits(pub StartEdit, pub EndEdit);

/// Both ends of a line as one number, the lower bits of a line flag.
pub fn pack_edits(start: StartEdit, end: EndEdit) -> i32 {
    (start as i32) << 3 | end as i32
}

/// How a word is divided at a place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Division {
    #[default]
    None,
    /// There is a hyphen already, or the script uses none.
    Plain,
    Hyphen,
    ArmenianHyphen,
    CanadianHyphen,
    ReplaceWithHyphen,
    /// The hyphen is written on the next line.
    HyphenOnNextLine,
    /// Both halves keep the form that joined letters have.
    HyphenAndJoiner,
}

impl Division {
    pub fn end_edit(self) -> EndEdit {
        match self {
            Division::Hyphen => EndEdit::InsertHyphen,
            Division::ArmenianHyphen => EndEdit::InsertArmenianHyphen,
            Division::CanadianHyphen => EndEdit::InsertCanadianHyphen,
            Division::ReplaceWithHyphen => EndEdit::ReplaceWithHyphen,
            Division::HyphenAndJoiner => EndEdit::InsertJoinerAndHyphen,
            _ => EndEdit::None,
        }
    }

    pub fn start_edit(self) -> StartEdit {
        match self {
            Division::HyphenOnNextLine => StartEdit::InsertHyphen,
            Division::HyphenAndJoiner => StartEdit::InsertJoiner,
            _ => StartEdit::None,
        }
    }
}

/// Characters after which a word can be divided without a new hyphen.
pub(super) fn is_line_breaking_hyphen(c: u32) -> bool {
    matches!(c, 0x2d | 0x58a | 0x5be | 0x1400 | 0x2010 | 0x2013 | 0x2027 | 0x2e17 | 0x2e40)
}

pub(super) const SOFT_HYPHEN: u16 = 0xad;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Custom {
    None,
    Polish,
    Catalan,
    Slovenian,
}

/// The rules of a language. Without patterns only hyphens in the text count.
#[derive(Debug)]
pub struct Hyphenator {
    patterns: Option<FontSource>,
    min_prefix: usize,
    min_suffix: usize,
    custom: Custom,
}

/// Longer words are not divided by patterns.
const LONGEST: usize = 45;
const LONGEST_PADDED: usize = 64;

impl Hyphenator {
    /// `patterns` is a `.hyb` file. `None` when it is broken.
    pub fn new(
        patterns: Option<FontSource>,
        min_prefix: usize,
        min_suffix: usize,
        language: &str,
    ) -> Option<Hyphenator> {
        if let Some(p) = &patterns {
            Patterns::new(p.bytes())?;
        }
        let custom = match language {
            "pl" => Custom::Polish,
            "ca" => Custom::Catalan,
            "sl" => Custom::Slovenian,
            _ => Custom::None,
        };
        Some(Hyphenator { patterns, min_prefix, min_suffix, custom })
    }

    /// How the text can be divided before each unit. Spaces that do not break separate words.
    pub fn divide(&self, text: &[u16]) -> Vec<Division> {
        let mut out = vec![Division::None; text.len()];
        let mut start = 0;
        while start < text.len() {
            let end = text[start..].iter().position(|c| *c == 0xa0).map_or(text.len(), |n| start + n);
            if end - start <= LONGEST {
                self.word(&text[start..end], &mut out[start..end]);
            }
            start = end + 1;
        }
        out
    }

    fn word(&self, word: &[u16], out: &mut [Division]) {
        let padded = word.len() + 2;
        if let Some(p) = &self.patterns
            && word.len() >= self.min_prefix + self.min_suffix
            && padded <= LONGEST_PADDED
            && let Some(p) = Patterns::new(p.bytes())
            && let Some((codes, division)) = p.codes(word)
        {
            p.divide(&codes, division, self.min_prefix, self.min_suffix, out);
            return;
        }
        self.without_patterns(word, out);
    }

    fn without_patterns(&self, word: &[u16], out: &mut [Division]) {
        for i in 1..word.len() {
            let before = word[i - 1] as u32;
            let here = word[i] as u32;
            out[i] = if i > 1 && is_line_breaking_hyphen(before) {
                let doubles = matches!(self.custom, Custom::Polish | Custom::Slovenian);
                if (before == 0x2d || before == HYPHEN) && doubles && script(here) == Script::Latin {
                    Division::HyphenOnNextLine
                } else {
                    Division::Plain
                }
            } else if i > 1 && before == SOFT_HYPHEN as u32 {
                if script(here) == Script::Arabic { arabic(word, i) } else { for_script(here) }
            } else if before == 0xb7
                && self.custom == Custom::Catalan
                && self.min_prefix < i
                && i <= word.len().saturating_sub(self.min_suffix)
                && i >= 2
                && matches!((word[i - 2] as u8, word[i] as u8), (b'l', b'l') | (b'L', b'L'))
                && word[i - 2] < 128
                && word[i] < 128
            {
                // "l·l" becomes "l-" and "l".
                Division::ReplaceWithHyphen
            } else {
                Division::None
            };
        }
    }
}

fn for_script(c: u32) -> Division {
    match script(c) {
        Script::Kannada | Script::Malayalam | Script::Tamil | Script::Telugu => Division::Plain,
        Script::Armenian => Division::ArmenianHyphen,
        Script::CanadianAboriginal => Division::CanadianHyphen,
        _ => Division::Hyphen,
    }
}

/// Letters that were joined keep their form when a soft hyphen divides them.
fn arabic(word: &[u16], at: usize) -> Division {
    let kind = |i: usize| CodePointMapData::<JoiningType>::new().get32(word[i] as u32);
    let after = (at..word.len()).map(kind).find(|k| *k != JoiningType::Transparent);
    let joins_back = matches!(
        after,
        Some(JoiningType::DualJoining | JoiningType::RightJoining | JoiningType::JoinCausing)
    );
    if joins_back && at >= 2 {
        let before = (0..=at - 2).rev().map(kind).find(|k| *k != JoiningType::Transparent);
        if matches!(
            before,
            Some(JoiningType::DualJoining | JoiningType::LeftJoining | JoiningType::JoinCausing)
        ) {
            return Division::HyphenAndJoiner;
        }
    }
    Division::Hyphen
}

/// A `.hyb` file: an alphabet, a trie of letters, and digits that say how good each place is.
struct Patterns<'a> {
    bytes: &'a [u8],
    alphabet: usize,
    trie: usize,
    pattern: usize,
}

impl<'a> Patterns<'a> {
    fn new(bytes: &'a [u8]) -> Option<Patterns<'a>> {
        let p = Patterns { bytes, alphabet: 0, trie: 0, pattern: 0 };
        const MAGIC: u32 = 0x62ad_7968;
        if p.word(0)? != MAGIC || p.word(4)? != 0 {
            return None;
        }
        let p = Patterns {
            alphabet: p.word(8)? as usize,
            trie: p.word(12)? as usize,
            pattern: p.word(16)? as usize,
            ..p
        };
        (p.word(p.alphabet)? <= 1 && p.word(p.trie)? == 0 && p.word(p.pattern)? == 0).then_some(p)
    }

    fn word(&self, at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
    }

    /// The code of a letter, or `None` when the language does not have it.
    fn code(&self, c: u16) -> Option<u16> {
        let a = self.alphabet;
        if self.word(a)? == 0 {
            let (low, high) = (self.word(a + 4)?, self.word(a + 8)?);
            let c = c as u32;
            if !(low..high).contains(&c) {
                return None;
            }
            let code = *self.bytes.get(a + 12 + (c - low) as usize)?;
            return (code != 0).then_some(code as u16);
        }
        let n = self.word(a + 4)? as usize;
        let (mut low, mut high) = (0, n);
        while low < high {
            let mid = (low + high) / 2;
            let entry = self.word(a + 8 + mid * 4)?;
            match (entry >> 11).cmp(&(c as u32)) {
                std::cmp::Ordering::Equal => return Some((entry & 0x7ff) as u16),
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
            }
        }
        None
    }

    /// The codes of a word with a zero on both sides, and the kind of hyphen for its script.
    fn codes(&self, word: &[u16]) -> Option<(Vec<u16>, Division)> {
        let mut codes = Vec::with_capacity(word.len() + 2);
        let mut division = Division::Hyphen;
        codes.push(0);
        for c in word {
            codes.push(self.code(*c)?);
            if division == Division::Hyphen {
                division = for_script(*c as u32);
            }
        }
        codes.push(0);
        Some((codes, division))
    }

    fn divide(
        &self,
        codes: &[u16],
        division: Division,
        min_prefix: usize,
        min_suffix: usize,
        out: &mut [Division],
    ) {
        let len = codes.len();
        let mut digits = vec![0u8; len];
        let Some(last) = len.checked_sub(min_suffix + 1) else { return };
        // A broken file gives fewer places, never a wrong access.
        let _ = self.walk(codes, min_prefix, last, &mut digits);
        for i in min_prefix..last {
            if let Some(o) = out.get_mut(i) {
                *o = if digits[i] & 1 == 1 { division } else { Division::None };
            }
        }
    }

    fn walk(&self, codes: &[u16], min_prefix: usize, last: usize, digits: &mut [u8]) -> Option<()> {
        let t = self.trie;
        let char_mask = self.word(t + 4)?;
        let link_shift = self.word(t + 8)?;
        let link_mask = self.word(t + 12)?;
        let pattern_shift = self.word(t + 16)?;
        let (p, offset) = (self.pattern, self.word(self.pattern + 8)? as usize);
        for i in 0..codes.len() - 1 {
            let mut node = 0u32;
            for (j, c) in codes.iter().enumerate().skip(i) {
                let entry = self.word(t + 24 + (node + *c as u32) as usize * 4)?;
                if entry & char_mask != *c as u32 {
                    break;
                }
                node = (entry & link_mask).checked_shr(link_shift)?;
                let index = self.word(t + 24 + node as usize * 4)?.checked_shr(pattern_shift)?;
                if index == 0 {
                    continue;
                }
                let entry = self.word(p + 16 + index as usize * 4)?;
                let (count, shift) = ((entry >> 26) as i32, (entry >> 20 & 0x3f) as i32);
                let first = j as i32 + 1 - (count + shift);
                let from = (min_prefix as i32 - first).max(0);
                let to = count.min(last as i32 - first);
                for k in from..to {
                    let d = *self.bytes.get(p + offset + (entry & 0xf_ffff) as usize + k as usize)?;
                    let slot = digits.get_mut((first + k) as usize)?;
                    *slot = (*slot).max(d);
                }
            }
        }
        Some(())
    }
}

/// Hyphenators for locales.
#[derive(Debug)]
pub struct Hyphenators {
    known: HashMap<String, Arc<Hyphenator>>,
    plain: Arc<Hyphenator>,
}

impl Default for Hyphenators {
    fn default() -> Hyphenators {
        let plain = Hyphenator { patterns: None, min_prefix: 2, min_suffix: 2, custom: Custom::None };
        Hyphenators { known: HashMap::new(), plain: Arc::new(plain) }
    }
}

impl Hyphenators {
    pub fn add(&mut self, locale: &str, h: Arc<Hyphenator>) {
        self.known.insert(Locale::parse(locale).tag(), h);
    }

    /// Uses the hyphenator of another locale. False when there is none.
    pub fn alias(&mut self, from: &str, to: &str) -> bool {
        match self.known.get(&Locale::parse(to).tag()).cloned() {
            Some(h) => {
                self.known.insert(Locale::parse(from).tag(), h);
                true
            }
            None => false,
        }
    }

    pub fn len(&self) -> usize {
        self.known.len()
    }

    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }

    /// The best hyphenator, which only knows hyphens in the text when there is none for the language.
    pub fn get(&self, l: &Locale) -> Arc<Hyphenator> {
        let part = |script: bool, region: bool, german: bool| {
            let mut p = Locale { language: l.language.clone(), ..Locale::default() };
            if script {
                p.script.clone_from(&l.script);
            }
            if region {
                p.region.clone_from(&l.region);
            }
            p.german = if german { l.german } else { German::None };
            p
        };
        let tries = [
            part(true, true, true),
            part(false, true, true),
            part(false, false, true),
            part(false, false, false),
        ];
        if l.is_supported() {
            for t in &tries {
                if let Some(h) = self.known.get(&t.tag()) {
                    return h.clone();
                }
            }
        }
        if !l.script.is_empty()
            && let Some(h) = self.known.get(&format!("und-{}", l.script))
        {
            return h.clone();
        }
        self.plain.clone()
    }

    /// Loads the patterns of a platform folder (`hyphen/hyph-*.hyb`) with the lengths and the aliases that Android
    /// uses. A language whose file is missing knows only hyphens in the text.
    pub fn open(folder: &std::path::Path) -> Hyphenators {
        let mut out = Hyphenators::default();
        for part in LANGUAGES.split_whitespace() {
            let mut fields = part.split(':');
            let tag = fields.next().unwrap_or_default();
            let mut length = || fields.next().and_then(|n| n.parse().ok()).unwrap_or(2);
            let (prefix, suffix) = (length(), length());
            let name = format!("hyph-{}.hyb", tag.to_lowercase());
            let source = FontSource::open(&folder.join(name)).ok();
            let language = tag.split('-').next().unwrap_or_default();
            let h = Hyphenator::new(source, prefix, suffix, language)
                .or_else(|| Hyphenator::new(None, prefix, suffix, language));
            if let Some(h) = h {
                out.add(tag, Arc::new(h));
            }
        }
        for pair in ALIASES.split_whitespace() {
            if let Some((from, to)) = pair.split_once('=') {
                out.alias(from, to);
            }
        }
        out
    }
}

/// Languages with the least count of letters before and after a hyphen.
const LANGUAGES: &str = "af:1:1 am:1:1 as:2:2 be:2:2 bg:2:2 bn:2:2 cs:2:2 cu:1:2 cy:2:3 da:2:2 de-1901:2:2 \
    de-1996:2:2 de-CH-1901:2:2 el:1:1 en-GB:2:3 en-US:2:3 es:2:2 et:2:3 eu:2:2 fr:2:3 ga:2:3 gl:2:2 gu:2:2 \
    hi:2:2 hr:2:2 hu:2:2 hy:2:2 it:2:2 ka:1:2 kn:2:2 la:2:2 lt:2:2 lv:2:2 ml:2:2 mn-Cyrl:2:2 mr:2:2 nb:2:2 \
    nl:2:2 nn:2:2 or:2:2 pa:2:2 pl:2:2 pt:2:3 ru:2:2 sk:2:2 sl:2:2 sq:2:2 sv:1:2 ta:2:2 te:2:2 tk:2:2 uk:2:2 \
    und-Ethi:1:1 ca:2:2";

/// Locales that use the patterns of another one.
const ALIASES: &str = "en-AS=en-US en-GU=en-US en-MH=en-US en-MP=en-US en-PR=en-US en-UM=en-US en-VI=en-US \
    en=en-GB de=de-1996 de-LI-1901=de-CH-1901 no=nb mn=mn-Cyrl am=und-Ethi byn=und-Ethi gez=und-Ethi \
    ti=und-Ethi wal=und-Ethi und-Beng=bn und-Deva=hi und-Gujr=gu und-Guru=pa und-Knda=kn und-Mlym=ml \
    und-Orya=or und-Taml=ta und-Telu=te";

/// A cached list for texts that have no platform folder.
pub(super) fn none() -> &'static Hyphenators {
    static NONE: OnceLock<Hyphenators> = OnceLock::new();
    NONE.get_or_init(Hyphenators::default)
}

/// Two parts of a range.
pub(super) fn split(r: &Range<usize>, at: usize) -> (Range<usize>, Range<usize>) {
    (r.start..at, at..r.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn divide(h: &Hyphenator, s: &str) -> Vec<Division> {
        h.divide(&s.encode_utf16().collect::<Vec<_>>())
    }

    #[test]
    fn hyphens_in_the_text() {
        let h = Hyphenators::default().get(&Locale::default());
        assert_eq!(divide(&h, "ab-cd")[3], Division::Plain);
        assert_eq!(divide(&h, "ab\u{ad}cd")[3], Division::Hyphen);
        assert_eq!(divide(&h, "-ab")[1], Division::None);
        assert_eq!(divide(&h, "ա\u{ad}բ")[2], Division::ArmenianHyphen);
        let pl = Hyphenator::new(None, 2, 2, "pl").unwrap();
        assert_eq!(divide(&pl, "ab-cd")[3], Division::HyphenOnNextLine);
        let ca = Hyphenator::new(None, 2, 2, "ca").unwrap();
        assert_eq!(divide(&ca, "col·legi")[4], Division::ReplaceWithHyphen);
        assert_eq!(divide(&h, "ب\u{ad}ب")[2], Division::HyphenAndJoiner);
    }

    #[test]
    fn broken_patterns_are_refused() {
        let bytes = |b: Vec<u8>| Hyphenator::new(Some(FontSource::from_bytes(b)), 2, 2, "en");
        assert!(bytes(vec![]).is_none());
        assert!(bytes(vec![0x68, 0x79, 0xad, 0x62, 0, 0, 0, 0, 255, 255, 255, 255]).is_none());
    }
}
