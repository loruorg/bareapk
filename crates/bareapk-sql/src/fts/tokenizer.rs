//! Cuts texts into words.

use icu_normalizer::properties::{CanonicalDecompositionBorrowed, Decomposed};
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;

use super::porter;
use crate::error::{Error, Result};

/// A word, as it is in the index, and its place in the text in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Token {
    pub text: Vec<u8>,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Tokenizer {
    /// ASCII letters and digits, and everything that is not ASCII. The first list has other characters of words, if it is
    /// given.
    Simple(Option<Vec<u8>>),
    /// As `Simple`, with the ends of English words removed.
    Porter,
    /// Letters and digits of all languages.
    Unicode { diacritics: Diacritics, more: Vec<char>, less: Vec<char> },
    /// Words by the rules of the language as far as they need no dictionary.
    Words,
}

/// What happens to the marks on letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Diacritics {
    Keep,
    /// Only letters with one mark lose it.
    RemoveOne,
    RemoveAll,
}

impl Default for Tokenizer {
    fn default() -> Tokenizer {
        Tokenizer::Simple(None)
    }
}

impl Tokenizer {
    /// Reads a name and its arguments, such as `unicode61 "remove_diacritics=0"`.
    pub fn parse(text: &str) -> Result<Tokenizer> {
        let mut words = split(text).into_iter();
        let name = words.next().unwrap_or_default().to_ascii_lowercase();
        Ok(match name.as_str() {
            "" | "simple" => Tokenizer::Simple(words.next().map(String::into_bytes)),
            "porter" => Tokenizer::Porter,
            "icu" => Tokenizer::Words,
            "unicode61" => {
                let (mut diacritics, mut more, mut less) = (Diacritics::RemoveOne, Vec::new(), Vec::new());
                for option in words {
                    match option.split_once('=') {
                        Some(("remove_diacritics", "0")) => diacritics = Diacritics::Keep,
                        Some(("remove_diacritics", "1")) => diacritics = Diacritics::RemoveOne,
                        Some(("remove_diacritics", "2")) => diacritics = Diacritics::RemoveAll,
                        Some(("tokenchars", chars)) => more.extend(chars.chars()),
                        Some(("separators", chars)) => less.extend(chars.chars()),
                        _ => return Err(Error::sql("unknown tokenizer")),
                    }
                }
                Tokenizer::Unicode { diacritics, more, less }
            }
            _ => return Err(Error::sql(format!("unknown tokenizer: {name}"))),
        })
    }

    /// All words of a text.
    pub fn tokens(&self, text: &str) -> Vec<Token> {
        match self {
            Tokenizer::Simple(more) => {
                let is_word = |b: u8| match more {
                    Some(separators) => !separators.contains(&b),
                    None => b >= 0x80 || b.is_ascii_alphanumeric(),
                };
                bytes(text, is_word, |word| word.to_ascii_lowercase())
            }
            Tokenizer::Porter => {
                bytes(text, |b| b >= 0x80 || b.is_ascii_alphanumeric() || b == b'_', porter::stem)
            }
            Tokenizer::Unicode { diacritics, more, less } => {
                let is_word = |c: char| (is_letter_or_number(c) || more.contains(&c)) && !less.contains(&c);
                chars(text, is_word, |_| false, |c, out| fold(c, *diacritics, out))
            }
            Tokenizer::Words => {
                // Without a dictionary each sign of a script without blanks is a word.
                chars(text, is_letter_or_number, is_ideograph, |c, out| out.extend(c.to_lowercase()))
            }
        }
    }
}

fn is_combining_mark(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}

/// Letters, numbers and signs without a meaning. Marks alone are none.
fn is_letter_or_number(c: char) -> bool {
    use GeneralCategory as G;
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(c),
        G::UppercaseLetter
            | G::LowercaseLetter
            | G::TitlecaseLetter
            | G::ModifierLetter
            | G::OtherLetter
            | G::DecimalNumber
            | G::LetterNumber
            | G::OtherNumber
            | G::PrivateUse
            | G::Unassigned
    )
}

fn is_ideograph(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

fn bytes(text: &str, is_word: impl Fn(u8) -> bool, form: impl Fn(&[u8]) -> Vec<u8>) -> Vec<Token> {
    let all = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < all.len() {
        let len = all[at..].iter().take_while(|b| is_word(**b)).count();
        if len > 0 {
            out.push(Token { text: form(&all[at..at + len]), start: at, end: at + len });
        }
        at += len + 1;
    }
    out
}

fn chars(
    text: &str,
    is_word: impl Fn(char) -> bool,
    is_alone: impl Fn(char) -> bool,
    form: impl Fn(char, &mut String),
) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut open: Option<(usize, String)> = None;
    let mut close = |open: &mut Option<(usize, String)>, end: usize| {
        if let Some((start, word)) = open.take() {
            out.push(Token { text: word.into_bytes(), start, end });
        }
    };
    for (at, c) in text.char_indices() {
        // A mark belongs to the letter before it.
        let is_mark = open.is_some() && is_combining_mark(c);
        if !is_word(c) && !is_mark {
            close(&mut open, at);
            continue;
        }
        if is_alone(c) {
            close(&mut open, at);
        }
        form(c, &mut open.get_or_insert_with(|| (at, String::new())).1);
        if is_alone(c) {
            close(&mut open, at + c.len_utf8());
        }
    }
    close(&mut open, text.len());
    out
}

fn fold(c: char, diacritics: Diacritics, out: &mut String) {
    let lower = match c {
        // These have a small form already, and another one is meant when texts are compared.
        '\u{b5}' => '\u{3bc}',
        '\u{17f}' => 's',
        '\u{3c2}' => '\u{3c3}',
        _ => c.to_lowercase().next().unwrap_or(c),
    };
    if diacritics == Diacritics::Keep {
        out.push(lower);
        return;
    }
    if is_combining_mark(c) {
        return;
    }
    let (mut base, mut marks) = (lower, 0);
    while let Decomposed::Expansion(first, mark) = CanonicalDecompositionBorrowed::new().decompose(base) {
        if !is_combining_mark(mark) {
            break;
        }
        (base, marks) = (first, marks + 1);
    }
    let strips = marks == 1 || diacritics == Diacritics::RemoveAll;
    // SQLite knows only the marks on the letters from a to z.
    out.push(if strips && base.is_ascii_alphabetic() { base } else { lower });
}

/// The words of an argument. Quotes hold blanks together.
fn split(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let close = match c {
            '"' | '\'' | '`' => Some(c),
            '[' => Some(']'),
            _ => None,
        };
        let mut word = String::new();
        if let Some(close) = close {
            while let Some(c) = chars.next() {
                if c == close && (close == ']' || chars.next_if_eq(&close).is_none()) {
                    break;
                }
                word.push(c);
            }
        } else {
            word.push(c);
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                word.push(c);
            }
        }
        out.push(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(tokenizer: &str, text: &str) -> Vec<String> {
        let tokens = Tokenizer::parse(tokenizer).unwrap().tokens(text);
        tokens.into_iter().map(|t| String::from_utf8(t.text).unwrap()).collect()
    }

    #[test]
    fn texts_become_words() {
        assert_eq!(words("", "Hello, World-2 ÄB"), ["hello", "world", "2", "Äb"]);
        assert_eq!(words("unicode61", "Crème BRÛLÉE x_y ế"), ["creme", "brulee", "x", "y", "ế"]);
        assert_eq!(words("unicode61 \"remove_diacritics=2\" tokenchars=_", "x_y ế"), ["x_y", "e"]);
        assert_eq!(words("unicode61 remove_diacritics=0", "Crème"), ["crème"]);
        assert_eq!(words("porter", "running flies happily"), ["run", "fli", "happili"]);
        assert_eq!(words("icu", "東京 Ab"), ["東", "京", "ab"]);
        assert!(Tokenizer::parse("nix").is_err());
    }
}
