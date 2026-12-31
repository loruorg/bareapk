//! The locale of a configuration: packed codes, BCP 47 tags, and which locale is better.

use super::Config;
use super::locale_data::{Code, compare_regions, is_close_to_us_english};

const FILIPINO: Code = [0xad, 0x05];
const TAGALOG: Code = *b"tl";

/// Two letters as they are, three letters in 15 bits with the high bit set.
pub(super) fn pack(text: &[u8], base: u8) -> Code {
    match *text {
        [a, b] | [a, b, b'-', ..] => [a, b],
        [a, b, c, ..] => {
            let part = |v: u8| v.wrapping_sub(base) & 0x7f;
            let (first, second, third) = (part(a), part(b), part(c));
            [0x80 | third << 2 | second >> 3, second << 5 | first]
        }
        _ => [0; 2],
    }
}

pub(super) fn unpack(code: Code, base: u8) -> String {
    let [a, b] = code;
    let bytes: &[u8] = if a & 0x80 != 0 {
        &[(b & 0x1f) + base, ((b & 0xe0) >> 5) + ((a & 3) << 3) + base, ((a & 0x7c) >> 2) + base]
    } else if a != 0 {
        &[a, b]
    } else {
        &[]
    };
    bytes.iter().filter(|b| **b != 0).map(|b| char::from(*b)).collect()
}

pub(super) fn text(bytes: &[u8]) -> String {
    bytes.iter().take_while(|b| **b != 0).map(|b| char::from(*b)).collect()
}

fn same_language(a: Code, b: Code) -> bool {
    a == b || matches!((a, b), (TAGALOG, FILIPINO) | (FILIPINO, TAGALOG))
}

#[derive(PartialEq, Eq)]
enum Extension {
    /// Before a key, also attributes may come.
    Start,
    Key,
    Ignored,
    NumberingSystem,
}

impl Config {
    pub(super) fn has_locale(&self) -> bool {
        self.language != [0; 2] || self.country != [0; 2]
    }

    /// The language code, without a region.
    pub fn language(&self) -> String {
        unpack(self.language, b'a')
    }

    pub fn region(&self) -> String {
        unpack(self.country, b'0')
    }

    fn given_script(&self) -> bool {
        self.script[0] != 0 && !self.script_was_computed
    }

    /// Takes the locale from a BCP 47 tag such as `sr-Latn-RS`. Everything behind a part that is not allowed is ignored.
    pub fn set_locale(&mut self, tag: &str) {
        (self.language, self.country, self.script, self.variant, self.numbering) = Default::default();
        self.script_was_computed = false;
        let mut extension: Option<Extension> = None;
        for part in tag.split('-').map(str::as_bytes) {
            if let Some(state) = &mut extension {
                match (part.len(), &state) {
                    (2, Extension::Start | Extension::Key) => {
                        let numbers = part.eq_ignore_ascii_case(b"nu");
                        *state = if numbers { Extension::NumberingSystem } else { Extension::Ignored };
                    }
                    (3..=8, Extension::NumberingSystem) if self.numbering[0] == 0 => {
                        copy_lower(&mut self.numbering, part);
                        *state = Extension::Key;
                    }
                    (3..=8, Extension::Ignored) => *state = Extension::Key,
                    (3..=8, Extension::Start) => {}
                    _ => break,
                }
                continue;
            }
            match part.len() {
                1 if part.eq_ignore_ascii_case(b"u") => extension = Some(Extension::Start),
                2 | 3 if self.language[0] == 0 => self.language = pack(part, b'a'),
                2 | 3 => self.country = pack(part, b'0'),
                4 if !part[0].is_ascii_digit() => {
                    copy_lower(&mut self.script, part);
                    self.script[0] = self.script[0].to_ascii_uppercase();
                }
                4..=8 => copy_lower(&mut self.variant, part),
                _ => break,
            }
        }
        self.compute_script();
    }

    /// Fills in the script that the language and region imply, unless there is one.
    pub fn compute_script(&mut self) {
        self.script_was_computed = self.script[0] == 0;
        if self.script_was_computed {
            self.script = super::locale_data::likely_script(self.language, self.country);
        }
    }

    /// The BCP 47 tag. Empty for any locale. `canonical` writes Filipino for Tagalog, as `Locale` does.
    pub fn locale_tag(&self, canonical: bool) -> String {
        if !self.has_locale() {
            return String::new();
        }
        let mut parts = Vec::new();
        if self.language[0] != 0 {
            let filipino = canonical && self.language == TAGALOG;
            parts.push(if filipino { "fil".to_owned() } else { self.language() });
        }
        if self.given_script() {
            parts.push(text(&self.script));
        }
        if self.country[0] != 0 {
            parts.push(self.region());
        }
        if self.variant[0] != 0 {
            parts.push(text(&self.variant));
        }
        if self.numbering[0] != 0 && !parts.is_empty() {
            parts.push(format!("u-nu-{}", text(&self.numbering)));
        }
        parts.join("-")
    }

    /// The locale as a folder of resources has it: `de-rAT`, or `b+sr+Latn` when there is more to say.
    pub(super) fn locale_folder(&self) -> Option<String> {
        if self.language[0] == 0 {
            return None;
        }
        let (language, region) = (self.language(), self.region());
        if !self.given_script() && self.variant[0] == 0 && self.numbering[0] == 0 {
            return Some(if region.is_empty() { language } else { format!("{language}-r{region}") });
        }
        let mut out = format!("b+{language}");
        let script = if self.given_script() { text(&self.script) } else { String::new() };
        for part in [script, region, text(&self.variant)].iter().filter(|p| !p.is_empty()) {
            out.push('+');
            out.push_str(part);
        }
        if self.numbering[0] != 0 {
            out.push_str("+u+nu+");
            out.push_str(&text(&self.numbering));
        }
        Some(out)
    }

    /// Positive when this locale says more than the other one.
    pub(super) fn locale_detail(&self, other: &Self) -> i32 {
        for (mine, theirs) in [(self.language, other.language), (self.country, other.country)] {
            match (mine[0], theirs[0]) {
                (0, 1..) => return -1,
                (1.., 0) => return 1,
                _ => {}
            }
        }
        let score = |c: &Self| {
            i32::from(c.variant[0] != 0) * 4
                + i32::from(c.given_script()) * 2
                + i32::from(c.numbering[0] != 0)
        };
        score(self) - score(other)
    }

    /// If a variant for this language can match here. One without a language can.
    pub(crate) fn speaks(&self, language: Code) -> bool {
        language == [0; 2] || same_language(language, self.language)
    }

    pub(super) fn locale_matches(&self, settings: &Self) -> bool {
        if !self.has_locale() {
            return true;
        }
        if !same_language(self.language, settings.language) {
            return false;
        }
        // Locales match when their scripts are equal. Without known scripts, the regions must be equal.
        let mut script = self.script;
        if script[0] == 0 && !self.script_was_computed {
            script = super::locale_data::likely_script(self.language, self.country);
        }
        if settings.script[0] == 0 || (script[0] == 0 && !self.script_was_computed) {
            return self.country[0] == 0 || self.country == settings.country;
        }
        script == settings.script
    }

    /// Both this and the other one match the request.
    pub(super) fn locale_is_better(&self, other: &Self, requested: &Self) -> bool {
        if !requested.has_locale() || (!self.has_locale() && !other.has_locale()) {
            return false;
        }
        if !same_language(self.language, other.language) {
            // One of them has no language. For readers of American English, that is where the English text is.
            if requested.language == *b"en" {
                let american = if requested.country == *b"US" {
                    |c: Code| c[0] == 0 || c == *b"US"
                } else if is_close_to_us_english(requested.country) {
                    is_close_to_us_english
                } else {
                    return self.language[0] != 0;
                };
                return if self.language[0] != 0 { american(self.country) } else { !american(other.country) };
            }
            return self.language[0] != 0;
        }
        let regions = compare_regions(
            self.country,
            other.country,
            requested.language,
            requested.script,
            requested.country,
        );
        if regions != 0 {
            return regions > 0;
        }
        let variants = (self.variant == requested.variant, other.variant == requested.variant);
        if variants.0 != variants.1 {
            return variants.0;
        }
        let numbers = (self.numbering == requested.numbering, other.numbering == requested.numbering);
        if numbers.0 != numbers.1 {
            return numbers.0;
        }
        self.language == requested.language && other.language != requested.language
    }
}

fn copy_lower(to: &mut [u8], from: &[u8]) {
    to.fill(0);
    for (to, from) in to.iter_mut().zip(from) {
        *to = from.to_ascii_lowercase();
    }
}
