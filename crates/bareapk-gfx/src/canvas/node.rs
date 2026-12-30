//! `RenderNode`: a display list with properties that can change without recording it again.

use std::sync::Arc;

use parking_lot::Mutex;

use super::difference::{self, Versions};
use super::op::{DisplayList, Op};
use super::stretch::Stretch;
use super::{Blender, LayerPaint, Painter, dark};
use crate::animation::{Endings, NodeAnimator};
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::{Color, ColorFilter};
use crate::filter::{ImageFilter, Light};
use crate::geom::{Camera, IRect, Matrix, RRect, Rect};
use crate::path::{Path, PathOp};

/// The shape that casts a shadow and that can cut the content.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Outline {
    /// None was set.
    #[default]
    None,
    Empty,
    Round {
        rect: Rect,
        radius: f32,
        alpha: f32,
    },
    Path {
        path: Arc<Path>,
        alpha: f32,
    },
}

impl Outline {
    pub fn alpha(&self) -> f32 {
        match self {
            Outline::Round { alpha, .. } | Outline::Path { alpha, .. } => *alpha,
            _ => 0.0,
        }
    }

    fn rounded(&self) -> Option<RRect> {
        match self {
            Outline::Round { rect, radius, .. } => Some(RRect::new(*rect, *radius, *radius)),
            _ => None,
        }
    }

    pub fn path(&self) -> Option<Arc<Path>> {
        match self {
            Outline::Round { .. } => self.rounded().map(|r| Arc::new(Path::from_rrect(&r))),
            Outline::Path { path, .. } => Some(path.clone()),
            _ => None,
        }
    }
}

/// `View.LAYER_TYPE_*`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayerType {
    #[default]
    None,
    Software,
    Hardware,
}

/// Everything that a node has besides its content.
#[derive(Clone, Debug)]
pub struct Properties {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub alpha: f32,
    pub elevation: f32,
    pub translation: [f32; 3],
    pub rotation: f32,
    pub rotation_x: f32,
    pub rotation_y: f32,
    pub scale: [f32; 2],
    /// `None` is the middle of the node.
    pub pivot: Option<(f32, f32)>,
    /// Inches from the screen to the eye, negative as in Android.
    pub camera_distance: f32,
    pub static_matrix: Option<Matrix>,
    pub animation_matrix: Option<Matrix>,
    pub clip_to_bounds: bool,
    pub clip_bounds: Option<Rect>,
    pub clip_to_outline: bool,
    pub outline: Outline,
    /// Centre and radius of a circle that shows the content.
    pub reveal: Option<(f32, f32, f32)>,
    pub ambient_color: Color,
    pub spot_color: Color,
    /// Parts of the content can lie on each other, so that alpha needs a layer. Without it each call gets the alpha.
    pub overlapping: bool,
    pub project_backwards: bool,
    pub projection_receiver: bool,
    pub layer: LayerType,
    /// How the layer is drawn, without the alpha of the node.
    pub layer_paint: LayerPaint,
    pub effect: Option<Arc<ImageFilter>>,
    pub stretch: Stretch,
    /// A dark theme may change the colours of the node and of those in it.
    pub may_get_dark: bool,
    /// The node lies behind others.
    pub background: bool,
}

impl Default for Properties {
    fn default() -> Properties {
        Properties {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
            alpha: 1.0,
            elevation: 0.0,
            translation: [0.0; 3],
            rotation: 0.0,
            rotation_x: 0.0,
            rotation_y: 0.0,
            scale: [1.0; 2],
            pivot: None,
            camera_distance: -8.0,
            static_matrix: None,
            animation_matrix: None,
            clip_to_bounds: true,
            clip_bounds: None,
            clip_to_outline: false,
            outline: Outline::None,
            reveal: None,
            ambient_color: Color::BLACK,
            spot_color: Color::BLACK,
            overlapping: false,
            project_backwards: false,
            projection_receiver: false,
            layer: LayerType::None,
            layer_paint: LayerPaint::default(),
            effect: None,
            stretch: Stretch::default(),
            may_get_dark: true,
            background: false,
        }
    }
}

/// Values nearer to zero than this count as zero.
const NEARLY: f32 = 0.001;

impl Properties {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32)
    }

    /// The height above the parent.
    pub fn z(&self) -> f32 {
        self.elevation + self.translation[2]
    }

    pub fn pivot(&self) -> (f32, f32) {
        self.pivot.unwrap_or((self.width() as f32 * 0.5, self.height() as f32 * 0.5))
    }

    /// Moves, turns and scales, without the position in the parent.
    pub fn transform(&self) -> Matrix {
        let (px, py) = self.pivot();
        let [tx, ty, _] = self.translation;
        let scale = Matrix::scale(self.scale[0], self.scale[1]).around(px, py);
        if self.rotation_x.abs() < NEARLY && self.rotation_y.abs() < NEARLY {
            let turn = if self.rotation == 0.0 {
                Matrix::IDENTITY
            } else {
                Matrix::rotate(self.rotation).around(px, py)
            };
            let scale = if self.scale == [1.0; 2] { Matrix::IDENTITY } else { scale };
            return Matrix::translate(tx, ty).concat(&turn).concat(&scale);
        }
        let mut camera = Camera::default();
        camera.set_location(0.0, 0.0, self.camera_distance);
        camera.rotate_x(self.rotation_x);
        camera.rotate_y(self.rotation_y);
        camera.rotate_z(-self.rotation);
        Matrix::translate(px + tx, py + ty)
            .concat(&camera.matrix())
            .concat(&Matrix::translate(-px, -py))
            .concat(&scale)
    }

    /// From the space of the node to that of its parent.
    pub fn matrix(&self) -> Matrix {
        let mut m = Matrix::translate(self.left as f32, self.top as f32);
        if let Some(s) = self.static_matrix.or(self.animation_matrix) {
            m = m.concat(&s);
        }
        m.concat(&self.transform())
    }

    /// The rectangle of both kinds of clip bounds, when there is one.
    fn clip_rect(&self, to_bounds: bool) -> Option<Rect> {
        match (to_bounds, &self.clip_bounds) {
            (true, Some(c)) => Some(self.bounds().intersect(c)),
            (true, None) => Some(self.bounds()),
            (false, c) => *c,
        }
    }

    /// The content must be drawn on a picture of its own.
    fn needs_picture(&self) -> bool {
        self.effect.is_some() || self.stretch.is_active() || self.layer == LayerType::Hardware
    }

    fn is_visible(&self) -> bool {
        self.alpha > 0.0 && self.scale[0] != 0.0 && self.scale[1] != 0.0
    }
}

/// The two sides of a node: apps change the first one, frames show the second one.
#[derive(Debug, Default)]
struct State {
    staged: Properties,
    staged_list: Option<Arc<DisplayList>>,
    changed: bool,
    list_changed: bool,
    shown: Properties,
    list: Option<Arc<DisplayList>>,
    /// What the calls of the list with pictures looked like when a frame drew them first.
    versions: Versions,
    /// The picture of a node that is a layer.
    picture: Option<Picture>,
    animators: Vec<Arc<NodeAnimator>>,
    /// Those that the next frame takes over.
    new_animators: Vec<Arc<NodeAnimator>>,
    /// The next frame ends all animators.
    stops: bool,
    /// Frames say where the node is.
    observed: bool,
}

#[derive(Debug)]
struct Picture {
    bitmap: Bitmap,
    /// The part that is out of date, in the space of the node.
    dirty: Rect,
}

/// How a frame goes through the nodes.
#[derive(Clone, Copy)]
struct Turn {
    nanos: i64,
    /// The frame takes over what the app has changed.
    take: bool,
    /// New content gets a dark look.
    dark: bool,
}

/// A display list with properties. Nodes form a tree, because lists contain nodes.
#[derive(Debug)]
pub struct Node {
    name: String,
    state: Mutex<State>,
}

impl Node {
    pub fn new(name: &str) -> Arc<Node> {
        Arc::new(Node { name: name.to_owned(), state: Mutex::default() })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Reads properties as the app last set them.
    pub fn read<R>(&self, f: impl FnOnce(&Properties) -> R) -> R {
        f(&self.state.lock().staged)
    }

    /// Changes properties. The next frame shows them.
    pub fn update<R>(&self, f: impl FnOnce(&mut Properties) -> R) -> R {
        let mut s = self.state.lock();
        s.changed = true;
        f(&mut s.staged)
    }

    /// The content that the next frame takes over is behind other nodes. This changes nothing else.
    pub(super) fn mark_background(&self) {
        self.state.lock().staged.background = true;
    }

    /// Changes what the app reads, but not what frames show. Animators do this with the values that they lead to.
    pub(crate) fn stage(&self, f: impl FnOnce(&mut Properties)) {
        f(&mut self.state.lock().staged);
    }

    /// Lets an animator change the node from the next frame on.
    pub fn add_animator(&self, a: Arc<NodeAnimator>) {
        let mut s = self.state.lock();
        if s.animators.iter().chain(&s.new_animators).any(|b| Arc::ptr_eq(&a, b)) {
            return;
        }
        // Values that no frame has shown yet are the start.
        let staged = s.changed.then(|| s.staged.clone());
        s.new_animators.push(a.clone());
        drop(s);
        a.attach(staged.as_ref());
        if a.is_started() {
            a.reach_goal(self);
        }
    }

    /// Ends animators that no frame has taken over yet.
    pub fn end_new_animators(&self) -> Endings {
        let all = std::mem::take(&mut self.state.lock().new_animators);
        let mut out = Endings::default();
        all.iter().for_each(|a| a.stop(&mut out));
        out
    }

    /// Ends all animators with the next frame.
    pub fn stop_animators(&self) {
        self.state.lock().stops = true;
    }

    /// Whether [`Changes::places`] has the node.
    pub fn observe(&self, on: bool) {
        self.state.lock().observed = on;
    }

    /// Replaces the content. `None` removes it.
    pub fn set_list(&self, list: Option<DisplayList>) {
        let mut s = self.state.lock();
        s.staged_list = list.map(Arc::new);
        s.list_changed = true;
    }

    /// The bytes of the node and its content.
    pub fn size(&self) -> usize {
        size_of::<Node>() + self.state.lock().staged_list.as_ref().map_or(0, |l| l.size())
    }

    pub fn has_list(&self) -> bool {
        self.state.lock().staged_list.is_some()
    }

    /// Takes over what the app changed and finds out what has to be drawn again. This is the only moment when the
    /// app must not change nodes. `nanos` is the time of the frame.
    pub fn sync(self: &Arc<Node>, nanos: i64) -> Changes {
        self.sync_from_root(Turn { nanos, take: true, dark: false })
    }

    /// Does the same, and gives new content a dark look.
    pub fn sync_dark(self: &Arc<Node>, nanos: i64) -> Changes {
        self.sync_from_root(Turn { nanos, take: true, dark: true })
    }

    /// Moves animations on without the changes of the app, which can go on with its own work.
    pub fn sync_animations(self: &Arc<Node>, nanos: i64) -> Changes {
        self.sync_from_root(Turn { nanos, take: false, dark: false })
    }

    fn sync_from_root(self: &Arc<Node>, turn: Turn) -> Changes {
        let mut out = Changes::default();
        let mut path = vec![Frame { node: None, matrix: Matrix::IDENTITY, dirty: Rect::EMPTY }];
        self.sync_in(turn, &mut path, &mut out);
        out.damage = path[0].dirty;
        out
    }

    fn sync_in(self: &Arc<Node>, turn: Turn, path: &mut Vec<Frame>, out: &mut Changes) {
        const MILLI: i64 = 1_000_000;
        out.nodes += 1;
        let mut s = self.state.lock();
        let turn = Turn { dark: turn.dark && s.staged.may_get_dark, ..turn };
        let Turn { nanos, take, dark } = turn;
        if take {
            let new = std::mem::take(&mut s.new_animators);
            s.animators.extend(new);
            if std::mem::take(&mut s.stops) {
                std::mem::take(&mut s.animators).iter().for_each(|a| a.stop(&mut out.endings));
            }
        }
        let changed = take && s.changed;
        let had_list = s.list.is_some();
        let mut dirty = Rect::EMPTY;
        // The list of before, and where it could paint.
        let mut replaced = None;
        let around = |p: &Properties, list: bool| {
            if !list && p.stretch == Stretch::default() {
                Rect::EMPTY
            } else if p.clip_to_bounds {
                p.bounds()
            } else {
                HUGE
            }
        };
        if changed || !s.animators.is_empty() {
            // Where it was and where it will be.
            let old = around(&s.shown, had_list);
            if !old.is_empty() && s.shown.is_visible() {
                let m = s.shown.matrix();
                let p = path.last_mut().expect("the root frame stays");
                p.dirty = p.dirty.union(&shadowed(&s.shown, &old, &m));
            }
            let State { shown, staged, animators, .. } = &mut *s;
            if changed {
                shown.clone_from(staged);
            }
            animators.retain(|a| !a.frame(shown, nanos / MILLI, take, &mut out.endings));
            out.animates |= animators.iter().any(|a| a.is_started());
            if changed {
                s.changed = false;
            }
            dirty = around(&s.shown, had_list || s.staged_list.is_some());
        }
        if take && s.list_changed {
            s.list_changed = false;
            let old = around(&s.shown, had_list);
            replaced = Some((s.list.take(), std::mem::take(&mut s.versions), old));
            s.list = s.staged_list.clone();
            if let Some(list) = s.list.as_deref().filter(|_| dark) {
                let look = dark::look_of(list, s.staged.background);
                s.list = Some(Arc::new(dark::recolor(list, look)));
            }
        }
        let (list, shown, observed) = (s.list.clone(), s.shown.clone(), s.observed);
        drop(s);
        let receives = list.as_ref().is_some_and(|l| l.receiver().is_some());
        path.push(Frame { node: Some(receives), matrix: shown.matrix(), dirty: Rect::EMPTY });
        if observed {
            let m = path.iter().fold(Matrix::IDENTITY, |m, f| m.concat(&f.matrix));
            out.places.push((self.clone(), m.map_rect(&shown.bounds())));
        }
        if let Some(list) = &list {
            for (index, m) in &list.nodes {
                if let Op::Node(child) = &list.ops[*index] {
                    path.push(Frame { node: None, matrix: *m, dirty: Rect::EMPTY });
                    child.sync_in(turn, path, out);
                    pop(path);
                }
            }
        }
        // The part of the own content that looks different.
        let mut content = Rect::EMPTY;
        if let Some(list) = list.as_ref().filter(|l| l.live) {
            for op in &list.ops {
                if let Op::Live(l) = op {
                    if l.advance(nanos, take) && replaced.is_none() {
                        content = around(&shown, true);
                    }
                    out.animates |= l.is_running();
                }
            }
        }
        if let Some((old, versions, area)) = replaced {
            let now = list.as_deref().map(difference::versions).unwrap_or_default();
            let part = match (&old, &list) {
                (Some(old), Some(new)) if !receives => {
                    let clip = if shown.clip_to_bounds { shown.bounds() } else { HUGE };
                    difference::difference((old, &versions), (new, &now), clip)
                }
                _ => None,
            };
            content = part.unwrap_or_else(|| {
                let all = area.union(&around(&shown, list.is_some()));
                // Without a list there is no shadow either.
                dirty = dirty.union(&all);
                all
            });
            self.state.lock().versions = now;
        } else if !content.is_empty() {
            self.state.lock().versions = list.as_deref().map(difference::versions).unwrap_or_default();
        }
        let frame = path.last_mut().expect("pushed above");
        let inner = frame.dirty.union(&content);
        frame.dirty = inner;
        if !inner.is_empty()
            && let Some(p) = &mut self.state.lock().picture
        {
            p.dirty = p.dirty.union(&inner.intersect(&shown.bounds()));
        }
        // Effects spread a change over the whole node.
        if shown.needs_picture() && (shown.effect.is_some() || shown.stretch.is_active()) && !inner.is_empty()
        {
            frame.dirty = HUGE;
        }
        frame.dirty = frame.dirty.union(&dirty);
        if !shown.is_visible() {
            path.pop();
            return;
        }
        if shown.clip_to_bounds && !dirty.is_empty() {
            // The shadow lies outside of the bounds.
            let grown = shadowed(&shown, &dirty, &Matrix::IDENTITY);
            frame.dirty = frame.dirty.intersect(&shown.bounds()).union(&grown);
        } else if shown.clip_to_bounds {
            frame.dirty = frame.dirty.intersect(&shown.bounds());
        }
        if shown.project_backwards {
            project(path);
            return;
        }
        pop(path);
    }

    /// Draws the node with its properties, as the last [`Node::sync`] left them.
    pub fn draw(&self, c: &mut Painter) {
        let (p, list) = self.snapshot();
        // The receiver draws projected nodes.
        if let Some(list) = list.filter(|_| !p.project_backwards) {
            self.draw_with(c, &p, &list);
        }
    }

    fn snapshot(&self) -> (Properties, Option<Arc<DisplayList>>) {
        let s = self.state.lock();
        (s.shown.clone(), s.list.clone())
    }

    fn draw_with(&self, c: &mut Painter, p: &Properties, list: &Arc<DisplayList>) {
        if !p.is_visible() || (p.clip_to_bounds && p.bounds().is_empty()) {
            return;
        }
        let outer = c.save();
        c.concat(&p.matrix());
        self.draw_content(c, p, list);
        c.restore_to_count(outer);
    }

    /// Clips, layers and the list. The matrix of the node is already applied.
    fn draw_content(&self, c: &mut Painter, p: &Properties, list: &Arc<DisplayList>) {
        let picture = p.needs_picture();
        let mut to_bounds = p.clip_to_bounds;
        if picture && p.layer == LayerType::Hardware {
            // A layer has the size of the node.
            to_bounds = true;
        }
        if let Some((x, y, r)) = p.reveal {
            let mut circle = Path::new();
            circle.add_circle(crate::geom::pt(x, y), r, Default::default());
            c.clip_path(&circle, false);
        } else if p.clip_to_outline {
            if let Some(r) = p.outline.rounded() {
                c.clip_rrect(&r, false);
            } else if let Some(o) = p.outline.path() {
                c.clip_path(&o, false);
            } else {
                c.clip_rect(&Rect::EMPTY, false);
            }
        }
        let grows = p.effect.is_some() || p.stretch.is_active();
        if let Some(r) = p.clip_rect(to_bounds && !grows).filter(|_| !(grows && !p.clip_to_bounds)) {
            c.clip_rect(&r, false);
        } else if grows && p.clip_to_bounds {
            c.clip_rect(&p.bounds(), false);
        }
        if c.clip_is_empty() {
            return;
        }
        if picture {
            self.draw_picture(c, p, list);
            return;
        }
        if p.alpha < 1.0 {
            if !p.overlapping {
                let outer = c.fade;
                c.fade *= p.alpha;
                draw_list(c, list, p.outline.path().as_deref());
                c.fade = outer;
                return;
            }
            let bounds = p.clip_to_bounds.then(|| p.bounds());
            c.save_layer(bounds.as_ref(), &LayerPaint { alpha: p.alpha, ..LayerPaint::default() });
            draw_list(c, list, p.outline.path().as_deref());
            c.restore();
            return;
        }
        draw_list(c, list, p.outline.path().as_deref());
    }

    /// Draws the node as a picture that is kept while the content stays the same.
    fn draw_picture(&self, c: &mut Painter, p: &Properties, list: &Arc<DisplayList>) {
        let (w, h) = (p.width().max(0) as u32, p.height().max(0) as u32);
        if w == 0 || h == 0 {
            return;
        }
        let paint =
            LayerPaint { alpha: p.alpha * p.layer_paint.alpha, image_filter: None, ..p.layer_paint.clone() };
        let bitmap = self.picture(c, w, h, list, p.outline.path().as_deref());
        let Some(bitmap) = bitmap else {
            // Too large for a picture.
            c.save_layer(Some(&p.bounds()), &paint);
            draw_list(c, list, p.outline.path().as_deref());
            c.restore();
            return;
        };
        let mut drawn = super::Paint {
            anti_alias: !c.matrix().rect_stays_rect(),
            color: Color::BLACK.with_alpha(paint.alpha),
            blender: paint.blender.clone(),
            color_filter: paint.color_filter.clone(),
            ..super::Paint::default()
        };
        let bounds = p.bounds();
        if let Some(e) = &p.effect {
            let wanted = c.local_clip().round_out();
            let [dx, dy] = [2, 5].map(|i| c.matrix().0[i]);
            if c.matrix().is_translate() && dx.fract() == 0.0 && dy.fract() == 0.0 && !p.stretch.is_active() {
                if let Some((shader, changed)) = c.filtered_shader(&bitmap, e, wanted) {
                    drawn.shader = Some(Arc::new(shader));
                    c.draw_rect(&changed.to_rect(), &drawn);
                }
                return;
            }
            if let Some(placed) = c.filtered(&bitmap, e, wanted) {
                let r = placed.bounds().to_rect();
                if p.stretch.is_active() {
                    drawn.shader = p
                        .stretch
                        .shader(
                            bounds.width(),
                            bounds.height(),
                            placed.shader(crate::shader::TileMode::Decal),
                        )
                        .map(Arc::new);
                    c.draw_rect(&r, &drawn);
                } else {
                    c.draw_bitmap(&placed.bitmap, r.left, r.top, &drawn);
                }
            }
            return;
        }
        if p.stretch.is_active() {
            let content = crate::shader::Shader::Image {
                bitmap,
                tile: (crate::shader::TileMode::Clamp, crate::shader::TileMode::Clamp),
                filter: crate::shader::Filter::Linear,
                local: Matrix::IDENTITY,
            };
            drawn.shader = p.stretch.shader(bounds.width(), bounds.height(), content).map(Arc::new);
            c.draw_rect(&bounds, &drawn);
            return;
        }
        c.draw_bitmap(&bitmap, 0.0, 0.0, &drawn);
    }

    fn picture(
        &self,
        c: &Painter,
        w: u32,
        h: u32,
        list: &Arc<DisplayList>,
        outline: Option<&Path>,
    ) -> Option<Bitmap> {
        const MOST: u32 = 8192;
        if w > MOST || h > MOST {
            return None;
        }
        let info = ImageInfo { width: w, height: h, ..c.layer_info() };
        let mut s = self.state.lock();
        let all = info.bounds().to_rect();
        let mut p = match s.picture.take().filter(|p| *p.bitmap.info() == info) {
            Some(p) => p,
            None => Picture { bitmap: Bitmap::new(info)?, dirty: all },
        };
        // Drawing the content locks other nodes and also this one, when it is a projection receiver.
        drop(s);
        let part = p.dirty.intersect(&all).round_out().intersect(&info.bounds());
        if !part.is_empty() {
            let mut inner = Painter::new(&info, part);
            inner.light = c.light;
            inner.draw_color(Color::TRANSPARENT, crate::raster::BlendMode::Src);
            draw_list(&mut inner, list, outline);
            inner.draw_on(&p.bitmap, part);
        }
        p.dirty = Rect::EMPTY;
        let bitmap = p.bitmap.clone();
        s = self.state.lock();
        s.picture = Some(p);
        Some(bitmap)
    }

    /// The shadow of the node. The matrix is that of the place in the parent.
    fn draw_shadow(&self, c: &mut Painter, light: &Light) {
        let (p, list) = self.snapshot();
        let alpha = p.alpha * p.outline.alpha();
        if list.is_none() || alpha <= 0.0 || !p.is_visible() {
            return;
        }
        let Some(mut path) = p.outline.path() else { return };
        let mut rounded = p.outline.rounded();
        let mut cut = |by: &Path| {
            path = Arc::new(Path::op(&path, by, PathOp::Intersect).unwrap_or_default());
            rounded = None;
        };
        if let Some(r) = &p.clip_bounds {
            if r.is_empty() {
                return;
            }
            if !r.contains(&p.outline.path().map_or(Rect::EMPTY, |o| o.bounds())) {
                cut(&Path::from_rect(*r));
            }
        }
        if let Some((x, y, r)) = p.reveal {
            let mut circle = Path::new();
            circle.add_circle(crate::geom::pt(x, y), r, Default::default());
            cut(&circle);
        }
        if path.is_empty() {
            return;
        }
        c.save();
        c.concat(&p.matrix());
        let colors = (
            p.ambient_color.with_alpha(p.ambient_color.a * light.ambient_alpha * alpha),
            p.spot_color.with_alpha(p.spot_color.a * light.spot_alpha * alpha),
        );
        c.draw_shadow(&path, rounded.as_ref(), p.z(), light, colors, alpha < 1.0);
        c.restore();
    }

    fn z(&self) -> f32 {
        self.state.lock().shown.z()
    }

    /// The colour filter of the layer, for tests and dumps.
    pub fn layer_filter(&self) -> Option<Arc<ColorFilter>> {
        self.read(|p| p.layer_paint.color_filter.clone())
    }

    /// The blend mode of the layer.
    pub fn layer_blender(&self) -> Blender {
        self.read(|p| p.layer_paint.blender.clone())
    }
}

/// What a frame has to do.
#[derive(Debug, Default)]
pub struct Changes {
    /// In the space of the parent of the root. Empty when nothing changed.
    pub damage: Rect,
    /// Something wants another frame soon.
    pub animates: bool,
    /// Animations that are over. Call them after the frame.
    pub endings: Endings,
    /// Where the observed nodes are, in the space of the root.
    pub places: Vec<(Arc<Node>, Rect)>,
    pub nodes: usize,
}

impl Changes {
    /// The damaged pixels on a target.
    pub fn pixels(&self, target: IRect) -> IRect {
        let r = self.damage.round_out().intersect(&target);
        if r.is_empty() { IRect::EMPTY } else { r }
    }
}

/// Larger than every screen.
const HUGE: Rect = Rect::new(-16777216.0, -16777216.0, 16777216.0, 16777216.0);

/// One step on the way from the root to a node.
struct Frame {
    /// For nodes: whether it receives projections.
    node: Option<bool>,
    matrix: Matrix,
    dirty: Rect,
}

fn map(m: &Matrix, r: &Rect) -> Rect {
    if r.is_empty() {
        Rect::EMPTY
    } else if m.has_perspective() {
        HUGE
    } else {
        m.map_rect(r)
    }
}

/// Moves the damage of the last frame into the one before.
fn pop(path: &mut Vec<Frame>) {
    if path.len() < 2 {
        return;
    }
    let f = path.pop().expect("there are two");
    let to = path.last_mut().expect("there is one");
    to.dirty = to.dirty.union(&map(&f.matrix, &f.dirty));
}

/// Damage of a projected node shows on the nearest receiver above its parent.
fn project(path: &mut Vec<Frame>) {
    let f = path.pop().expect("the node was pushed");
    let mut dirty = map(&f.matrix, &f.dirty);
    let mut parents = 0;
    for g in path.iter_mut().rev() {
        if let Some(receiver) = g.node {
            parents += 1;
            if receiver && parents > 1 {
                g.dirty = g.dirty.union(&dirty);
                return;
            }
        }
        dirty = map(&g.matrix, &dirty);
    }
}

/// The bounds of a node with its shadow.
fn shadowed(p: &Properties, r: &Rect, m: &Matrix) -> Rect {
    let z = p.z();
    if z <= 0.0 || p.outline.alpha() <= 0.0 {
        return map(m, r);
    }
    let shape = p.outline.path().map_or(Rect::EMPTY, |o| o.bounds());
    let k = 1.0 / m.min_scale(crate::geom::Point::ZERO).max(0.01);
    // Light falls from above, so the shadow reaches farther down than up, but never farther than this.
    let reach = z * 4.0 * k;
    map(m, &r.union(&shape.outset(reach, reach)))
}

/// Plays a list with the order of heights and with projected nodes. `outline` is that of the owner of the list.
fn draw_list(c: &mut Painter, list: &DisplayList, outline: Option<&Path>) {
    let base = *c.matrix();
    let count = c.save();
    let receiver = list.receiver();
    let mut i = 0;
    while let Some(op) = list.ops.get(i) {
        match op {
            Op::ZOrder(true) => {
                i = draw_by_height(c, list, i + 1, &base, count);
                continue;
            }
            op => op.play_in_list(c, &base, count),
        }
        if receiver == Some(i) {
            // Projected nodes lie on the background of the receiver.
            let outer = c.save();
            c.set_matrix(&base);
            if let Some(o) = outline {
                c.clip_path(o, false);
            }
            draw_projected(c, list, 0);
            c.restore_to_count(outer);
        }
        i += 1;
    }
    c.restore_to_count(count);
}

/// Draws the nodes below a list that are projected on its receiver. Direct children cannot be projected on their
/// own parent.
fn draw_projected(c: &mut Painter, list: &DisplayList, level: usize) {
    if level > 0 && list.receiver().is_some() {
        // Deeper ones belong to the receiver in this list. Only its direct children are left.
        for (n, m, p, l) in list.children() {
            if p.project_backwards {
                let outer = c.save();
                c.concat(&m);
                n.draw_with(c, &p, &l);
                c.restore_to_count(outer);
            }
        }
        return;
    }
    for (n, m, p, l) in list.children() {
        let outer = c.save();
        c.concat(&m);
        if p.project_backwards && level > 0 {
            n.draw_with(c, &p, &l);
        }
        c.concat(&p.matrix());
        draw_projected(c, &l, level + 1);
        c.restore_to_count(outer);
    }
}

impl DisplayList {
    /// The call that draws the node on which others are projected.
    fn receiver(&self) -> Option<usize> {
        let found = self.nodes.iter().find(|(i, _)| match &self.ops[*i] {
            Op::Node(n) => n.state.lock().staged.projection_receiver,
            _ => false,
        });
        found.map(|f| f.0)
    }

    /// The nodes with their places, properties and lists.
    fn children(&self) -> impl Iterator<Item = (&Arc<Node>, Matrix, Properties, Arc<DisplayList>)> {
        self.nodes.iter().filter_map(|(i, m)| match &self.ops[*i] {
            Op::Node(n) => {
                let (p, list) = n.snapshot();
                Some((n, *m, p, list?))
            }
            _ => None,
        })
    }
}

/// Draws the nodes from `start` to the end of the section in the order of their height, with shadows. Other calls
/// run in place. Returns the index after the section. `count` is the number of states before the list.
fn draw_by_height(c: &mut Painter, list: &DisplayList, start: usize, base: &Matrix, count: usize) -> usize {
    let end = list.ops[start..]
        .iter()
        .position(|op| matches!(op, Op::ZOrder(false)))
        .map_or(list.ops.len(), |n| start + n);
    let mut raised: Vec<(f32, &Arc<Node>, Matrix)> = Vec::new();
    for (index, m) in list.nodes.iter().filter(|n| (start..end).contains(&n.0)) {
        if let Op::Node(n) = &list.ops[*index] {
            let z = n.z();
            if z.abs() > NEARLY {
                raised.push((z, n, *m));
            }
        }
    }
    raised.sort_by(|a, b| a.0.total_cmp(&b.0));
    let place = |c: &mut Painter, m: &Matrix, f: &mut dyn FnMut(&mut Painter)| {
        let outer = c.save();
        c.set_matrix(&base.concat(m));
        f(c);
        c.restore_to_count(outer);
    };
    let below = raised.partition_point(|r| r.0 < 0.0);
    for (_, n, m) in &raised[..below] {
        place(c, m, &mut |c| n.draw(c));
    }
    for op in &list.ops[start..end] {
        match op {
            Op::Node(n) if n.z().abs() > NEARLY => {}
            op => op.play_in_list(c, base, count),
        }
    }
    // Shadows of nodes with nearly the same height lie below all of them.
    const SAME: f32 = 0.1;
    let light = c.light;
    let above = &raised[below..];
    let (mut shadow, mut drawn) = (0, 0);
    let mut last = 0.0;
    while shadow < above.len() || drawn < above.len() {
        if let Some((z, n, m)) = above.get(shadow)
            && (shadow == drawn || z - last < SAME)
        {
            place(c, m, &mut |c| n.draw_shadow(c, &light));
            last = *z;
            shadow += 1;
            continue;
        }
        let (_, n, m) = &above[drawn];
        place(c, m, &mut |c| n.draw(c));
        drawn += 1;
    }
    (end + 1).min(list.ops.len())
}
