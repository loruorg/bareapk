//! Words of languages that are written without spaces: Thai, Lao, Burmese and Khmer.

use crate::text::unicode::{char_at, char_before, is_combining, script};
use icu_properties::CodePointMapData;
use icu_properties::props::{LineBreak, Script};

/// The words of a language as a tree of bytes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Words<'a> {
    trie: &'a [u8],
    /// The character that the byte zero stands for.
    base: u32,
}

/// What follows the letters so far.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Nothing,
    Prefix,
    Word,
    /// A word that no longer one starts with.
    LastWord,
}

#[derive(Clone, Copy)]
struct Cursor {
    at: usize,
    /// Bytes of the current node that must match one after the other, less one.
    rest: Option<usize>,
}

impl<'a> Words<'a> {
    /// From a `.dict` file with bytes. Files with 16 bit units are for Chinese and Japanese, which need none here.
    pub fn new(file: &'a [u8]) -> Option<Words<'a>> {
        let number = |i: usize| -> Option<u32> {
            Some(u32::from_le_bytes(file.get(i * 4..i * 4 + 4)?.try_into().ok()?))
        };
        let (kind, transform) = (number(4)?, number(5)?);
        if kind & 7 != 0 || transform >> 24 & 0x7f != 1 {
            return None;
        }
        Some(Words { trie: file.get(number(0)? as usize..)?, base: transform & 0x1f_ffff })
    }

    fn byte(&self, at: usize) -> usize {
        self.trie.get(at).copied().unwrap_or(0) as usize
    }

    fn letter(&self, c: u32) -> Option<usize> {
        match c {
            0x200d => Some(0xff),
            0x200c => Some(0xfe),
            _ => c.checked_sub(self.base).filter(|d| *d <= 0xfd).map(|d| d as usize),
        }
    }

    fn value(&self, at: usize) -> Found {
        match self.byte(at) {
            n if n < 0x20 => Found::Prefix,
            n if n & 1 == 1 => Found::LastWord,
            _ => Found::Word,
        }
    }

    /// The place behind a value whose first byte was read.
    fn after_value(&self, at: usize, lead: usize) -> usize {
        match lead >> 1 {
            0..0x51 => at,
            0x51..0x6c => at + 1,
            0x6c..0x7e => at + 2,
            n => at + 3 + (n & 1),
        }
    }

    fn step(&self, c: &mut Cursor, byte: usize) -> Found {
        if let Some(rest) = c.rest {
            if self.byte(c.at) != byte {
                return Found::Nothing;
            }
            c.at += 1;
            c.rest = rest.checked_sub(1);
            return if c.rest.is_none() { self.value(c.at) } else { Found::Prefix };
        }
        let mut at = c.at;
        loop {
            if at >= self.trie.len() {
                return Found::Nothing;
            }
            let node = self.byte(at);
            at += 1;
            if node < 0x10 {
                return self.branch(c, at, node, byte);
            }
            if node < 0x20 {
                if self.byte(at) != byte {
                    return Found::Nothing;
                }
                c.at = at + 1;
                c.rest = (node - 0x10).checked_sub(1);
                return if c.rest.is_none() { self.value(c.at) } else { Found::Prefix };
            }
            if node & 1 == 1 {
                return Found::Nothing;
            }
            at = self.after_value(at, node);
        }
    }

    fn number(&self, at: usize, n: usize) -> usize {
        (0..n).fold(0, |v, i| v << 8 | self.byte(at + i))
    }

    fn branch(&self, c: &mut Cursor, mut at: usize, mut len: usize, byte: usize) -> Found {
        if len == 0 {
            len = self.byte(at);
            at += 1;
        }
        len += 1;
        // Half of the choices each time, then one after the other.
        while len > 5 {
            let less = byte < self.byte(at);
            at += 1;
            let lead = self.byte(at);
            at += 1;
            let (delta, size) = match lead {
                0..0xc0 => (lead, 0),
                0xc0..0xf0 => ((lead - 0xc0) << 8 | self.number(at, 1), 1),
                0xf0..0xfe => ((lead - 0xf0) << 16 | self.number(at, 2), 2),
                0xfe => (self.number(at, 3), 3),
                _ => (self.number(at, 4), 4),
            };
            at += size;
            if less {
                len >>= 1;
                at += delta;
            } else {
                len -= len >> 1;
            }
        }
        while len > 1 {
            let same = byte == self.byte(at);
            at += 1;
            let lead = self.byte(at);
            if same {
                if lead & 1 == 1 {
                    c.at = at;
                    c.rest = None;
                    return Found::LastWord;
                }
                at += 1;
                let (delta, size) = match lead >> 1 {
                    n @ 0..0x51 => (n.saturating_sub(0x10), 0),
                    n @ 0x51..0x6c => ((n - 0x51) << 8 | self.number(at, 1), 1),
                    n @ 0x6c..0x7e => ((n - 0x6c) << 16 | self.number(at, 2), 2),
                    0x7e => (self.number(at, 3), 3),
                    _ => (self.number(at, 4), 4),
                };
                c.at = at + size + delta;
                c.rest = None;
                return self.value(c.at);
            }
            at = self.after_value(at + 1, lead);
            len -= 1;
        }
        if byte == self.byte(at) {
            c.at = at + 1;
            c.rest = None;
            return self.value(c.at);
        }
        Found::Nothing
    }

    /// The words that start at `from`: their ends and their counts of characters, shortest first, and how many
    /// characters match the start of any word.
    fn matches(&self, text: &[u16], from: usize, end: usize) -> (Vec<(usize, usize)>, usize) {
        const MOST: usize = 20;
        let mut words = Vec::new();
        let mut c = Cursor { at: 0, rest: None };
        let mut at = from;
        let mut count = 0;
        while at < text.len() {
            let (ch, n) = char_at(text, at);
            at += n;
            let found = self.letter(ch).map_or(Found::Nothing, |b| self.step(&mut c, b));
            count += 1;
            match found {
                Found::Word | Found::LastWord => {
                    if words.len() < MOST {
                        words.push((at, count));
                    }
                    if found == Found::LastWord {
                        break;
                    }
                }
                Found::Nothing => break,
                Found::Prefix => {}
            }
            if at >= end {
                break;
            }
        }
        (words, count)
    }
}

/// The differences between the languages.
struct Language {
    script: Script,
    /// Letters that can start a word.
    begins: fn(u32) -> bool,
    /// Letters that cannot end a word.
    never_ends: fn(u32) -> bool,
    /// Signs that belong to the word before them.
    suffix: bool,
}

const THAI: Language = Language {
    script: Script::Thai,
    begins: |c| matches!(c, 0xe01..=0xe2e | 0xe40..=0xe44),
    never_ends: |c| matches!(c, 0xe31 | 0xe40..=0xe44),
    suffix: true,
};
const LAO: Language = Language {
    script: Script::Lao,
    begins: |c| matches!(c, 0xe81..=0xeae | 0xedc..=0xedd | 0xec0..=0xec4),
    never_ends: |c| matches!(c, 0xec0..=0xec4),
    suffix: false,
};
const BURMESE: Language = Language {
    script: Script::Myanmar,
    begins: |c| matches!(c, 0x1000..=0x102a),
    never_ends: |_| false,
    suffix: false,
};
const KHMER: Language = Language {
    script: Script::Khmer,
    begins: |c| matches!(c, 0x1780..=0x17b3),
    never_ends: |c| c == 0x17d2,
    suffix: false,
};

impl Language {
    fn of(c: u32) -> Option<&'static Language> {
        [&THAI, &LAO, &BURMESE, &KHMER].into_iter().find(|l| l.has(c))
    }

    /// Letters that the dictionary is responsible for.
    fn has(&self, c: u32) -> bool {
        script(c) == self.script && CodePointMapData::<LineBreak>::new().get32(c) == LineBreak::ComplexContext
    }

    fn is_mark(&self, c: u32) -> bool {
        c == 0x20 || (self.has(c) && is_combining(c))
    }
}

/// The files with words.
pub(super) fn file_for(c: u32) -> Option<&'static str> {
    Some(match Language::of(c)?.script {
        Script::Thai => "brkitr/thaidict.dict",
        Script::Lao => "brkitr/laodict.dict",
        Script::Myanmar => "brkitr/burmesedict.dict",
        _ => "brkitr/khmerdict.dict",
    })
}

/// Finds the ends of words between `start` and `end`, which are boundaries themselves.
pub(super) fn divide<'a>(
    text: &[u16],
    start: usize,
    end: usize,
    needs: impl Fn(u32) -> bool,
    words: impl Fn(u32) -> Option<Words<'a>>,
    out: &mut Vec<usize>,
) {
    let mut at = start;
    while at < end {
        let (c, n) = char_at(text, at);
        let language = if needs(c) { Language::of(c) } else { None };
        let Some((l, w)) = language.and_then(|l| Some((l, words(c)?))) else {
            at += n;
            continue;
        };
        let mut stop = at;
        while stop < end {
            let (c, n) = char_at(text, stop);
            if !l.has(c) {
                break;
            }
            stop += n;
        }
        l.divide(&w, text, at, stop, out);
        at = stop;
    }
    if out.last() == Some(&end) {
        out.pop();
    }
}

/// The words that can start at one place, and the one that is chosen so far.
#[derive(Default)]
struct Candidate {
    from: usize,
    words: Vec<(usize, usize)>,
    prefix: usize,
}

impl Language {
    fn divide(&self, w: &Words<'_>, text: &[u16], start: usize, end: usize, out: &mut Vec<usize>) {
        // A word has two letters at least, so there is nothing to divide in less than four.
        const SHORTEST: usize = 4;
        // A word with fewer letters is joined with letters that belong to no word.
        const SHORT: usize = 3;
        let mut count = 0;
        let mut at = start;
        while at < end && count < SHORTEST {
            at += char_at(text, at).1;
            count += 1;
        }
        if at >= end {
            return;
        }
        let first_out = out.len();
        let look = |from: usize| -> Candidate {
            if from >= end {
                return Candidate { from, ..Candidate::default() };
            }
            let (words, prefix) = w.matches(text, from, end);
            Candidate { from, words, prefix }
        };
        let mut at = start;
        while at < end {
            let from = at;
            let here = look(at);
            let (mut stop, mut letters) = (at, 0);
            match here.words.len() {
                0 => {}
                1 => (stop, letters) = here.words[0],
                _ => (stop, letters) = best(&here, end, &look),
            }
            at = stop;
            if at < end && letters < SHORT {
                let next = look(at);
                if next.words.is_empty() && (stop == from || next.prefix < SHORT) {
                    // Goes on to the next place where a word can start.
                    loop {
                        let (last, n) = char_at(text, at);
                        at += n;
                        if at >= end {
                            break;
                        }
                        let c = char_at(text, at).0;
                        let ends = self.has(last) && !(self.never_ends)(last);
                        if ends && (self.begins)(c) && !look(at).words.is_empty() {
                            break;
                        }
                    }
                }
            }
            while at < end {
                let (c, n) = char_at(text, at);
                if !self.is_mark(c) {
                    break;
                }
                at += n;
            }
            if self.suffix && at < end && at > from && look(at).words.is_empty() {
                const SHORTENED: u32 = 0xe2f;
                const REPEATED: u32 = 0xe46;
                let is_suffix = |c| c == SHORTENED || c == REPEATED;
                let mut c = char_at(text, at).0;
                if c == SHORTENED && !is_suffix(char_before(text, at).0) {
                    at += 1;
                    c = if at < text.len() { char_at(text, at).0 } else { 0 };
                }
                if c == REPEATED && at < end && char_before(text, at).0 != REPEATED {
                    at += 1;
                }
            }
            if at == from {
                at += char_at(text, at).1;
            }
            out.push(at);
        }
        if out.len() > first_out && out.last().is_some_and(|l| *l >= end) {
            out.pop();
        }
    }
}

/// Among several words the longest one that is followed by two more words, or by one.
fn best(here: &Candidate, end: usize, look: &impl Fn(usize) -> Candidate) -> (usize, usize) {
    let mut mark = here.words[here.words.len() - 1];
    if mark.0 >= end {
        return mark;
    }
    debug_assert!(here.from < mark.0);
    for word in here.words.iter().rev() {
        let second = look(word.0);
        if second.words.is_empty() {
            continue;
        }
        mark = *word;
        if second.words[second.words.len() - 1].0 >= end {
            return mark;
        }
        for next in second.words.iter().rev() {
            if !look(next.0).words.is_empty() {
                return mark;
            }
        }
    }
    mark
}
