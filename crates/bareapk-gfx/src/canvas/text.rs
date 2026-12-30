//! Letters on a canvas. Small ones are kept as masks, large ones are drawn as shapes.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use super::{Paint, Painter, Style};
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::Color;
use crate::geom::{Matrix, Point, Rect, pt};
use crate::path::{Path, PathMeasure};
use crate::raster::PixelFormat;
use crate::raster::brush::Brush;
use crate::raster::scene::{Geom, Mask, PlacedMask};
use crate::raster::shape::Shape;
use crate::shader::{Filter, Shader, TileMode};
use crate::text::{ColorKind, Glyph, Layout, Scaled, TextStyle, color_glyph_box, draw_color_glyph};

/// Letters at their places, ready to be drawn again and again.
#[derive(Clone, Debug)]
pub struct GlyphRun {
    pub fonts: Vec<Scaled>,
    pub glyphs: Vec<Glyph>,
    /// Letters may start between pixels.
    pub subpixel: bool,
    pub advance: f32,
}

impl GlyphRun {
    pub fn new(layout: &Layout, style: &TextStyle) -> GlyphRun {
        GlyphRun {
            fonts: layout.fonts.iter().map(|f| style.scaled(f)).collect(),
            glyphs: layout.glyphs.clone(),
            subpixel: style.subpixel,
            advance: layout.advance,
        }
    }

    /// The outlines of all letters, as `Paint.getTextPath` gives them. Coloured letters have none.
    pub fn path(&self, x: f32, y: f32) -> Path {
        let mut out = Path::new();
        for g in &self.glyphs {
            let p = self.fonts[g.font as usize].outline(g.id);
            out.add_path(&p, &Matrix::translate(x + g.x, y + g.y), false);
        }
        out
    }

    /// Pixels that the letters may touch, on the safe side.
    pub(super) fn bounds(&self) -> Rect {
        let mut all: Option<Rect> = None;
        for g in &self.glyphs {
            let f = &self.fonts[g.font as usize];
            let m = f.face.metrics();
            let k = f.size;
            // Most letters stay within the lines of the font. Two ems are enough for all others.
            let (up, down) = ((-m.top).max(1.0) * k * 1.3, m.bottom.max(0.3) * k * 1.3);
            let side = k * f.scale_x.abs().max(1.0) * 2.0;
            let r = Rect::new(g.x - side * 0.5, g.y - up, g.x + side, g.y + down);
            all = Some(all.map_or(r, |a| a.join(&r)));
        }
        all.unwrap_or_default()
    }
}

/// What a mask depends on. The matrix leads from units of the font to pixels.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    face: u32,
    glyph: u32,
    matrix: [u32; 4],
    /// Quarters of a pixel, across and down.
    phase: (u8, u8),
    bold: bool,
    /// The brightness of the text for masks, all of its colour for coloured letters.
    color: u32,
}

#[derive(Clone)]
enum Drawn {
    /// Nothing to see, as for a space.
    Empty,
    Mask {
        mask: Arc<Mask>,
        x: i32,
        y: i32,
    },
    Picture {
        bitmap: Bitmap,
        x: i32,
        y: i32,
    },
}

impl Drawn {
    fn bytes(&self) -> usize {
        match self {
            Drawn::Empty => 64,
            Drawn::Mask { mask, .. } => 64 + mask.data.len(),
            Drawn::Picture { bitmap, .. } => 64 + bitmap.byte_count(),
        }
    }
}

/// Two generations, so that letters that nobody draws any more are dropped.
#[derive(Default)]
struct Cache {
    young: HashMap<Key, Drawn>,
    old: HashMap<Key, Drawn>,
    bytes: usize,
}

/// Memory of one generation.
const GENERATION: usize = 6 << 20;

/// Letters larger than this many pixels are drawn as shapes.
const LARGEST: f32 = 256.0;

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

impl Cache {
    fn get(&mut self, k: &Key) -> Option<Drawn> {
        if let Some(d) = self.young.get(k) {
            return Some(d.clone());
        }
        let d = self.old.remove(k)?;
        self.put(*k, d.clone());
        Some(d)
    }

    fn put(&mut self, k: Key, d: Drawn) {
        let bytes = d.bytes();
        if self.bytes + bytes > GENERATION {
            self.old = std::mem::take(&mut self.young);
            self.bytes = 0;
        }
        self.bytes += bytes;
        self.young.insert(k, d);
    }
}

/// Forgets all masks of letters.
pub fn clear_glyph_cache() {
    *CACHE.lock().unwrap_or_else(PoisonError::into_inner) = Cache::default();
}

/// Masks are made darker or lighter for the brightness of the text, so that thin lines look the same on a screen
/// whose light does not grow evenly. The table is that of Android.
fn contrast(level: u32) -> &'static [u8; 256] {
    static TABLES: LazyLock<Vec<[u8; 256]>> = LazyLock::new(|| {
        const GAMMA: f32 = 1.4;
        (0..8u32)
            .map(|level| {
                let source = ((level << 5 | level << 2 | level >> 1) as f32) / 255.0;
                let target = 1.0 - source;
                let (ls, lt) = (source.powf(GAMMA), target.powf(GAMMA));
                std::array::from_fn(|i| {
                    let a = i as f32 / 255.0;
                    if (target - source).abs() < 1.0 / 256.0 {
                        return i as u8;
                    }
                    let out = (ls * a + lt * (1.0 - a)).powf(1.0 / GAMMA);
                    ((out - target) / (source - target) * 255.0 + 0.5) as u8
                })
            })
            .collect()
    });
    &TABLES[(level & 7) as usize]
}

/// Which of the tables fits to a colour.
fn brightness(p: &Paint) -> u32 {
    let mut c = p.color;
    if p.shader.is_some() {
        // A colour that changes is taken as a middle gray.
        c = Color::new(0.5, 0.5, 0.5, 1.0);
    }
    if let Some(f) = &p.color_filter {
        c = f.color(c.with_alpha(1.0));
    }
    let v = c.with_alpha(1.0).to_argb();
    let (r, g, b) = (v >> 16 & 255, v >> 8 & 255, v & 255);
    let l = (r * 54 + g * 183 + b * 19) >> 8;
    // Without this, bright green would be handled like white.
    (l - (255 - l) * l / 255) >> 5
}

impl Painter {
    /// Draws letters with the start of the base line at a point.
    pub fn draw_glyphs(&mut self, run: &GlyphRun, x: f32, y: f32, p: &Paint) {
        if run.glyphs.is_empty() || self.clip_is_empty() {
            return;
        }
        if let Some(s) = &p.shadow {
            let mut below = p.clone();
            below.shadow = None;
            below.color = s.color;
            if s.sigma > 0.0 {
                let style = crate::filter::BlurStyle::Normal;
                below.mask_filter = Some(crate::filter::MaskFilter::Blur { sigma: s.sigma, style });
            }
            self.draw_glyphs(run, x + s.dx, y + s.dy, &below);
        }
        if p.draws_nothing() {
            return;
        }
        let plain = p.style == Style::Fill && p.path_effect.is_none() && p.mask_filter.is_none();
        if !plain {
            self.draw_path(&run.path(x, y), p);
            self.each_glyph(run, x, y, p, true);
            return;
        }
        if self.quick_reject(&run.bounds().offset(x, y)) {
            return;
        }
        self.each_glyph(run, x, y, p, false);
    }

    fn each_glyph(&mut self, run: &GlyphRun, x: f32, y: f32, p: &Paint, only_colors: bool) {
        let m = *self.matrix();
        let level = brightness(p);
        let mut masks: Vec<PlacedMask> = Vec::with_capacity(run.glyphs.len());
        let mut bounds = crate::geom::IRect::EMPTY;
        let mut shapes: Option<Path> = None;
        // The matrix of the letters is the same for all of one font.
        let strikes: Vec<Strike> = run.fonts.iter().map(|f| Strike::new(f, &m, run.subpixel)).collect();
        let visible = self.device_clip();
        for g in &run.glyphs {
            let (f, s) = (&run.fonts[g.font as usize], &strikes[g.font as usize]);
            let colored = f.face.color_kind() != ColorKind::None;
            if only_colors && !colored {
                continue;
            }
            let at = m.map_point(pt(x + g.x, y + g.y));
            if !s.small {
                if colored && self.draw_large_color(f, g, x, y, p) {
                    continue;
                }
                shapes.get_or_insert_with(Path::new).add_path(
                    &f.outline(g.id),
                    &Matrix::translate(x + g.x, y + g.y),
                    false,
                );
                continue;
            }
            let (px, py, phase) = s.place(at);
            // Far outside, so that not even its mask is needed.
            let reach = s.reach as i32;
            if px + reach < visible.left
                || px - reach > visible.right
                || py + reach < visible.top
                || py - reach > visible.bottom
            {
                continue;
            }
            match glyph(f, g.id, s, phase, level, p.color, colored) {
                Drawn::Empty => {}
                Drawn::Mask { mask, x, y } => {
                    let placed = PlacedMask { x: px + x, y: py + y, mask };
                    let r = crate::geom::IRect::new(
                        placed.x,
                        placed.y,
                        placed.x + placed.mask.width,
                        placed.y + placed.mask.height,
                    );
                    if r.intersects(&visible) {
                        bounds = bounds.union(&r);
                        masks.push(placed);
                    }
                }
                Drawn::Picture { bitmap, x, y } => {
                    let r = bitmap.info().bounds().offset(px + x, py + y);
                    let shader = Shader::Image {
                        bitmap,
                        tile: (TileMode::Clamp, TileMode::Clamp),
                        filter: Filter::Nearest,
                        local: Matrix::translate(r.left as f32, r.top as f32),
                    };
                    let Some(s) = shader.prepare(&Matrix::IDENTITY, &self.scene.space, p.color) else {
                        continue;
                    };
                    let mix = self.mix(&p.blender);
                    let b = Brush::new(
                        s,
                        false,
                        p.color.a * self.fade,
                        p.color_filter.clone(),
                        mix,
                        self.scene.space,
                    );
                    self.step(r, Geom::All, b);
                }
            }
        }
        if !masks.is_empty()
            && let Some(b) = self.brush(p)
        {
            self.step(bounds, Geom::Masks(masks), b);
        }
        if let Some(path) = shapes
            && !only_colors
        {
            self.draw_path(&path, &Paint { shadow: None, ..p.clone() });
        }
    }

    fn draw_large_color(&mut self, f: &Scaled, g: &Glyph, x: f32, y: f32, p: &Paint) -> bool {
        if color_glyph_box(&f.face, g.id).is_none() {
            return false;
        }
        let upem = f.face.units_per_em() as f32;
        let (ex, ey) = f.em();
        // The parts of a letter lie on each other.
        let fade = std::mem::replace(&mut self.fade, 1.0);
        let mut paint = super::LayerPaint::from_paint(p);
        paint.alpha *= fade;
        let outer = self.save();
        self.translate(x + g.x, y + g.y);
        self.concat(&Matrix([ex / upem, f.skew_x * ey / upem, 0.0, 0.0, ey / upem, 0.0, 0.0, 0.0, 1.0]));
        self.save_layer(None, &paint);
        let drawn = draw_color_glyph(self, &f.face, g.id, p.color.with_alpha(1.0));
        self.restore_to_count(outer);
        self.fade = fade;
        drawn
    }

    /// `drawTextOnPath`: each letter is bent along the path. `along` and `above` move the text.
    pub fn draw_glyphs_on_path(&mut self, run: &GlyphRun, path: &Path, along: f32, above: f32, p: &Paint) {
        let measure = PathMeasure::new(path, false);
        let length = measure.length();
        let mut out = Path::new();
        for g in &run.glyphs {
            let f = &run.fonts[g.font as usize];
            let outline = f.outline(g.id);
            let advance = f.advance(g.id);
            // Letters whose middle is not on the path are left out.
            let middle = along + g.x + advance * 0.5;
            if middle < 0.0 || middle > length {
                continue;
            }
            let mut moved = outline;
            moved.offset(0.0, g.y + above);
            crate::path::bend_along(&moved, &measure, along + g.x, &mut out);
        }
        self.draw_path(&out, p);
    }
}

/// A font at the size and the angle of the canvas.
struct Strike {
    /// From units of the font to pixels.
    matrix: [f32; 4],
    small: bool,
    subpixel: bool,
    /// Letters on a level line stay on whole rows of pixels.
    level: bool,
    /// How far a letter can reach from its place.
    reach: f32,
}

impl Strike {
    fn new(f: &Scaled, m: &Matrix, subpixel: bool) -> Strike {
        let upem = f.face.units_per_em() as f32;
        let [a, b, c, d] = [m.0[0], m.0[1], m.0[3], m.0[4]];
        let level = b == 0.0 && c == 0.0;
        let (ex, ey) = if level {
            let (x, y) = f.em_at(f.scale_x * a.abs(), d.abs());
            (x * a.signum(), y * d.signum())
        } else {
            (f.size * f.scale_x, f.size)
        };
        let k = 1.0 / upem;
        let matrix = if level {
            // The lean follows the size in the height.
            [ex * k, f.skew_x * ey.abs() * a.signum() * k * (a / d).abs(), 0.0, ey * k]
        } else {
            let (sx, kx, sy) = (ex * k, f.skew_x * ey * k, ey * k);
            [a * sx, a * kx + b * sy, c * sx, c * kx + d * sy]
        };
        let size = f.size * f.scale_x.abs().max(1.0) * m.max_scale(Point::ZERO);
        Strike {
            matrix,
            small: !m.has_perspective() && size <= LARGEST && size.is_finite(),
            subpixel,
            level,
            reach: size * 3.0 + 2.0,
        }
    }

    /// The pixel of a letter and the quarters of a pixel that are left.
    fn place(&self, at: Point) -> (i32, i32, (u8, u8)) {
        if !self.subpixel {
            return ((at.x + 0.5).floor() as i32, (at.y + 0.5).floor() as i32, (0, 0));
        }
        let quarter = |v: f32| {
            let v = v + 0.125;
            let whole = v.floor();
            (whole as i32, ((v - whole) * 4.0) as u8 & 3)
        };
        let (x, fx) = quarter(at.x);
        if self.level {
            return (x, (at.y + 0.5).floor() as i32, (fx, 0));
        }
        let (y, fy) = quarter(at.y);
        (x, y, (fx, fy))
    }
}

/// The mask or the picture of a letter, from the cache or new.
fn glyph(f: &Scaled, id: u32, s: &Strike, phase: (u8, u8), level: u32, color: Color, colored: bool) -> Drawn {
    let color = color.with_alpha(1.0);
    let key = Key {
        face: f.face.id(),
        glyph: id,
        matrix: s.matrix.map(f32::to_bits),
        phase,
        bold: f.bold,
        color: if colored { color.to_argb() } else { level },
    };
    if let Some(d) = CACHE.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return d;
    }
    let [a, b, c, d] = s.matrix;
    let m = Matrix([a, b, phase.0 as f32 * 0.25, c, d, phase.1 as f32 * 0.25, 0.0, 0.0, 1.0]);
    let drawn = if colored { picture(f, id, &m, color) } else { None };
    let drawn = drawn.unwrap_or_else(|| mask(f, id, &m, level));
    CACHE.lock().unwrap_or_else(PoisonError::into_inner).put(key, drawn.clone());
    drawn
}

fn mask(f: &Scaled, id: u32, m: &Matrix, level: u32) -> Drawn {
    let mut outline = f.face.outline(id);
    if outline.is_empty() {
        return Drawn::Empty;
    }
    if f.bold {
        outline = crate::text::embolden(&outline, f.face.units_per_em());
    }
    let r = m.map_rect(&outline.bounds()).round_out();
    if r.is_empty() || r.width() > 4096 || r.height() > 4096 {
        return Drawn::Empty;
    }
    let shape = Shape::new(&outline, m, r, true);
    if shape.is_empty() {
        return Drawn::Empty;
    }
    let mut mask = super::shapes::cover(&shape);
    let table = contrast(level);
    mask.data.iter_mut().for_each(|c| *c = table[*c as usize]);
    Drawn::Mask { mask: Arc::new(mask), x: shape.bounds.left, y: shape.bounds.top }
}

fn picture(f: &Scaled, id: u32, m: &Matrix, color: Color) -> Option<Drawn> {
    let r = m.map_rect(&color_glyph_box(&f.face, id)?).round_out().outset(1, 1);
    if r.is_empty() || r.width() > 2048 || r.height() > 2048 {
        return None;
    }
    let info =
        ImageInfo { format: PixelFormat::Rgba8888, ..ImageInfo::rgba(r.width() as u32, r.height() as u32) };
    let bitmap = Bitmap::new(info)?;
    let mut c = Painter::new(&info, info.bounds());
    c.concat(&m.post_translate(-r.left as f32, -r.top as f32));
    if !draw_color_glyph(&mut c, &f.face, id, color) {
        return None;
    }
    c.draw_on(&bitmap, info.bounds());
    Some(Drawn::Picture { bitmap, x: r.left, y: r.top })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_keeps_both_ends() {
        for level in 0..8 {
            let t = contrast(level);
            assert_eq!((t[0], t[255]), (0, 255));
            assert!(t.windows(2).all(|w| w[0] <= w[1]));
        }
        // Dark text gets thinner, bright text gets bolder.
        assert!(contrast(0)[128] < 110 && contrast(7)[128] > 140);
    }

    #[test]
    fn brightness_of_colours() {
        let of = |c| brightness(&Paint::fill(c));
        assert_eq!((of(Color::BLACK), of(Color::WHITE)), (0, 7));
        assert!(of(Color::new(0.0, 1.0, 0.0, 1.0)) < 6);
    }
}
