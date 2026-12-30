//! Turns drawing calls into the steps of a scene.

use std::sync::Arc;

use super::clip::ClipState;
use super::paint::{Blender, Paint};
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::{Color, ColorFilter, ColorSpace};
use crate::filter::image::{Context, Placed, draw};
use crate::filter::{ImageFilter, Light};
use crate::geom::{IRect, Matrix, RRect, Rect};
use crate::path::Path;
use crate::raster::brush::{Brush, Mix};
use crate::raster::scene::{Geom, Item, Scene};
use crate::raster::{BlendMode, PixelFormat, Pool};
use crate::shader::{Prepared, Shader};

/// How a layer is laid on what is below it.
#[derive(Clone, Debug)]
pub struct LayerPaint {
    pub alpha: f32,
    pub blender: Blender,
    pub color_filter: Option<Arc<ColorFilter>>,
    pub image_filter: Option<Arc<ImageFilter>>,
}

impl Default for LayerPaint {
    fn default() -> LayerPaint {
        LayerPaint { alpha: 1.0, blender: Blender::default(), color_filter: None, image_filter: None }
    }
}

impl LayerPaint {
    pub fn from_paint(p: &Paint) -> LayerPaint {
        LayerPaint {
            alpha: p.color.a,
            blender: p.blender.clone(),
            color_filter: p.color_filter.clone(),
            image_filter: None,
        }
    }
}

/// How exactly letters are placed and drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// For bitmaps and for tests: each call is drawn at once.
    Exact,
    /// For screens.
    Screen,
}

#[derive(Clone, Debug)]
struct State {
    matrix: Matrix,
    clip: ClipState,
    layer: Option<Below>,
}

/// What a layer needs when it ends.
#[derive(Clone, Debug)]
enum Below {
    /// A step of the same scene. `clip` is that of the time when the layer started.
    Step { push: usize, bounds: IRect, clip: ClipState, paint: Box<LayerPaint> },
    /// Pixels that were taken away.
    Aside(IRect),
    /// A scene of its own, because a filter reads pixels of other bands.
    Scene { index: usize, clip: ClipState, paint: Box<LayerPaint>, matrix: Matrix },
}

/// A canvas that records steps for the pixels of a target.
pub struct Painter {
    pub(crate) scene: Scene,
    /// Scenes below the current one, while filtered layers are open.
    below: Vec<Scene>,
    stack: Vec<State>,
    pub(crate) quality: Quality,
    /// Pictures of filtered layers are drawn with these threads.
    pub(crate) pool: &'static Pool,
    /// Layers that are open now.
    layers: usize,
    /// The bitmap that is drawn on, when it is locked while its own pixels could be read.
    pub(crate) target: Option<Bitmap>,
    /// The lamp for shadows of nodes.
    pub light: Light,
    /// Factor for the alpha of each call. Layers do not use it, because it is already in what is drawn on them.
    pub(super) fade: f32,
}

impl Painter {
    /// A canvas for the pixels of `info`. Only `clip` can be painted.
    pub fn new(info: &ImageInfo, clip: IRect) -> Painter {
        Painter::with_format(info.format, info.space, info.bounds(), clip)
    }

    pub(crate) fn with_format(format: PixelFormat, space: ColorSpace, bounds: IRect, clip: IRect) -> Painter {
        let state = State {
            matrix: Matrix::IDENTITY,
            clip: ClipState::new(bounds.intersect(&clip).union(&IRect::EMPTY)),
            layer: None,
        };
        Painter {
            scene: Scene::new(bounds, format, space),
            below: Vec::new(),
            stack: vec![state],
            quality: Quality::Screen,
            pool: Pool::global(),
            layers: 0,
            target: None,
            light: Light::default(),
            fade: 1.0,
        }
    }

    /// Removes all steps after they were drawn. The states stay.
    pub(crate) fn forget_steps(&mut self) {
        self.scene.clear();
        for s in &mut self.stack {
            s.clip.id = if s.clip.parts.is_empty() { Some(0) } else { None };
        }
    }

    fn top(&self) -> &State {
        self.stack.last().expect("the first state stays")
    }

    fn top_mut(&mut self) -> &mut State {
        self.stack.last_mut().expect("the first state stays")
    }

    /// True while a layer is open, so that the steps cannot be drawn yet.
    pub(crate) fn in_layer(&self) -> bool {
        self.layers > 0
    }

    pub fn matrix(&self) -> &Matrix {
        &self.top().matrix
    }

    pub fn set_matrix(&mut self, m: &Matrix) {
        self.top_mut().matrix = *m;
    }

    pub fn concat(&mut self, m: &Matrix) {
        let s = self.top_mut();
        s.matrix = s.matrix.concat(m);
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.concat(&Matrix::translate(dx, dy));
    }

    /// The number of states, one at the start.
    pub fn save_count(&self) -> usize {
        self.stack.len()
    }

    /// Returns the count to go back to.
    pub fn save(&mut self) -> usize {
        let s = self.top();
        let s = State { matrix: s.matrix, clip: s.clip.clone(), layer: None };
        self.stack.push(s);
        self.stack.len() - 1
    }

    /// False when there is nothing to restore.
    pub fn restore(&mut self) -> bool {
        if self.stack.len() <= 1 {
            return false;
        }
        let state = self.stack.pop().expect("there are two");
        let number = state.clip.id;
        match state.layer {
            None => {
                // The clip may have got its number while the inner state was in use.
                let outer = self.top_mut();
                if outer.clip.id.is_none()
                    && outer.clip.parts.len() == state.clip.parts.len()
                    && outer.clip.bounds == state.clip.bounds
                {
                    outer.clip.id = number;
                }
            }
            Some(b) => {
                self.layers -= 1;
                self.end_layer(b);
            }
        }
        true
    }

    pub fn restore_to_count(&mut self, count: usize) {
        while self.stack.len() > count.max(1) {
            self.restore();
        }
    }

    /// Paints everything up to the matching restore on a layer.
    pub fn save_layer(&mut self, bounds: Option<&Rect>, paint: &LayerPaint) -> usize {
        let count = self.save();
        self.layers += 1;
        let s = self.stack.last_mut().expect("the first state stays");
        let outer = s.clip.clone();
        let mut area = s.clip.bounds;
        if let Some(b) = bounds {
            area = area.intersect(&s.matrix.map_rect(b).round_out());
        }
        if let Some(f) = &paint.image_filter {
            // Pixels outside of the clip can come into view through the filter.
            let mut wide = f.needs(outer.bounds, &s.matrix);
            if let Some(b) = bounds {
                wide = wide.intersect(&s.matrix.map_rect(b).round_out());
            }
            let wide = wide.intersect(&self.scene.bounds.outset(FAR, FAR)).union(&IRect::EMPTY);
            let mut scene = Scene::new(wide, self.scene.layer_format(), self.scene.space);
            scene.items.push(clear(wide, self.scene.space));
            self.below.push(std::mem::replace(&mut self.scene, scene));
            let matrix = s.matrix;
            s.clip = ClipState::new(wide);
            let index = self.below.len() - 1;
            s.layer = Some(Below::Scene { index, clip: outer, paint: Box::new(paint.clone()), matrix });
            return count;
        }
        let area = area.union(&IRect::EMPTY);
        s.clip = ClipState::new(area);
        s.layer = Some(Below::Step {
            push: self.scene.items.len(),
            bounds: area,
            clip: outer,
            paint: Box::new(paint.clone()),
        });
        self.scene.items.push(Item::Push { bounds: area, end: 0 });
        count
    }

    /// `Canvas.saveUnclippedLayer`: the pixels in the bounds are away until the matching restore, which puts them below
    /// everything that was painted since then. Drawing is not limited to the bounds.
    pub fn save_behind(&mut self, bounds: &Rect) -> usize {
        let count = self.save();
        self.layers += 1;
        let s = self.stack.last_mut().expect("the first state stays");
        let area = s.matrix.map_rect(bounds).round_out().intersect(&s.clip.bounds).union(&IRect::EMPTY);
        s.layer = Some(Below::Aside(area));
        self.scene.items.push(Item::Aside(area));
        count
    }

    /// Goes back to a count that [`save_behind`](Self::save_behind) gave. Before that, `p` paints on the pixels in its
    /// bounds.
    pub fn restore_behind(&mut self, count: usize, p: &Paint) {
        self.restore_to_count(count + 1);
        if self.stack.len() != count + 1 {
            return;
        }
        if let Some(Below::Aside(area)) = self.top().layer
            && let Some(brush) = self.brush(p)
        {
            self.step(area, Geom::All, brush);
        }
        self.restore();
    }

    fn end_layer(&mut self, b: Below) {
        match b {
            Below::Aside(_) => self.scene.items.push(Item::Back),
            Below::Step { push, bounds, mut clip, paint } => {
                if self.scene.items.len() == push + 1 && keeps(&paint) {
                    // Nothing was painted.
                    self.scene.items.pop();
                    return;
                }
                let end = self.scene.items.len() as u32;
                if let Item::Push { end: e, .. } = &mut self.scene.items[push] {
                    *e = end;
                }
                let brush = self.layer_brush(&paint);
                let number = clip.number(&mut self.scene, &bounds);
                self.scene.items.push(Item::Pop { bounds, clip: number, brush });
                self.learn(&clip);
            }
            Below::Scene { index, clip, paint, matrix } => {
                debug_assert_eq!(index + 1, self.below.len());
                let outer = self.below.pop().expect("a filtered layer keeps its scene");
                let inner = std::mem::replace(&mut self.scene, outer);
                let wanted = clip.bounds;
                if wanted.is_empty() {
                    return;
                }
                let Some(filter) = &paint.image_filter else { return };
                let info = ImageInfo {
                    format: inner.format,
                    space: inner.space,
                    ..ImageInfo::rgba(inner.bounds.width().max(1) as u32, inner.bounds.height().max(1) as u32)
                };
                // The first step only clears.
                let picture =
                    if inner.items.len() <= 1 && filter.reach(IRect::EMPTY, &matrix) == Some(IRect::EMPTY) {
                        None
                    } else {
                        let inner = if inner.bounds.is_empty() {
                            // Filters that make their own picture still need an input.
                            let one = IRect::new(0, 0, 1, 1);
                            let mut scene = Scene::new(one, inner.format, inner.space);
                            scene.items.push(clear(one, inner.space));
                            scene
                        } else {
                            inner
                        };
                        draw(&inner, &info, self.pool)
                            .and_then(|p| filter.shader(&p, &Context { matrix, wanted, pool: self.pool }))
                    };
                let Some((shader, changed)) = picture else { return };
                let Some(source) = shader.prepare(&Matrix::IDENTITY, &self.scene.space, Color::BLACK) else {
                    return;
                };
                let mix = self.mix(&paint.blender);
                let brush =
                    Brush::new(source, false, paint.alpha, paint.color_filter.clone(), mix, self.scene.space);
                let bounds = if brush.keeps_dst() { changed.intersect(&wanted) } else { wanted };
                let mut clip = clip;
                self.push(bounds, &mut clip, Geom::All, brush);
                self.learn(&clip);
            }
        }
    }

    /// Remembers the number that a clip got.
    fn learn(&mut self, clip: &ClipState) {
        let s = self.top_mut();
        if s.clip.id.is_none() && s.clip.parts.len() == clip.parts.len() && s.clip.bounds == clip.bounds {
            s.clip.id = clip.id;
        }
    }

    fn layer_brush(&self, p: &LayerPaint) -> Brush {
        Brush::for_colors(p.alpha, p.color_filter.clone(), self.mix(&p.blender), self.scene.space)
    }

    pub(crate) fn mix(&self, b: &Blender) -> Mix {
        match b {
            Blender::Mode(m) => Mix::Mode(*m),
            Blender::Program(e) => match e.prepare(&Matrix::IDENTITY, &self.scene.space, Color::BLACK) {
                Some(p) => Mix::Program(Box::new(p)),
                None => Mix::Mode(BlendMode::SrcOver),
            },
        }
    }

    fn push(&mut self, bounds: IRect, clip: &mut ClipState, geom: Geom, brush: Brush) {
        let bounds = bounds.intersect(&clip.bounds);
        if !bounds.is_empty() {
            let clip = clip.number(&mut self.scene, &bounds);
            self.scene.items.push(Item::Draw { bounds, clip, geom, brush });
        }
    }

    /// Adds a step with the current clip.
    pub(crate) fn step(&mut self, bounds: IRect, geom: Geom, brush: Brush) {
        let s = self.stack.last_mut().expect("the first state stays");
        let bounds = bounds.intersect(&s.clip.bounds);
        if !bounds.is_empty() {
            let clip = s.clip.number(&mut self.scene, &bounds);
            self.scene.items.push(Item::Draw { bounds, clip, geom, brush });
        }
    }

    /// The pixels that can be painted now.
    pub fn device_clip(&self) -> IRect {
        self.top().clip.bounds
    }

    /// The clip in the space of the next drawing call. Empty when nothing can be painted.
    pub fn local_clip(&self) -> Rect {
        let s = self.top();
        if s.clip.bounds.is_empty() {
            return Rect::EMPTY;
        }
        // One pixel more, because anti-aliased edges reach beyond the shape.
        let b = s.clip.bounds.outset(1, 1).to_rect();
        s.matrix.invert().map_or(Rect::EMPTY, |m| m.map_rect(&b))
    }

    /// True when a shape with these bounds surely changes nothing.
    pub fn quick_reject(&self, r: &Rect) -> bool {
        let s = self.top();
        if s.clip.bounds.is_empty() || !r.is_finite() {
            return s.clip.bounds.is_empty();
        }
        !s.matrix.map_rect(r).round_out().intersects(&s.clip.bounds)
    }

    pub fn clip_is_empty(&self) -> bool {
        self.top().clip.bounds.is_empty()
    }

    /// Both functions return whether something can still be painted.
    pub fn clip_rect(&mut self, r: &Rect, difference: bool) -> bool {
        let s = self.top_mut();
        let m = s.matrix;
        s.clip.rect(r, &m, difference, false);
        !s.clip.bounds.is_empty()
    }

    pub fn clip_path(&mut self, p: &Path, difference: bool) -> bool {
        let s = self.top_mut();
        let m = s.matrix;
        s.clip.path(p, &m, difference, true);
        !s.clip.bounds.is_empty()
    }

    pub fn clip_rrect(&mut self, r: &RRect, difference: bool) -> bool {
        let s = self.top_mut();
        let m = s.matrix;
        s.clip.rrect(r, &m, difference, true);
        !s.clip.bounds.is_empty()
    }

    /// Everything can be painted again, or the whole layer when one is open. Old apps do this with
    /// `Region.Op.REPLACE`.
    pub fn reset_clip(&mut self) {
        let layer = self.stack.iter().rev().find_map(|s| match s.layer.as_ref()? {
            Below::Step { bounds, .. } => Some(ClipState::new(*bounds)),
            Below::Scene { .. } => Some(ClipState::new(self.scene.bounds)),
            Below::Aside(_) => None,
        });
        let clip = layer.unwrap_or_else(|| self.stack[0].clip.clone());
        self.top_mut().clip = clip;
    }

    /// The colours for a shape. `None` when a shader cannot be drawn.
    pub(crate) fn brush(&self, p: &Paint) -> Option<Brush> {
        self.brush_with(p, p.shader.as_ref().map(|s| self.prepare(s, self.matrix(), p.color)))
    }

    pub(crate) fn prepare(&self, s: &Shader, m: &Matrix, color: Color) -> Option<Prepared> {
        match self.target.as_ref().and_then(|t| s.detached(t)) {
            Some(copy) => copy.prepare(m, &self.scene.space, color),
            None => s.prepare(m, &self.scene.space, color),
        }
    }

    /// The same with a shader that is ready, or `Some(None)` for one that cannot be drawn.
    pub(crate) fn brush_with(&self, p: &Paint, shader: Option<Option<Prepared>>) -> Option<Brush> {
        let space = self.scene.space;
        let mix = self.mix(&p.blender);
        Some(match shader {
            Some(s) => {
                let opaque = p.shader.as_ref().is_some_and(|s| s.is_opaque());
                Brush::new(s?, opaque, p.color.a * self.fade, p.color_filter.clone(), mix, space)
            }
            None => {
                let c = crate::color::Xform::new(&ColorSpace::SRGB, &space).color(p.color);
                let c = Prepared::Color(c.premultiplied());
                Brush::new(c, p.color.is_opaque(), self.fade, p.color_filter.clone(), mix, space)
            }
        })
    }

    /// Format and colour space of pictures that are drawn on this canvas later.
    pub(crate) fn layer_info(&self) -> ImageInfo {
        ImageInfo { format: self.scene.layer_format(), space: self.scene.space, ..ImageInfo::rgba(0, 0) }
    }

    /// Runs a filter on a bitmap. `wanted` are the pixels of the result that can be seen.
    pub(crate) fn filtered(&self, b: &Bitmap, filter: &ImageFilter, wanted: IRect) -> Option<Placed> {
        let (src, wanted) = filter_input(b, filter, wanted)?;
        filter.run(&src, &Context { matrix: Matrix::IDENTITY, wanted, pool: self.pool })
    }

    /// The same result as a shader, for a canvas that moves it only by whole pixels. The rectangle is the part that shows
    /// something.
    pub(crate) fn filtered_shader(
        &self,
        b: &Bitmap,
        filter: &ImageFilter,
        wanted: IRect,
    ) -> Option<(Shader, IRect)> {
        let (src, wanted) = filter_input(b, filter, wanted)?;
        filter.shader(&src, &Context { matrix: Matrix::IDENTITY, wanted, pool: self.pool })
    }

    /// Draws the steps on a part of a bitmap that was made for them.
    pub(crate) fn draw_on(&self, b: &Bitmap, part: IRect) {
        let stride = b.stride();
        super::Renderer::new(self.pool).draw(self, b.write().bytes_mut(), stride, &[part]);
    }

    /// Fills everything that the clip allows.
    pub fn draw_paint(&mut self, p: &Paint) {
        if let Some(b) = self.brush(p) {
            self.step(self.device_clip(), Geom::All, b);
        }
    }

    pub fn draw_color(&mut self, c: Color, mode: BlendMode) {
        self.draw_paint(&Paint { color: c, ..Paint::default() }.with_blend(mode));
    }
}

/// Pixels outside of the target that a filtered layer may draw.
const FAR: i32 = 2048;

/// Whether a layer with this paint changes nothing where nobody has painted on it.
pub(super) fn keeps(p: &LayerPaint) -> bool {
    matches!(&p.blender, Blender::Mode(m) if m.transparent_keeps_dst())
        && p.color_filter.as_ref().is_none_or(|f| f.color(Color::TRANSPARENT).a <= 0.0)
}

/// The picture for a filter, and those of the wanted pixels that it can change.
fn filter_input(b: &Bitmap, filter: &ImageFilter, wanted: IRect) -> Option<(Placed, IRect)> {
    let all = b.info().bounds();
    let wanted = match filter.reach(all, &Matrix::IDENTITY) {
        Some(r) => r.intersect(&wanted),
        None => wanted.intersect(&all.outset(FAR, FAR)),
    };
    (!wanted.is_empty()).then(|| (Placed { bitmap: b.clone(), x: 0, y: 0 }, wanted))
}

/// The step that makes all pixels transparent.
fn clear(bounds: IRect, space: ColorSpace) -> Item {
    let nothing = Prepared::Color([0.0; 4]);
    let brush = Brush::new(nothing, false, 1.0, None, Mix::Mode(BlendMode::Src), space);
    Item::Draw { bounds, clip: 0, geom: Geom::All, brush }
}
