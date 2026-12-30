//! Vector drawables: groups, paths and clips that are drawn on a picture of the wanted size.
//!
//! Each part has two sides, as nodes have. The app changes the first one, and frames show the second one, which animators
//! can also change.

mod animate;
mod parts;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::bitmap::{Bitmap, ImageInfo};
use crate::canvas::{Live, Op, Paint, Painter, Surface, same_color_filter};
use crate::color::{Color, ColorFilter};
use crate::geom::{Matrix, Rect};

pub use animate::{Change, Repeat, Track, VectorAnimator};
pub use parts::{Clip, Group, GroupProperties, Part, PathProperties, VectorPath};

/// Counts changes of a picture and its parts.
#[derive(Debug, Default)]
pub(crate) struct Versions {
    /// Of what the app has set.
    staged: AtomicU64,
    /// Of what frames show.
    shown: AtomicU64,
}

impl Versions {
    fn bump(&self, staged: bool) {
        let which = if staged { &self.staged } else { &self.shown };
        which.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Look {
    /// The size that the coordinates of the paths belong to.
    viewport: (f32, f32),
    alpha: f32,
    /// Where the picture goes.
    bounds: Rect,
    /// Its size in pixels.
    size: (u32, u32),
}

/// A picture with the version of the parts that it shows.
type Cache = Option<(Bitmap, u64)>;

#[derive(Debug)]
struct State {
    staged: Look,
    shown: Look,
    staged_filter: Option<Arc<ColorFilter>>,
    filter: Option<Arc<ColorFilter>>,
    changed: bool,
    anti_alias: bool,
    staged_cache: Cache,
    cache: Cache,
}

/// The whole picture.
#[derive(Debug)]
pub struct Vector {
    root: Arc<Group>,
    versions: Arc<Versions>,
    state: Mutex<State>,
}

/// Pictures are not made larger than this. They are stretched instead.
const LARGEST: f32 = 2048.0;

impl Vector {
    pub fn new(root: Arc<Group>) -> Arc<Vector> {
        let look = Look { viewport: (0.0, 0.0), alpha: 1.0, bounds: Rect::EMPTY, size: (0, 0) };
        Vector::with(root, look, true)
    }

    /// The same settings for a copy of the parts.
    pub fn copy(&self, root: Arc<Group>) -> Arc<Vector> {
        let (look, smooth) = {
            let s = self.state.lock();
            (s.staged.clone(), s.anti_alias)
        };
        Vector::with(root, look, smooth)
    }

    fn with(root: Arc<Group>, look: Look, anti_alias: bool) -> Arc<Vector> {
        let versions = Arc::new(Versions::default());
        root.watch(&versions);
        let state = State {
            staged: look.clone(),
            shown: look,
            staged_filter: None,
            filter: None,
            changed: true,
            anti_alias,
            staged_cache: None,
            cache: None,
        };
        Arc::new(Vector { root, versions, state: Mutex::new(state) })
    }

    pub fn set_viewport(&self, width: f32, height: f32) {
        self.stage(|look| look.viewport = (width, height));
    }

    /// The alpha of the whole picture. False when it was the same.
    pub fn set_alpha(&self, alpha: f32) -> bool {
        self.stage(|look| look.alpha = alpha)
    }

    pub fn alpha(&self) -> f32 {
        self.state.lock().staged.alpha
    }

    pub fn set_anti_alias(&self, on: bool) {
        self.state.lock().anti_alias = on;
        self.versions.bump(true);
        self.versions.bump(false);
    }

    fn stage(&self, f: impl FnOnce(&mut Look)) -> bool {
        let mut s = self.state.lock();
        let old = s.staged.clone();
        f(&mut s.staged);
        let changed = s.staged != old;
        s.changed |= changed;
        if changed {
            self.versions.bump(true);
        }
        changed
    }

    /// An animator changes the alpha.
    fn show_alpha(&self, alpha: f32) {
        self.state.lock().shown.alpha = alpha;
        self.versions.bump(false);
    }

    /// Prepares a drawing call on a canvas with this matrix. Returns the number of pixels, or `None` when nothing can be
    /// seen. The canvas must move to the corner of the bounds.
    pub fn place(&self, m: &Matrix, bounds: &Rect, filter: Option<Arc<ColorFilter>>) -> Option<u32> {
        let [a, b, _, c, d, ..] = m.0;
        let scale = if b == 0.0 && c == 0.0 { (a.abs(), d.abs()) } else { (1.0, 1.0) };
        let size = |v: f32| v.min(LARGEST).max(0.0) as u32;
        let size = (size(bounds.width() * scale.0), size(bounds.height() * scale.1));
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let bounds = Rect::new(0.0, 0.0, bounds.width(), bounds.height());
        self.stage(|look| (look.size, look.bounds) = (size, bounds));
        let mut s = self.state.lock();
        let same_filter = match (&s.staged_filter, &filter) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || same_color_filter(a, b),
            _ => false,
        };
        if !same_filter {
            s.staged_filter = filter;
            s.changed = true;
        }
        Some(size.0 * size.1)
    }

    /// Draws what the app has set, on a canvas that draws at once.
    pub fn draw_staged(&self, c: &mut Painter) {
        if let Some(op) = self.staged_op() {
            op.play(c, &Matrix::IDENTITY);
        }
    }

    fn staged_op(&self) -> Option<Op> {
        let version = self.versions.staged.load(Ordering::Relaxed);
        let (look, filter, smooth, old) = {
            let mut s = self.state.lock();
            (s.staged.clone(), s.staged_filter.clone(), s.anti_alias, s.staged_cache.take())
        };
        let cache = self.picture(old, &look, version, true, smooth);
        let op = cache.as_ref().map(|(bitmap, _)| shown(bitmap, &look, filter));
        self.state.lock().staged_cache = cache;
        op
    }

    /// The picture for a look, made anew if the old one does not fit.
    fn picture(&self, old: Cache, look: &Look, version: u64, staged: bool, smooth: bool) -> Cache {
        let (width, height) = look.size;
        let (vw, vh) = look.viewport;
        if width == 0 || height == 0 || vw <= 0.0 || vh <= 0.0 {
            return None;
        }
        let reusable = old.filter(|(b, _)| (b.width(), b.height()) == look.size);
        if let Some((b, v)) = reusable
            && v == version
        {
            return Some((b, v));
        }
        // Lists that wait for their frame may still show the old picture, so its memory is not used again.
        let bitmap = Bitmap::new(ImageInfo::rgba(width, height))?;
        Surface::new(&bitmap).draw(|c| {
            c.concat(&Matrix::scale(width as f32 / vw, height as f32 / vh));
            self.root.draw(c, staged, smooth);
        });
        Some((bitmap, version))
    }
}

/// The call that draws the picture of a look.
fn shown(bitmap: &Bitmap, look: &Look, filter: Option<Arc<ColorFilter>>) -> Op {
    let paint = Paint {
        color: Color::BLACK.with_alpha((look.alpha * 255.0).floor() / 255.0),
        color_filter: filter,
        filter_bitmap: true,
        anti_alias: false,
        ..Paint::default()
    };
    let src = bitmap.info().bounds().to_rect();
    Op::Bitmap { bitmap: bitmap.clone(), src, dst: look.bounds, paint: Arc::new(paint) }
}

/// A drawing call for a vector picture in a display list.
#[derive(Debug)]
pub struct VectorDraw {
    vector: Arc<Vector>,
    seen: AtomicU64,
}

impl VectorDraw {
    pub fn new(vector: Arc<Vector>) -> VectorDraw {
        VectorDraw { vector, seen: AtomicU64::new(u64::MAX) }
    }
}

impl Live for VectorDraw {
    fn draw(&self, c: &mut Painter) {
        let v = &*self.vector;
        let version = v.versions.shown.load(Ordering::Relaxed);
        let (look, filter, smooth, old) = {
            let mut s = v.state.lock();
            (s.shown.clone(), s.filter.clone(), s.anti_alias, s.cache.take())
        };
        if c.quick_reject(&look.bounds) {
            v.state.lock().cache = old;
            return;
        }
        let cache = v.picture(old, &look, version, false, smooth);
        if let Some((bitmap, _)) = &cache {
            shown(bitmap, &look, filter).play(c, &Matrix::IDENTITY);
        }
        v.state.lock().cache = cache;
    }

    fn advance(&self, _: i64, take: bool) -> bool {
        let v = &*self.vector;
        if take {
            v.root.sync();
            let mut s = v.state.lock();
            if std::mem::take(&mut s.changed) {
                let State { staged, shown, staged_filter, filter, .. } = &mut *s;
                shown.clone_from(staged);
                filter.clone_from(staged_filter);
                v.versions.bump(false);
            } else {
                s.staged = s.shown.clone();
            }
        }
        let now = v.versions.shown.load(Ordering::Relaxed);
        self.seen.swap(now, Ordering::Relaxed) != now
    }

    fn is_running(&self) -> bool {
        // The animator of the picture knows this.
        false
    }

    fn bounds(&self) -> Rect {
        self.vector.state.lock().shown.bounds
    }

    fn still(&self) -> Option<Op> {
        self.vector.staged_op()
    }

    fn shown(&self) -> Option<(usize, u64)> {
        let version = self.vector.versions.shown.load(Ordering::Relaxed);
        Some((Arc::as_ptr(&self.vector) as usize, version))
    }
}

#[cfg(test)]
mod tests;
