//! Properties of characters.

use icu_normalizer::properties::{CanonicalDecompositionBorrowed, Decomposed};
use icu_properties::props::{
    BidiClass, BidiMirroringGlyph, CanonicalCombiningClass, EastAsianWidth, EmojiModifier, EmojiModifierBase,
    ExtendedPictographic, GeneralCategory, GeneralCategoryGroup, GraphemeClusterBreak, Script,
};
use icu_properties::{CodePointMapData, CodePointSetData};

/// The first character of a UTF-16 text at `i` and its length. Half pairs become the replacement character.
pub fn char_at(text: &[u16], i: usize) -> (u32, usize) {
    let c = text[i] as u32;
    if c & 0xfc00 == 0xd800
        && let Some(d) = text.get(i + 1)
        && d & 0xfc00 == 0xdc00
    {
        return (0x10000 + ((c - 0xd800) << 10) + (*d as u32 - 0xdc00), 2);
    }
    (if c & 0xf800 == 0xd800 { 0xfffd } else { c }, 1)
}

/// The character before `i`, which is not zero.
pub fn char_before(text: &[u16], i: usize) -> (u32, usize) {
    let c = text[i - 1];
    if c & 0xfc00 == 0xdc00 && i >= 2 && text[i - 2] & 0xfc00 == 0xd800 {
        return char_at(text, i - 2);
    }
    char_at(&text[i - 1..i], 0)
}

pub fn is_high_surrogate(c: u16) -> bool {
    c & 0xfc00 == 0xd800
}

pub fn is_low_surrogate(c: u16) -> bool {
    c & 0xfc00 == 0xdc00
}

pub fn category(c: u32) -> GeneralCategory {
    CodePointMapData::<GeneralCategory>::new().get32(c)
}

/// The direction of a character by the numbers of `java.lang.Character`, `DIRECTIONALITY_*`.
pub fn direction(c: u32) -> i8 {
    const ALL: [BidiClass; 23] = [
        BidiClass::LeftToRight,
        BidiClass::RightToLeft,
        BidiClass::ArabicLetter,
        BidiClass::EuropeanNumber,
        BidiClass::EuropeanSeparator,
        BidiClass::EuropeanTerminator,
        BidiClass::ArabicNumber,
        BidiClass::CommonSeparator,
        BidiClass::NonspacingMark,
        BidiClass::BoundaryNeutral,
        BidiClass::ParagraphSeparator,
        BidiClass::SegmentSeparator,
        BidiClass::WhiteSpace,
        BidiClass::OtherNeutral,
        BidiClass::LeftToRightEmbedding,
        BidiClass::LeftToRightOverride,
        BidiClass::RightToLeftEmbedding,
        BidiClass::RightToLeftOverride,
        BidiClass::PopDirectionalFormat,
        BidiClass::LeftToRightIsolate,
        BidiClass::RightToLeftIsolate,
        BidiClass::FirstStrongIsolate,
        BidiClass::PopDirectionalIsolate,
    ];
    number(&ALL, CodePointMapData::<BidiClass>::new().get32(c))
}

/// How wide a character is in East Asian text, by the numbers of `android.text.AndroidCharacter`, `EAST_ASIAN_WIDTH_*`.
pub fn east_asian_width(c: u32) -> i8 {
    const ALL: [EastAsianWidth; 6] = [
        EastAsianWidth::Neutral,
        EastAsianWidth::Ambiguous,
        EastAsianWidth::Halfwidth,
        EastAsianWidth::Fullwidth,
        EastAsianWidth::Narrow,
        EastAsianWidth::Wide,
    ];
    number(&ALL, CodePointMapData::<EastAsianWidth>::new().get32(c))
}

/// The place of a value among all of its kind. One of a newer Unicode counts as the first.
fn number<T: PartialEq>(all: &[T], value: T) -> i8 {
    all.iter().position(|one| *one == value).map_or(0, |at| at as i8)
}

/// The character that stands for this one in text that runs the other way. Most characters are their own.
pub fn mirror(c: u32) -> u32 {
    CodePointMapData::<BidiMirroringGlyph>::new().get32(c).mirroring_glyph.map_or(c, u32::from)
}

/// Marks that belong to the character before them.
pub fn is_combining(c: u32) -> bool {
    c >= 0x300 && GeneralCategoryGroup::Mark.contains(category(c))
}

pub fn grapheme_break(c: u32) -> GraphemeClusterBreak {
    CodePointMapData::<GraphemeClusterBreak>::new().get32(c)
}

pub fn combining_class(c: u32) -> CanonicalCombiningClass {
    CodePointMapData::<CanonicalCombiningClass>::new().get32(c)
}

pub fn script(c: u32) -> Script {
    CodePointMapData::<Script>::new().get32(c)
}

pub fn is_pictographic(c: u32) -> bool {
    c >= 0xa9 && CodePointSetData::new::<ExtendedPictographic>().contains32(c)
}

pub fn is_emoji_modifier(c: u32) -> bool {
    (0x1f3fb..=0x1f3ff).contains(&c) && CodePointSetData::new::<EmojiModifier>().contains32(c)
}

pub fn is_emoji_modifier_base(c: u32) -> bool {
    // Android counts these two as well. Fonts have sequences with them.
    c == 0x1f91d
        || c == 0x1f93c
        || (c >= 0x261d && CodePointSetData::new::<EmojiModifierBase>().contains32(c))
}

pub fn is_regional_indicator(c: u32) -> bool {
    (0x1f1e6..=0x1f1ff).contains(&c)
}

pub fn is_keycap(c: u32) -> bool {
    c == 0x20e3
}

pub fn is_tag(c: u32) -> bool {
    (0xe0020..=0xe007f).contains(&c)
}

pub const ZWJ: u32 = 0x200d;

pub fn is_variation_selector(c: u32) -> bool {
    (0xfe00..=0xfe0f).contains(&c) || (0xe0100..=0xe01ef).contains(&c)
}

/// The first character of the canonical decomposition.
pub fn first_of_decomposition(c: u32) -> Option<u32> {
    let c = char::from_u32(c)?;
    match CanonicalDecompositionBorrowed::new().decompose(c) {
        Decomposed::Default => None,
        Decomposed::Singleton(a) | Decomposed::Expansion(a, _) => Some(a as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_over_pairs() {
        let t: Vec<u16> = "a😀b".encode_utf16().chain([0xd83d]).collect();
        assert_eq!(char_at(&t, 1), (0x1f600, 2));
        assert_eq!(char_before(&t, 3), (0x1f600, 2));
        assert_eq!(char_at(&t, 4), (0xfffd, 1));
        assert_eq!(char_before(&t, 5), (0xfffd, 1));
    }

    #[test]
    fn properties() {
        assert!(is_combining(0x301) && is_combining(0x93e) && !is_combining('a' as u32));
        assert_eq!(first_of_decomposition(0xe9), Some('e' as u32));
        assert!(is_emoji_modifier(0x1f3fb) && is_emoji_modifier_base(0x1f44d));
        assert!(is_pictographic(0x1f600) && !is_pictographic('1' as u32));
        assert_eq!(
            ['a', '\u{5d0}', '\u{627}', '1', '\u{2069}'].map(|c| direction(c as u32)),
            [0, 1, 2, 3, 22]
        );
        assert_eq!(
            ['\u{e9}', '\u{a1}', '\u{ff21}', 'a', '\u{3042}'].map(|c| east_asian_width(c as u32)),
            [0, 1, 3, 4, 5]
        );
    }
}
