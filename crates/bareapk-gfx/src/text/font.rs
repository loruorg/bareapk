//! Font files and what they say about letters at a size.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use read_fonts::TableProvider;
use read_fonts::model::glyph::outline::{DrawMemory, DrawOptions, PathSink};
use read_fonts::model::{Blob, Font as Model};
use read_fonts::types::{GlyphId, Tag};

use super::chars::CharMaps;
use crate::geom::{Rect, pt};
use crate::path::Path;

/// The bytes of a font file.
#[derive(Clone)]
pub struct FontSource {
    bytes: Arc<dyn AsRef<[u8]> + Send + Sync>,
    /// For messages and for `Font.getFile`.
    pub path: Option<Arc<str>>,
}

impl std::fmt::Debug for FontSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontSource({:?}, {} bytes)", self.path, self.bytes().len())
    }
}

impl FontSource {
    pub fn from_bytes(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> FontSource {
        FontSource { bytes: Arc::new(bytes), path: None }
    }

    /// Maps a file into memory, so that only the parts that are used are read.
    pub fn open(path: &std::path::Path) -> std::io::Result<FontSource> {
        // Fonts are files of the platform image or of an app, which nobody changes while they are in use.
        let file = bareapk_mem::MappedFile::open(path)?;
        Ok(FontSource { bytes: Arc::new(file), path: Some(path.to_string_lossy().into()) })
    }

    pub fn bytes(&self) -> &[u8] {
        (*self.bytes).as_ref()
    }

    /// The axes of the font with this number. It reads only one small table.
    pub fn axes(&self, index: u32) -> Vec<Axis> {
        let font = read_fonts::FontRef::from_index(self.bytes(), index);
        let table = font.and_then(|f| f.fvar());
        let axes = table.as_ref().map_or(&[][..], |t| t.axes().unwrap_or_default());
        axes.iter()
            .map(|a| Axis {
                tag: a.axis_tag().to_be_bytes(),
                min: a.min_value().to_f32(),
                default: a.default_value().to_f32(),
                max: a.max_value().to_f32(),
            })
            .collect()
    }

    /// The same bytes for somebody who keeps them.
    pub fn shared(&self) -> Arc<dyn AsRef<[u8]> + Send + Sync> {
        self.bytes.clone()
    }
}

/// The value of an axis of a variable font, for example `wght` 700.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Variation {
    pub tag: [u8; 4],
    pub value: f32,
}

impl Variation {
    /// `'wght' 700, 'slnt' -10`, the form of `Paint.setFontVariationSettings`.
    pub fn parse_list(text: &str) -> Vec<Variation> {
        text.split(',')
            .filter_map(|part| {
                let part = part.trim();
                let quote = part.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
                let (tag, value) = part[1..].split_once(quote)?;
                Some(Variation { tag: tag.as_bytes().try_into().ok()?, value: value.trim().parse().ok()? })
            })
            .collect()
    }
}

/// An axis of a variable font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub tag: [u8; 4],
    pub min: f32,
    pub default: f32,
    pub max: f32,
}

/// Sizes of lines, for one em. Down is positive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    pub top: f32,
    pub ascent: f32,
    pub descent: f32,
    pub bottom: f32,
    pub leading: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub underline_position: f32,
    pub underline_thickness: f32,
    pub strikeout_position: f32,
    pub strikeout_thickness: f32,
}

/// How colours of letters are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorKind {
    None,
    /// Pictures in a few sizes.
    Bitmap,
    /// Shapes with gradients.
    Shapes,
}

/// One font of a file at one place of its axes.
pub struct Face {
    id: u32,
    source: FontSource,
    index: u32,
    variations: Vec<Variation>,
    pub(crate) model: Model,
    upem: u16,
    /// The font wants whole pixels for the size of an em when it is hinted.
    whole_sizes: bool,
    metrics: Metrics,
    color: ColorKind,
    maps: CharMaps,
}

impl std::fmt::Debug for Face {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Face({} {:?} #{} {:?})", self.id, self.source.path, self.index, self.variations)
    }
}

impl Face {
    /// `None` when the bytes hold no font with this index.
    pub fn new(source: &FontSource, index: u32, variations: &[Variation]) -> Option<Arc<Face>> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let blob: Blob = source.bytes.clone().into();
        let mut model = Model::new(blob, index)?;
        let known: Vec<Variation> = variations
            .iter()
            .filter(|v| model.axes().get_by_tag(Tag::new(&v.tag)).is_some())
            .copied()
            .collect();
        if !known.is_empty() {
            let list = known.iter().map(|v| (Tag::new(&v.tag), v.value));
            model = model.instance_builder().variations(list).build();
        }
        let upem = model.units_per_em().max(1);
        let font = read_fonts::FontRef::from_index(source.bytes(), index).ok()?;
        let whole_sizes = font.head().is_ok_and(|h| h.flags().bits() & 8 != 0)
            && font.table_data(Tag::new(b"glyf")).is_some();
        let metrics = metrics(&font, upem as f32);
        let color = if !model.color_glyphs().is_empty() {
            ColorKind::Shapes
        } else if !model.bitmap_strikes().is_empty() {
            ColorKind::Bitmap
        } else {
            ColorKind::None
        };
        Some(Arc::new(Face {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            source: source.clone(),
            index,
            variations: known,
            model,
            upem,
            whole_sizes,
            metrics,
            color,
            maps: CharMaps::check(&font),
        }))
    }

    /// The same font at another place of its axes. Axes that are not named keep their value.
    pub fn with_variations(&self, variations: &[Variation]) -> Option<Arc<Face>> {
        let mut all = self.variations.clone();
        for v in variations {
            match all.iter_mut().find(|o| o.tag == v.tag) {
                Some(o) => *o = *v,
                None => all.push(*v),
            }
        }
        Face::new(&self.source, self.index, &all)
    }

    /// Different for each face of the process.
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn source(&self) -> &FontSource {
        &self.source
    }

    pub fn index(&self) -> u32 {
        self.index
    }

    pub fn variations(&self) -> &[Variation] {
        &self.variations
    }

    pub fn units_per_em(&self) -> u16 {
        self.upem
    }

    pub fn color_kind(&self) -> ColorKind {
        self.color
    }

    pub fn axes(&self) -> Vec<Axis> {
        self.source.axes(self.index)
    }

    /// For one em.
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    /// The glyph for a character. Zero stands for a character that the font does not have.
    pub fn glyph(&self, c: u32) -> u32 {
        self.model.charmap().map_unicode(c).map_or(0, |g| g.to_u32())
    }

    /// A character for each glyph that has one of its own.
    pub fn characters(&self) -> HashMap<u32, char> {
        let font = read_fonts::FontRef::from_index(self.source.bytes(), self.index);
        font.map(|f| super::chars::characters(&f)).unwrap_or_default()
    }

    pub fn has_char(&self, c: u32) -> bool {
        self.maps.letters && self.glyph(c) != 0
    }

    /// True when the font has a form of its own for a character with a variation selector.
    pub fn has_variant(&self, c: u32, selector: u32) -> bool {
        self.maps.variants && self.model.charmap().map_unicode_variant(c, selector).is_some()
    }

    /// True when the font knows variation selectors at all.
    pub fn has_variants(&self) -> bool {
        self.maps.variants && self.model.charmap().has_unicode_variants()
    }

    /// The advance in units of the font.
    pub fn advance(&self, glyph: u32) -> f32 {
        self.model.glyph_metrics().h_advance(GlyphId::new(glyph))
    }

    /// Weight (1 to 1000) and whether it is italic, as the file says.
    pub fn style(&self) -> (u16, bool) {
        let font = read_fonts::FontRef::from_index(self.source.bytes(), self.index).ok();
        let os2 = font.as_ref().and_then(|f| f.os2().ok());
        let mut weight = os2.as_ref().map_or(400, |o| o.us_weight_class());
        // Some old fonts count from 1 to 9.
        if weight < 10 {
            weight *= 100;
        }
        if let Some(w) = self.variations.iter().find(|v| &v.tag == b"wght") {
            weight = w.value as u16;
        }
        let italic = os2.is_some_and(|o| o.fs_selection().bits() & 1 != 0)
            || self.variations.iter().any(|v| &v.tag == b"ital" && v.value >= 0.5);
        (weight.clamp(1, 1000), italic)
    }

    /// A name of the font: 1 is the family, 4 the full name, 6 the PostScript name.
    pub fn name(&self, id: u16) -> Option<String> {
        let font = read_fonts::FontRef::from_index(self.source.bytes(), self.index).ok()?;
        let names = font.name().ok()?;
        let record = names
            .name_record()
            .iter()
            .filter(|r| r.name_id().to_u16() == id)
            .max_by_key(|r| (r.platform_id() == 3 && r.language_id() == 0x409, r.platform_id() == 3))?;
        let text = record.string(names.string_data()).ok()?.to_string();
        (!text.is_empty()).then_some(text)
    }

    /// The outline of a letter in units of the font, with y down. Empty for letters without one.
    pub fn outline(&self, glyph: u32) -> Path {
        let mut pen = Pen(Path::new());
        if let Some(g) = self.model.outline_glyphs().get(GlyphId::new(glyph)) {
            // A broken outline gives the part that could be read.
            let _ = g.draw(&DrawOptions::new(), DrawMemory::Scratch, &mut pen);
        }
        pen.0
    }
}

struct Pen(Path);

impl PathSink for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(pt(x, -y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(pt(x, -y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(pt(cx, -cy), pt(x, -y));
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.cubic_to(pt(ax, -ay), pt(bx, -by), pt(x, -y));
    }

    fn close(&mut self) {
        self.0.close();
    }
}

/// Line metrics from the tables, with the choices of Android.
fn metrics(font: &read_fonts::FontRef<'_>, upem: f32) -> Metrics {
    let (hhea, os2, head, post) = (font.hhea().ok(), font.os2().ok(), font.head().ok(), font.post().ok());
    let k = |v: i16| v as f32 / upem;
    let mut m = Metrics::default();
    const USE_TYPO: u16 = 1 << 7;
    let mut line = None;
    if let Some(o) = &os2
        && o.fs_selection().bits() & USE_TYPO != 0
    {
        line = Some((o.s_typo_ascender(), o.s_typo_descender(), o.s_typo_line_gap()));
    }
    let line = line.or_else(|| {
        let h = hhea.as_ref()?;
        let l = (h.ascender().to_i16(), h.descender().to_i16(), h.line_gap().to_i16());
        if l.0 != 0 || l.1 != 0 {
            return Some(l);
        }
        // Without values in the first table, the second one counts.
        let o = os2.as_ref()?;
        if o.s_typo_ascender() != 0 || o.s_typo_descender() != 0 {
            return Some((o.s_typo_ascender(), o.s_typo_descender(), o.s_typo_line_gap()));
        }
        Some((o.us_win_ascent() as i16, -(o.us_win_descent() as i16), 0))
    });
    if let Some((up, down, gap)) = line {
        m.ascent = -k(up);
        m.descent = -k(down);
        m.leading = k(gap).max(0.0);
    }
    if let Some(h) = &head {
        m.top = -k(h.y_max());
        m.bottom = -k(h.y_min());
    }
    if let Some(p) = &post {
        m.underline_thickness = k(p.underline_thickness().to_i16());
        m.underline_position = -k(p.underline_position().to_i16());
    }
    if let Some(o) = &os2 {
        m.strikeout_position = -k(o.y_strikeout_position());
        m.strikeout_thickness = k(o.y_strikeout_size());
        m.x_height = o.sx_height().map_or(0.0, k);
        m.cap_height = o.s_cap_height().map_or(0.0, k);
    }
    if m.x_height == 0.0 {
        m.x_height = -m.ascent;
    }
    if m.cap_height == 0.0 {
        m.cap_height = -m.ascent;
    }
    m
}

/// A face at a size, with the rules of Android for widths of letters.
#[derive(Clone, Debug)]
pub struct Scaled {
    pub face: Arc<Face>,
    pub size: f32,
    pub scale_x: f32,
    /// Negative values lean to the right.
    pub skew_x: f32,
    pub bold: bool,
    /// Widths grow evenly with the size. Otherwise each one is a whole count of pixels.
    pub linear: bool,
}

impl Scaled {
    /// Pixels for one em, across and down, after rounding.
    pub fn em(&self) -> (f32, f32) {
        self.em_at(self.scale_x, 1.0)
    }

    /// The same for a canvas that is scaled.
    pub(crate) fn em_at(&self, kx: f32, ky: f32) -> (f32, f32) {
        let (x, y) = (self.size * kx, self.size * ky);
        if self.linear {
            return (x, y);
        }
        let k = |v: f32| {
            let steps = (v * 64.0).trunc();
            if self.face.whole_sizes { ((steps + 32.0) / 64.0).floor().max(1.0) } else { steps / 64.0 }
        };
        (k(x), k(y))
    }

    /// The distance to the next letter in pixels.
    pub fn advance(&self, glyph: u32) -> f32 {
        let units = self.face.advance(glyph);
        let upem = self.face.upem as f32;
        if self.linear {
            return units * self.size * self.scale_x / upem;
        }
        // Fixed point numbers with 16 and 6 bits after the point, rounded at each step.
        let em = (self.em().0 * 64.0) as i64;
        let scale = ((em << 16) + upem as i64 / 2) / upem as i64;
        let fine = (units.round() as i64 * scale + 0x8000) >> 16;
        ((fine + 32) >> 6) as f32
    }

    /// The outline in pixels, with y down and the origin on the base line.
    pub fn outline(&self, glyph: u32) -> Path {
        let (ex, ey) = self.em();
        let upem = self.face.upem as f32;
        let mut p = self.face.outline(glyph);
        if self.bold {
            p = emboldened(&p, upem / BOLDER);
        }
        p.transformed(&crate::geom::Matrix([
            ex / upem,
            self.skew_x * ey / upem,
            0.0,
            0.0,
            ey / upem,
            0.0,
            0.0,
            0.0,
            1.0,
        ]))
    }

    /// Whole pixels around the letter.
    pub fn bounds(&self, glyph: u32) -> Rect {
        if self.face.color_kind() != ColorKind::None
            && let Some(r) = super::color::bounds(self, glyph)
        {
            return r;
        }
        let r = self.outline(glyph).bounds();
        if r == Rect::EMPTY { r } else { r.round_out().to_rect() }
    }

    /// Line metrics in pixels.
    pub fn metrics(&self) -> Metrics {
        let m = self.face.metrics;
        let k = |v: f32| v * self.size;
        Metrics {
            top: k(m.top),
            ascent: k(m.ascent),
            descent: k(m.descent),
            bottom: k(m.bottom),
            leading: k(m.leading),
            x_height: k(m.x_height),
            cap_height: k(m.cap_height),
            underline_position: k(m.underline_position),
            underline_thickness: k(m.underline_thickness),
            strikeout_position: k(m.strikeout_position),
            strikeout_thickness: k(m.strikeout_thickness),
        }
    }
}

/// An em divided by this is how much wider lines of an artificial bold are.
pub(crate) const BOLDER: f32 = 34.0;

/// Moves the points of each contour outwards. The shape grows up and to the right, so that it keeps its place on
/// the base line.
pub(crate) fn emboldened(path: &Path, strength: f32) -> Path {
    use crate::path::Verb;
    let half = strength * 0.5;
    // Outer contours of TrueType fonts run clockwise, those of CFF the other way.
    let turn = if path.signed_area() >= 0.0 { 1.0 } else { -1.0 };
    let mut out = path.clone();
    let mut start = 0;
    let mut at = 0;
    let count = path.points().len();
    let mut ends = Vec::new();
    for v in path.verbs() {
        if *v == Verb::Move && at > start {
            ends.push((start, at));
            start = at;
        }
        at += v.points();
    }
    ends.push((start, count));
    for (start, end) in ends {
        let p = &path.points()[start..end];
        let n = p.len();
        if n < 3 {
            continue;
        }
        let direction = |from: usize, step: usize| {
            // Points on the same place have no direction, so the next different one counts.
            let mut k = (from + step) % n;
            while k != from && p[k] == p[from] {
                k = (k + step) % n;
            }
            (p[k] - p[from]).normalized().unwrap_or_default()
        };
        for i in 0..n {
            let after = direction(i, 1);
            let before = -direction(i, n - 1);
            let d = before.dot(after);
            let mut shift = crate::geom::Point::ZERO;
            // A point where the outline turns back stays.
            if d > -0.9375 {
                let side = pt(before.y + after.y, -(before.x + after.x)) * turn;
                shift = side * (half / (1.0 + d));
            }
            out.points[start + i] = p[i] + shift + pt(half, -half);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variation_settings() {
        let v = Variation::parse_list("'wght' 700, \"slnt\" -10,bad, 'toolong' 3");
        assert_eq!(v, [Variation { tag: *b"wght", value: 700.0 }, Variation { tag: *b"slnt", value: -10.0 }]);
    }

    #[test]
    fn bold_grows_up_and_right() {
        for reversed in [false, true] {
            let mut p = Path::from_rect(Rect::new(0.0, -10.0, 10.0, 0.0));
            if reversed {
                p = p.reversed();
            }
            assert_eq!(emboldened(&p, 2.0).bounds(), Rect::new(0.0, -12.0, 12.0, 0.0));
        }
        let mut hole = Path::from_rect(Rect::new(0.0, -10.0, 10.0, 0.0));
        hole.add_path(
            &Path::from_rect(Rect::new(4.0, -6.0, 6.0, -4.0)).reversed(),
            &crate::geom::Matrix::IDENTITY,
            false,
        );
        let b = emboldened(&hole, 1.0);
        assert_eq!(Rect::around(&b.points()[4..]), Rect::new(5.0, -6.0, 6.0, -5.0));
    }

    #[test]
    fn bytes_that_are_no_font() {
        assert!(Face::new(&FontSource::from_bytes(vec![1u8; 100]), 0, &[]).is_none());
        assert!(Face::new(&FontSource::from_bytes(Vec::new()), 0, &[]).is_none());
    }
}
