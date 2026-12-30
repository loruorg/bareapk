//! `Canvas`: its state. Drawing calls are in `draw.rs` and `letters.rs`.

mod draw;
mod letters;

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::canvas::{LayerPaint, Op, Paint, Painter, Recorder, Surface, clear_glyph_cache};
use bareapk_gfx::geom::{Matrix, Rect};
use bareapk_gfx::text::clear_cache;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::bitmap::BitmapPeer;
use super::paint::PaintRef;
use super::peers::{MatrixPeer, PathPeer, write_rect};

/// `Canvas` and `RecordingCanvas`.
pub(crate) struct CanvasPeer(Mutex<Board>);

enum Kind {
    /// Every call changes the pixels at once.
    Bitmap(Box<Surface>),
    /// Calls are kept for later.
    Recording(Recorder),
}

struct Board {
    kind: Kind,
    /// Bits of `Paint.getFlags` that a `PaintFlagsDrawFilter` takes away and adds.
    flags: Option<(i32, i32)>,
}

/// `PaintFlagsDrawFilter`.
struct DrawFilter(i32, i32);

/// `targetSdkVersion`, as `Canvas.setCompatibilityVersion` got it.
#[derive(Default)]
struct Compatibility(AtomicI32);

/// Numbers of `Region.Op`.
const OP_DIFFERENCE: i32 = 0;
const OP_INTERSECT: i32 = 1;
const OP_REPLACE: i32 = 5;

const ANTI_ALIAS: i32 = 0x1;
const FILTER_BITMAP: i32 = 0x2;
const UNDERLINE: i32 = 0x8;
const STRIKE_THRU: i32 = 0x10;

impl CanvasPeer {
    pub fn on_bitmap(bitmap: &Bitmap) -> Self {
        Self(Mutex::new(Board { kind: Kind::Bitmap(Box::new(Surface::new(bitmap))), flags: None }))
    }

    pub fn recording(width: i32, height: i32) -> Self {
        Self(Mutex::new(Board { kind: Kind::Recording(Recorder::new(width, height)), flags: None }))
    }

    /// The canvas of a `Picture`.
    pub fn for_picture(width: i32, height: i32) -> Self {
        Self(Mutex::new(Board { kind: Kind::Recording(Recorder::for_picture(width, height)), flags: None }))
    }

    /// Forgets everything, for another node.
    pub fn restart(&self, width: i32, height: i32) {
        *self.0.lock() = Self::recording(width, height).0.into_inner();
    }

    /// Draws on another bitmap from now on, with a fresh state.
    pub fn set_bitmap(&self, bitmap: &Bitmap) {
        *self.0.lock() = Self::on_bitmap(bitmap).0.into_inner();
    }

    /// Limits drawing to a part of the bitmap.
    pub fn clip(&self, part: &Rect) {
        self.op(Op::ClipRect(*part, false));
    }

    /// Ends drawing on a bitmap that somebody else owns.
    pub fn leave_bitmap(&self) {
        *self.0.lock() = surface(None).0.into_inner();
    }

    /// Draws on the bitmap at once. A recording ignores it.
    pub fn draw_now(&self, f: impl FnOnce(&mut Painter)) {
        if let Kind::Bitmap(surface) = &mut self.0.lock().kind {
            surface.draw(f);
        }
    }

    pub fn matrix(&self) -> Matrix {
        self.0.lock().matrix()
    }

    /// Makes a call with the origin at the corner of a rectangle, mirrored in it if that is wanted. Bitmaps get what `now`
    /// draws, and recordings keep the call of `later`.
    pub fn draw_at(
        &self,
        place: &Rect,
        mirrored: bool,
        later: impl FnOnce() -> Op,
        now: impl FnOnce(&mut Painter),
    ) {
        let mut m = Matrix::translate(place.left, place.top);
        if mirrored {
            m = m.concat(&Matrix::translate(place.width(), 0.0)).concat(&Matrix::scale(-1.0, 1.0));
        }
        let mut board = self.0.lock();
        let count = board.save(Op::Save) as usize;
        board.op(Op::Concat(m));
        match &mut board.kind {
            Kind::Bitmap(surface) => surface.draw(now),
            Kind::Recording(recorder) => recorder.push(later()),
        }
        board.op(Op::RestoreToCount(count));
    }

    /// Draws a call, or keeps it.
    pub fn op(&self, op: Op) {
        self.0.lock().op(op);
    }

    pub fn concat(&self, m: &Matrix) {
        self.op(Op::Concat(*m));
    }

    /// Runs code on the recorder. None on a canvas for a bitmap.
    pub fn record<R>(&self, f: impl FnOnce(&mut Recorder) -> R) -> Option<R> {
        match &mut self.0.lock().kind {
            Kind::Recording(recorder) => Some(f(recorder)),
            Kind::Bitmap(_) => None,
        }
    }

    /// A flag of a paint as this canvas uses it.
    fn flag(&self, own: bool, bit: i32) -> bool {
        match self.0.lock().flags {
            Some((clear, set)) => (own && clear & bit == 0) || set & bit != 0,
            None => own,
        }
    }

    /// A paint as this canvas uses it.
    pub fn paint(&self, mut paint: Paint) -> Paint {
        paint.anti_alias = self.flag(paint.anti_alias, ANTI_ALIAS);
        paint.filter_bitmap = self.flag(paint.filter_bitmap, FILTER_BITMAP);
        paint
    }

    /// True for apps that were made for Android 9 or later.
    fn is_modern(env: &Env) -> bool {
        const PIE: i32 = 28;
        env.vm().extension::<Compatibility>().0.load(Ordering::Relaxed) >= PIE
    }

    fn is_recording(&self) -> bool {
        matches!(self.0.lock().kind, Kind::Recording(_))
    }
}

impl Board {
    fn op(&mut self, op: Op) {
        match &mut self.kind {
            Kind::Bitmap(surface) => surface.draw(|painter| op.play(painter, &Matrix::IDENTITY)),
            Kind::Recording(recorder) => recorder.push(op),
        }
    }

    /// The number of states, one at the start.
    fn count(&mut self) -> usize {
        match &mut self.kind {
            Kind::Bitmap(surface) => surface.painter().save_count(),
            Kind::Recording(recorder) => recorder.save_count(),
        }
    }

    /// Makes a call that adds a state, and gives the count to go back to.
    fn save(&mut self, op: Op) -> i32 {
        let count = self.count();
        self.op(op);
        count as i32
    }

    fn matrix(&mut self) -> Matrix {
        match &mut self.kind {
            Kind::Bitmap(surface) => *surface.painter().matrix(),
            Kind::Recording(recorder) => *recorder.matrix(),
        }
    }

    /// The place where something can be drawn, as the next call sees it.
    fn clip(&mut self) -> Rect {
        match &mut self.kind {
            Kind::Bitmap(surface) => {
                let painter = surface.painter();
                let clip = painter.device_clip().to_rect();
                painter
                    .matrix()
                    .invert()
                    .filter(|_| !clip.is_empty())
                    .map_or(Rect::EMPTY, |m| m.map_rect(&clip))
            }
            Kind::Recording(recorder) => recorder.local_clip(),
        }
    }

    fn is_visible(&mut self) -> bool {
        match &mut self.kind {
            Kind::Bitmap(surface) => !surface.painter().clip_is_empty(),
            Kind::Recording(recorder) => !recorder.clip_is_empty(),
        }
    }

    fn rejects(&mut self, r: &Rect) -> bool {
        match &mut self.kind {
            Kind::Bitmap(surface) => surface.painter().quick_reject(r),
            Kind::Recording(recorder) => recorder.quick_reject(r),
        }
    }

    fn size(&self) -> (i32, i32) {
        match &self.kind {
            Kind::Bitmap(surface) => (surface.bitmap().width() as i32, surface.bitmap().height() as i32),
            Kind::Recording(recorder) => (recorder.width(), recorder.height()),
        }
    }
}

type C = Peer<CanvasPeer>;

fn surface(bitmap: Option<Peer<BitmapPeer>>) -> CanvasPeer {
    let none = || Bitmap::new(ImageInfo::rgba(0, 0)).expect("a bitmap without pixels needs no memory");
    CanvasPeer::on_bitmap(&bitmap.and_then(|b| b.get()).unwrap_or_else(none))
}

fn clip_rect(_: &Env, canvas: C, l: f32, t: f32, r: f32, b: f32, op: i32) -> bool {
    let rect = Rect::new(l, t, r, b);
    clip(&canvas, op, |difference| Op::ClipRect(rect, difference))
}

/// The other operations of `Region.Op` have no effect, as on a device.
fn clip(canvas: &CanvasPeer, op: i32, make: impl FnOnce(bool) -> Op) -> bool {
    let mut board = canvas.0.lock();
    if op == OP_REPLACE {
        board.op(Op::ResetClip);
    }
    if matches!(op, OP_INTERSECT | OP_DIFFERENCE | OP_REPLACE) {
        board.op(make(op == OP_DIFFERENCE));
    }
    board.is_visible()
}

fn clip_bounds(env: &Env, canvas: C, to: Ref) -> Result<bool, Thrown> {
    let bounds = canvas.0.lock().clip();
    write_rect(env, to, bounds.round())?;
    Ok(!bounds.is_empty())
}

fn layer(canvas: &CanvasPeer, bounds: Rect, paint: LayerPaint) -> i32 {
    // A layer without a size is one for the whole clip, because old apps give an empty rectangle for that.
    canvas.0.lock().save(Op::SaveLayer(Some(bounds), Arc::new(paint)))
}

fn register_state(reg: &mut Registry) {
    reg.class("android/graphics/Canvas")
        .method("nInitRaster", "(J)J", |env: &Env, b: Option<Peer<BitmapPeer>>| Peer::new(env, surface(b)))
        .method("nGetNativeFinalizer", "()J", |env: &Env| Peer::<CanvasPeer>::finalizer(env))
        .method("nSetBitmap", "(JJ)V", |_: &Env, canvas: C, b: Option<Peer<BitmapPeer>>| {
            *canvas.0.lock() = surface(b).0.into_inner();
        })
        .method("nIsOpaque", "(J)Z", |_: &Env, canvas: C| match &canvas.0.lock().kind {
            Kind::Bitmap(surface) => surface.bitmap().info().alpha == AlphaType::Opaque,
            Kind::Recording(_) => false,
        })
        .method("nGetWidth", "(J)I", |_: &Env, canvas: C| canvas.0.lock().size().0)
        .method("nGetHeight", "(J)I", |_: &Env, canvas: C| canvas.0.lock().size().1)
        .method("nSave", "(JI)I", |_: &Env, canvas: C, _: i32| canvas.0.lock().save(Op::Save))
        .method(
            "nSaveLayer",
            "(JFFFFJ)I",
            |_: &Env, canvas: C, l: f32, t: f32, r: f32, b: f32, p: PaintRef| {
                let paint = p.map(|p| LayerPaint::from_paint(&canvas.paint(p.paint()))).unwrap_or_default();
                layer(&canvas, Rect::new(l, t, r, b), paint)
            },
        )
        .method(
            "nSaveLayerAlpha",
            "(JFFFFI)I",
            |_: &Env, canvas: C, l: f32, t: f32, r: f32, b: f32, alpha: i32| {
                let alpha = alpha.clamp(0, 255) as f32 / 255.0;
                layer(&canvas, Rect::new(l, t, r, b), LayerPaint { alpha, ..LayerPaint::default() })
            },
        )
        .method("nSaveUnclippedLayer", "(JIIII)I", |_: &Env, canvas: C, l: i32, t: i32, r: i32, b: i32| {
            let bounds = Rect::new(l as f32, t as f32, r as f32, b as f32);
            canvas.0.lock().save(Op::SaveBehind(bounds))
        })
        .method("nRestoreUnclippedLayer", "(JIJ)V", |_: &Env, canvas: C, count: i32, p: PaintRef| {
            let paint = p.map(|p| canvas.paint(p.paint())).unwrap_or_default();
            canvas.op(Op::RestoreBehind(count.max(1) as usize, Arc::new(paint)));
        })
        .method("nGetSaveCount", "(J)I", |_: &Env, canvas: C| canvas.0.lock().count() as i32)
        .method("nRestore", "(J)Z", |_: &Env, canvas: C| {
            let mut board = canvas.0.lock();
            let has = board.count() > 1;
            if has {
                board.op(Op::Restore);
            }
            has
        })
        .method("nRestoreToCount", "(JI)V", |_: &Env, canvas: C, count: i32| {
            canvas.op(Op::RestoreToCount(count.max(1) as usize));
        });
}

fn register_places(reg: &mut Registry) {
    reg.class("android/graphics/Canvas")
        .method("nGetMatrix", "(JJ)V", |_: &Env, canvas: C, to: Peer<MatrixPeer>| {
            to.set(canvas.0.lock().matrix());
        })
        .method("nSetMatrix", "(JJ)V", |_: &Env, canvas: C, m: Option<Peer<MatrixPeer>>| {
            canvas.op(Op::SetMatrix(super::peers::matrix(m).unwrap_or_default()));
        })
        .method("nConcat", "(JJ)V", |_: &Env, canvas: C, m: Option<Peer<MatrixPeer>>| {
            canvas.concat(&super::peers::matrix(m).unwrap_or_default());
        })
        .method("nTranslate", "(JFF)V", |_: &Env, canvas: C, x: f32, y: f32| {
            canvas.concat(&Matrix::translate(x, y));
        })
        .method("nScale", "(JFF)V", |_: &Env, canvas: C, x: f32, y: f32| canvas.concat(&Matrix::scale(x, y)))
        .method("nRotate", "(JF)V", |_: &Env, canvas: C, degrees: f32| {
            canvas.concat(&Matrix::rotate(degrees))
        })
        .method("nSkew", "(JFF)V", |_: &Env, canvas: C, x: f32, y: f32| canvas.concat(&Matrix::skew(x, y)))
        .method("nClipRect", "(JFFFFI)Z", clip_rect)
        .method("nClipPath", "(JJI)Z", |_: &Env, canvas: C, path: Peer<PathPeer>, op: i32| {
            clip(&canvas, op, |difference| Op::ClipPath(path.get(), difference))
        })
        .method("nGetClipBounds", "(JLandroid/graphics/Rect;)Z", clip_bounds)
        .method("nQuickReject", "(JFFFF)Z", |_: &Env, canvas: C, l: f32, t: f32, r: f32, b: f32| {
            canvas.0.lock().rejects(&Rect::new(l, t, r, b))
        })
        .method("nQuickReject", "(JJ)Z", |_: &Env, canvas: C, path: Peer<PathPeer>| {
            canvas.0.lock().rejects(&path.get().bounds())
        })
        .method("nSetDrawFilter", "(JJ)V", |_: &Env, canvas: C, filter: Option<Peer<DrawFilter>>| {
            canvas.0.lock().flags = filter.map(|f| (f.0, f.1));
        })
        .method("nFreeCaches", "()V", |_: &Env| clear_glyph_cache())
        .method("nFreeTextLayoutCaches", "()V", |_: &Env| clear_cache())
        .method("nSetCompatibilityVersion", "(I)V", |env: &Env, level: i32| {
            env.vm().extension::<Compatibility>().0.store(level, Ordering::Relaxed);
        });
    reg.class("android/graphics/PaintFlagsDrawFilter").method(
        "nativeConstructor",
        "(II)J",
        |env: &Env, clear: i32, set: i32| Peer::new(env, DrawFilter(clear, set)),
    );
    reg.class("android/graphics/DrawFilter")
        .method("nativeDestructor", "(J)V", |env: &Env, raw: i64| _ = env.free_peer(raw));
}

pub(super) fn register(reg: &mut Registry) {
    register_state(reg);
    register_places(reg);
    // Both kinds of canvases have the same methods, each in a class of its own.
    for class in ["android/graphics/BaseCanvas", "android/graphics/BaseRecordingCanvas"] {
        draw::register(reg, class);
        letters::register(reg, class);
    }
    letters::register_paths(reg);
}
