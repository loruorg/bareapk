//! Drawing calls as pages of a PDF file. Shapes, gradients, pictures and text stay what they are. What PDF cannot say, such
//! as blur and programs of the app, becomes a picture.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::canvas::{
    Blender, DisplayList, GlyphRun, LayerPaint, Op, Paint, Painter, PointMode, Style, Surface,
};
use bareapk_gfx::color::{Color, ColorSpace, Xform};
use bareapk_gfx::geom::{IRect, Matrix, Point, Rect, ScaleToFit, pt};
use bareapk_gfx::path::{Direction, Path, PathOp};
use bareapk_gfx::raster::{BlendMode, PixelFormat};
use bareapk_gfx::shader::gradient::{Gradient, GradientKind};
use bareapk_gfx::shader::{Shader, TileMode};
use bareapk_gfx::text::{ColorKind, Face, Scaled};
use krilla::blend::BlendMode as PdfBlend;
use krilla::color::rgb;
use krilla::image::Image;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint as pdf;
use krilla::text::{Font, GlyphId, KrillaGlyph, Tag};

use crate::shapes::{transform, written};
use crate::{PdfError, guarded};

/// A page of a new file. Sizes are in points.
#[derive(Clone, Debug)]
pub struct Page {
    pub width: i32,
    pub height: i32,
    /// Where the canvas of the app lies on the page. Nothing outside of it is drawn.
    pub content: Rect,
    pub list: Arc<DisplayList>,
}

/// Writes a file with these pages.
pub fn write(pages: &[Page]) -> Result<Vec<u8>, PdfError> {
    guarded(PdfError::CannotWrite, || {
        let mut document = krilla::Document::new();
        let mut fonts = Fonts::default();
        for page in pages {
            let (width, height) = (page.width as f32, page.height as f32);
            let settings = PageSettings::from_wh(width, height).ok_or(PdfError::CannotWrite)?;
            let mut made = document.start_page_with(settings);
            let mut surface = made.surface();
            let mut sheet = Sheet {
                surface: &mut surface,
                fonts: &mut fonts,
                page: Rect::new(0.0, 0.0, width, height),
                shown: Vec::new(),
                states: vec![State { matrix: Matrix::IDENTITY, entries: Vec::new() }],
            };
            sheet.clip_to(rect_path(&page.content));
            let start = Matrix::translate(page.content.left, page.content.top);
            sheet.top().matrix = start;
            sheet.play(page.list.ops());
            sheet.show(&[]);
            surface.finish();
            made.finish();
        }
        document.finish().map_err(|_| PdfError::CannotWrite)
    })
}

fn rect_path(r: &Rect) -> Path {
    let mut path = Path::new();
    path.add_rect(*r, Direction::Clockwise);
    path
}

/// Something that lies around drawing calls in the file.
enum Entry {
    /// In the space of the page.
    Clip(Path),
    Opacity(f32),
    Blend(PdfBlend),
    Layer,
}

#[derive(Clone)]
struct State {
    matrix: Matrix,
    entries: Vec<Arc<Entry>>,
}

/// The fonts of a file, each one with the characters of its glyphs, so that readers can search and copy text.
#[derive(Default)]
struct Fonts(HashMap<u32, Option<Embedded>>);

/// A font and the characters of its glyphs.
type Embedded = (Font, HashMap<u32, char>);

impl Fonts {
    fn get(&mut self, face: &Face) -> Option<&Embedded> {
        self.0
            .entry(face.id())
            .or_insert_with(|| {
                let axes: Vec<_> = face.variations().iter().map(|v| (Tag::new(&v.tag), v.value)).collect();
                let font = Font::new_variable(face.source().shared().into(), face.index(), &axes)?;
                Some((font, face.characters()))
            })
            .as_ref()
    }
}

struct Sheet<'a, 's> {
    surface: &'a mut krilla::surface::Surface<'s>,
    fonts: &'a mut Fonts,
    page: Rect,
    /// What is open in the file now.
    shown: Vec<Arc<Entry>>,
    states: Vec<State>,
}

fn normal(v: f32) -> NormalizedF32 {
    NormalizedF32::new(v.clamp(0.0, 1.0)).unwrap_or(NormalizedF32::ONE)
}

fn pdf_color(c: Color) -> rgb::Color {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    rgb::Color::new(byte(c.r), byte(c.g), byte(c.b))
}

/// The modes that PDF has too.
fn pdf_blend(mode: BlendMode) -> Option<PdfBlend> {
    Some(match mode {
        BlendMode::SrcOver => PdfBlend::Normal,
        BlendMode::Multiply | BlendMode::Modulate => PdfBlend::Multiply,
        BlendMode::Screen => PdfBlend::Screen,
        BlendMode::Overlay => PdfBlend::Overlay,
        BlendMode::Darken => PdfBlend::Darken,
        BlendMode::Lighten => PdfBlend::Lighten,
        BlendMode::ColorDodge => PdfBlend::ColorDodge,
        BlendMode::ColorBurn => PdfBlend::ColorBurn,
        BlendMode::HardLight => PdfBlend::HardLight,
        BlendMode::SoftLight => PdfBlend::SoftLight,
        BlendMode::Difference => PdfBlend::Difference,
        BlendMode::Exclusion => PdfBlend::Exclusion,
        BlendMode::Hue => PdfBlend::Hue,
        BlendMode::Saturation => PdfBlend::Saturation,
        BlendMode::Color => PdfBlend::Color,
        BlendMode::Luminosity => PdfBlend::Luminosity,
        // New colours in place of old ones look the same on empty paper.
        BlendMode::Src | BlendMode::SrcAtop => PdfBlend::Normal,
        _ => return None,
    })
}

fn blend_of(blender: &Blender) -> Option<PdfBlend> {
    match blender {
        Blender::Mode(mode) => pdf_blend(*mode),
        Blender::Program(_) => None,
    }
}

fn stops(g: &Gradient) -> Vec<pdf::Stop> {
    let to_srgb = Xform::new(g.space(), &ColorSpace::SRGB);
    let one = |(c, at): (&Color, &f32)| pdf::Stop {
        offset: normal(*at),
        color: pdf_color(to_srgb.color(*c)).into(),
        opacity: normal(c.a),
    };
    g.colors().iter().zip(g.stops()).map(one).collect()
}

fn gradient(g: &Gradient, local: &Matrix) -> Option<pdf::Paint> {
    let spread_method = match g.tile() {
        TileMode::Clamp => pdf::SpreadMethod::Pad,
        TileMode::Mirror => pdf::SpreadMethod::Reflect,
        TileMode::Repeat => pdf::SpreadMethod::Repeat,
        TileMode::Decal => return None,
    };
    let (transform, stops, anti_alias) = (transform(local), stops(g), false);
    let radial = |from: Point, fr: f32, to: Point, cr: f32| {
        let (fx, fy, cx, cy) = (from.x, from.y, to.x, to.y);
        pdf::RadialGradient {
            fx,
            fy,
            fr,
            cx,
            cy,
            cr,
            transform,
            spread_method,
            stops: stops.clone(),
            anti_alias,
        }
    };
    Some(match *g.kind() {
        GradientKind::Linear { from, to } => {
            let (x1, y1, x2, y2) = (from.x, from.y, to.x, to.y);
            pdf::LinearGradient { x1, y1, x2, y2, transform, spread_method, stops, anti_alias }.into()
        }
        GradientKind::Radial { center, radius } => radial(center, 0.0, center, radius).into(),
        GradientKind::Focal { start, start_radius, end, end_radius } => {
            radial(start, start_radius, end, end_radius).into()
        }
        GradientKind::Sweep { .. } => return None,
    })
}

/// What a shape is filled with, and its opacity. `None` when PDF has nothing like it.
fn pdf_paint(p: &Paint) -> Option<(pdf::Paint, f32)> {
    let to_srgb = |c: &Color, space: &ColorSpace| pdf_color(Xform::new(space, &ColorSpace::SRGB).color(*c));
    match (p.shader.as_deref(), &p.color_filter) {
        (None, filter) => {
            let c = filter.as_ref().map_or(p.color, |f| f.color(p.color));
            Some((pdf_color(c).into(), c.a))
        }
        (Some(_), Some(_)) => None,
        (Some(Shader::Color(c, space)), None) => Some((to_srgb(c, space).into(), c.a * p.color.a)),
        (Some(Shader::Gradient(g, local)), None) => Some((gradient(g, local)?, p.color.a)),
        (Some(_), None) => None,
    }
}

/// True when only shape and paint matter.
fn is_plain(p: &Paint) -> bool {
    p.mask_filter.is_none() && p.shadow.is_none() && blend_of(&p.blender).is_some() && pdf_paint(p).is_some()
}

fn is_plain_layer(p: &LayerPaint) -> bool {
    p.color_filter.is_none() && p.image_filter.is_none() && blend_of(&p.blender).is_some()
}

/// The shape and the paint of calls that have both.
fn shape_of(op: &Op) -> Option<(Path, Arc<Paint>)> {
    let mut path = Path::new();
    let paint = match op {
        Op::Rect(r, p) => {
            path.add_rect(*r, Direction::Clockwise);
            p
        }
        Op::RRect(r, p) => {
            path.add_rrect(r, Direction::Clockwise);
            p
        }
        Op::DoubleRRect(both, p) => {
            path.add_rrect(&both.0, Direction::Clockwise);
            path.add_rrect(&both.1, Direction::CounterClockwise);
            p
        }
        Op::Oval(r, p) => {
            path.add_oval(*r, Direction::Clockwise);
            p
        }
        Op::Circle(c, radius, p) => {
            path.add_circle(*c, *radius, Direction::Clockwise);
            p
        }
        Op::Arc { oval, start, sweep, center, paint } => {
            if *center {
                path.move_to(oval.center());
            }
            path.arc_to(*oval, *start, *sweep, !*center);
            if *center {
                path.close();
            }
            paint
        }
        Op::Path(own, p) => {
            path = (**own).clone();
            p
        }
        Op::Points(mode, points, p) => {
            let mut lines = |pair: &[Point]| {
                path.move_to(pair[0]).line_to(pair[pair.len() - 1]);
            };
            match mode {
                PointMode::Points => points.chunks(1).for_each(&mut lines),
                PointMode::Lines => points.as_chunks::<2>().0.iter().for_each(|pair| lines(pair)),
            }
            let line = Paint { style: Style::Stroke, ..(**p).clone() };
            return Some((path, Arc::new(line)));
        }
        _ => return None,
    };
    Some((path, paint.clone()))
}

impl Sheet<'_, '_> {
    fn top(&mut self) -> &mut State {
        self.states.last_mut().expect("the first state stays")
    }

    fn clip_to(&mut self, path: Path) {
        self.top().entries.push(Arc::new(Entry::Clip(path)));
    }

    /// Closes and opens entries until the file has these.
    fn show(&mut self, wanted: &[Arc<Entry>]) {
        let same = self.shown.iter().zip(wanted).take_while(|(a, b)| Arc::ptr_eq(a, b)).count();
        while self.shown.len() > same {
            self.shown.pop();
            self.surface.pop();
        }
        for entry in &wanted[same..] {
            match &**entry {
                Entry::Clip(path) => {
                    let rule = rule(path);
                    // An empty shape hides everything, for which the file needs one with no area.
                    let path =
                        written(path).or_else(|| written(&rect_path(&Rect::new(-2.0, -2.0, -1.0, -1.0))));
                    let Some(path) = path else { return };
                    self.surface.push_clip_path(&path, &rule);
                }
                Entry::Opacity(alpha) => self.surface.push_opacity(normal(*alpha)),
                Entry::Blend(mode) => self.surface.push_blend_mode(*mode),
                Entry::Layer => self.surface.push_isolated(),
            }
            self.shown.push(entry.clone());
        }
    }

    fn show_top(&mut self) {
        let entries = self.top().entries.clone();
        self.show(&entries);
    }

    fn play(&mut self, ops: &[Op]) {
        let base = self.top().clone();
        let floor = self.states.len();
        self.states.push(base.clone());
        let mut at = 0;
        while let Some(op) = ops.get(at) {
            at += 1;
            match op {
                Op::Save | Op::SaveBehind(_) => {
                    let state = self.top().clone();
                    self.states.push(state);
                }
                Op::Restore => {
                    if self.states.len() > floor + 1 {
                        self.states.pop();
                    }
                }
                Op::RestoreToCount(n) | Op::RestoreBehind(n, _) => self.states.truncate(floor + (*n).max(1)),
                Op::SaveLayer(bounds, paint) if is_plain_layer(paint) => self.layer(bounds.as_ref(), paint),
                Op::SaveLayer(..) => {
                    let end = at - 1 + layer_length(&ops[at - 1..], self.states.len() - floor);
                    self.picture_of(&ops[at - 1..end]);
                    // The call that ends the layer can end more states, so it runs too.
                    at = end;
                    if let Some(Op::Restore) = ops.get(at) {
                        at += 1;
                    }
                }
                Op::Concat(m) => {
                    let top = self.top();
                    top.matrix = top.matrix.concat(m);
                }
                Op::SetMatrix(m) => self.top().matrix = base.matrix.concat(m),
                Op::ClipRect(r, away) => self.clip(rect_path(r), *away),
                Op::ClipPath(p, away) => self.clip((**p).clone(), *away),
                Op::ResetClip => self.top().entries = base.entries.clone(),
                Op::Fill(paint) => self.fill_all(op, paint),
                Op::Color(color, mode) => {
                    self.fill_all(op, &Paint::fill(*color).with_blend(*mode));
                }
                Op::Text(run, at, paint) => self.text(op, run, *at, paint),
                Op::Bitmap { bitmap, src, dst, paint } => {
                    self.bitmap(
                        op,
                        bitmap,
                        Matrix::rect_to_rect(src, dst, ScaleToFit::Fill),
                        Some(dst),
                        paint,
                    );
                }
                Op::BitmapMatrix(bitmap, m, paint) => self.bitmap(op, bitmap, Some(*m), None, paint),
                Op::Picture(list) => self.play(list.ops()),
                op => match shape_of(op) {
                    Some((path, paint)) => self.shape(op, &path, &paint),
                    None => self.picture_of(std::slice::from_ref(op)),
                },
            }
        }
        self.states.truncate(floor);
    }

    fn layer(&mut self, bounds: Option<&Rect>, paint: &LayerPaint) {
        let state = self.top().clone();
        self.states.push(state);
        if let Some(bounds) = bounds {
            self.clip(rect_path(bounds), false);
        }
        let entries = &mut self.top().entries;
        match blend_of(&paint.blender) {
            Some(PdfBlend::Normal) | None => {}
            Some(mode) => entries.push(Arc::new(Entry::Blend(mode))),
        }
        entries.push(Arc::new(if paint.alpha < 1.0 { Entry::Opacity(paint.alpha) } else { Entry::Layer }));
    }

    fn clip(&mut self, path: Path, away: bool) {
        let mut path = path.transformed(&self.top().matrix);
        if away || path.fill.is_inverse() {
            if path.fill.is_inverse() {
                path.fill = path.fill.inverted();
            }
            path = Path::op(&rect_path(&self.page), &path, PathOp::Difference).unwrap_or_default();
        }
        self.clip_to(path);
    }

    /// Fills the page as far as the clip lets it.
    fn fill_all(&mut self, op: &Op, paint: &Paint) {
        let Some(back) = self.top().matrix.invert() else { return };
        let plain = Paint { style: Style::Fill, path_effect: None, ..paint.clone() };
        self.shape(op, &rect_path(&self.page).transformed(&back), &plain);
    }

    fn shape(&mut self, op: &Op, path: &Path, paint: &Paint) {
        if paint.draws_nothing() {
            return;
        }
        let m = self.top().matrix;
        let (true, true, Some((fill, alpha))) = (is_plain(paint), !m.has_perspective(), pdf_paint(paint))
        else {
            return self.picture_of(std::slice::from_ref(op));
        };
        if m.invert().is_none() {
            return;
        }
        let (path, is_filled) = Painter::fill_path(path, paint);
        let Some(shape) = written(&path) else { return };
        self.show_top();
        let mixes = self.mix(paint);
        self.surface.push_transform(&transform(&m));
        if is_filled {
            let rule = rule(&path);
            self.surface.set_stroke(None);
            self.surface.set_fill(Some(pdf::Fill { paint: fill, opacity: normal(alpha), rule }));
        } else {
            // The thinnest line of a screen with 72 points for each inch.
            let width = 1.0 / m.map_radius(1.0).max(1e-6);
            let line = pdf::Stroke { paint: fill, opacity: normal(alpha), width, ..pdf::Stroke::default() };
            self.surface.set_fill(None);
            self.surface.set_stroke(Some(line));
        }
        self.surface.draw_path(&shape);
        self.surface.pop();
        if mixes {
            self.surface.pop();
        }
    }

    /// Opens a way of mixing if the paint needs one.
    fn mix(&mut self, paint: &Paint) -> bool {
        match blend_of(&paint.blender) {
            Some(PdfBlend::Normal) | None => false,
            Some(mode) => {
                self.surface.push_blend_mode(mode);
                true
            }
        }
    }

    fn bitmap(&mut self, op: &Op, bitmap: &Bitmap, m: Option<Matrix>, part: Option<&Rect>, paint: &Paint) {
        let (Some(m), false) = (m, paint.draws_nothing()) else { return };
        let all = self.top().matrix.concat(&m);
        let is_plain = paint.color_filter.is_none()
            && paint.mask_filter.is_none()
            && blend_of(&paint.blender).is_some()
            && bitmap.info().format != PixelFormat::Alpha8
            && !all.has_perspective();
        if !is_plain {
            return self.picture_of(std::slice::from_ref(op));
        }
        self.states.push(self.states[self.states.len() - 1].clone());
        if let Some(part) = part {
            self.clip(rect_path(part), false);
        }
        self.show_top();
        let mixes = self.mix(paint);
        self.image(bitmap, &all, paint.color.a);
        if mixes {
            self.surface.pop();
        }
        self.states.pop();
    }

    fn image(&mut self, bitmap: &Bitmap, m: &Matrix, alpha: f32) {
        let (width, height) = (bitmap.width(), bitmap.height());
        let straight = ImageInfo { alpha: AlphaType::Unpremultiplied, ..ImageInfo::rgba(width, height) };
        let Some(made) = bitmap.converted(straight) else { return };
        let Some(size) = krilla::geom::Size::from_wh(width as f32, height as f32) else { return };
        let bytes = made.read().bytes()[..made.byte_count()].to_vec();
        if alpha < 1.0 {
            self.surface.push_opacity(normal(alpha));
        }
        self.surface.push_transform(&transform(m));
        self.surface.draw_image(Image::from_rgba8(bytes, width, height), size);
        self.surface.pop();
        if alpha < 1.0 {
            self.surface.pop();
        }
    }

    fn text(&mut self, op: &Op, run: &GlyphRun, at: Point, paint: &Paint) {
        if run.fonts.iter().any(|f| f.face.color_kind() != ColorKind::None) {
            return self.picture_of(std::slice::from_ref(op));
        }
        let m = self.top().matrix;
        let as_text = paint.style == Style::Fill
            && paint.path_effect.is_none()
            && !m.has_perspective()
            && is_plain(paint)
            && run.fonts.iter().all(|f| !f.bold && self.fonts.get(&f.face).is_some());
        if !as_text {
            // Letters with lines around them, or made bold here, are shapes.
            return self.shape(op, &run.path(at.x, at.y), paint);
        }
        let Some((fill, alpha)) = pdf_paint(paint).filter(|_| m.invert().is_some()) else { return };
        self.show_top();
        let mixes = self.mix(paint);
        self.surface.set_stroke(None);
        self.surface.set_fill(Some(pdf::Fill {
            paint: fill,
            opacity: normal(alpha),
            rule: pdf::FillRule::NonZero,
        }));
        for part in run.glyphs.chunk_by(|a, b| a.font == b.font) {
            let font = &run.fonts[part[0].font as usize];
            let places: Vec<_> = part.iter().map(|g| (g.id, pt(at.x + g.x, at.y + g.y))).collect();
            self.letters(font, &places, &m);
        }
        if mixes {
            self.surface.pop();
        }
    }

    /// Letters of one font at their places.
    fn letters(&mut self, font: &Scaled, places: &[(u32, Point)], m: &Matrix) {
        let (across, size) = font.em();
        let Some((made, characters)) = self.fonts.get(&font.face) else { return };
        if size <= 0.0 || across == 0.0 || places.is_empty() {
            return;
        }
        // Letters stand upright in their own space, which can lean and be wide.
        let lean = Matrix([across / size, font.skew_x, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
        let Some(back) = lean.invert() else { return };
        let own: Vec<Point> = places.iter().map(|p| back.map_point(p.1)).collect();
        let mut text = String::new();
        let mut glyphs = Vec::with_capacity(places.len());
        for (i, (id, _)) in places.iter().enumerate() {
            let start = text.len();
            text.push(characters.get(id).copied().unwrap_or('\u{fffd}'));
            let next =
                own.get(i + 1).map_or(font.face.advance(*id) / f32::from(font.face.units_per_em()), |n| {
                    (n.x - own[i].x) / size
                });
            let up = (own[0].y - own[i].y) / size;
            glyphs.push(KrillaGlyph::new(GlyphId::new(*id), next, 0.0, up, 0.0, start..text.len(), None));
        }
        let start = krilla::geom::Point::from_xy(own[0].x, own[0].y);
        let made = made.clone();
        self.surface.push_transform(&transform(&m.concat(&lean)));
        self.surface.draw_glyphs(start, &glyphs, made, &text, size, false);
        self.surface.pop();
    }

    /// Draws calls as a picture, where the page has them.
    fn picture_of(&mut self, ops: &[Op]) {
        /// Pixels for each point.
        const FINE: f32 = 2.0;
        let page = self.page.round_out();
        let size = |v: i32| (v.max(1) as f32 * FINE) as u32;
        let info = ImageInfo::rgba(size(page.width()), size(page.height()));
        let list: DisplayList = ops.iter().cloned().collect();
        let Some(bitmap) = Bitmap::new(info) else { return };
        let m = Matrix::scale(FINE, FINE).concat(&self.top().matrix);
        Surface::new(&bitmap).draw(|c| {
            c.concat(&m);
            list.play(c);
        });
        let Some(used) = used_part(&bitmap) else { return };
        let Some(bitmap) = bitmap.cropped(used) else { return };
        self.show_top();
        let IRect { left, top, .. } = used;
        let place = Matrix::translate(left as f32 / FINE, top as f32 / FINE)
            .concat(&Matrix::scale(1.0 / FINE, 1.0 / FINE));
        self.image(&bitmap, &place, 1.0);
    }
}

fn rule(path: &Path) -> pdf::FillRule {
    if path.fill.is_even_odd() { pdf::FillRule::EvenOdd } else { pdf::FillRule::NonZero }
}

/// The part of a bitmap that has colours. `None` when it is empty.
fn used_part(b: &Bitmap) -> Option<IRect> {
    let read = b.read();
    let rows = read.bytes().chunks(b.stride()).take(b.height() as usize);
    let mut used: Option<IRect> = None;
    for (y, row) in rows.enumerate() {
        let is_seen = |p: &[u8; 4]| p[3] != 0;
        let pixels = row.as_chunks::<4>().0;
        if let (Some(from), Some(to)) = (pixels.iter().position(is_seen), pixels.iter().rposition(is_seen)) {
            let own = IRect::new(from as i32, y as i32, to as i32 + 1, y as i32 + 1);
            used = Some(used.map_or(own, |u| u.union(&own)));
        }
    }
    used
}

/// The count of calls from the start of a layer up to the one that ends it, without that one. `depth` is the count of
/// states before the layer.
fn layer_length(ops: &[Op], depth: usize) -> usize {
    let mut now = depth;
    for (i, op) in ops.iter().enumerate() {
        match op {
            Op::Save | Op::SaveLayer(..) | Op::SaveBehind(_) => now += 1,
            Op::Restore => now -= 1,
            Op::RestoreToCount(n) | Op::RestoreBehind(n, _) => now = now.min((*n).max(1)),
            _ => {}
        }
        if now <= depth {
            return i;
        }
    }
    ops.len()
}
