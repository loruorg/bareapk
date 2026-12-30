//! `java.lang.Character` and changes of case.

use super::icu;
use super::props::{Case, Props, category as cat};
use crate::object::Ref;
use crate::{Env, Registry, Thrown};

const LETTERS: u32 = (1 << (cat::OTHER_LETTER + 1)) - (1 << cat::UPPER);
const MARKS: u32 = 1 << cat::NONSPACING | 1 << cat::ENCLOSING | 1 << cat::SPACING;
const SEPARATORS: u32 = (1 << (cat::PARAGRAPH + 1)) - (1 << cat::SPACE);

pub(super) fn register(reg: &mut Registry) {
    let mut c = reg.class("java/lang/Character");
    macro_rules! tests {
        ($($name:literal |$p:ident, $c:ident| $e:expr;)*) => {$(
            c.method($name, "(I)Z", |env: &Env, $c: i32| {
                let $c = $c as u32;
                Ok::<bool, Thrown>($c <= 0x10_ffff && { let $p = &icu(env)?.props; $e })
            });
        )*};
    }
    tests! {
        "isAlphabeticImpl" |p, c| p.is_alphabetic(c);
        "isDefinedImpl" |p, c| p.category(c) != cat::UNASSIGNED;
        "isDigitImpl" |p, c| p.category(c) == cat::DECIMAL;
        "isIdentifierIgnorableImpl" |p, c| is_ignorable(p, c);
        "isIdeographicImpl" |p, c| p.is_ideographic(c);
        "isLetterImpl" |p, c| p.is_in(c, LETTERS);
        "isLetterOrDigitImpl" |p, c| p.is_in(c, LETTERS | 1 << cat::DECIMAL);
        "isLowerCaseImpl" |p, c| p.case_type(c) == 1;
        "isUpperCaseImpl" |p, c| p.case_type(c) == 2;
        "isTitleCaseImpl" |p, c| p.category(c) == cat::TITLE;
        "isMirroredImpl" |p, c| p.is_mirrored(c);
        "isSpaceCharImpl" |p, c| p.is_in(c, SEPARATORS);
        "isUnicodeIdentifierStartImpl" |p, c| starts_name(p, c);
        "isUnicodeIdentifierPartImpl" |p, c| is_in_name(p, c);
        "isWhitespaceImpl" |p, c| {
            p.is_in(c, SEPARATORS) && !matches!(c, 0xa0 | 0x2007 | 0x202f) || matches!(c, 9..=13 | 0x1c..=0x1f)
        };
    }
    for (name, to) in
        [("toLowerCaseImpl", Case::Lower), ("toUpperCaseImpl", Case::Upper), ("toTitleCaseImpl", Case::Title)]
    {
        c.method(name, "(I)I", move |env: &Env, c: i32| {
            Ok::<_, Thrown>(if c as u32 > 0x10_ffff { c } else { icu(env)?.props.map(c as u32, to) as i32 })
        });
    }
    // The Java code turns the numbers of ICU into its own.
    c.method("getTypeImpl", "(I)I", |env: &Env, c: i32| {
        Ok::<_, Thrown>(i32::from(icu(env)?.props.category(c as u32)))
    })
    .method("getDirectionalityImpl", "(I)B", |env: &Env, c: i32| {
        Ok::<_, Thrown>(icu(env)?.props.direction(c as u32) as i8)
    })
    .method("getNameImpl", "(I)Ljava/lang/String;", |env: &Env, c: i32| {
        Ok::<_, Thrown>(super::names::name(icu(env)?.package, c as u32))
    })
    .method("digitImpl", "(II)I", |env: &Env, c: i32, radix: i32| {
        let v = digit(&icu(env)?.props, c as u32).filter(|v| (*v as i32) < radix);
        Ok::<_, Thrown>(v.map_or(-1, |v| v as i32))
    })
    .method("getNumericValueImpl", "(I)I", |env: &Env, c: i32| {
        let p = &icu(env)?.props;
        // Letters have the values that they have as digits, which Unicode does not say.
        if let Some(v) = digit(p, c as u32) {
            return Ok(v as i32);
        }
        Ok::<_, Thrown>(match p.number(c as u32) {
            None => -1,
            Some(v) => v.and_then(|v| i32::try_from(v).ok()).unwrap_or(-2),
        })
    });
    let two = "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
    reg.class("com/android/icu/util/CaseMapperNative")
        .method("toLowerCase", two, |env: &Env, s: Ref, locale: String| change(env, s, &locale, Case::Lower))
        .method("toUpperCase", two, |env: &Env, s: Ref, locale: String| change(env, s, &locale, Case::Upper));
}

/// `Character.isUnicodeIdentifierStart`.
pub(crate) fn starts_name(p: &Props, c: u32) -> bool {
    p.is_in(c, LETTERS | 1 << cat::LETTER_NUMBER)
}

/// `Character.isUnicodeIdentifierPart`.
pub(crate) fn is_in_name(p: &Props, c: u32) -> bool {
    p.is_in(c, LETTERS | MARKS | 1 << cat::DECIMAL | 1 << cat::LETTER_NUMBER | 1 << cat::CONNECTOR)
        || is_ignorable(p, c)
}

/// `Character.isIdentifierIgnorable`.
pub(crate) fn is_ignorable(p: &Props, c: u32) -> bool {
    matches!(c, 0..=8 | 0xe..=0x1b | 0x7f..=0x9f) || p.category(c) == cat::FORMAT
}

/// Digits of all scripts, and Latin letters in normal and wide form.
fn digit(p: &Props, c: u32) -> Option<u32> {
    p.decimal(c).or(match c {
        0x41..=0x5a => Some(c - 0x41 + 10),
        0x61..=0x7a => Some(c - 0x61 + 10),
        0xff21..=0xff3a => Some(c - 0xff21 + 10),
        0xff41..=0xff5a => Some(c - 0xff41 + 10),
        _ => None,
    })
}

const DOT_ABOVE: u32 = 0x307;

/// Changes the case of a text by the rules of a language.
fn change(env: &Env, s: Ref, locale: &str, to: Case) -> Result<Ref, Thrown> {
    if s.is_null() {
        return Err(env.throw_null("string == null"));
    }
    let p = &icu(env)?.props;
    let units: Vec<u16> = env.text(s).units().collect();
    let text: Vec<u32> = char::decode_utf16(units)
        .map(|c| c.map_or_else(|e| e.unpaired_surrogate().into(), u32::from))
        .collect();
    let language = locale.split(['-', '_']).next().unwrap_or("");
    let turkic = matches!(language, "tr" | "az");
    let mut out: Vec<u16> = Vec::with_capacity(text.len());
    let mut push = |c: u32| match char::from_u32(c) {
        Some(c) => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
        None => out.push(c as u16),
    };
    let above = |i: usize| text[i + 1..].iter().take_while(|c| p.is_in(**c, MARKS)).any(|c| *c == DOT_ABOVE);
    for (i, c) in text.iter().copied().enumerate() {
        match (to, c) {
            (Case::Lower, 0x130) if turkic => push(0x69),
            (Case::Lower, DOT_ABOVE) if turkic && i > 0 && text[i - 1] == 0x49 => {}
            (Case::Lower, 0x49) if turkic => push(if above(i) { 0x69 } else { 0x131 }),
            (Case::Upper, 0x69) if turkic => push(0x130),
            // The dot stays, so that the way back gives the same letter.
            (Case::Lower, 0x130) => {
                push(0x69);
                push(DOT_ABOVE);
            }
            (Case::Lower, 0x3a3) => push(if ends_word(p, &text, i) { 0x3c2 } else { 0x3c3 }),
            // Lithuanian keeps the dot of an i under other accents.
            (Case::Lower, 0x49 | 0x4a | 0x12e) if language == "lt" => {
                push(p.map(c, to));
                if text[i + 1..]
                    .iter()
                    .take_while(|c| p.is_in(**c, MARKS))
                    .any(|c| matches!(c, 0x300 | 0x301 | 0x303))
                {
                    push(DOT_ABOVE);
                }
            }
            (Case::Lower, 0xcc | 0xcd | 0x128) if language == "lt" => {
                push(0x69);
                push(DOT_ABOVE);
                push(match c {
                    0xcc => 0x300,
                    0xcd => 0x301,
                    _ => 0x303,
                });
            }
            (Case::Upper, DOT_ABOVE) if language == "lt" && follows_soft_dot(p, &text[..i]) => {}
            _ => match p.map_full(c, to) {
                Some(full) => char::decode_utf16(full.iter().copied()).flatten().for_each(|c| push(c.into())),
                None => push(p.map(c, to)),
            },
        }
    }
    env.new_string_utf16(&out)
}

fn follows_soft_dot(p: &Props, before: &[u32]) -> bool {
    let base = before.iter().rev().find(|c| !p.is_in(**c, MARKS));
    matches!(base, Some(0x69 | 0x6a | 0x12f | 0x268 | 0x456 | 0x458))
}

/// True if a sigma at `i` has a letter before it and none after it.
fn ends_word(p: &Props, text: &[u32], i: usize) -> bool {
    // Marks and some punctuation do not separate words.
    let skipped = |c: &&u32| {
        p.is_in(**c, MARKS | 1 << cat::FORMAT) || matches!(**c, 0x27 | 0x2e | 0x3a | 0xad | 0xb7 | 0x2019)
    };
    let cased = |c: Option<&u32>| c.is_some_and(|c| p.case_type(*c) != 0);
    cased(text[..i].iter().rev().find(|c| !skipped(c))) && !cased(text[i + 1..].iter().find(|c| !skipped(c)))
}
