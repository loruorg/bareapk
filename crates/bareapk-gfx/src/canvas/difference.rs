//! What differs between two recordings of a node. Apps record a whole view again for one new number, and a frame then has to
//! draw only the place of that number.

use std::sync::Arc;

use super::{Blender, DisplayList, GlyphRun, LayerPaint, Op, Paint, Style};
use crate::bitmap::Bitmap;
use crate::color::ColorFilter;
use crate::geom::{Matrix, Point, Rect};
use crate::shader::Shader;

/// For the calls whose look can change without a recording, such as those with bitmaps: their index, and a number that is
/// another one after each change.
pub(super) type Versions = Vec<(u32, u64)>;

/// The versions of a list at this time.
pub(super) fn versions(list: &DisplayList) -> Versions {
    let numbered = list.ops().iter().enumerate();
    numbered.filter_map(|(i, op)| Some((i as u32, version(op)?))).collect()
}

fn version(op: &Op) -> Option<u64> {
    // Each number only grows, so a sum is new when one of them is.
    let of = |b: &Bitmap| u64::from(b.generation()) + 1;
    let own = match op {
        Op::Bitmap { bitmap, .. }
        | Op::BitmapMatrix(bitmap, ..)
        | Op::BitmapMesh { bitmap, .. }
        | Op::BitmapGrid { bitmap, .. } => of(bitmap),
        Op::Live(live) => live.shown()?.1 + 1,
        Op::Picture(list) => list.ops().iter().filter_map(version).sum(),
        _ => 0,
    };
    let shader = paint_of(op).and_then(|p| p.shader.as_deref()).map_or(0, shader_version);
    (own + shader > 0).then_some(own + shader)
}

fn shader_version(shader: &Shader) -> u64 {
    match shader {
        Shader::Image { bitmap, .. } => u64::from(bitmap.generation()) + 1,
        Shader::Compose { dst, src, .. } => shader_version(dst) + shader_version(src),
        Shader::Filtered(s, _) | Shader::Pixels(s, _) => shader_version(s),
        Shader::Runtime(effect, _) => effect.shaders().map(shader_version).sum(),
        Shader::Color(..) | Shader::Gradient(..) => 0,
    }
}

fn paint_of(op: &Op) -> Option<&Paint> {
    match op {
        Op::Fill(p)
        | Op::Rect(_, p)
        | Op::RRect(_, p)
        | Op::DoubleRRect(_, p)
        | Op::Oval(_, p)
        | Op::Circle(_, _, p)
        | Op::Path(_, p)
        | Op::Points(_, _, p)
        | Op::Vertices(_, _, p)
        | Op::Mesh(_, _, p)
        | Op::BitmapMatrix(_, _, p)
        | Op::Text(_, _, p)
        | Op::RestoreBehind(_, p) => Some(p),
        Op::Arc { paint, .. }
        | Op::Bitmap { paint, .. }
        | Op::BitmapMesh { paint, .. }
        | Op::BitmapGrid { paint, .. }
        | Op::TextOnPath { paint, .. } => Some(paint),
        _ => None,
    }
}

/// What the calls before have set.
#[derive(Clone, Copy)]
struct Place {
    matrix: Matrix,
    clip: Rect,
    /// Inside of a layer with an image filter each change can show anywhere in this area.
    spread: Option<Rect>,
}

/// One of the lists on its way through the calls.
struct Walk<'a> {
    list: &'a DisplayList,
    versions: &'a [(u32, u64)],
    stack: Vec<Place>,
}

impl<'a> Walk<'a> {
    fn new(list: &'a DisplayList, versions: &'a [(u32, u64)], clip: Rect) -> Walk<'a> {
        Walk { list, versions, stack: vec![Place { matrix: Matrix::IDENTITY, clip, spread: None }] }
    }

    fn version(&self, i: usize) -> u64 {
        let at = self.versions.binary_search_by_key(&(i as u32), |v| v.0);
        at.map_or(0, |at| self.versions[at].1)
    }

    fn top(&self) -> Place {
        self.stack[self.stack.len() - 1]
    }

    /// Follows a call that changes the state. Gives the index of the state that it changes in place, if it does that.
    fn follow(&mut self, op: &Op) -> Option<usize> {
        let first = self.stack[0].clip;
        let last = self.stack.len() - 1;
        let mut place = self.stack[last];
        match op {
            Op::Save | Op::SaveBehind(_) => {
                self.stack.push(place);
                return None;
            }
            Op::SaveLayer(bounds, paint) => {
                if paint.image_filter.is_some() {
                    // The filter can bring in what lies outside of the clip, and carry it out of the bounds of the layer.
                    place.spread = place.spread.or(Some(place.clip));
                    place.clip = EVERYWHERE;
                }
                if let Some(b) = bounds {
                    place.clip = place.clip.intersect(&mapped(&place.matrix, b));
                }
                self.stack.push(place);
                return None;
            }
            Op::Restore => {
                self.stack.truncate(last.max(1));
                return None;
            }
            Op::RestoreToCount(n) | Op::RestoreBehind(n, _) => {
                self.stack.truncate((*n).max(1));
                return None;
            }
            Op::Concat(m) => place.matrix = place.matrix.concat(m),
            Op::SetMatrix(m) => place.matrix = *m,
            Op::ClipRect(r, false) => place.clip = place.clip.intersect(&mapped(&place.matrix, r)),
            Op::ClipPath(p, false) if !p.fill.is_inverse() => {
                place.clip = place.clip.intersect(&mapped(&place.matrix, &p.bounds()));
            }
            Op::ResetClip => place.clip = first,
            _ => {}
        }
        self.stack[last] = place;
        Some(last)
    }

    /// The part of the node that a call can paint now.
    fn area(&self, op: &Op) -> Rect {
        /// For smooth edges.
        const EDGE: f32 = 1.0;
        let place = self.top();
        if place.clip.is_empty() {
            return Rect::EMPTY;
        }
        if let Some(all) = place.spread {
            return all;
        }
        reach(op).map_or(place.clip, |r| place.clip.intersect(&mapped(&place.matrix, &r).outset(EDGE, EDGE)))
    }
}

const EVERYWHERE: Rect = Rect { left: -1e9, top: -1e9, right: 1e9, bottom: 1e9 };

fn mapped(m: &Matrix, r: &Rect) -> Rect {
    if m.has_perspective() {
        return EVERYWHERE;
    }
    m.map_rect(&r.sorted())
}

/// The rectangle that a call can paint in its own space. None when only the clip limits it.
fn reach(op: &Op) -> Option<Rect> {
    let paint = paint_of(op)?;
    if paint.mask_filter.is_some() || paint.path_effect.is_some() || paint.shadow.is_some() {
        return None;
    }
    let edge = match paint.style {
        Style::Fill => 0.0,
        // A hairline is as wide as a pixel, whatever that is here.
        _ if paint.stroke.width <= 0.0 => return None,
        _ => paint.stroke.reach(),
    };
    let around = |r: Rect| Some(r.sorted().outset(edge, edge));
    match op {
        Op::Rect(r, _) | Op::Oval(r, _) => around(*r),
        Op::RRect(r, _) => around(r.rect),
        Op::DoubleRRect(both, _) => around(both.0.rect),
        Op::Circle(p, r, _) => around(Rect::new(p.x - r, p.y - r, p.x + r, p.y + r)),
        Op::Arc { oval, .. } => around(*oval),
        Op::Path(p, _) if !p.fill.is_inverse() => around(p.bounds()),
        Op::Text(run, at, _) => around(run.bounds().offset(at.x, at.y)),
        // These have no outline, and points are drawn with the width of the stroke whatever the style is.
        Op::Points(_, points, _) => {
            let half = paint.stroke.reach().max(paint.stroke.width);
            (paint.stroke.width > 0.0).then(|| around_points(points).outset(half, half))
        }
        Op::Bitmap { dst, .. } => Some(dst.sorted()),
        Op::BitmapMatrix(b, m, _) => Some(mapped(m, &b.info().bounds().to_rect())),
        _ => None,
    }
}

fn around_points(points: &[Point]) -> Rect {
    let Some(first) = points.first() else { return Rect::EMPTY };
    let start = Rect::new(first.x, first.y, first.x, first.y);
    points.iter().fold(start, |r, p| r.join(&Rect::new(p.x, p.y, p.x, p.y)))
}

/// Compares an old list with a new one, each with its versions. The result is the part of the node that can look different, and
/// None is all of it. `clip` limits what both can paint.
pub(super) fn difference(
    old: (&DisplayList, &[(u32, u64)]),
    new: (&DisplayList, &[(u32, u64)]),
    clip: Rect,
) -> Option<Rect> {
    let (n, m) = (old.0.ops().len(), new.0.ops().len());
    let mut both = Both {
        a: Walk::new(old.0, old.1, clip),
        b: Walk::new(new.0, new.1, clip),
        equal: 1,
        dirty: Rect::EMPTY,
    };
    // Between the calls that are the same at the start and at the end there are other ones.
    let (mut start, mut end) = (n, 0);
    if n != m {
        let most = n.min(m);
        start = (0..most).take_while(|i| both.is_same(*i, *i)).count();
        end = (0..most - start).take_while(|k| both.is_same(n - 1 - k, m - 1 - k)).count();
    }
    (0..start).try_for_each(|i| both.pair(i, i))?;
    if n != m {
        (start..n - end).try_for_each(|i| both.one(true, i))?;
        (start..m - end).try_for_each(|i| both.one(false, i))?;
        (0..end).rev().try_for_each(|k| both.pair(n - 1 - k, m - 1 - k))?;
    }
    Some(both.dirty)
}

struct Both<'a> {
    a: Walk<'a>,
    b: Walk<'a>,
    /// How many states from the first one on are the same on both sides.
    equal: usize,
    dirty: Rect,
}

impl Both<'_> {
    fn is_same(&self, i: usize, k: usize) -> bool {
        same(&self.a.list.ops()[i], &self.b.list.ops()[k]) && self.a.version(i) == self.b.version(k)
    }

    fn states_are_equal(&self) -> bool {
        self.a.stack.len() == self.equal && self.b.stack.len() == self.equal
    }

    /// Goes on with the call `i` of the old list and `k` of the new one, which stand for each other. None when everything can
    /// be different.
    fn pair(&mut self, i: usize, k: usize) -> Option<()> {
        let (x, y) = (&self.a.list.ops()[i], &self.b.list.ops()[k]);
        if !self.is_same(i, k) || !self.states_are_equal() {
            self.one(true, i)?;
            return self.one(false, k);
        }
        if changes_state(x) {
            self.a.follow(x);
            self.b.follow(y);
            // Both have changed in the same way.
            self.equal = self.a.stack.len();
        }
        Some(())
    }

    /// Goes on in only one of the lists.
    fn one(&mut self, old: bool, i: usize) -> Option<()> {
        let walk = if old { &mut self.a } else { &mut self.b };
        let op = &walk.list.ops()[i];
        match op {
            // Their old place is not known any more.
            Op::Node(_) | Op::Live(_) | Op::ZOrder(_) => return None,
            Op::SaveLayer(..) | Op::SaveBehind(_) | Op::RestoreBehind(..) => {
                self.dirty = self.dirty.union(&walk.area(op));
            }
            op if op.draws() => self.dirty = self.dirty.union(&walk.area(op)),
            _ => {}
        }
        if changes_state(op) {
            let changed = walk.follow(op).unwrap_or(usize::MAX);
            self.equal = self.equal.min(changed).min(walk.stack.len());
        }
        Some(())
    }
}

fn changes_state(op: &Op) -> bool {
    !op.draws() || matches!(op, Op::SaveLayer(..) | Op::SaveBehind(_) | Op::RestoreBehind(..))
}

/// Whether two calls do the same in the same state, apart from what [`Versions`] tells.
fn same(a: &Op, b: &Op) -> bool {
    match (a, b) {
        (Op::Save, Op::Save) | (Op::Restore, Op::Restore) | (Op::ResetClip, Op::ResetClip) => true,
        (Op::RestoreToCount(a), Op::RestoreToCount(b)) => a == b,
        (Op::SaveLayer(a, p), Op::SaveLayer(b, q)) => a == b && same_layer(p, q),
        (Op::SaveBehind(a), Op::SaveBehind(b)) => a == b,
        (Op::RestoreBehind(a, p), Op::RestoreBehind(b, q)) => a == b && same_paint(p, q),
        (Op::Concat(a), Op::Concat(b)) | (Op::SetMatrix(a), Op::SetMatrix(b)) => a == b,
        (Op::ClipRect(a, x), Op::ClipRect(b, y)) => a == b && x == y,
        (Op::ClipPath(a, x), Op::ClipPath(b, y)) => x == y && same_value(a, b),
        (Op::Fill(p), Op::Fill(q)) => same_paint(p, q),
        (Op::Color(a, x), Op::Color(b, y)) => a == b && x == y,
        (Op::Rect(a, p), Op::Rect(b, q)) | (Op::Oval(a, p), Op::Oval(b, q)) => a == b && same_paint(p, q),
        (Op::RRect(a, p), Op::RRect(b, q)) => a == b && same_paint(p, q),
        (Op::DoubleRRect(a, p), Op::DoubleRRect(b, q)) => a == b && same_paint(p, q),
        (Op::Circle(a, x, p), Op::Circle(b, y, q)) => a == b && x == y && same_paint(p, q),
        (
            Op::Arc { oval, start, sweep, center, paint },
            Op::Arc { oval: o, start: s, sweep: w, center: c, paint: q },
        ) => oval == o && start == s && sweep == w && center == c && same_paint(paint, q),
        (Op::Path(a, p), Op::Path(b, q)) => same_value(a, b) && same_paint(p, q),
        (Op::Points(x, a, p), Op::Points(y, b, q)) => x == y && a == b && same_paint(p, q),
        (Op::Vertices(a, x, p), Op::Vertices(b, y, q)) => Arc::ptr_eq(a, b) && x == y && same_paint(p, q),
        (Op::Mesh(a, x, p), Op::Mesh(b, y, q)) => Arc::ptr_eq(a, b) && x == y && same_paint(p, q),
        (Op::Bitmap { bitmap, src, dst, paint }, Op::Bitmap { bitmap: b, src: s, dst: d, paint: q }) => {
            same_bitmap(bitmap, b) && src == s && dst == d && same_paint(paint, q)
        }
        (Op::BitmapMatrix(a, m, p), Op::BitmapMatrix(b, n, q)) => {
            same_bitmap(a, b) && m == n && same_paint(p, q)
        }
        (Op::BitmapGrid { bitmap, grid, paint }, Op::BitmapGrid { bitmap: b, grid: g, paint: q }) => {
            let same_grid = Arc::ptr_eq(grid, g) || (grid.columns == g.columns && grid.rows == g.rows);
            same_bitmap(bitmap, b) && same_grid && same_paint(paint, q)
        }
        (Op::Text(a, x, p), Op::Text(b, y, q)) => x == y && same_letters(a, b) && same_paint(p, q),
        (Op::Node(a), Op::Node(b)) => Arc::ptr_eq(a, b),
        (Op::ZOrder(a), Op::ZOrder(b)) => a == b,
        (Op::Picture(a), Op::Picture(b)) => Arc::ptr_eq(a, b),
        (Op::Live(a), Op::Live(b)) => match (a.shown(), b.shown()) {
            (Some(a), Some(b)) => a.0 == b.0,
            _ => false,
        },
        _ => false,
    }
}

fn same_value<T: PartialEq>(a: &Arc<T>, b: &Arc<T>) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

fn same_bitmap(a: &Bitmap, b: &Bitmap) -> bool {
    a.shares_pixels(b) && a.info() == b.info() && a.mipmaps == b.mipmaps
}

fn same_letters(a: &Arc<GlyphRun>, b: &Arc<GlyphRun>) -> bool {
    let same_font = |(f, g): (&crate::text::Scaled, &crate::text::Scaled)| {
        Arc::ptr_eq(&f.face, &g.face)
            && (f.size, f.scale_x, f.skew_x) == (g.size, g.scale_x, g.skew_x)
            && (f.bold, f.linear) == (g.bold, g.linear)
    };
    Arc::ptr_eq(a, b)
        || (a.glyphs == b.glyphs
            && a.subpixel == b.subpixel
            && a.fonts.len() == b.fonts.len()
            && a.fonts.iter().zip(&b.fonts).all(same_font))
}

fn same_layer(a: &Arc<LayerPaint>, b: &Arc<LayerPaint>) -> bool {
    let same_filter = match (&a.image_filter, &b.image_filter) {
        (None, None) => true,
        (Some(f), Some(g)) => Arc::ptr_eq(f, g),
        _ => false,
    };
    Arc::ptr_eq(a, b)
        || (a.alpha == b.alpha
            && same_blender(&a.blender, &b.blender)
            && same_filter
            && both(&a.color_filter, &b.color_filter, same_color_filter))
}

fn same_paint(a: &Arc<Paint>, b: &Arc<Paint>) -> bool {
    Arc::ptr_eq(a, b)
        || (a.color == b.color
            && a.style == b.style
            && a.stroke == b.stroke
            && (a.anti_alias, a.filter_bitmap) == (b.anti_alias, b.filter_bitmap)
            && a.mask_filter == b.mask_filter
            && a.shadow == b.shadow
            && same_blender(&a.blender, &b.blender)
            && both(&a.shader, &b.shader, same_shader)
            && both(&a.color_filter, &b.color_filter, same_color_filter)
            && both(&a.path_effect, &b.path_effect, |_, _| false))
}

/// Whether both are missing, the same thing, or alike.
fn both<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>, alike: impl Fn(&T, &T) -> bool) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || alike(a, b),
        _ => false,
    }
}

fn same_blender(a: &Blender, b: &Blender) -> bool {
    match (a, b) {
        (Blender::Mode(a), Blender::Mode(b)) => a == b,
        (Blender::Program(a), Blender::Program(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

pub(crate) fn same_color_filter(a: &ColorFilter, b: &ColorFilter) -> bool {
    match (a, b) {
        (ColorFilter::Matrix(a), ColorFilter::Matrix(b))
        | (ColorFilter::LinearMatrix(a), ColorFilter::LinearMatrix(b)) => a == b,
        (ColorFilter::Blend(a, x), ColorFilter::Blend(b, y)) => a == b && x == y,
        (ColorFilter::Lighting { mul, add }, ColorFilter::Lighting { mul: m, add: d }) => {
            mul == m && add == d
        }
        _ => false,
    }
}

fn same_shader(a: &Shader, b: &Shader) -> bool {
    match (a, b) {
        (Shader::Color(a, x), Shader::Color(b, y)) => a == b && x == y,
        (Shader::Gradient(a, m), Shader::Gradient(b, n)) => same_value(a, b) && m == n,
        (
            Shader::Image { bitmap, tile, filter, local },
            Shader::Image { bitmap: b, tile: t, filter: f, local: l },
        ) => same_bitmap(bitmap, b) && tile == t && filter == f && local == l,
        _ => false,
    }
}
