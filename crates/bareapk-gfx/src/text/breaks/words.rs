//! Steps from one place where a line may end to the next one.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, LineBreak};

use super::dictionary::{self, Words};
use super::icu::IcuData;
use super::rules::Rules;
use crate::text::hyphen::{Hyphenators, SOFT_HYPHEN, is_line_breaking_hyphen};
use crate::text::locale::Locale;
use crate::text::unicode::{ZWJ, category, char_at, char_before, is_emoji_modifier, is_emoji_modifier_base};

/// `LineBreakConfig.LINE_BREAK_STYLE_*`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LineBreakStyle {
    #[default]
    None,
    Loose,
    Normal,
    Strict,
}

impl LineBreakStyle {
    pub fn from_index(i: u32) -> Option<LineBreakStyle> {
        use LineBreakStyle::*;
        [None, Loose, Normal, Strict].get(i as usize).copied()
    }
}

/// Everything about breaks that comes from the platform: rules, dictionaries and hyphens.
#[derive(Debug, Default)]
pub struct BreakRules {
    icu: Option<IcuData>,
    rules: Mutex<HashMap<String, Option<Arc<Rules>>>>,
    pub hyphenators: Hyphenators,
}

impl BreakRules {
    pub fn new(icu: Option<IcuData>, hyphenators: Hyphenators) -> BreakRules {
        BreakRules { icu, rules: Mutex::default(), hyphenators }
    }

    /// Opens the data of a platform folder: `icu/icudt*.dat` and `hyphen/`.
    pub fn open(image: &std::path::Path) -> BreakRules {
        let icu = std::fs::read_dir(image.join("icu")).ok().and_then(|d| {
            let mut paths: Vec<_> = d.flatten().map(|e| e.path()).collect();
            paths.sort();
            paths
                .iter()
                .filter(|p| p.extension().is_some_and(|x| x == "dat"))
                .find_map(|p| IcuData::new(crate::text::font::FontSource::open(p).ok()?))
        });
        BreakRules::new(icu, Hyphenators::open(&image.join("hyphen")))
    }

    /// Drops the rules. The next text reads those that it needs again.
    pub fn release_memory(&self) {
        *self.rules.lock().unwrap_or_else(PoisonError::into_inner) = HashMap::new();
    }

    /// The rules for a language. Tables of the data tell which file it is.
    fn rules(&self, locale: &Locale, style: LineBreakStyle) -> Option<Arc<Rules>> {
        let icu = self.icu.as_ref()?;
        let key = match style {
            LineBreakStyle::None => "line",
            LineBreakStyle::Loose => "line_loose",
            LineBreakStyle::Normal => "line_normal",
            LineBreakStyle::Strict => "line_strict",
        };
        let mut names = Vec::new();
        if locale.is_supported() {
            if !locale.script.is_empty() {
                names.push(format!("{}_{}", locale.language, locale.script));
            }
            names.push(locale.language.clone());
        }
        names.push("root".to_owned());
        let find =
            |key: &str| names.iter().find_map(|n| icu.text(&format!("brkitr/{n}.res"), &["boundaries", key]));
        let file = find(key).or_else(|| find("line")).unwrap_or_else(|| "line.brk".to_owned());
        let mut known = self.rules.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(r) = known.get(&file) {
            return r.clone();
        }
        let r = icu.file(&format!("brkitr/{file}")).and_then(Rules::new).map(Arc::new);
        known.insert(file, r.clone());
        r
    }

    /// Every place where a line may end, but for the ones that hyphens and web addresses change.
    pub fn boundaries(&self, text: &[u16], locale: &Locale, style: LineBreakStyle) -> Vec<usize> {
        match self.rules(locale, style) {
            Some(rules) => rules.boundaries(text, |rules, start, end, out| {
                let words = |c| {
                    let name = dictionary::file_for(c)?;
                    Words::new(self.icu.as_ref()?.file(name)?)
                };
                dictionary::divide(text, start, end, |c| rules.needs_dictionary(c), words, out);
            }),
            None => simple(text),
        }
    }
}

/// Without data: after spaces and around Chinese characters.
fn simple(text: &[u16]) -> Vec<usize> {
    let wide = |c: u32| matches!(c, 0x3040..=0x30ff | 0x3400..=0x9fff | 0xac00..=0xd7af | 0x20000..=0x3ffff);
    let mut out = Vec::new();
    let mut at = 0;
    let mut last = 0u32;
    while at < text.len() {
        let (c, n) = char_at(text, at);
        if at > 0 {
            let after_space = matches!(last, 0x20 | 0x2000..=0x2006 | 0x2008..=0x200b | 0x3000);
            let after_hyphen = is_line_breaking_hyphen(last) && c != 0x20;
            if last == 0xa
                || (c != 0x20 && c != 0xa && (after_space || after_hyphen || wide(c) || wide(last)))
            {
                out.push(at);
            }
        }
        last = c;
        at += n;
    }
    if !text.is_empty() {
        out.push(text.len());
    }
    out
}

/// Goes through a text word by word.
pub struct WordBreaker<'a> {
    rules: &'a BreakRules,
    text: &'a [u16],
    boundaries: Vec<usize>,
    last: usize,
    current: usize,
    /// How far web addresses were looked for.
    scanned: usize,
    in_address: bool,
}

impl<'a> WordBreaker<'a> {
    pub fn new(rules: &'a BreakRules, text: &'a [u16]) -> WordBreaker<'a> {
        WordBreaker {
            rules,
            text,
            boundaries: Vec::new(),
            last: 0,
            current: 0,
            scanned: 0,
            in_address: false,
        }
    }

    /// Goes on with the rules of another language. Returns the next place.
    pub fn follow(&mut self, locale: &Locale, style: LineBreakStyle, from: usize) -> usize {
        self.boundaries = self.rules.boundaries(self.text, locale, style);
        // Within a web address the language changes nothing.
        if !self.in_address {
            self.current = from;
            self.last = from;
            self.scanned = from;
            self.advance();
        }
        self.current
    }

    pub fn current(&self) -> usize {
        self.current
    }

    fn after(&self, at: usize) -> Option<usize> {
        self.boundaries.get(self.boundaries.partition_point(|b| *b <= at)).copied()
    }

    /// Whether the rules of Android agree with a place.
    fn is_valid(&self, at: usize) -> bool {
        if at >= self.text.len() || at == 0 {
            return true;
        }
        let (mut before, n) = char_before(self.text, at);
        // Hyphens are a matter of the hyphenator.
        if is_line_breaking_hyphen(before) || before == SOFT_HYPHEN as u32 {
            return false;
        }
        // The sign that stacks letters in Burmese.
        if before == 0x1039 {
            return false;
        }
        let next = char_at(self.text, at).0;
        if before == ZWJ && is_emoji(next) {
            return false;
        }
        if is_emoji_modifier(next) {
            if before == 0xfe0f && at > n {
                before = char_before(self.text, at - n).0;
            }
            if is_emoji_modifier_base(before) {
                return false;
            }
        }
        true
    }

    /// The next place where a line may end.
    pub fn advance(&mut self) -> usize {
        self.last = self.current;
        self.detect_address();
        self.current = if self.in_address {
            self.next_in_address()
        } else {
            let mut at = self.after(self.current);
            while let Some(p) = at
                && !self.is_valid(p)
            {
                at = self.after(p);
            }
            at.unwrap_or(usize::MAX)
        };
        self.current
    }

    /// Mail and web addresses are divided at other places than sentences.
    fn detect_address(&mut self) {
        if self.last < self.scanned {
            return;
        }
        #[derive(PartialEq)]
        enum Seen {
            Nothing,
            At,
            Colon,
            Slash,
            Slashes,
        }
        let mut seen = Seen::Nothing;
        let mut i = self.last;
        while let Some(c) = self.text.get(i) {
            let Some(c) = u8::try_from(*c).ok().filter(u8::is_ascii_graphic) else { break };
            seen = match (seen, c) {
                (Seen::Nothing, b'@') => Seen::At,
                (Seen::Nothing, b':') => Seen::Colon,
                (Seen::Colon, b'/') => Seen::Slash,
                (Seen::Slash, b'/') => Seen::Slashes,
                (Seen::Colon | Seen::Slash, _) => Seen::Nothing,
                (s, _) => s,
            };
            i += 1;
        }
        self.in_address = seen == Seen::At || seen == Seen::Slashes;
        if self.in_address && self.boundaries.binary_search(&i).is_err() && i < self.text.len() {
            i = self.after(i).unwrap_or(self.text.len());
        }
        self.scanned = i;
    }

    fn next_in_address(&self) -> usize {
        let after = |c: u16| matches!(u8::try_from(c), Ok(b':' | b'=' | b'&'));
        let before = |c: u16| {
            matches!(u8::try_from(c), Ok(b'~' | b'.' | b',' | b'-' | b'_' | b'?' | b'#' | b'%' | b'=' | b'&'))
        };
        const SLASH: u16 = b'/' as u16;
        let t = self.text;
        let mut last = t[self.last];
        let mut i = self.last + 1;
        while i < self.scanned {
            if after(last) || (last == SLASH && i >= self.last + 2 && t[i - 2] == SLASH) {
                break;
            }
            let c = t[i];
            // A hyphen belongs to the address, so there is no place after it.
            if last != b'-' as u16 {
                if before(c) {
                    break;
                }
                let doubled = i + 1 < self.scanned && t[i + 1] == SLASH;
                if c == SLASH && last != SLASH && !doubled {
                    break;
                }
            }
            last = c;
            i += 1;
        }
        i
    }

    /// The word before the current place without signs and spaces around it: the part that can be hyphenated.
    pub fn word(&self) -> Range<usize> {
        let current = self.current.min(self.text.len());
        if self.in_address {
            return self.last..self.last;
        }
        let mut start = self.last;
        while start < current {
            let (c, n) = char_at(self.text, start);
            let class = CodePointMapData::<LineBreak>::new().get32(c);
            if class != LineBreak::OpenPunctuation && class != LineBreak::Quotation {
                break;
            }
            start += n;
        }
        let mut end = current;
        while end > self.last {
            let (c, n) = char_before(self.text, end);
            let g = category(c);
            if g != GeneralCategory::SpaceSeparator
                && g != GeneralCategory::Control
                && !GeneralCategoryGroup::Punctuation.contains(g)
            {
                break;
            }
            end -= n;
        }
        start..end
    }

    /// Breaks inside of an address are worse than others.
    pub fn is_bad(&self) -> bool {
        self.in_address && self.current < self.scanned
    }
}

fn is_emoji(c: u32) -> bool {
    use icu_properties::CodePointSetData;
    use icu_properties::props::Emoji;
    CodePointSetData::new::<Emoji>().contains32(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(text: &str) -> Vec<usize> {
        let t: Vec<u16> = text.encode_utf16().collect();
        let rules = BreakRules::default();
        let mut w = WordBreaker::new(&rules, &t);
        let mut out = vec![w.follow(&Locale::parse("en-US"), LineBreakStyle::None, 0)];
        while *out.last().unwrap() < t.len() {
            out.push(w.advance());
        }
        out
    }

    #[test]
    fn plain_words() {
        assert_eq!(places("ab  cd e"), [4, 7, 8]);
        assert_eq!(places("a漢字"), [1, 2, 3]);
    }

    #[test]
    fn hyphens_are_left_to_the_hyphenator() {
        assert_eq!(places("ab-cd ef"), [6, 8]);
    }

    #[test]
    fn addresses() {
        assert_eq!(places("http://www.example.com/a?b=c x"), [5, 7, 10, 18, 22, 24, 26, 27, 29, 30]);
        assert_eq!(places("me@example.com"), [10, 14]);
    }

    #[test]
    fn the_word_without_signs() {
        let t: Vec<u16> = "(word), next".encode_utf16().collect();
        let rules = BreakRules::default();
        let mut w = WordBreaker::new(&rules, &t);
        w.follow(&Locale::parse("en"), LineBreakStyle::None, 0);
        assert_eq!((w.current(), w.word()), (8, 1..5));
    }
}
