//! Letters with colours of their own: shapes with gradients (`COLR`) and small pictures (`CBDT`, `sbix`).

use std::sync::Arc;

use read_fonts::model::glyph::bitmap::{BitmapGlyph, Origin, Pixels};
use read_fonts::model::glyph::color::{Brush, ColorStop, PaintSink};
use read_fonts::tables::colr::{CompositeMode, Extend};
use read_fonts::types::{BoundingBox, GlyphId, Matrix as FontMatrix};

use super::font::{ColorKind, Face, Scaled};
use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::canvas::{Blender, LayerPaint, Paint, Painter};
use crate::color::{Color, ColorSpace};
use crate::geom::{Matrix, Rect, pt};
use crate::raster::BlendMode;
use crate::shader::gradient::{Gradient, GradientKind};
use crate::shader::{Shader, TileMode};

/// Whole pixels around a coloured letter. `None` when the letter has no colours.
pub(super) fn bounds(s: &Scaled, glyph: u32) -> Option<Rect> {
    let r = box_of(&s.face, glyph)?;
    let (ex, ey) = s.em();
    let upem = s.face.units_per_em() as f32;
    Some(
        Rect::new(r.left * ex / upem, r.top * ey / upem, r.right * ex / upem, r.bottom * ey / upem)
            .round_out()
            .to_rect(),
    )
}

/// The place of a coloured letter in units of the font, with y down.
pub(crate) fn box_of(face: &Face, glyph: u32) -> Option<Rect> {
    let id = GlyphId::new(glyph);
    match face.color_kind() {
        ColorKind::None => None,
        ColorKind::Shapes => {
            let g = face.model.color_glyphs().get(id)?;
            if let Some(b) = g.clip_box() {
                return Some(Rect::new(b.x_min, -b.y_max, b.x_max, -b.y_min));
            }
            let e = g.extents().ok()?;
            Some(
                Rect::new(e.x_bearing, -e.y_bearing, e.x_bearing + e.width, -e.y_bearing - e.height).sorted(),
            )
        }
        ColorKind::Bitmap => {
            let b = face.model.bitmap_strikes().select_bitmap(id, None)?;
            let (r, _) = bitmap_box(&b, face.units_per_em() as f32);
            Some(r)
        }
    }
}

/// Where a picture lies, in units of the font, and units for one of its pixels.
fn bitmap_box(b: &BitmapGlyph<'_>, upem: f32) -> (Rect, f32) {
    let k = upem / b.ppem_y().max(1) as f32;
    let left = b.x_bearing() as f32 + b.inner_x_bearing() as f32 * k;
    let (w, h) = (b.width() as f32 * k, b.height() as f32 * k);
    let edge = b.y_bearing() as f32 + b.inner_y_bearing() as f32 * k;
    let top = if b.origin() == Origin::TopLeft { -edge } else { -edge - h };
    (Rect::new(left, top, left + w, top + h), k)
}

/// Draws a coloured letter on a canvas whose unit is that of the font, with y down. False when the letter has no
/// colours.
pub(crate) fn draw(c: &mut Painter, face: &Arc<Face>, glyph: u32, text: Color) -> bool {
    let id = GlyphId::new(glyph);
    match face.color_kind() {
        ColorKind::None => false,
        ColorKind::Shapes => {
            let Some(g) = face.model.color_glyphs().get(id) else { return false };
            let outer = c.save();
            // The font has y up.
            c.concat(&Matrix::scale(1.0, -1.0));
            let palette = face.model.palettes().get(0);
            let colors = palette
                .map(|p| {
                    let to = |v: u8| v as f32 / 255.0;
                    p.colors()
                        .iter()
                        .map(|c| Color::new(to(c.red), to(c.green), to(c.blue), to(c.alpha)))
                        .collect()
                })
                .unwrap_or_default();
            let mut sink = Sink { c, face, colors, text, layers: Vec::new() };
            // A broken glyph shows what could be read of it.
            let _ = g.paint(&mut sink);
            c.restore_to_count(outer);
            true
        }
        ColorKind::Bitmap => {
            let Some(b) = face.model.bitmap_strikes().select_bitmap(id, None) else { return false };
            let (place, _) = bitmap_box(&b, face.units_per_em() as f32);
            let Some(picture) = picture(&b.pixels(), b.width(), b.height()) else { return false };
            let all = picture.info().bounds().to_rect();
            c.draw_bitmap_rect(&picture, &all, &place, &Paint { color: text, ..Paint::default() });
            true
        }
    }
}

fn picture(p: &Pixels<'_>, width: u32, height: u32) -> Option<Bitmap> {
    match p {
        Pixels::Png(bytes) => crate::picture::decode(bytes),
        Pixels::Bgra(b) => {
            let bytes: Vec<u8> =
                b.data().as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
            Bitmap::from_bytes(ImageInfo::rgba(b.width(), b.height()), &bytes)
        }
        Pixels::Mask(m) => {
            let mut bytes = vec![0; m.decoded_len()];
            if !m.decode_into(&mut bytes) {
                return None;
            }
            let info = ImageInfo {
                format: crate::raster::PixelFormat::Alpha8,
                alpha: AlphaType::Premultiplied,
                ..ImageInfo::rgba(width, height)
            };
            Bitmap::from_bytes(info, &bytes)
        }
    }
}

struct Sink<'a> {
    c: &'a mut Painter,
    face: &'a Face,
    colors: Vec<Color>,
    /// The colour of the text, for parts that have no colour of their own.
    text: Color,
    /// The count of states at the start of each layer.
    layers: Vec<usize>,
}

impl Sink<'_> {
    fn color(&self, index: u16, alpha: f32) -> Color {
        let c = if index == 0xffff {
            self.text
        } else {
            self.colors.get(index as usize).copied().unwrap_or(self.text)
        };
        c.with_alpha(c.a * alpha)
    }

    fn stops(&self, stops: &[ColorStop]) -> (Vec<Color>, Vec<f32>) {
        stops.iter().map(|s| (self.color(s.palette_index, s.alpha), s.offset)).unzip()
    }

    fn paint(&self, brush: &Brush<'_>, m: &Matrix) -> Option<Paint> {
        let (kind, stops, extend, local) = match brush {
            Brush::Solid { palette_index, alpha } => {
                return Some(Paint::fill(self.color(*palette_index, *alpha)));
            }
            Brush::LinearGradient { p0, p1, color_stops, extend } => {
                let kind = GradientKind::Linear { from: pt(p0.x, p0.y), to: pt(p1.x, p1.y) };
                (kind, self.stops(color_stops), extend, Matrix::IDENTITY)
            }
            Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => {
                let mut stops = self.stops(color_stops);
                let (mut c0, mut r0) = (pt(c0.x, c0.y), *r0);
                let c1 = pt(c1.x, c1.y);
                if r0 < 0.0 && *r1 > r0 {
                    // Circles without a size show nothing, so the colours start where the radius is zero.
                    let t = -r0 / (r1 - r0);
                    stops = from_stop(&stops, t);
                    c0 = c0.lerp(c1, t);
                    r0 = 0.0;
                }
                let kind =
                    GradientKind::Focal { start: c0, start_radius: r0, end: c1, end_radius: r1.max(0.0) };
                (kind, stops, extend, Matrix::IDENTITY)
            }
            Brush::SweepGradient { c0, start_angle, end_angle, color_stops, extend } => {
                let mut stops = self.stops(color_stops);
                let place = |t: f32| (start_angle + t * (end_angle - start_angle)) / 360.0;
                stops.1.iter_mut().for_each(|t| *t = place(*t));
                if end_angle < start_angle {
                    stops.0.reverse();
                    stops.1.reverse();
                }
                // The angles run clockwise on a screen with y down.
                (GradientKind::Sweep { center: pt(c0.x, -c0.y) }, stops, extend, Matrix::scale(1.0, -1.0))
            }
        };
        let (colors, places) = stops;
        if let [one] = colors[..] {
            return Some(Paint::fill(one));
        }
        let tile = match extend {
            Extend::Repeat => TileMode::Repeat,
            Extend::Reflect => TileMode::Mirror,
            _ => TileMode::Clamp,
        };
        let g = Gradient::new(kind, &colors, &places, ColorSpace::SRGB, tile)?;
        Some(Paint::with_shader(Shader::Gradient(Arc::new(g), m.concat(&local))))
    }
}

/// The colours from the place `t` on, spread over the whole length again.
fn from_stop((colors, places): &(Vec<Color>, Vec<f32>), t: f32) -> (Vec<Color>, Vec<f32>) {
    let i = places.partition_point(|p| *p < t);
    let first = match (i.checked_sub(1), places.get(i)) {
        (Some(a), Some(p)) => {
            let k = (t - places[a]) / (p - places[a]).max(1e-6);
            colors[a].lerp(colors[i], k)
        }
        (None, _) => colors[0],
        (Some(a), None) => colors[a],
    };
    let k = 1.0 / (1.0 - t).max(1e-6);
    let mut out = (vec![first], vec![0.0]);
    for j in i..colors.len() {
        out.0.push(colors[j]);
        out.1.push((places[j] - t) * k);
    }
    out
}

fn matrix(m: &FontMatrix<f32>) -> Matrix {
    Matrix([m.xx, m.xy, m.dx, m.yx, m.yy, m.dy, 0.0, 0.0, 1.0])
}

impl PaintSink for Sink<'_> {
    fn push_transform(&mut self, m: FontMatrix<f32>) {
        self.c.save();
        self.c.concat(&matrix(&m));
    }

    fn pop_transform(&mut self) {
        self.c.restore();
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        self.c.save();
        let mut p = self.face.outline(glyph.to_u32());
        p = p.transformed(&Matrix::scale(1.0, -1.0));
        self.c.clip_path(&p, false);
    }

    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        self.c.save();
        let r = crate::path::Path::from_rect(Rect::new(b.x_min, b.y_min, b.x_max, b.y_max));
        self.c.clip_path(&r, false);
    }

    fn pop_clip(&mut self) {
        self.c.restore();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        if let Some(p) = self.paint(&brush, &Matrix::IDENTITY) {
            self.c.draw_paint(&p);
        }
    }

    fn fill_glyph(&mut self, glyph: GlyphId, transform: Option<FontMatrix<f32>>, brush: Brush<'_>) {
        let m = transform.map_or(Matrix::IDENTITY, |m| matrix(&m));
        if let Some(p) = self.paint(&brush, &m) {
            let shape = self.face.outline(glyph.to_u32()).transformed(&Matrix::scale(1.0, -1.0));
            self.c.draw_path(&shape, &p);
        }
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        let i = mode as u32;
        // Android has one more mode, between "plus" and "screen".
        let mode = BlendMode::from_index(if i > BlendMode::Plus as u32 { i + 1 } else { i });
        let paint = LayerPaint { blender: Blender::Mode(mode.unwrap_or_default()), ..LayerPaint::default() };
        self.layers.push(self.c.save_layer(None, &paint));
    }

    fn pop_layer(&mut self) {
        if let Some(n) = self.layers.pop() {
            self.c.restore_to_count(n);
        }
    }
}
