//! From characters to glyphs of fonts.

use std::cell::RefCell;
use std::sync::Arc;

use harfrust::{Advances, Buffer, Direction, Feature, FontFuncs, GlyphId, ShapeOptions, ShaperFont, Tag};
use icu_properties::PropertyNamesShort;
use icu_properties::props::Script;

use super::family::{Chosen, FontCollection, FontStyle, Variant};
use super::font::{ColorKind, Face, Scaled};
use super::hyphen::{EndEdit, StartEdit};
use super::locale::LocaleList;
use super::unicode::{char_at, is_tag, script};

/// Everything that decides how text is laid out: the part of `Paint` that is about letters.
#[derive(Clone, Debug)]
pub struct TextStyle {
    pub fonts: Arc<FontCollection>,
    pub style: FontStyle,
    pub size: f32,
    pub scale_x: f32,
    /// Negative values lean to the right.
    pub skew_x: f32,
    /// In ems, between all letters.
    pub letter_spacing: f32,
    /// In pixels, for each space.
    pub word_spacing: f32,
    pub locales: Arc<LocaleList>,
    pub variant: Variant,
    /// `Paint.setFontFeatureSettings`, for example `'smcp', 'liga' off`.
    pub features: Arc<str>,
    pub fake_bold: bool,
    /// `Paint.LINEAR_TEXT_FLAG`
    pub linear: bool,
    /// `Paint.SUBPIXEL_TEXT_FLAG`: letters may start between pixels.
    pub subpixel: bool,
    /// `Paint.setHinting`. With hinting each letter has a whole count of pixels.
    pub hinting: bool,
}

impl TextStyle {
    pub fn new(typeface: &super::family::Typeface, size: f32) -> TextStyle {
        TextStyle {
            fonts: typeface.fonts.clone(),
            style: typeface.style,
            size,
            scale_x: 1.0,
            skew_x: 0.0,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            locales: LocaleList::new("en-US"),
            variant: Variant::Default,
            features: "".into(),
            fake_bold: false,
            linear: false,
            subpixel: false,
            hinting: true,
        }
    }

    /// A font of the text at the size of the text.
    pub fn scaled(&self, f: &Chosen) -> Scaled {
        f.scaled(self.size, self.scale_x, self.skew_x, self.fake_bold, self.linear || !self.hinting)
    }
}

/// A glyph at its place. `font` is an index into the fonts of the layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub font: u16,
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

/// How far a line reaches above and below the base line. Up is negative.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Extent {
    pub ascent: f32,
    pub descent: f32,
}

impl Extent {
    pub fn include(&mut self, o: &Extent) {
        self.ascent = self.ascent.min(o.ascent);
        self.descent = self.descent.max(o.descent);
    }
}

/// A word that is laid out.
#[derive(Clone, Debug, Default)]
pub struct Piece {
    pub fonts: Vec<Chosen>,
    pub glyphs: Vec<Glyph>,
    /// One for each UTF-16 unit. A cluster has all of its width in the first one.
    pub advances: Vec<f32>,
    pub advance: f32,
    pub extent: Extent,
}

const FIXED: f32 = 256.0;

fn to_fixed(v: f32) -> i32 {
    (v * FIXED) as i32
}

struct Funcs<'a>(&'a Scaled);

impl FontFuncs for Funcs<'_> {
    fn glyph_h_advance(&self, _font: &ShaperFont<'_, '_>, glyph: GlyphId) -> i32 {
        to_fixed(self.0.advance(glyph.to_u32()))
    }

    fn glyph_h_advances(&self, _font: &ShaperFont<'_, '_>, advances: Advances<'_>) {
        for (glyph, to) in advances {
            *to = to_fixed(self.0.advance(glyph.to_u32()));
        }
    }
}

thread_local! {
    static BUFFER: RefCell<Buffer> = RefCell::new(Buffer::new());
}

/// Frees the buffer of the calling thread.
pub(crate) fn forget_buffers() {
    BUFFER.replace(Buffer::new());
}

/// Lays out one word. `text` is the word with its surroundings and `start..end` the word in it.
pub fn shape(
    text: &[u16],
    start: usize,
    end: usize,
    rtl: bool,
    style: &TextStyle,
    start_edit: StartEdit,
    end_edit: EndEdit,
) -> Piece {
    let word = &text[start..end];
    let count = word.len();
    let mut piece = Piece { advances: vec![0.0; count], ..Piece::default() };
    let features = features(style);
    let mut runs = style.fonts.itemize(word, &style.locales, style.variant);
    if rtl {
        runs.reverse();
    }
    let mut scaled: Vec<Scaled> = Vec::new();
    let mut x = 0.0f32;
    for run in &runs {
        let Some(chosen) = style.fonts.font_for(word, run, style.style) else { continue };
        let known = piece.fonts.iter().position(|f| {
            Arc::ptr_eq(&f.face, &chosen.face)
                && f.fake_bold == chosen.fake_bold
                && f.fake_italic == chosen.fake_italic
        });
        let font = known.unwrap_or_else(|| {
            scaled.push(style.scaled(&chosen));
            piece.fonts.push(chosen);
            piece.fonts.len() - 1
        });
        let s = &scaled[font];
        // Line ends have no height.
        if word[run.start..run.end].iter().any(|c| *c != 10 && *c != 13) {
            let m = s.metrics();
            piece.extent.include(&Extent { ascent: m.ascent, descent: m.descent });
        }
        let funcs = Funcs(s);
        // Emoji pictures have the width of the file at every size.
        let funcs: Option<&dyn FontFuncs> =
            if s.face.color_kind() == ColorKind::Bitmap { None } else { Some(&funcs) };
        let font_ref = ShaperFont::new(&s.face.model)
            .with_scale_separate(to_fixed(style.size * style.scale_x), to_fixed(style.size))
            .with_font_funcs(funcs);
        let mut from = run.start;
        while from < run.end {
            let (to, script) = script_run(word, from, run.end);
            let mut spacing = 0.0;
            if style.letter_spacing != 0.0 && takes_letter_spacing(script) {
                spacing = style.letter_spacing as f64 * style.size as f64 * style.scale_x as f64;
            }
            let half = (spacing * 0.5) as f32;
            let spacing = spacing as f32;
            let before = if from == 0 { start_edit } else { StartEdit::None };
            let after = if to == count { end_edit } else { EndEdit::None };
            BUFFER.with_borrow_mut(|b| {
                b.reset();
                b.set_script(harfrust::Script::from_iso15924_tag(Tag::new(&iso(script))));
                b.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
                b.set_language(language(&style.locales, script));
                fill(b, text, start, from, to, before, after, &s.face);
                if harfrust::shape(&font_ref, b, ShapeOptions::new().features(&features)).is_err() {
                    return;
                }
                let (infos, positions) = (b.glyph_infos(), b.glyph_positions());
                let slot = |cluster: u32| (cluster as usize).min(count - 1);
                if let Some(first) = infos.first() {
                    piece.advances[slot(first.cluster)] += half;
                    x += half;
                }
                for (i, (info, p)) in infos.iter().zip(positions).enumerate() {
                    let at = slot(info.cluster);
                    if i > 0 && infos[i - 1].cluster != info.cluster {
                        piece.advances[slot(infos[i - 1].cluster)] += half;
                        piece.advances[at] += half;
                        x += spacing;
                    }
                    let (dx, dy) = (p.x_offset as f32 / FIXED, -(p.y_offset as f32) / FIXED);
                    piece.glyphs.push(Glyph {
                        font: font as u16,
                        id: info.glyph_id,
                        x: x + dx + dy * style.skew_x,
                        y: dy,
                    });
                    let advance = p.x_advance as f32 / FIXED;
                    piece.advances[at] += advance;
                    x += advance;
                }
                if let Some(last) = infos.last() {
                    piece.advances[slot(last.cluster)] += half;
                    x += half;
                }
            });
            from = to;
        }
    }
    piece.advance = x;
    piece
}

/// Puts a part of the word into the buffer, with hyphens and with the letters around it.
#[allow(clippy::too_many_arguments)]
fn fill(
    b: &mut Buffer,
    text: &[u16],
    start: usize,
    from: usize,
    to: usize,
    before: StartEdit,
    after: EndEdit,
    face: &Face,
) {
    let push = |b: &mut Buffer, chars: &[u32], cluster: usize| {
        for c in chars {
            b.push(hyphen_char(*c, face), cluster as u32);
        }
    };
    push(b, before.chars(), 0);
    let replaces = after == EndEdit::ReplaceWithHyphen;
    let end = if replaces { to - 1 } else { to };
    let mut i = from;
    let mut last = from;
    while i < end {
        let (c, n) = char_at(&text[..start + end], start + i);
        b.push(c, i as u32);
        last = i;
        i += n;
    }
    if after != EndEdit::None {
        push(b, after.chars(), if replaces { (last + 1).min(to - 1) } else { last });
    }
    const CONTEXT: usize = 5;
    if before == StartEdit::None && start + from > 0 {
        let mut chars = Vec::new();
        let mut i = start + from;
        while i > 0 && chars.len() < CONTEXT {
            let (c, n) = super::unicode::char_before(text, i);
            chars.push(c);
            i -= n;
        }
        chars.reverse();
        b.set_pre_context_codepoints(&chars);
    }
    if after == EndEdit::None && start + to < text.len() {
        let mut chars = Vec::new();
        let mut i = start + to;
        while i < text.len() && chars.len() < CONTEXT {
            let (c, n) = char_at(text, i);
            chars.push(c);
            i += n;
        }
        b.set_post_context_codepoints(&chars);
    }
}

/// The hyphen that a font really has.
fn hyphen_char(c: u32, face: &Face) -> u32 {
    let mut c = c;
    if matches!(c, 0x58a | 0x5be | 0x1400) && !face.has_char(c) {
        c = 0x2010;
    }
    if c == 0x2010 && !face.has_char(c) { 0x2d } else { c }
}

/// The end of the letters of one script. Signs that all scripts share go with their neighbours.
fn script_run(text: &[u16], start: usize, end: usize) -> (usize, Script) {
    let text = &text[..end];
    let (c, mut i) = char_at(text, start);
    i += start;
    let mut current = script(c);
    let shared = |s: Script| s == Script::Inherited || s == Script::Common;
    while i < end {
        let (c, n) = char_at(text, i);
        let s = script(c);
        if s != current {
            if shared(current) {
                current = s;
            } else if !shared(s) {
                break;
            }
        }
        i += n;
    }
    (i, if current == Script::Inherited { Script::Common } else { current })
}

/// The four letters of a script.
fn iso(s: Script) -> [u8; 4] {
    PropertyNamesShort::<Script>::new().get(s).and_then(|n| n.as_bytes().try_into().ok()).unwrap_or(*b"Zyyy")
}

/// The language of the text that uses the script.
fn language(locales: &LocaleList, script: Script) -> Option<harfrust::Language> {
    let iso = iso(script);
    let name = std::str::from_utf8(&iso).unwrap_or_default();
    let i = locales.locales().iter().position(|l| l.supports_script(name)).unwrap_or(0);
    locales.languages.get(i)?.clone()
}

/// Letters of these scripts are joined, so space between them would break words.
fn takes_letter_spacing(s: Script) -> bool {
    ![
        Script::Arabic,
        Script::Nko,
        Script::PsalterPahlavi,
        Script::Mandaic,
        Script::Mongolian,
        Script::PhagsPa,
        Script::Devanagari,
        Script::Bengali,
        Script::Gurmukhi,
        Script::Modi,
        Script::Sharada,
        Script::SylotiNagri,
        Script::Tirhuta,
        Script::Ogham,
    ]
    .contains(&s)
}

/// The features of the text with those that Android adds.
fn features(style: &TextStyle) -> Vec<Feature> {
    let on = |tag: &[u8; 4], value| Feature::new(Tag::new(tag), value, ..);
    let mut out = Vec::new();
    if style.letter_spacing.abs() > 0.03 {
        out.push(on(b"liga", 0));
        out.push(on(b"clig", 0));
    }
    let mut spacing = true;
    for part in style.features.split(',') {
        let Some((tag, value)) = parse_feature(part) else { continue };
        if &tag == b"chws" || (value != 0 && (&tag == b"halt" || &tag == b"palt")) {
            spacing = false;
        }
        out.push(on(&tag, value));
    }
    if spacing {
        out.push(on(b"chws", 1));
    }
    out
}

/// `'liga' off`, `"kern" 0`, `smcp`, `-dlig`, `+ss01`, `tnum=1`.
fn parse_feature(text: &str) -> Option<([u8; 4], u32)> {
    let mut s = text.trim();
    let mut value = 1;
    if let Some(rest) = s.strip_prefix('-') {
        value = 0;
        s = rest;
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest;
    }
    s = s.trim_start();
    let quote = s.chars().next().filter(|c| matches!(c, '\'' | '"'));
    let (tag, rest) = match quote {
        Some(q) => s[1..].split_once(q)?,
        None => {
            let end = s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(s.len());
            s.split_at(end)
        }
    };
    if tag.is_empty() || tag.len() > 4 || !tag.is_ascii() {
        return None;
    }
    let mut name = [b' '; 4];
    name[..tag.len()].copy_from_slice(tag.as_bytes());
    let rest = rest.trim();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
    let value = match rest {
        "" => value,
        "on" => 1,
        "off" => 0,
        n => n.parse().ok()?,
    };
    Some((name, value))
}

/// How well a font joins a sequence of emoji. Lower is better.
pub(super) fn glyph_score(text: &[u16], face: &Arc<Face>) -> u32 {
    let font = ShaperFont::new(&face.model);
    let run = |f: &dyn Fn(&mut Buffer)| {
        BUFFER.with_borrow_mut(|b| {
            b.reset();
            f(b);
            b.guess_segment_properties();
            b.set_direction(Direction::LeftToRight);
            if harfrust::shape(&font, b, ShapeOptions::new()).is_err() {
                return (u32::MAX, 0);
            }
            let infos = b.glyph_infos();
            (infos.len() as u32, infos.first().map_or(0, |i| i.glyph_id))
        })
    };
    let (count, joined) = run(&|b| b.push_utf16(text, 0));
    let (first, n) = char_at(text, 0);
    if count != 1 || n >= text.len() || !is_tag(char_at(text, n).0) {
        return count;
    }
    // A flag that the font does not know is drawn as the flag without its tags. That is a bad answer.
    let (alone, base) = run(&|b| b.push(first, 0));
    if alone == 1 && base == joined { count + 0x10000 } else { count }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_settings() {
        assert_eq!(parse_feature(" 'liga' off"), Some((*b"liga", 0)));
        assert_eq!(parse_feature("\"ss01\" 3"), Some((*b"ss01", 3)));
        assert_eq!(parse_feature("-dlig"), Some((*b"dlig", 0)));
        assert_eq!(parse_feature("smcp"), Some((*b"smcp", 1)));
        assert_eq!(parse_feature("tnum=1"), Some((*b"tnum", 1)));
        assert_eq!(parse_feature("toolong"), None);
        assert_eq!(parse_feature(""), None);
    }

    #[test]
    fn scripts_are_separated() {
        let t: Vec<u16> = "ab, абв 1".encode_utf16().collect();
        assert_eq!(script_run(&t, 0, t.len()), (4, Script::Latin));
        assert_eq!(script_run(&t, 4, t.len()), (9, Script::Cyrillic));
        assert_eq!(&iso(Script::Cyrillic), b"Cyrl");
    }
}
