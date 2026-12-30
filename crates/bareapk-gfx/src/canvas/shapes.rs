//! Drawing calls for shapes, pictures, triangles and shadows.

use std::sync::Arc;

use super::paint::{Blender, Paint, Style};
use super::painter::{Painter, Quality};
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::{Color, ColorSpace, Xform};
use crate::filter::image::Placed;
use crate::filter::shadow::{self, Falloff};
use crate::filter::{Light, mask};
use crate::geom::{IRect, Matrix, Point, RRect, Rect, ScaleToFit, pt};
use crate::path::{Cap, FillType, Path, Stroke};
use crate::raster::BlendMode;
use crate::raster::blit::mul255;
use crate::raster::brush::Brush;
use crate::raster::coverage::{Accumulator, Cov};
use crate::raster::mesh::{Mesh, moved};
use crate::raster::scene::{Geom, Mask, PlacedMask};
use crate::raster::shape::Shape;
use crate::shader::runtime::ProgramMesh;
use crate::shader::{Filter, Shader, TileMode};

/// What the numbers of `drawPoints` and `drawLines` mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointMode {
    Points,
    /// A line for each pair of points.
    Lines,
}

/// `Canvas.VertexMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexMode {
    Triangles,
    Strip,
    Fan,
}

/// Triangles for `drawVertices`. Texture and colours may be empty.
#[derive(Clone, Debug)]
pub struct Vertices {
    pub mode: VertexMode,
    pub points: Vec<Point>,
    pub texture: Vec<Point>,
    pub colors: Vec<Color>,
    /// May be empty, then the points are used in order.
    pub indices: Vec<u16>,
}

impl Vertices {
    /// Three corners for each triangle, or `None` when an index has no point.
    fn triangles(&self) -> Option<Vec<u32>> {
        let list: Vec<u32> = if self.indices.is_empty() {
            (0..self.points.len() as u32).collect()
        } else {
            self.indices.iter().map(|i| u32::from(*i)).collect()
        };
        if list.iter().any(|i| *i as usize >= self.points.len()) {
            return None;
        }
        Some(match self.mode {
            VertexMode::Triangles => list[..list.len() / 3 * 3].to_vec(),
            VertexMode::Strip => list.windows(3).flatten().copied().collect(),
            VertexMode::Fan => match list.split_first() {
                Some((first, rest)) => rest.windows(2).flat_map(|w| [*first, w[0], w[1]]).collect(),
                None => list,
            },
        })
    }
}

/// A thin line between two rows without smooth edges belongs to the later one. This moves it that way.
const LATER: f32 = 1.0 / 512.0;

impl Painter {
    pub fn draw_rect(&mut self, r: &Rect, p: &Paint) {
        let plain = p.style == Style::Fill && p.path_effect.is_none() && p.mask_filter.is_none();
        if plain && p.shadow.is_none() && self.matrix().rect_stays_rect() {
            let d = self.matrix().map_rect(&r.sorted());
            return self.fill_device_rect(&d, p);
        }
        self.draw_path(&Path::from_rect(r.sorted()), p);
    }

    /// Fills a rectangle that is already in device space.
    fn fill_device_rect(&mut self, d: &Rect, p: &Paint) {
        let whole = if p.anti_alias && !d.is_integral() {
            None
        } else {
            // Without anti-aliasing the centres of the pixels decide.
            let edge = |v: f32| (v - 0.5).ceil();
            Some(Rect::new(edge(d.left), edge(d.top), edge(d.right), edge(d.bottom)).round())
        };
        let bounds = whole.unwrap_or_else(|| d.round_out());
        if !bounds.intersects(&self.device_clip()) || p.draws_nothing() {
            return;
        }
        let Some(brush) = self.brush(p) else { return };
        let geom = if whole.is_some() { Geom::All } else { Geom::Rect(*d) };
        self.step(bounds, geom, brush);
    }

    pub fn draw_rrect(&mut self, r: &RRect, p: &Paint) {
        if r.is_rect() {
            return self.draw_rect(&r.rect, p);
        }
        self.draw_path(&Path::from_rrect(r), p);
    }

    /// `drawDoubleRoundRect`: what lies between two rounded rectangles.
    pub fn draw_drrect(&mut self, outer: &RRect, inner: &RRect, p: &Paint) {
        let mut path = Path::from_rrect(outer);
        path.add_path(&Path::from_rrect(inner), &Matrix::IDENTITY, false);
        path.fill = FillType::EvenOdd;
        self.draw_path(&path, p);
    }

    pub fn draw_oval(&mut self, r: &Rect, p: &Paint) {
        self.draw_path(&Path::from_oval(r.sorted()), p);
    }

    pub fn draw_circle(&mut self, center: Point, radius: f32, p: &Paint) {
        let r = radius.max(0.0);
        self.draw_oval(&Rect::new(center.x - r, center.y - r, center.x + r, center.y + r), p);
    }

    pub fn draw_arc(&mut self, oval: &Rect, start: f32, sweep: f32, use_center: bool, p: &Paint) {
        if oval.is_empty() || sweep == 0.0 {
            return;
        }
        let fills = p.style != Style::Stroke && p.path_effect.is_none();
        self.draw_path(&Path::for_draw_arc(*oval, start, sweep, use_center, fills), p);
    }

    pub fn draw_line(&mut self, a: Point, b: Point, p: &Paint) {
        self.draw_points(PointMode::Lines, &[a, b], p);
    }

    pub fn draw_points(&mut self, mode: PointMode, points: &[Point], p: &Paint) {
        let mut p = p.clone();
        let path = match mode {
            PointMode::Lines => {
                p.style = Style::Stroke;
                let mut path = Path::new();
                for l in points.as_chunks::<2>().0 {
                    path.move_to(l[0]).line_to(l[1]);
                }
                path
            }
            PointMode::Points => {
                let mut path = Path::new();
                let (mut half, mut later) = (p.stroke.width * 0.5, 0.0);
                if half <= 0.0 {
                    let m = *self.matrix();
                    let k = m.max_scale(points.first().copied().unwrap_or_default());
                    half = if k > 0.0 { 0.5 / k } else { 0.5 };
                    if !p.anti_alias {
                        later = 2.0 * half * LATER;
                    }
                }
                for q in points {
                    let q = pt(q.x + later, q.y + later);
                    let r = Rect::new(q.x - half, q.y - half, q.x + half, q.y + half);
                    if p.stroke.cap == Cap::Round {
                        path.add_oval(r, Default::default());
                    } else {
                        path.add_rect(r, Default::default());
                    }
                }
                p.style = Style::Fill;
                p.path_effect = None;
                path
            }
        };
        self.draw_path(&path, &p);
    }

    pub fn draw_path(&mut self, path: &Path, p: &Paint) {
        if path.is_empty() && !path.fill.is_inverse() {
            return;
        }
        if let Some(s) = &p.shadow {
            let mut below = p.clone();
            below.shadow = None;
            below.color = s.color;
            if s.sigma > 0.0 {
                below.mask_filter =
                    Some(mask::MaskFilter::Blur { sigma: s.sigma, style: mask::BlurStyle::Normal });
            }
            self.save();
            self.translate(s.dx, s.dy);
            self.draw_path(path, &below);
            self.restore();
        }
        if p.draws_nothing() || self.clip_is_empty() {
            return;
        }
        // Nothing outside of the clip needs any work. Strokes and effects reach beyond the path.
        if !path.fill.is_inverse() && p.path_effect.is_none() {
            let reach = if p.style == Style::Fill { 0.0 } else { p.stroke.reach() };
            let mut r = self.matrix().map_rect(&path.bounds().outset(reach, reach)).outset(1.0, 1.0);
            if let Some(f) = &p.mask_filter {
                let pad = self.way().reach(f.device_sigma(self.matrix())) as f32;
                r = r.outset(pad, pad);
            }
            if path.is_finite() && r.is_finite() && !r.round_out().intersects(&self.device_clip()) {
                return;
            }
        }
        let Some((shape, m)) = self.outline(path, p) else { return };
        match &p.mask_filter {
            Some(f) => self.fill_filtered(&shape, &m, f, p),
            None => {
                let shape = Shape::new(&shape, &m, self.device_clip(), p.anti_alias);
                if !shape.is_empty()
                    && let Some(brush) = self.brush(p)
                {
                    self.step(shape.bounds, Geom::Shape(Arc::new(shape)), brush);
                }
            }
        }
    }

    /// The shape that is filled for a path, and the matrix to device space.
    fn outline(&self, path: &Path, p: &Paint) -> Option<(Path, Matrix)> {
        let m = *self.matrix();
        let at = path.bounds().center();
        let scale = m.max_scale(at);
        let mut filled = p.style != Style::Stroke;
        let changed;
        let mut path = path;
        if let Some(e) = &p.path_effect {
            (changed, filled) = e.apply(path, filled, scale.max(1.0));
            path = &changed;
        }
        let strokes = p.style != Style::Fill && !(filled && p.style == Style::Stroke);
        if !strokes {
            return Some((path.clone(), m));
        }
        let mut out = if p.stroke.width <= 0.0 {
            if p.style == Style::FillAndStroke {
                return Some((path.clone(), m));
            }
            // A hairline has the width of a pixel whatever the matrix is.
            let thin = Stroke { width: 1.0, ..p.stroke };
            let mut out = thin.outline(&path.transformed(&m), 1.0);
            if !p.anti_alias {
                out.offset(LATER, LATER);
            }
            return Some((out, Matrix::IDENTITY));
        } else {
            p.stroke.outline(path, scale)
        };
        if p.style == Style::FillAndStroke {
            // The outline always winds clockwise. A shape that winds the other way would cancel it.
            let turned;
            let same_way = if path.signed_area() < 0.0 {
                turned = path.reversed();
                &turned
            } else {
                path
            };
            out.add_path(same_way, &Matrix::IDENTITY, false);
        }
        Some((out, m))
    }

    /// `Paint.getFillPath`: the shape that is filled, in the space of the path. False for a hairline.
    pub fn fill_path(path: &Path, p: &Paint) -> (Path, bool) {
        let mut painter = Painter::new(&ImageInfo::rgba(1, 1), IRect::new(0, 0, 1, 1));
        painter.set_matrix(&Matrix::IDENTITY);
        let mut p = p.clone();
        let hair = p.style == Style::Stroke && p.stroke.width <= 0.0;
        if hair {
            p.style = Style::Fill;
        }
        let out = painter.outline(path, &p).map(|o| o.0).unwrap_or_default();
        (out, !hair)
    }

    fn way(&self) -> mask::Way {
        if self.quality == Quality::Exact { mask::Way::Boxes } else { mask::Way::Smooth }
    }

    fn fill_filtered(&mut self, shape: &Path, m: &Matrix, f: &mask::MaskFilter, p: &Paint) {
        let sigma = f.device_sigma(self.matrix());
        let clip = self.device_clip();
        let pad = self.way().reach(sigma) as i32;
        // Pixels outside of the clip shine into it.
        let shape = Shape::new(shape, m, clip.outset(pad, pad), p.anti_alias);
        if shape.is_empty() {
            return;
        }
        let out = mask::apply(f, sigma, &cover(&shape), shape.bounds, (self.way(), self.pool));
        self.fill_mask(out, p);
    }

    /// Paints through a mask in device space.
    pub(crate) fn fill_mask(&mut self, f: mask::Filtered, p: &Paint) {
        let brush = match &f.light {
            None => self.brush(p),
            Some(light) => self.lit(p, light, f.bounds),
        };
        let Some(brush) = brush else { return };
        let placed = PlacedMask { mask: Arc::new(f.mask), x: f.bounds.left, y: f.bounds.top };
        self.step(f.bounds, Geom::Masks(vec![placed]), brush);
    }

    /// The colours of an embossed shape.
    fn lit(&mut self, p: &Paint, light: &[[u8; 2]], bounds: IRect) -> Option<Brush> {
        let base = Placed::new(bounds, &ImageInfo { space: self.scene.space, ..ImageInfo::rgba(1, 1) })?;
        {
            let brush = self.brush(&Paint { blender: Blender::Mode(BlendMode::Src), ..p.clone() })?;
            let mut scene = crate::raster::scene::Scene::new(
                bounds,
                crate::raster::PixelFormat::Rgba8888,
                self.scene.space,
            );
            scene.items.push(crate::raster::scene::Item::Draw { bounds, clip: 0, geom: Geom::All, brush });
            let stride = base.bitmap.stride();
            let mut w = base.bitmap.write();
            let target = crate::raster::band::Target {
                bytes: w.bytes_mut(),
                stride,
                bounds,
                format: crate::raster::PixelFormat::Rgba8888,
            };
            crate::raster::band::render(&scene, target, &[bounds], self.pool, crate::raster::band::BAND);
            for (c, [mul, add]) in w.bytes_mut().as_chunks_mut::<4>().0.iter_mut().zip(light) {
                let a = c[3] as u32;
                for v in &mut c[..3] {
                    *v = (mul255(*v as u32, *mul as u32) + mul255(*add as u32, a)).min(a) as u8;
                }
            }
        }
        let shader = base.shader(TileMode::Clamp).prepare(&Matrix::IDENTITY, &self.scene.space, p.color)?;
        let mix = self.mix(&p.blender);
        Some(Brush::new(shader, false, 1.0, None, mix, self.scene.space))
    }

    /// `drawVertices`. The mode mixes the shader with the colours of the corners.
    pub fn draw_vertices(&mut self, v: &Vertices, mode: BlendMode, p: &Paint) {
        let Some(indices) = v.triangles() else { return };
        let m = *self.matrix();
        let space = self.scene.space;
        let has_shader = p.shader.is_some();
        let texture = if v.texture.len() == v.points.len() { &v.texture[..] } else { &[] };
        // With positions of its own the shader does not follow the canvas.
        let base = if texture.is_empty() { m } else { Matrix::IDENTITY };
        let shader = match &p.shader {
            Some(s) => match self.prepare(s, &base, p.color) {
                Some(s) => Some(s),
                None => return,
            },
            None => None,
        };
        let xform = Xform::new(&ColorSpace::SRGB, &space);
        let colors = if v.colors.len() == v.points.len() {
            v.colors.iter().map(|c| xform.color(*c).premultiplied()).collect()
        } else {
            Vec::new()
        };
        let mesh = Mesh {
            points: moved(&v.points, &m),
            texture: if has_shader { texture.to_vec() } else { Vec::new() },
            colors,
            indices,
            shader,
            mode,
            color: xform.color(p.color.with_alpha(1.0)).premultiplied(),
            program: None,
        };
        self.draw_triangles(mesh, p);
    }

    /// `drawMesh`: the programs of the app say where the corners are and what the pixels show.
    pub fn draw_program_mesh(&mut self, mesh: &ProgramMesh, mode: BlendMode, p: &Paint) {
        let space = self.scene.space;
        let shader = match &p.shader {
            Some(s) => match self.prepare(s, &Matrix::IDENTITY, p.color) {
                Some(s) => Some(s),
                None => return,
            },
            None => None,
        };
        let placed = mesh.placed();
        let xform = Xform::new(&ColorSpace::SRGB, &space);
        let mesh = Mesh {
            points: moved(&placed.points, self.matrix()),
            texture: Vec::new(),
            colors: Vec::new(),
            indices: mesh.indices().to_vec(),
            shader,
            mode,
            color: xform.color(p.color.with_alpha(1.0)).premultiplied(),
            program: Some((mesh.prepare(&space), placed.values, mesh.has_color())),
        };
        self.draw_triangles(mesh, p);
    }

    fn draw_triangles(&mut self, mesh: Mesh, p: &Paint) {
        let space = self.scene.space;
        let bounds = mesh.bounds().round_out();
        let brush =
            Brush::for_colors(p.color.a * self.fade, p.color_filter.clone(), self.mix(&p.blender), space);
        self.step(bounds, Geom::Mesh(Box::new(mesh)), brush);
    }

    /// The paint for a bitmap: its pixels, or for a bitmap with only alpha the colours of the paint.
    fn bitmap_paint(&self, b: &Bitmap, p: &Paint, tile: TileMode, local: Matrix) -> Paint {
        let filter = if p.filter_bitmap { Filter::Linear } else { Filter::Nearest };
        let image = Shader::Image { bitmap: b.clone(), tile: (tile, tile), filter, local };
        let mut out = p.clone();
        out.style = Style::Fill;
        out.path_effect = None;
        let alpha_only = b.info().format == crate::raster::PixelFormat::Alpha8;
        out.shader = Some(match (&p.shader, alpha_only) {
            (Some(s), true) => Arc::new(Shader::Compose {
                dst: Arc::new(image),
                src: s.clone(),
                mode: BlendMode::SrcIn,
                local: Matrix::IDENTITY,
            }),
            _ => Arc::new(image),
        });
        out
    }

    pub fn draw_bitmap(&mut self, b: &Bitmap, x: f32, y: f32, p: &Paint) {
        let (w, h) = (b.width() as f32, b.height() as f32);
        self.draw_bitmap_rect(b, &Rect::new(0.0, 0.0, w, h), &Rect::from_size(x, y, w, h), p);
    }

    pub fn draw_bitmap_matrix(&mut self, b: &Bitmap, m: &Matrix, p: &Paint) {
        self.save();
        self.concat(m);
        self.draw_bitmap(b, 0.0, 0.0, p);
        self.restore();
    }

    pub fn draw_bitmap_rect(&mut self, b: &Bitmap, src: &Rect, dst: &Rect, p: &Paint) {
        let all = b.info().bounds().to_rect();
        let part = src.intersect(&all);
        let Some(to_dst) = Matrix::rect_to_rect(src, dst, ScaleToFit::Fill) else { return };
        if part.is_empty() || dst.is_empty() || self.quick_reject(dst) {
            return;
        }
        // Only the part of the target that shows pixels is painted.
        let dst = if part == *src { *dst } else { to_dst.map_rect(&part) };
        let paint = self.bitmap_paint(b, p, TileMode::Clamp, to_dst);
        self.draw_rect(&dst, &paint);
    }

    /// Draws the cells of a grid: `xs` and `ys` are pairs of the position in the bitmap and in the target.
    pub fn draw_bitmap_grid(&mut self, b: &Bitmap, xs: &[(f32, f32)], ys: &[(f32, f32)], p: &Paint) {
        let mut p = p.clone();
        // Cells with common edges must not mix with what is below.
        p.anti_alias = false;
        // And one cell never shows colours of the next one.
        let own = |src: &Rect| if p.filter_bitmap { b.cropped(src.round_out()) } else { None };
        for y in ys.windows(2) {
            for x in xs.windows(2) {
                let src = Rect::new(x[0].0, y[0].0, x[1].0, y[1].0);
                let dst = Rect::new(x[0].1, y[0].1, x[1].1, y[1].1);
                if src.is_empty() || dst.is_empty() {
                    continue;
                }
                match own(&src) {
                    Some(cell) => {
                        let whole = cell.info().bounds().to_rect();
                        self.draw_bitmap_rect(&cell, &whole, &dst, &p);
                    }
                    None => self.draw_bitmap_rect(b, &src, &dst, &p),
                }
            }
        }
    }

    /// `drawBitmapMesh`: `points` has one entry for each corner of a grid of `columns` times `rows` cells.
    pub fn draw_bitmap_mesh(
        &mut self,
        b: &Bitmap,
        columns: usize,
        rows: usize,
        points: &[Point],
        colors: &[Color],
        p: &Paint,
    ) {
        let count = (columns + 1) * (rows + 1);
        if columns == 0 || rows == 0 || points.len() < count {
            return;
        }
        let (w, h) = (b.width() as f32 / columns as f32, b.height() as f32 / rows as f32);
        let texture =
            (0..count).map(|i| pt((i % (columns + 1)) as f32 * w, (i / (columns + 1)) as f32 * h)).collect();
        let mut indices = Vec::with_capacity(columns * rows * 6);
        for y in 0..rows {
            for x in 0..columns {
                let a = y * (columns + 1) + x;
                let c = a + columns + 1;
                indices.extend([a, c, c + 1, a, c + 1, a + 1].map(|i| i as u16));
            }
        }
        if count > usize::from(u16::MAX) + 1 {
            return;
        }
        let v = Vertices {
            mode: VertexMode::Triangles,
            points: points[..count].to_vec(),
            texture,
            colors: if colors.len() >= count { colors[..count].to_vec() } else { Vec::new() },
            indices,
        };
        let paint = self.bitmap_paint(b, p, TileMode::Clamp, Matrix::IDENTITY);
        self.draw_vertices(&v, BlendMode::Modulate, &paint);
    }

    /// The shadows of a shape at the height `z`. `see_through` tells that the shape does not hide what is
    /// below it.
    pub fn draw_shadow(
        &mut self,
        outline: &Path,
        rounded: Option<&RRect>,
        z: f32,
        light: &Light,
        (ambient, spot): (Color, Color),
        see_through: bool,
    ) {
        if !(z > 0.0 && z.is_finite()) || self.clip_is_empty() {
            return;
        }
        let m = *self.matrix();
        for (f, color) in [(shadow::ambient(z), ambient), (shadow::spot(z, light), spot)] {
            if color.a <= 0.0 {
                continue;
            }
            self.one_shadow(outline, rounded, &f, color, see_through, &m);
        }
    }

    fn one_shadow(
        &mut self,
        outline: &Path,
        rounded: Option<&RRect>,
        f: &Falloff,
        color: Color,
        see_through: bool,
        m: &Matrix,
    ) {
        let Some(brush) = self.brush(&Paint::fill(color)) else { return };
        // A square stays a square when both axes have the same scale.
        let even = m.is_scale_translate() && m.0[0] == m.0[4] && m.0[0] > 0.0;
        if even && let Some(r) = rounded {
            let k = m.0[0];
            let d = RRect { rect: m.map_rect(&r.rect), radii: r.radii.map(|q| q * k) };
            let hole = if see_through {
                IRect::EMPTY
            } else {
                let i = d.inner_rect();
                let i = Rect::new(i.left.ceil(), i.top.ceil(), i.right.floor(), i.bottom.floor());
                if i.is_empty() { IRect::EMPTY } else { i.round() }
            };
            if let Some((mask, to)) = shadow::of_rrect(&d, f) {
                self.step(to, Geom::Stretched { mask, to, hole }, brush);
                return;
            }
        }
        if let Some((mask, to)) = shadow::of_path(outline, m, f, self.device_clip()) {
            let placed = PlacedMask { mask: Arc::new(mask), x: to.left, y: to.top };
            self.step(to, Geom::Masks(vec![placed]), brush);
        }
    }
}

/// The coverage of a shape as a mask of its bounds.
pub(crate) fn cover(shape: &Shape) -> Mask {
    let b = shape.bounds;
    let mut m = Mask::new(b.width(), b.height());
    let w = m.width as usize;
    let data = &mut m.data;
    Accumulator::default().run(shape, b.top, b.bottom, |y, x, len, c| {
        let row = &mut data[(y - b.top) as usize * w + (x - b.left) as usize..][..len];
        match c {
            Cov::Full => row.fill(255),
            Cov::Const(c) => row.fill(c),
            Cov::Mask(v) => row.copy_from_slice(v),
        }
    });
    m
}
