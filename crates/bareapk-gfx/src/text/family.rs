//! Families of fonts and the choice of a font for each character.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use super::font::{Axis, Face, FontSource, Scaled, Variation};
use super::host::HostFonts;
use super::locale::{EmojiStyle, LocaleList};
use super::unicode::{
    ZWJ, char_at, first_of_decomposition, is_combining, is_emoji_modifier, is_emoji_modifier_base, is_keycap,
    is_regional_indicator, is_tag, is_variation_selector,
};

/// Weight and slant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontStyle {
    /// 1 to 1000, normal is 400.
    pub weight: u16,
    pub italic: bool,
}

impl Default for FontStyle {
    fn default() -> FontStyle {
        FontStyle { weight: 400, italic: false }
    }
}

impl FontStyle {
    pub const fn new(weight: u16, italic: bool) -> FontStyle {
        FontStyle { weight, italic }
    }

    /// Lower is nearer.
    fn distance(self, o: FontStyle) -> u32 {
        if self == o {
            return 0;
        }
        (self.weight / 100).abs_diff(o.weight / 100) as u32 + if self.italic != o.italic { 2 } else { 0 }
    }
}

/// `Paint.setElegantTextHeight`: fonts for some scripts come in a flat and in a full version.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Variant {
    #[default]
    Default,
    Compact,
    Elegant,
}

/// A font that is opened when somebody needs it.
#[derive(Debug)]
pub struct FontEntry {
    pub style: FontStyle,
    origin: Origin,
    face: OnceLock<Option<Arc<Face>>>,
    axes: OnceLock<Box<[Axis]>>,
}

#[derive(Debug)]
enum Origin {
    Ready,
    File {
        path: std::path::PathBuf,
        index: u32,
        variations: Vec<Variation>,
    },
    /// Another font at another place of its axes, as far as it has them.
    Varied {
        base: Arc<FontEntry>,
        variations: Arc<[Variation]>,
    },
}

impl FontEntry {
    pub fn new(face: Arc<Face>, style: FontStyle) -> FontEntry {
        FontEntry { face: OnceLock::from(Some(face)), ..FontEntry::closed(Origin::Ready, style) }
    }

    pub fn file(
        path: std::path::PathBuf,
        index: u32,
        variations: Vec<Variation>,
        style: FontStyle,
    ) -> FontEntry {
        FontEntry::closed(Origin::File { path, index, variations }, style)
    }

    fn closed(origin: Origin, style: FontStyle) -> FontEntry {
        FontEntry { style, origin, face: OnceLock::new(), axes: OnceLock::new() }
    }

    /// The axes of the font, which stays closed.
    pub fn axes(&self) -> &[Axis] {
        self.axes.get_or_init(|| {
            let axes = match (&self.origin, self.face.get()) {
                (Origin::Varied { base, .. }, _) => return base.axes().into(),
                (_, Some(Some(face))) => face.axes(),
                (Origin::File { path, index, .. }, None) => {
                    FontSource::open(path).map(|s| s.axes(*index)).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            axes.into()
        })
    }

    fn has_axis(&self, variations: &[Variation]) -> bool {
        self.axes().iter().any(|a| variations.iter().any(|v| v.tag == a.tag))
    }

    /// The font that has the same characters and is more often open.
    fn plain(&self) -> Option<&Arc<Face>> {
        match &self.origin {
            Origin::Varied { base, .. } => base.plain(),
            _ => self.face(),
        }
    }

    /// The file, the number in it, and the place on the axes. `None` for fonts from memory.
    pub fn place(&self) -> Option<(&std::path::Path, u32, &[Variation])> {
        match &self.origin {
            Origin::File { path, index, variations } => Some((path, *index, variations)),
            Origin::Ready | Origin::Varied { .. } => None,
        }
    }

    /// `None` when the file is missing or broken.
    pub fn face(&self) -> Option<&Arc<Face>> {
        self.face
            .get_or_init(|| match &self.origin {
                Origin::Ready => None,
                Origin::File { path, index, variations } => {
                    Face::new(&FontSource::open(path).ok()?, *index, variations)
                }
                Origin::Varied { base, variations } => {
                    let face = base.face()?;
                    let varied =
                        if base.has_axis(variations) { face.with_variations(variations) } else { None };
                    Some(varied.unwrap_or_else(|| face.clone()))
                }
            })
            .as_ref()
    }
}

/// A font with what has to be imitated, because the family has no better one.
#[derive(Clone, Debug)]
pub struct Chosen {
    pub face: Arc<Face>,
    pub fake_bold: bool,
    pub fake_italic: bool,
}

/// Fonts of one design.
#[derive(Debug)]
pub struct FontFamily {
    fonts: Vec<Arc<FontEntry>>,
    locales: Arc<LocaleList>,
    variant: Variant,
    /// The app gave this family as a fallback of its own.
    custom: bool,
    /// The family has a name in the system, so it is asked before all others.
    named: bool,
}

impl FontFamily {
    /// `None` without fonts.
    pub fn new(
        fonts: Vec<Arc<FontEntry>>,
        locales: Arc<LocaleList>,
        variant: Variant,
        custom: bool,
        named: bool,
    ) -> Option<Arc<FontFamily>> {
        (!fonts.is_empty()).then(|| Arc::new(FontFamily { fonts, locales, variant, custom, named }))
    }

    /// A family of one font for text without a special language.
    pub fn single(face: Arc<Face>) -> Arc<FontFamily> {
        let (weight, italic) = face.style();
        let entry = Arc::new(FontEntry::new(face, FontStyle { weight, italic }));
        Arc::new(FontFamily {
            fonts: vec![entry],
            locales: LocaleList::new(""),
            variant: Variant::Default,
            custom: true,
            named: false,
        })
    }

    pub fn fonts(&self) -> &[Arc<FontEntry>] {
        &self.fonts
    }

    pub fn locales(&self) -> &Arc<LocaleList> {
        &self.locales
    }

    pub fn variant(&self) -> Variant {
        self.variant
    }

    pub fn is_color_emoji(&self) -> bool {
        self.locales.emoji_style() == EmojiStyle::Emoji
    }

    /// The nearest style that a font of this family has. Opens no file.
    pub fn closest_style(&self, style: FontStyle) -> Option<FontStyle> {
        self.fonts.iter().map(|f| f.style).min_by_key(|own| own.distance(style))
    }

    /// The font whose style is nearest.
    pub fn closest(&self, style: FontStyle) -> Option<Chosen> {
        let mut best: Option<(&FontEntry, u32)> = None;
        for f in &self.fonts {
            let d = f.style.distance(style);
            if best.is_none_or(|b| d < b.1) {
                best = Some((f, d));
            }
        }
        let (entry, _) = best?;
        let has = entry.style;
        Some(Chosen {
            face: entry.face()?.clone(),
            fake_bold: style.weight >= 600 && style.weight as i32 - has.weight as i32 >= 200,
            fake_italic: style.italic && !has.italic,
        })
    }

    /// The font whose characters stand for those of the family.
    fn sample(&self) -> Option<&Arc<Face>> {
        let mut best: Option<(&FontEntry, u32)> = None;
        for f in &self.fonts {
            let d = f.style.distance(FontStyle::default());
            if best.is_none_or(|b| d < b.1) {
                best = Some((f, d));
            }
        }
        best?.0.plain()
    }

    pub fn covers(&self, c: u32) -> bool {
        self.sample().is_some_and(|f| f.has_char(c))
    }

    pub fn covers_variant(&self, c: u32, selector: u32) -> bool {
        self.sample().is_some_and(|f| f.has_variant(c, selector))
    }

    fn has_axis(&self, variations: &[Variation]) -> bool {
        self.fonts.iter().any(|e| e.has_axis(variations))
    }

    /// The family at another place of its axes. Each font is opened when a text needs it.
    fn with_variations(&self, variations: &Arc<[Variation]>) -> Arc<FontFamily> {
        let varied = |base: &Arc<FontEntry>| {
            let origin = Origin::Varied { base: base.clone(), variations: variations.clone() };
            Arc::new(FontEntry::closed(origin, base.style))
        };
        Arc::new(FontFamily {
            fonts: self.fonts.iter().map(varied).collect(),
            locales: self.locales.clone(),
            variant: self.variant,
            custom: self.custom,
            named: self.named,
        })
    }
}

/// A part of a text with the families that can draw it, best first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontRun {
    pub families: Vec<u16>,
    pub start: usize,
    pub end: usize,
}

type Choice = (u32, u32, u32, Variant);

/// The families that an app or the system asks one after the other.
#[derive(Debug)]
pub struct FontCollection {
    families: Vec<Arc<FontFamily>>,
    host: Option<Arc<HostFonts>>,
    choices: Mutex<HashMap<Choice, Vec<u16>>>,
    id: u32,
}

const EMOJI_SELECTOR: u32 = 0xfe0f;
const TEXT_SELECTOR: u32 = 0xfe0e;

/// Numbers of families from here on belong to fonts of the host.
const HOST: u16 = 1 << 15;

impl FontCollection {
    /// `None` without a usable family.
    pub fn new(families: Vec<Arc<FontFamily>>, host: Option<Arc<HostFonts>>) -> Option<Arc<FontCollection>> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        if families.is_empty() || families.len() >= HOST as usize {
            return None;
        }
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(Arc::new(FontCollection { families, host, choices: Mutex::default(), id }))
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn families(&self) -> &[Arc<FontFamily>] {
        &self.families
    }

    pub fn family(&self, i: u16) -> Arc<FontFamily> {
        if i >= HOST
            && let Some(f) = self.host.as_ref().and_then(|h| h.family(i - HOST))
        {
            return f;
        }
        self.families[(i as usize).min(self.families.len() - 1)].clone()
    }

    /// The same families with other axis values. `None` when no font has one of the axes.
    pub fn with_variations(&self, variations: &[Variation]) -> Option<Arc<FontCollection>> {
        if !self.families.iter().any(|f| f.has_axis(variations)) {
            return None;
        }
        let variations: Arc<[Variation]> = variations.into();
        // Families without these axes are shared.
        let one = |f: &Arc<FontFamily>| {
            if f.has_axis(&variations) { f.with_variations(&variations) } else { f.clone() }
        };
        let families = self.families.iter().map(one).collect();
        FontCollection::new(families, self.host.clone())
    }

    pub fn has_variation_selector(&self, c: u32, selector: u32) -> bool {
        if !is_variation_selector(selector) {
            return false;
        }
        if self.families.iter().any(|f| f.covers_variant(c, selector)) {
            return true;
        }
        // Without a table of its own, the text form is any font that is not for emoji.
        selector == TEXT_SELECTOR && self.families.iter().any(|f| !f.is_color_emoji() && f.covers(c))
    }

    fn is_primary(&self, f: &FontFamily) -> bool {
        f.custom || (!self.families[0].custom && f.named)
    }

    /// How well a family covers a character: `None` not at all, `Some(None)` perfectly.
    fn coverage(&self, c: u32, selector: u32, locales: &LocaleList, f: &FontFamily) -> Option<Option<u32>> {
        let variant = selector != 0 && f.covers_variant(c, selector);
        if !variant && !f.covers(c) {
            return None;
        }
        if (selector == 0 || variant) && self.is_primary(f) {
            return Some(None);
        }
        if variant {
            return Some(Some(3));
        }
        let colors = match selector {
            EMOJI_SELECTOR => true,
            TEXT_SELECTOR => false,
            _ => match locales.emoji_style() {
                EmojiStyle::Emoji => true,
                EmojiStyle::Text => false,
                _ => return Some(Some(1)),
            },
        };
        Some(Some(if colors == f.is_color_emoji() { 2 } else { 1 }))
    }

    /// The families for a character, best first, and the first one when none has it.
    fn choose(&self, c: u32, selector: u32, locales: &LocaleList, variant: Variant) -> Vec<u16> {
        // Most text needs only the first family.
        if selector == 0 && self.is_primary(&self.families[0]) && self.families[0].covers(c) {
            return vec![0];
        }
        let key = (c, selector, locales.id(), variant);
        if let Some(v) = self.choices.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
            return v.clone();
        }
        let v = self.search(c, selector, locales, variant);
        self.choices.lock().unwrap_or_else(PoisonError::into_inner).insert(key, v.clone());
        v
    }

    fn search(&self, c: u32, selector: u32, locales: &LocaleList, variant: Variant) -> Vec<u16> {
        let mut best = 0;
        let mut found = Vec::new();
        for (i, f) in self.families.iter().enumerate() {
            let cover = match self.coverage(c, selector, locales, f) {
                None => continue,
                Some(None) => return vec![i as u16],
                Some(Some(n)) => n,
            };
            let fits = f.variant == Variant::Default
                || f.variant == variant
                || (variant == Variant::Default && f.variant == Variant::Compact);
            // Coverage counts more than the language, and that more than the variant.
            let score = cover << 29 | (locales.score(&f.locales) << 1 & 0x1fff_ffff) | u32::from(fits);
            if score >= best {
                if score > best {
                    found.clear();
                    best = score;
                }
                found.push(i as u16);
            }
        }
        if !found.is_empty() {
            return found;
        }
        if let Some(first) = first_of_decomposition(c) {
            return self.choose(first, selector, locales, variant);
        }
        match self.host.as_ref().and_then(|h| h.find(c, self.wants_color(c, selector, locales))) {
            Some(i) => vec![HOST + i],
            None => vec![0],
        }
    }

    fn wants_color(&self, c: u32, selector: u32, locales: &LocaleList) -> bool {
        selector == EMOJI_SELECTOR
            || (selector != TEXT_SELECTOR
                && locales.emoji_style() != EmojiStyle::Text
                && super::unicode::is_pictographic(c)
                && c >= 0x1f000)
    }

    /// Divides a text into parts that one font can draw.
    pub fn itemize(&self, text: &[u16], locales: &LocaleList, variant: Variant) -> Vec<FontRun> {
        let mut runs: Vec<FontRun> = Vec::new();
        let mut last: Vec<u16> = Vec::new();
        let mut previous = 0u32;
        let mut at = 0;
        while at < text.len() {
            let (c, len) = char_at(text, at);
            let next = text.get(at + len).map_or(0, |_| char_at(text, at + len).0);
            let mut goes_on = false;
            if needs_no_font(c) {
                goes_on = true;
            } else if !last.is_empty() && (is_sticky(c) || is_combining(c)) {
                goes_on = if self.family(last[0]).is_color_emoji() {
                    last.iter().any(|i| self.family(*i).covers(c))
                } else {
                    self.family(last[0]).covers(c)
                };
            }
            if !goes_on {
                let selector = if is_variation_selector(next) { next } else { 0 };
                let mut found = self.choose(c, selector, locales, variant);
                let mut breaks = true;
                if at > 0 && !last.is_empty() {
                    if self.family(last[0]).is_color_emoji() {
                        let both: Vec<u16> = found.iter().filter(|i| last.contains(i)).copied().collect();
                        if !both.is_empty() {
                            breaks = is_emoji_break(previous, c);
                            if !breaks {
                                found = both.clone();
                                last.clone_from(&both);
                                if let Some(r) = runs.last_mut() {
                                    r.families = both;
                                }
                            }
                        }
                    } else {
                        breaks = found[0] != last[0];
                    }
                }
                if breaks {
                    let mut start = at;
                    // A mark goes with its letter, when the new font has both.
                    let joins = is_combining(c) || (is_emoji_modifier(c) && is_emoji_modifier_base(previous));
                    if at != 0 && joins && found.iter().any(|i| self.family(*i).covers(previous)) {
                        let n = if previous >= 0x10000 { 2 } else { 1 };
                        if let Some(r) = runs.last_mut() {
                            r.end -= n;
                            if r.start >= r.end {
                                runs.pop();
                            }
                        }
                        start -= n;
                    }
                    if last.is_empty() {
                        start = 0;
                    }
                    last.clone_from(&found);
                    runs.push(FontRun { families: found, start, end: 0 });
                }
            }
            previous = c;
            at += len;
            if let Some(r) = runs.last_mut() {
                r.end = at;
            }
        }
        if runs.is_empty() && !text.is_empty() {
            runs.push(FontRun { families: vec![0], start: 0, end: text.len() });
        }
        runs
    }

    /// The font for a run. Among several emoji fonts the one that joins the sequence best is chosen.
    pub fn font_for(&self, text: &[u16], run: &FontRun, style: FontStyle) -> Option<Chosen> {
        let mut best = run.families[0];
        if run.families.len() > 1 && self.family(best).is_color_emoji() {
            let mut lowest = u32::MAX;
            for i in &run.families {
                let family = self.family(*i);
                let Some(face) = family.fonts[0].face() else { continue };
                let score = super::shape::glyph_score(&text[run.start..run.end], face);
                if score < lowest {
                    lowest = score;
                    best = *i;
                }
            }
        }
        let chosen = self.family(best).closest(style);
        chosen.or_else(|| self.families.iter().find_map(|f| f.closest(style)))
    }
}

/// Characters that show nothing or act on others.
fn needs_no_font(c: u32) -> bool {
    matches!(c, 0xad | 0x34f | 0x61c | 0x200c..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069 | 0xfeff)
        || is_variation_selector(c)
}

/// Characters that stay in the font of the text before them.
fn is_sticky(c: u32) -> bool {
    const LIST: [u32; 14] = [
        '!' as u32, ',' as u32, '-' as u32, '.' as u32, ':' as u32, ';' as u32, '?' as u32, 0xa0, 0x2010,
        0x2011, 0x202f, 0x2640, 0x2642, 0x2695,
    ];
    LIST.contains(&c)
}

/// Whether a new emoji starts between two characters.
fn is_emoji_break(before: u32, c: u32) -> bool {
    !(is_emoji_modifier(c)
        || (is_regional_indicator(before) && is_regional_indicator(c))
        || is_keycap(c)
        || is_tag(c)
        || c == ZWJ
        || before == ZWJ)
}

/// A family with a style, as `android.graphics.Typeface` has it.
#[derive(Clone, Debug)]
pub struct Typeface {
    pub fonts: Arc<FontCollection>,
    /// The style that the text gets.
    pub style: FontStyle,
    /// The weight from which bold text is counted.
    pub base_weight: u16,
}

impl Typeface {
    pub fn new(fonts: Arc<FontCollection>, style: FontStyle) -> Typeface {
        Typeface { fonts, base_weight: style.weight, style }
    }

    /// `Typeface.create(family, style)`: bold is 300 more than the base weight.
    pub fn relative(&self, bold: bool, italic: bool) -> Typeface {
        let weight = if bold { (self.base_weight + 300).min(1000) } else { self.base_weight };
        Typeface { style: FontStyle { weight, italic }, ..self.clone() }
    }

    /// `Typeface.create(family, weight, italic)`.
    pub fn absolute(&self, weight: u16, italic: bool) -> Typeface {
        Typeface { style: FontStyle { weight, italic }, ..self.clone() }
    }

    /// The first font in the style of the typeface.
    pub fn primary(&self) -> Option<Chosen> {
        self.fonts.families()[0].closest(self.style)
    }
}

impl Chosen {
    /// The font at a size. `skew` and `bold` of the paint add to what is imitated.
    pub fn scaled(&self, size: f32, scale_x: f32, skew: f32, bold: bool, linear: bool) -> Scaled {
        Scaled {
            face: self.face.clone(),
            size,
            scale_x,
            skew_x: if self.fake_italic { skew - 0.25 } else { skew },
            bold: bold || self.fake_bold,
            linear,
        }
    }
}
