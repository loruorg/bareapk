//! Pages of PDF files, drawn with the canvas of apps.

use std::sync::Arc;

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Blender, LayerPaint, Op, Paint, Painter, Recorder, Surface};
use bareapk_gfx::color::{Color, ColorFilter};
use bareapk_gfx::geom::{IRect, Matrix, Rect};
use bareapk_gfx::path::{Cap, Join, Path, PathEffect, Stroke};
use bareapk_gfx::raster::{BlendMode, PixelFormat};
use bareapk_gfx::shader::{Filter, Shader, TileMode};
use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use hayro_interpret::pattern::{Pattern, ShadingPattern, TilingPattern};
use hayro_interpret::{
    ClipPath, Context, Device, DrawMode, DrawProps, FillRule, Image, ImageData, ImageDrawProps,
    InterpreterCache, InterpreterSettings, LumaData, MaskType, SoftMask, StrokeProps, interpret_page,
};

use crate::shapes::kurbo::{self, Affine, BezPath, Shape};
use crate::shapes::{affine, matrix, path};
use crate::{PdfError, guarded};

/// An open PDF file.
pub struct PdfFile {
    pdf: Pdf,
}

impl PdfFile {
    pub fn open(bytes: Vec<u8>) -> Result<PdfFile, PdfError> {
        guarded(PdfError::Broken, || match Pdf::new(bytes) {
            Ok(pdf) => Ok(PdfFile { pdf }),
            Err(LoadPdfError::Decryption(_)) => Err(PdfError::Locked),
            Err(LoadPdfError::Invalid) => Err(PdfError::Broken),
        })
    }

    pub fn page_count(&self) -> usize {
        guarded(PdfError::Broken, || Ok(self.pdf.pages().len())).unwrap_or(0)
    }

    fn page(&self, index: usize) -> Result<&Page<'_>, PdfError> {
        self.pdf.pages().get(index).ok_or(PdfError::NoPage)
    }

    /// Width and height of a page in points, after it was turned.
    pub fn page_size(&self, index: usize) -> Result<(f32, f32), PdfError> {
        guarded(PdfError::Broken, || Ok(self.page(index)?.render_dimensions()))
    }

    /// Draws a page over what is in a bitmap. The matrix starts from points, with the origin at the upper left corner of
    /// the page. Nothing outside of `clip` changes.
    pub fn draw(&self, index: usize, to: &Bitmap, m: &Matrix, clip: IRect) -> Result<(), PdfError> {
        guarded(PdfError::Broken, || {
            let page = self.page(index)?;
            let area = clip.intersect(&to.info().bounds());
            let (width, height) = page.render_dimensions();
            let coefficients = m.0.map(f64::from);
            let [a, c, e, b, d, f, ..] = coefficients;
            let start = Affine::new([a, b, c, d, e, f]) * affine(page.initial_transform(true));
            let cache = InterpreterCache::new();
            let all = rect(&area.to_rect());
            let mut context = Context::new(start, all, &cache, page.xref(), InterpreterSettings::default());
            let mut sheet = Sheet::new(area.to_rect());
            interpret_page(page, &mut context, &mut sheet);
            let list = sheet.calls.finish();
            Surface::new(to).draw(|c: &mut Painter| {
                c.clip_rect(&area.to_rect(), false);
                let mut edge = Path::new();
                edge.add_rect(Rect::new(0.0, 0.0, width, height), Default::default());
                c.clip_path(&edge.transformed(m), false);
                list.play(c);
            });
            Ok(())
        })
    }
}

fn rect(r: &Rect) -> kurbo::Rect {
    kurbo::Rect::new(r.left.into(), r.top.into(), r.right.into(), r.bottom.into())
}

fn blend(mode: hayro_interpret::BlendMode) -> BlendMode {
    use hayro_interpret::BlendMode as Pdf;
    match mode {
        Pdf::Normal => BlendMode::SrcOver,
        Pdf::Multiply => BlendMode::Multiply,
        Pdf::Screen => BlendMode::Screen,
        Pdf::Overlay => BlendMode::Overlay,
        Pdf::Darken => BlendMode::Darken,
        Pdf::Lighten => BlendMode::Lighten,
        Pdf::ColorDodge => BlendMode::ColorDodge,
        Pdf::ColorBurn => BlendMode::ColorBurn,
        Pdf::HardLight => BlendMode::HardLight,
        Pdf::SoftLight => BlendMode::SoftLight,
        Pdf::Difference => BlendMode::Difference,
        Pdf::Exclusion => BlendMode::Exclusion,
        Pdf::Hue => BlendMode::Hue,
        Pdf::Saturation => BlendMode::Saturation,
        Pdf::Color => BlendMode::Color,
        Pdf::Luminosity => BlendMode::Luminosity,
    }
}

/// Records what a page draws, in the space of the target.
struct Sheet<'a> {
    calls: Recorder,
    /// The part of the target that is seen.
    area: Rect,
    /// The masks of the groups around.
    groups: Vec<Option<SoftMask<'a>>>,
}

impl<'a> Sheet<'a> {
    fn new(area: Rect) -> Sheet<'a> {
        Sheet { calls: Recorder::new(0, 0), area, groups: Vec::new() }
    }

    fn layer(&mut self, alpha: f32, mode: BlendMode, color_filter: Option<Arc<ColorFilter>>) {
        let paint = LayerPaint { alpha, blender: Blender::Mode(mode), color_filter, ..LayerPaint::default() };
        self.calls.push(Op::SaveLayer(None, Arc::new(paint)));
    }

    /// Keeps of the present layer only what a mask shows.
    fn mask(&mut self, mask: &SoftMask<'a>) {
        // The light of a colour becomes its alpha.
        const LIGHT: [f32; 20] = [
            0.0, 0.0, 0.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, 0.0, 0.0, //
            0.3, 0.59, 0.11, 0.0, 0.0,
        ];
        let by_light = mask.mask_type() == MaskType::Luminosity;
        self.layer(1.0, BlendMode::DstIn, by_light.then(|| Arc::new(ColorFilter::Matrix(LIGHT))));
        if by_light {
            let [r, g, b, _] = mask.background_color().to_rgba().components();
            self.calls.push(Op::Color(Color::new(r, g, b, 1.0), BlendMode::Src));
        }
        mask.interpret(self);
        self.calls.push(Op::Restore);
    }

    /// Draws with a mask and a way of mixing.
    fn with_mask(
        &mut self,
        mask: Option<&SoftMask<'a>>,
        mode: BlendMode,
        draw: impl FnOnce(&mut Self, BlendMode),
    ) {
        let Some(mask) = mask else { return draw(self, mode) };
        self.layer(1.0, mode, None);
        draw(self, BlendMode::SrcOver);
        self.mask(mask);
        self.calls.push(Op::Restore);
    }

    /// Fills a shape in the space of the target.
    fn fill(&mut self, shape: Path, paint: &hayro_interpret::Paint<'a>, mode: BlendMode) {
        let bounds = shape.bounds().intersect(&self.area);
        if bounds.is_empty() {
            return;
        }
        let mut with = Paint { anti_alias: true, ..Paint::default() }.with_blend(mode);
        let mut limit = None;
        match paint {
            hayro_interpret::Paint::Color(c) => {
                let [r, g, b, a] = c.to_rgba().components();
                with.color = Color::new(r, g, b, a);
            }
            hayro_interpret::Paint::Pattern(p) => {
                let made = match &**p {
                    Pattern::Shading(s) => {
                        limit = s.shading.clip_path.as_ref().map(|p| path(p, FillRule::NonZero));
                        shaded(s, &bounds)
                    }
                    Pattern::Tiling(t) => {
                        with.color = Color::BLACK.with_alpha(t.opacity);
                        tiled(t, &bounds)
                    }
                };
                let Some(shader) = made else { return };
                with.shader = Some(Arc::new(shader));
            }
        }
        if let Some(limit) = &limit {
            self.calls.push(Op::Save);
            self.calls.push(Op::ClipPath(Arc::new(limit.clone()), false));
        }
        self.calls.push(Op::Path(Arc::new(shape), Arc::new(with)));
        if limit.is_some() {
            self.calls.push(Op::Restore);
        }
    }

    fn shape(&mut self, outline: &BezPath, to_target: Affine, props: &DrawProps<'a>, draw: &DrawMode) {
        let m = matrix(to_target);
        self.with_mask(props.soft_mask.as_ref(), blend(props.blend_mode), |sheet, mode| {
            if let DrawMode::Fill(rule) | DrawMode::FillAndStroke(rule, _) = draw {
                sheet.fill(path(outline, *rule).transformed(&m), &props.paint, mode);
            }
            if let DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) = draw {
                sheet.fill(stroked(outline, stroke, &m), &props.paint, mode);
            }
        });
    }

    fn picture(&mut self, bitmap: Bitmap, smooth: bool, m: &Matrix, paint: Paint) {
        let mut bitmap = bitmap;
        // Large pictures on small pages lose no line this way.
        bitmap.mipmaps = true;
        let step = m.map_radius(1.0);
        let paint = Paint { filter_bitmap: smooth || step < 1.0, anti_alias: true, ..paint };
        self.calls.push(Op::BitmapMatrix(bitmap, *m, Arc::new(paint)));
    }
}

/// The outline of a line, in the space of the target.
fn stroked(outline: &BezPath, stroke: &StrokeProps, m: &Matrix) -> Path {
    let line = path(outline, FillRule::NonZero);
    let scale = m.map_radius(1.0);
    // A line of no width is as thin as the target can show.
    let width = stroke.line_width.max(1.0 / scale.max(1e-6));
    let style = Stroke {
        width,
        miter: stroke.miter_limit,
        cap: match stroke.line_cap {
            kurbo::Cap::Butt => Cap::Butt,
            kurbo::Cap::Round => Cap::Round,
            kurbo::Cap::Square => Cap::Square,
        },
        join: match stroke.line_join {
            kurbo::Join::Miter => Join::Miter,
            kurbo::Join::Round => Join::Round,
            kurbo::Join::Bevel => Join::Bevel,
        },
    };
    let mut dashes = stroke.dash_array.to_vec();
    if !dashes.len().is_multiple_of(2) {
        // An odd list starts again with gaps and dashes the other way round.
        dashes.extend_from_within(..);
    }
    let line = match PathEffect::dash(&dashes, stroke.dash_offset) {
        Some(effect) => effect.apply(&line, false, scale).0,
        None => line,
    };
    style.outline(&line, scale).transformed(m)
}

/// A gradient of any kind as a picture for a part of the target.
fn shaded(pattern: &ShadingPattern, bounds: &Rect) -> Option<Shader> {
    let bounds = bounds.round_out();
    let mut bytes = Vec::new();
    let (width, height, to_target) = pattern.encode().sample_texture(rect(&bounds.to_rect()), 1.0, |color| {
        bytes.extend(color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
    });
    let info = ImageInfo { alpha: AlphaType::Unpremultiplied, ..ImageInfo::rgba(width, height) };
    Some(Shader::Image {
        bitmap: Bitmap::from_bytes(info, &bytes)?,
        tile: (TileMode::Clamp, TileMode::Clamp),
        filter: Filter::Nearest,
        local: matrix(to_target),
    })
}

/// One tile of a pattern as a picture that repeats.
fn tiled<'a>(pattern: &TilingPattern<'a>, bounds: &Rect) -> Option<Shader> {
    /// Tiles are drawn larger when they are shown larger, up to this size.
    const MOST: f64 = 2048.0;
    let [a, b, c, d, ..] = pattern.matrix.as_coeffs();
    let (step_x, step_y) = (f64::from(pattern.x_step.abs()), f64::from(pattern.y_step.abs()));
    if step_x <= 0.0 || step_y <= 0.0 || bounds.is_empty() {
        return None;
    }
    let pixels = |step: f64, scale: f64| (step * scale).round().clamp(1.0, MOST);
    let (width, height) = (pixels(step_x, a.hypot(b)), pixels(step_y, c.hypot(d)));
    let bitmap = Bitmap::new(ImageInfo::rgba(width as u32, height as u32))?;
    let (kx, ky) = (width / step_x, height / step_y);
    let cell = pattern.bbox;
    let to_tile = Affine::scale_non_uniform(kx, ky) * Affine::translate((-cell.x0, -cell.y0));
    let mut sheet = Sheet::new(bitmap.info().bounds().to_rect());
    // A cell that is larger than its step reaches into the next ones.
    let reach = |size: f64, step: f64| ((size / step).ceil() as i32 - 1).clamp(0, 8);
    for y in -reach(cell.height(), step_y)..=0 {
        for x in -reach(cell.width(), step_x)..=0 {
            let offset = Affine::translate((f64::from(x) * step_x, f64::from(y) * step_y));
            pattern.interpret(&mut sheet, to_tile * offset);
        }
    }
    let list = sheet.calls.finish();
    Surface::new(&bitmap).draw(|p| list.play(p));
    Some(Shader::Image {
        bitmap,
        tile: (TileMode::Repeat, TileMode::Repeat),
        filter: Filter::Linear,
        local: matrix(pattern.matrix * to_tile.inverse()),
    })
}

/// Colours and alpha of a picture, which can have different sizes, in one bitmap.
fn merged(image: &ImageData, alpha: Option<&LumaData>) -> Option<Bitmap> {
    let size = |own: u32, other: Option<u32>| own.max(other.unwrap_or(0));
    let (width, height) =
        (size(image.width(), alpha.map(|a| a.width)), size(image.height(), alpha.map(|a| a.height)));
    let place = |x: u32, y: u32, own: (u32, u32)| {
        let k = |v: u32, own: u32, all: u32| (u64::from(v) * u64::from(own) / u64::from(all.max(1))) as usize;
        k(y, own.1, height) * own.0 as usize + k(x, own.0, width)
    };
    let mut bytes = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let at = place(x, y, (image.width(), image.height()));
            match image {
                ImageData::Rgb(d) => bytes.extend_from_slice(d.data.get(at * 3..at * 3 + 3)?),
                ImageData::Luma(d) => bytes.extend_from_slice(&[*d.data.get(at)?; 3]),
            }
            bytes.push(match alpha {
                Some(a) => *a.data.get(place(x, y, (a.width, a.height)))?,
                None => 255,
            });
        }
    }
    let kind = if alpha.is_some() { AlphaType::Unpremultiplied } else { AlphaType::Opaque };
    let straight = ImageInfo { alpha: kind, ..ImageInfo::rgba(width, height) };
    let bitmap = Bitmap::from_bytes(straight, &bytes)?;
    match alpha {
        Some(_) => bitmap.converted(ImageInfo::rgba(width, height)),
        None => Some(bitmap),
    }
}

impl<'a> Device<'a> for Sheet<'a> {
    fn draw_path(&mut self, outline: &BezPath, props: DrawProps<'a>, draw: &DrawMode) {
        self.shape(outline, props.transform, &props, draw);
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        self.calls.push(Op::Save);
        self.calls.push(Op::ClipPath(Arc::new(path(&clip.path, clip.fill)), false));
    }

    fn pop_clip(&mut self) {
        self.calls.push(Op::Restore);
    }

    fn push_transparency_group(
        &mut self,
        opacity: f32,
        mask: Option<SoftMask<'a>>,
        mode: hayro_interpret::BlendMode,
        _isolated: bool,
        _knockout: bool,
    ) {
        self.layer(opacity, blend(mode), None);
        self.groups.push(mask);
    }

    fn pop_transparency_group(&mut self) {
        if let Some(Some(mask)) = self.groups.pop() {
            self.mask(&mask);
        }
        self.calls.push(Op::Restore);
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, draw: &DrawMode) {
        for glyph in run.glyphs() {
            match &**glyph {
                Glyph::Outline(outline) => {
                    // The line around a letter has a width in the space of the page, so the shape goes there first.
                    let shape = glyph.transform() * outline.outline();
                    self.shape(&shape, props.transform, &props, draw);
                }
                Glyph::Type3(own) => {
                    if !matches!(draw, DrawMode::Invisible) {
                        own.interpret(self, props.transform, glyph.transform(), &props.paint);
                    }
                }
            }
        }
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        let (mask, mode) = (props.soft_mask.clone(), blend(props.blend_mode));
        let scaled = |k: (f32, f32)| {
            matrix(props.transform * Affine::scale_non_uniform(f64::from(k.0), f64::from(k.1)))
        };
        self.with_mask(mask.as_ref(), mode, |sheet, mode| match &image {
            Image::Raster(raster) => raster.with_rgba(
                |colors, alpha| {
                    let Some(bitmap) = merged(&colors, alpha.as_ref()) else { return };
                    // The larger one of both decides the size of the bitmap.
                    let k = (
                        colors.width() as f32 / bitmap.width().max(1) as f32,
                        colors.height() as f32 / bitmap.height().max(1) as f32,
                    );
                    let own = colors.scale_factors();
                    let m = scaled((own.0 * k.0, own.1 * k.1));
                    sheet.picture(bitmap, colors.interpolate(), &m, Paint::default().with_blend(mode));
                },
                None,
            ),
            Image::Stencil(stencil) => stencil.with_stencil(
                |shape, paint| {
                    let info = ImageInfo::rgba(shape.width, shape.height).with_format(PixelFormat::Alpha8);
                    let Some(bitmap) = Bitmap::from_bytes(info, &shape.data) else { return };
                    let m = scaled(shape.scale_factors);
                    if let hayro_interpret::Paint::Color(c) = paint {
                        let [r, g, b, a] = c.to_rgba().components();
                        let paint = Paint { color: Color::new(r, g, b, a), ..Paint::default() };
                        sheet.picture(bitmap, shape.interpolate, &m, paint.with_blend(mode));
                        return;
                    }
                    let all = kurbo::Rect::new(0.0, 0.0, shape.width.into(), shape.height.into());
                    sheet.layer(1.0, mode, None);
                    let area = path(&all.to_path(0.1), FillRule::NonZero).transformed(&m);
                    sheet.fill(area, paint, BlendMode::SrcOver);
                    let keep = Paint::default().with_blend(BlendMode::DstIn);
                    sheet.picture(bitmap, shape.interpolate, &m, keep);
                    sheet.calls.push(Op::Restore);
                },
                None,
            ),
        });
    }
}
