//! Languages of text and fonts, with the comparison that chooses between fonts.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

/// Whether emoji are wanted in colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EmojiStyle {
    #[default]
    Empty,
    Default,
    Emoji,
    Text,
}

/// The two spellings of German that have their own hyphenation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum German {
    #[default]
    None,
    Before1996,
    Since1996,
}

const BOPOMOFO: u8 = 1;
const HAN: u8 = 2;
const HANGUL: u8 = 4;
const HIRAGANA: u8 = 8;
const KATAKANA: u8 = 16;
const SIMPLIFIED: u8 = 32;
const TRADITIONAL: u8 = 64;

/// One BCP 47 tag. Everything that does not matter for text is dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Locale {
    pub language: String,
    pub script: String,
    pub region: String,
    pub german: German,
    pub emoji: EmojiStyle,
    pub(super) scripts: u8,
}

impl Locale {
    /// A tag that is not understood gives an empty locale.
    pub fn parse(tag: &str) -> Locale {
        let mut l = Locale::default();
        let mut parts = tag.split('-').peekable();
        let lower = |s: &str| s.bytes().all(|c| c.is_ascii_lowercase());
        match parts.next() {
            Some(s) if (2..=3).contains(&s.len()) && lower(s) => l.language = s.to_owned(),
            _ => return l,
        }
        let is_script = |s: &&str| s.len() == 4 && s.as_bytes()[0].is_ascii_uppercase() && lower(&s[1..]);
        if let Some(s) = parts.next_if(is_script) {
            l.script = s.to_owned();
            l.scripts = script_bits(s);
        }
        let is_region = |s: &&str| {
            (s.len() == 2 && s.bytes().all(|c| c.is_ascii_uppercase()))
                || (s.len() == 3 && s.bytes().all(|c| c.is_ascii_digit()))
        };
        if let Some(s) = parts.next_if(is_region) {
            l.region = s.to_owned();
        }
        if l.language == "de" {
            l.german = match parts.peek() {
                Some(&"1901") => German::Before1996,
                Some(&"1996") => German::Since1996,
                _ => German::None,
            };
        }
        if let Some(at) = tag.find("-u-") {
            let keys: Vec<&str> = tag[at + 3..].split(['-', '_']).collect();
            if let Some(w) = keys.windows(2).find(|w| w[0] == "em") {
                l.emoji = match w[1] {
                    "emoji" => EmojiStyle::Emoji,
                    "text" => EmojiStyle::Text,
                    "default" => EmojiStyle::Default,
                    _ => EmojiStyle::Empty,
                };
            }
        }
        if l.emoji == EmojiStyle::Empty {
            l.emoji = style_of_script(&l.script);
        }
        l
    }

    /// The same with the script and the region that most people with the language use, as in "ja-Jpan-JP".
    pub fn complete(tag: &str) -> Locale {
        let mut l = Locale::parse(tag);
        if !l.is_supported() || (!l.script.is_empty() && !l.region.is_empty()) {
            return l;
        }
        let known = Locale { german: German::None, ..l.clone() }.tag();
        if let Ok(mut id) = known.parse::<icu_locale::LanguageIdentifier>() {
            // The tables are part of the program, so this costs nothing.
            icu_locale::LocaleExpander::new_extended().maximize(&mut id);
            if let Some(s) = id.script.filter(|_| l.script.is_empty()) {
                l.script = s.as_str().to_owned();
                l.scripts = script_bits(&l.script);
            }
            if let Some(r) = id.region.filter(|_| l.region.is_empty()) {
                l.region = r.as_str().to_owned();
            }
            if l.emoji == EmojiStyle::Empty {
                l.emoji = style_of_script(&l.script);
            }
        }
        l
    }

    pub fn is_supported(&self) -> bool {
        !self.language.is_empty()
    }

    /// Language, script, region and spelling.
    pub fn tag(&self) -> String {
        let mut s = if self.language.is_empty() { "und".to_owned() } else { self.language.clone() };
        for part in [&self.script, &self.region] {
            if !part.is_empty() {
                s.push('-');
                s.push_str(part);
            }
        }
        match self.german {
            German::None => {}
            German::Before1996 => s.push_str("-1901"),
            German::Since1996 => s.push_str("-1996"),
        }
        s
    }

    /// Whether text in the script (a four letter code) belongs to this locale.
    pub fn supports_script(&self, script: &str) -> bool {
        self.script == script || covers(self.scripts, script_bits(script))
    }

    /// How well a font for `fonts` fits, from 0 to 4.
    fn score(&self, fonts: &LocaleList) -> u32 {
        let (mut both, mut style, mut script) = (false, false, false);
        for f in fonts.locales() {
            if self.emoji != EmojiStyle::Empty && self.emoji == f.emoji {
                style = true;
                if self.language == f.language {
                    return 4;
                }
            }
            if self.script == f.script || covers(f.scripts, self.scripts) {
                script = true;
                both |= self.language == f.language;
            }
        }
        if covers(fonts.scripts, self.scripts) {
            script = true;
            if fonts.same_language && self.language == fonts.locales()[0].language {
                return 3;
            }
        }
        match (both, style, script) {
            (true, ..) => 3,
            (_, true, _) => 2,
            (_, _, true) => 1,
            _ => 0,
        }
    }
}

fn style_of_script(script: &str) -> EmojiStyle {
    match script {
        "Zsye" => EmojiStyle::Emoji,
        "Zsym" => EmojiStyle::Text,
        _ => EmojiStyle::Empty,
    }
}

fn covers(provided: u8, wanted: u8) -> bool {
    wanted != 0 && provided & wanted == wanted
}

/// Scripts that are written with several others.
fn script_bits(script: &str) -> u8 {
    match script {
        "Bopo" => BOPOMOFO,
        "Hang" => HANGUL,
        "Hanb" => HAN | BOPOMOFO,
        "Hani" => HAN,
        "Hans" => HAN | SIMPLIFIED,
        "Hant" => HAN | TRADITIONAL,
        "Hira" => HIRAGANA,
        "Hrkt" => KATAKANA | HIRAGANA,
        "Jpan" => HAN | KATAKANA | HIRAGANA,
        "Kana" => KATAKANA,
        "Kore" => HAN | HANGUL,
        _ => 0,
    }
}

/// Locales in the order of preference.
#[derive(Debug, Default)]
pub struct LocaleList {
    locales: Vec<Locale>,
    pub(super) scripts: u8,
    same_language: bool,
    emoji: EmojiStyle,
    /// The tags as the shaper wants them.
    pub(crate) languages: Vec<Option<harfrust::Language>>,
    id: u32,
}

/// Fonts are compared with at most this many locales.
const COMPARED: usize = 12;

impl LocaleList {
    /// The list for comma separated tags. Equal texts give the same list.
    pub fn new(tags: &str) -> Arc<LocaleList> {
        static LISTS: LazyLock<Mutex<HashMap<String, Arc<LocaleList>>>> = LazyLock::new(Mutex::default);
        let mut lists = LISTS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(l) = lists.get(tags) {
            return l.clone();
        }
        let mut locales: Vec<Locale> = Vec::new();
        for l in tags.split(',').map(|t| Locale::complete(t.trim())).filter(Locale::is_supported) {
            if !locales.contains(&l) {
                locales.push(l);
            }
        }
        let list = Arc::new(LocaleList {
            scripts: locales.iter().fold(0, |b, l| b | l.scripts),
            same_language: locales.windows(2).all(|w| w[0].language == w[1].language),
            emoji: locales.iter().map(|l| l.emoji).find(|e| *e != EmojiStyle::Empty).unwrap_or_default(),
            languages: locales.iter().map(|l| harfrust::Language::new(l.tag())).collect(),
            locales,
            id: lists.len() as u32,
        });
        lists.insert(tags.to_owned(), list.clone());
        list
    }

    pub fn locales(&self) -> &[Locale] {
        &self.locales
    }

    pub fn is_empty(&self) -> bool {
        self.locales.is_empty()
    }

    pub fn emoji_style(&self) -> EmojiStyle {
        self.emoji
    }

    /// Lists with the same number are the same.
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn tags(&self) -> String {
        self.locales.iter().map(Locale::tag).collect::<Vec<_>>().join(",")
    }

    /// How well a font for the languages `fonts` fits to this list.
    pub(crate) fn score(&self, fonts: &LocaleList) -> u32 {
        self.locales.iter().take(COMPARED).fold(0u32, |s, l| s.wrapping_mul(5).wrapping_add(l.score(fonts)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_understood() {
        let l = Locale::parse("zh-Hant-TW");
        assert_eq!((l.language.as_str(), l.script.as_str(), l.region.as_str()), ("zh", "Hant", "TW"));
        assert_eq!(Locale::parse("de-1901").german, German::Before1996);
        assert_eq!(Locale::parse("en-US-u-em-text").emoji, EmojiStyle::Text);
        assert_eq!(Locale::parse("und-Zsye").emoji, EmojiStyle::Emoji);
        assert_eq!(Locale::parse("EN"), Locale::default());
        assert!(Locale::parse("ja-Jpan").supports_script("Hira"));
        assert_eq!(LocaleList::new("en-US,xx-??,en-US").tags(), "en-Latn-US,xx");
        assert_eq!(Locale::complete("zh-TW").tag(), "zh-Hant-TW");
        assert_eq!(Locale::complete("ja").tag(), "ja-Jpan-JP");
        assert_eq!(Locale::complete("de-1901").tag(), "de-Latn-DE-1901");
    }

    #[test]
    fn scores() {
        let user = LocaleList::new("ja-Jpan,en-Latn");
        let of = |t: &str| user.score(&LocaleList::new(t));
        assert!(of("ja-Jpan") > of("ko-Kore"));
        assert!(of("en-Latn") > of("zh-Hans"));
        let emoji = LocaleList::new("en-u-em-emoji");
        assert!(emoji.score(&LocaleList::new("und-Zsye")) > emoji.score(&LocaleList::new("und-Zsym")));
    }
}
