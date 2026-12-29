//! Lines of glyphs, put together from words that are kept for the next time.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use super::bidi::{self, Bidi};
use super::family::{Chosen, FontStyle, Variant};
use super::hyphen::{EndEdit, StartEdit};
use super::shape::{Extent, Glyph, Piece, TextStyle, shape};
use crate::geom::Rect;

/// Glyphs of a line with their places.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub fonts: Vec<Chosen>,
    pub glyphs: Vec<Glyph>,
    /// One for each UTF-16 unit of the range.
    pub advances: Vec<f32>,
    pub advance: f32,
}

impl Layout {
    /// Lays out `range` of a text. What is around it matters where letters join.
    pub fn new(
        text: &[u16],
        range: Range<usize>,
        bidi: Bidi,
        style: &TextStyle,
        start: StartEdit,
        end: EndEdit,
    ) -> Layout {
        let mut out = Layout { advances: vec![0.0; range.len()], ..Layout::default() };
        each_word(text, range.clone(), bidi, style, start, end, |r, p, space| {
            let first = p.fonts.iter().map(|f| out.font(f)).collect::<Vec<u16>>();
            for g in &p.glyphs {
                out.glyphs.push(Glyph { font: first[g.font as usize], x: out.advance + g.x, ..*g });
            }
            out.advances[r.start - range.start..r.end - range.start].copy_from_slice(&p.advances);
            if space != 0.0 {
                out.advances[r.start - range.start] += space;
            }
            out.advance += p.advance + space;
        });
        out
    }

    /// Adds another layout to the right. Its first unit gets the number `at`.
    pub(super) fn append(&mut self, o: Layout, at: usize) {
        let fonts: Vec<u16> = o.fonts.iter().map(|f| self.font(f)).collect();
        for g in o.glyphs {
            self.glyphs.push(Glyph { font: fonts[g.font as usize], x: self.advance + g.x, ..g });
        }
        self.advances[at..at + o.advances.len()].copy_from_slice(&o.advances);
        self.advance += o.advance;
    }

    fn font(&mut self, f: &Chosen) -> u16 {
        let same = |g: &Chosen| {
            Arc::ptr_eq(&f.face, &g.face) && f.fake_bold == g.fake_bold && f.fake_italic == g.fake_italic
        };
        let i = self.fonts.iter().position(same).unwrap_or_else(|| {
            self.fonts.push(f.clone());
            self.fonts.len() - 1
        });
        i as u16
    }
}

/// The width of a part of a text. `advances` gets the width of each unit.
pub fn measure(
    text: &[u16],
    range: Range<usize>,
    bidi: Bidi,
    style: &TextStyle,
    edits: (StartEdit, EndEdit),
    mut advances: Option<&mut [f32]>,
) -> f32 {
    let mut sum = 0.0;
    each_word(text, range.clone(), bidi, style, edits.0, edits.1, |r, p, space| {
        if let Some(a) = &mut advances {
            let a = &mut a[r.start - range.start..r.end - range.start];
            a.copy_from_slice(&p.advances);
            a[0] += space;
        }
        sum += p.advance + space;
    });
    sum
}

/// The largest ascent and descent of the fonts that a text uses.
pub fn extent(text: &[u16], range: Range<usize>, bidi: Bidi, style: &TextStyle) -> Extent {
    let mut e = Extent::default();
    each_word(text, range, bidi, style, StartEdit::None, EndEdit::None, |_, p, _| e.include(&p.extent));
    e
}

/// The pixels that a text covers, with the origin at its start.
pub fn bounds(
    text: &[u16],
    range: Range<usize>,
    bidi: Bidi,
    style: &TextStyle,
    edits: (StartEdit, EndEdit),
) -> Rect {
    let mut x = 0.0;
    let mut all: Option<Rect> = None;
    each_word(text, range, bidi, style, edits.0, edits.1, |_, p, space| {
        let scaled: Vec<_> = p.fonts.iter().map(|f| style.scaled(f)).collect();
        for g in &p.glyphs {
            let r = scaled[g.font as usize].bounds(g.id);
            if !r.is_empty() {
                let r = r.offset(x + g.x, g.y);
                all = Some(all.map_or(r, |a| a.join(&r)));
            }
        }
        x += p.advance + space;
    });
    all.unwrap_or_default()
}

/// Calls `f` with each word in the order on the screen: its range, its layout and the space added to it.
fn each_word(
    text: &[u16],
    range: Range<usize>,
    bidi: Bidi,
    style: &TextStyle,
    start: StartEdit,
    end: EndEdit,
    mut f: impl FnMut(Range<usize>, &Piece, f32),
) {
    if range.is_empty() || range.end > text.len() {
        return;
    }
    for run in bidi::runs(text, range, bidi) {
        let (first, last) = (run.range.start, run.range.end);
        let mut at = if run.rtl { last } else { first };
        loop {
            let (around, word) = if run.rtl {
                if at <= first {
                    break;
                }
                let s = word_start(text, at);
                let e = if at == last { word_end(text, at - 1) } else { at };
                (s..e, s.max(first)..at)
            } else {
                if at >= last {
                    break;
                }
                let s = if at == first { word_start(text, at + 1) } else { at };
                let e = word_end(text, at);
                (s..e, at..e.min(last))
            };
            at = if run.rtl { word.start } else { word.end };
            let before = if word.start == first { start } else { StartEdit::None };
            let after = if word.end == last { end } else { EndEdit::None };
            let space =
                if word.len() == 1 && text[word.start] == b' ' as u16 { style.word_spacing } else { 0.0 };
            let inner = word.start - around.start..word.end - around.start;
            let piece = cached(&text[around], inner, run.rtl, style, before, after);
            f(word, &piece, space);
        }
    }
}

/// Words end after these.
fn ends_word(c: u16) -> bool {
    matches!(c, 0x20 | 0x2000..=0x200a | 0x3000 | 0x2066..=0x2069 | 0x202a..=0x202e | 0x200e | 0x200f)
}

/// Words start before these. Each Chinese character is a word.
fn starts_word(c: u16) -> bool {
    ends_word(c) || (0x3400..=0x9fff).contains(&c)
}

fn word_start(text: &[u16], at: usize) -> usize {
    let at = at.min(text.len());
    if at == 0 {
        return 0;
    }
    if starts_word(text[at - 1]) {
        return at - 1;
    }
    (1..at).rev().find(|i| starts_word(text[*i]) || ends_word(text[*i - 1])).unwrap_or(0)
}

fn word_end(text: &[u16], at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    if ends_word(text[at]) {
        return at + 1;
    }
    (at + 1..text.len()).find(|i| starts_word(text[*i])).unwrap_or(text.len())
}

/// What a layout depends on besides the text.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    fonts: u32,
    style: FontStyle,
    numbers: [u32; 4],
    locales: u32,
    variant: Variant,
    features: Arc<str>,
    flags: u8,
    edits: (StartEdit, EndEdit),
    range: (u32, u32),
}

struct Entry {
    key: Key,
    text: Box<[u16]>,
    piece: Arc<Piece>,
}

/// Two generations of layouts. When the young one is full, it becomes the old one, so what nobody used for a while
/// is dropped.
#[derive(Default)]
struct Cache {
    young: HashMap<u64, Entry, Plain>,
    old: HashMap<u64, Entry, Plain>,
}

const GENERATION: usize = 4000;

/// Longer texts are not kept.
const LONGEST: usize = 128;

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// Forgets all layouts, for example when memory is short.
pub fn clear_cache() {
    *CACHE.lock().unwrap_or_else(PoisonError::into_inner) = Cache::default();
}

fn cached(
    text: &[u16],
    range: Range<usize>,
    rtl: bool,
    style: &TextStyle,
    start: StartEdit,
    end: EndEdit,
) -> Arc<Piece> {
    let make = || Arc::new(shape(text, range.start, range.end, rtl, style, start, end));
    if range.len() >= LONGEST {
        return make();
    }
    let key = Key {
        fonts: style.fonts.id(),
        style: style.style,
        numbers: [style.size, style.scale_x, style.skew_x, style.letter_spacing].map(f32::to_bits),
        locales: style.locales.id(),
        variant: style.variant,
        features: style.features.clone(),
        flags: u8::from(rtl)
            | u8::from(style.fake_bold) << 1
            | u8::from(style.linear) << 2
            | u8::from(style.hinting) << 3,
        edits: (start, end),
        range: (range.start as u32, range.end as u32),
    };
    let hash = {
        use std::hash::{Hash, Hasher};
        let mut h = Mixer(0xcbf2_9ce4_8422_2325);
        key.hash(&mut h);
        h.write(bytemuck::cast_slice(text));
        h.finish()
    };
    let fits = |e: &Entry| e.key == key && *e.text == *text;
    {
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(e) = cache.young.get(&hash)
            && fits(e)
        {
            return e.piece.clone();
        }
        if let Some(e) = cache.old.remove(&hash)
            && fits(&e)
        {
            let piece = e.piece.clone();
            cache.young.insert(hash, e);
            return piece;
        }
    }
    let piece = make();
    let entry = Entry { key, text: text.into(), piece: piece.clone() };
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.young.len() >= GENERATION {
        cache.old = std::mem::take(&mut cache.young);
    }
    cache.young.insert(hash, entry);
    piece
}

/// A fast hash for short keys. Equal hashes are found out by comparing the keys.
struct Mixer(u64);

impl std::hash::Hasher for Mixer {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }

    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.write_u64(u64::from_le_bytes(*w));
        }
        let mut last = [0u8; 8];
        last[..rest.len()].copy_from_slice(rest);
        self.write_u64(u64::from_le_bytes(last) ^ (rest.len() as u64) << 56);
    }

    fn write_u64(&mut self, v: u64) {
        let x = (self.0 ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = x ^ (x >> 32);
    }

    fn write_u32(&mut self, v: u32) {
        self.write_u64(v.into());
    }

    fn write_u8(&mut self, v: u8) {
        self.write_u64(v.into());
    }
}

/// Uses a hash that is already mixed as it is.
#[derive(Clone, Default)]
struct Plain;

impl std::hash::BuildHasher for Plain {
    type Hasher = PlainHasher;

    fn build_hasher(&self) -> PlainHasher {
        PlainHasher(0)
    }
}

struct PlainHasher(u64);

impl std::hash::Hasher for PlainHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*b);
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        let t: Vec<u16> = "ab cd漢字e".encode_utf16().collect();
        let mut ends = Vec::new();
        let mut at = 0;
        while at < t.len() {
            at = word_end(&t, at);
            ends.push(at);
        }
        assert_eq!(ends, [2, 3, 5, 6, 8]);
        assert_eq!(
            (word_start(&t, 2), word_start(&t, 3), word_start(&t, 5), word_start(&t, 6)),
            (0, 2, 3, 5)
        );
        assert_eq!(word_start(&t, 8), 6);
    }
}
