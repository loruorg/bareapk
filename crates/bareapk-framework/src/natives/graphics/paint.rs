//! What a `Paint` gets from the classes of this folder, and paints that are not there.

use bareapk_gfx::canvas::{Paint, Painter};
use bareapk_vm::{Env, Peer, Registry};

use super::peers::{ColorFilterPeer, MaskFilterPeer, PathEffectPeer, PathPeer, ShaderPeer};
use crate::natives::text::PaintPeer;

/// The paint of a drawing call. Some calls work without one.
pub(super) type PaintRef = Option<Peer<PaintPeer>>;

pub(super) fn paint_or_default(paint: PaintRef) -> Paint {
    paint.map_or_else(|| Paint { filter_bitmap: false, ..Paint::default() }, |p| p.paint())
}

type P = Peer<PaintPeer>;

pub(super) fn register(reg: &mut Registry) {
    // The four methods give back the number that they got.
    reg.class("android/graphics/Paint")
        .method("nSetShader", "(JJ)J", |_: &Env, p: P, shader: Option<Peer<ShaderPeer>>| {
            p.0.lock().draw.shader = shader.as_ref().map(|s| s.0.clone());
            shader.map_or(0, |s| s.raw())
        })
        .method("nSetColorFilter", "(JJ)J", |_: &Env, p: P, filter: Option<Peer<ColorFilterPeer>>| {
            p.0.lock().draw.color_filter = filter.as_ref().map(|f| f.0.clone());
            filter.map_or(0, |f| f.raw())
        })
        .method("nSetMaskFilter", "(JJ)J", |_: &Env, p: P, filter: Option<Peer<MaskFilterPeer>>| {
            p.0.lock().draw.mask_filter = filter.as_ref().and_then(|f| f.0.clone());
            filter.map_or(0, |f| f.raw())
        })
        .method("nSetPathEffect", "(JJ)J", |_: &Env, p: P, effect: Option<Peer<PathEffectPeer>>| {
            p.0.lock().draw.path_effect = effect.as_ref().and_then(|e| e.0.clone());
            effect.map_or(0, |e| e.raw())
        })
        .method("nGetFillPath", "(JJJ)Z", |_: &Env, p: P, from: Peer<PathPeer>, to: Peer<PathPeer>| {
            let (path, fills) = Painter::fill_path(&from.get(), &p.paint());
            to.set(std::sync::Arc::new(path));
            fills
        });
}
