//! `RenderNode`: the content of a view with its properties.

use std::sync::Arc;

use bareapk_gfx::canvas::{LayerPaint, LayerType, Node, Outline, Properties, Stretch};
use bareapk_gfx::color::Color;
use bareapk_gfx::geom::{Matrix, Rect};
use bareapk_gfx::vector::VectorAnimator;
use bareapk_vm::{Env, Peer, Ref, Registry};
use parking_lot::Mutex;

use super::animator::AnimatorPeer;
use super::paint::PaintRef;
use super::peers::{EffectPeer, MatrixPeer, PathPeer, matrix};
use super::places;

/// `RenderNode`.
pub(crate) struct NodePeer {
    pub node: Arc<Node>,
    /// Vector pictures that move in the window of a root node.
    pub vectors: VectorAnimators,
    /// Where the pivot was when somebody last asked for it. A side that nobody sets stays there.
    pivot: Mutex<(f32, f32)>,
}

/// Those that frames have taken over come first.
pub(super) type VectorAnimators = Arc<Mutex<Vec<Arc<VectorAnimator>>>>;

type N = Peer<NodePeer>;
const CLASS: &str = "android/graphics/RenderNode";

impl NodePeer {
    pub fn new(name: &str) -> Self {
        Self { node: Node::new(name), vectors: VectorAnimators::default(), pivot: Mutex::default() }
    }

    /// Changes a property. True when it had another value.
    fn set<T: PartialEq>(&self, value: T, place: impl Fn(&mut Properties) -> &mut T + Copy) -> bool {
        // Reading first keeps nodes clean that get the values which they have.
        let same = self.node.read(|p| *place(&mut p.clone()) == value);
        if !same {
            self.node.update(|p| *place(p) = value);
        }
        !same
    }

    fn get<T>(&self, f: impl FnOnce(&Properties) -> T) -> T {
        self.node.read(f)
    }
}

/// Adds methods that set one property.
macro_rules! setters {
    ($reg:expr, $($name:literal $type:ty, $descriptor:literal => |$p:ident, $v:ident| $place:expr, $value:expr;)*) => {{
        let mut class = $reg.class(CLASS);
        $(class.method($name, $descriptor, |_: &Env, n: N, $v: $type| n.set($value, |$p| &mut $place));)*
    }};
}

/// Adds methods that read one property.
macro_rules! getters {
    ($reg:expr, $($name:literal, $descriptor:literal => |$p:ident| $value:expr;)*) => {{
        let mut class = $reg.class(CLASS);
        $(class.method($name, $descriptor, |_: &Env, n: N| n.get(|$p| $value));)*
    }};
}

fn register_setters(reg: &mut Registry) {
    setters!(reg,
        "nSetAlpha" f32, "(JF)Z" => |p, v| p.alpha, v.clamp(0.0, 1.0);
        "nSetElevation" f32, "(JF)Z" => |p, v| p.elevation, v;
        "nSetTranslationX" f32, "(JF)Z" => |p, v| p.translation[0], v;
        "nSetTranslationY" f32, "(JF)Z" => |p, v| p.translation[1], v;
        "nSetTranslationZ" f32, "(JF)Z" => |p, v| p.translation[2], v;
        "nSetRotation" f32, "(JF)Z" => |p, v| p.rotation, v;
        "nSetRotationX" f32, "(JF)Z" => |p, v| p.rotation_x, v;
        "nSetRotationY" f32, "(JF)Z" => |p, v| p.rotation_y, v;
        "nSetScaleX" f32, "(JF)Z" => |p, v| p.scale[0], v;
        "nSetScaleY" f32, "(JF)Z" => |p, v| p.scale[1], v;
        "nSetCameraDistance" f32, "(JF)Z" => |p, v| p.camera_distance, v;
        "nSetLeft" i32, "(JI)Z" => |p, v| p.left, v;
        "nSetTop" i32, "(JI)Z" => |p, v| p.top, v;
        "nSetRight" i32, "(JI)Z" => |p, v| p.right, v;
        "nSetBottom" i32, "(JI)Z" => |p, v| p.bottom, v;
        "nSetClipToBounds" bool, "(JZ)Z" => |p, v| p.clip_to_bounds, v;
        "nSetClipToOutline" bool, "(JZ)Z" => |p, v| p.clip_to_outline, v;
        "nSetHasOverlappingRendering" bool, "(JZ)Z" => |p, v| p.overlapping, v;
        "nSetProjectBackwards" bool, "(JZ)Z" => |p, v| p.project_backwards, v;
        "nSetProjectionReceiver" bool, "(JZ)Z" => |p, v| p.projection_receiver, v;
        "nSetAmbientShadowColor" i32, "(JI)Z" => |p, v| p.ambient_color, Color::from_argb(v as u32);
        "nSetSpotShadowColor" i32, "(JI)Z" => |p, v| p.spot_color, Color::from_argb(v as u32);
        "nSetLayerType" i32, "(JI)Z" => |p, v| p.layer, match v {
            1 => LayerType::Software,
            2 => LayerType::Hardware,
            _ => LayerType::None,
        };
        "nSetStaticMatrix" Option<Peer<MatrixPeer>>, "(JJ)Z" => |p, v| p.static_matrix, matrix(v);
        "nSetAnimationMatrix" Option<Peer<MatrixPeer>>, "(JJ)Z" => |p, v| p.animation_matrix, matrix(v);
    );
}

fn register_getters(reg: &mut Registry) {
    getters!(reg,
        "nGetAlpha", "(J)F" => |p| p.alpha;
        "nGetElevation", "(J)F" => |p| p.elevation;
        "nGetTranslationX", "(J)F" => |p| p.translation[0];
        "nGetTranslationY", "(J)F" => |p| p.translation[1];
        "nGetTranslationZ", "(J)F" => |p| p.translation[2];
        "nGetRotation", "(J)F" => |p| p.rotation;
        "nGetRotationX", "(J)F" => |p| p.rotation_x;
        "nGetRotationY", "(J)F" => |p| p.rotation_y;
        "nGetScaleX", "(J)F" => |p| p.scale[0];
        "nGetScaleY", "(J)F" => |p| p.scale[1];
        "nGetCameraDistance", "(J)F" => |p| p.camera_distance;
        "nIsPivotExplicitlySet", "(J)Z" => |p| p.pivot.is_some();
        "nGetLeft", "(J)I" => |p| p.left;
        "nGetTop", "(J)I" => |p| p.top;
        "nGetRight", "(J)I" => |p| p.right;
        "nGetBottom", "(J)I" => |p| p.bottom;
        "nGetWidth", "(J)I" => |p| p.width();
        "nGetHeight", "(J)I" => |p| p.height();
        "nGetClipToBounds", "(J)Z" => |p| p.clip_to_bounds;
        "nGetClipToOutline", "(J)Z" => |p| p.clip_to_outline;
        "nHasOverlappingRendering", "(J)Z" => |p| p.overlapping;
        "nGetAmbientShadowColor", "(J)I" => |p| p.ambient_color.to_argb() as i32;
        "nGetSpotShadowColor", "(J)I" => |p| p.spot_color.to_argb() as i32;
        "nHasShadow", "(J)Z" => |p| p.z() > 0.0 && p.outline.path().is_some() && p.outline.alpha() != 0.0;
        "nHasIdentityMatrix", "(J)Z" => |p| p.transform().is_identity();
        "nGetLayerType", "(J)I" => |p| p.layer as i32;
    );
}

fn pivot(n: &NodePeer) -> (f32, f32) {
    let now = n.get(Properties::pivot);
    *n.pivot.lock() = now;
    now
}

/// Sets a side of the pivot.
fn set_pivot(n: &NodePeer, change: impl Fn((f32, f32)) -> (f32, f32)) -> bool {
    let before = n.get(|p| p.pivot).unwrap_or_else(|| *n.pivot.lock());
    n.set(Some(change(before)), |p| &mut p.pivot)
}

fn set_edges(_: &Env, n: N, l: i32, t: i32, r: i32, b: i32) -> bool {
    let edges = |p: &Properties| (p.left, p.top, p.right, p.bottom);
    let changed = n.get(edges) != (l, t, r, b);
    if changed {
        n.node.update(|p| (p.left, p.top, p.right, p.bottom) = (l, t, r, b));
    }
    changed
}

fn set_layer_paint(_: &Env, n: N, paint: PaintRef) -> bool {
    let paint = paint.map(|p| LayerPaint::from_paint(&p.paint())).unwrap_or_default();
    // Filters cannot be compared, and layers rarely get a paint.
    n.node.update(|p| p.layer_paint = paint);
    true
}

fn round_outline(_: &Env, n: N, l: i32, t: i32, r: i32, b: i32, radius: f32, alpha: f32) -> bool {
    let rect = Rect::new(l as f32, t as f32, r as f32, b as f32);
    n.set(Outline::Round { rect, radius, alpha }, |p| &mut p.outline)
}

fn register_shapes(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nGetPivotX", "(J)F", |_: &Env, n: N| pivot(&n).0)
        .method("nGetPivotY", "(J)F", |_: &Env, n: N| pivot(&n).1)
        .method("nSetPivotX", "(JF)Z", |_: &Env, n: N, x: f32| set_pivot(&n, |p| (x, p.1)))
        .method("nSetPivotY", "(JF)Z", |_: &Env, n: N, y: f32| set_pivot(&n, |p| (p.0, y)))
        .method("nResetPivot", "(J)Z", |_: &Env, n: N| n.set(None, |p| &mut p.pivot))
        .method("nSetLeftTopRightBottom", "(JIIII)Z", set_edges)
        .method("nOffsetLeftAndRight", "(JI)Z", |_: &Env, n: N, by: i32| {
            if by != 0 {
                n.node.update(|p| (p.left, p.right) = (p.left + by, p.right + by));
            }
            by != 0
        })
        .method("nOffsetTopAndBottom", "(JI)Z", |_: &Env, n: N, by: i32| {
            if by != 0 {
                n.node.update(|p| (p.top, p.bottom) = (p.top + by, p.bottom + by));
            }
            by != 0
        })
        .method("nSetClipBounds", "(JIIII)Z", |_: &Env, n: N, l: i32, t: i32, r: i32, b: i32| {
            n.set(Some(Rect::new(l as f32, t as f32, r as f32, b as f32)), |p| &mut p.clip_bounds)
        })
        .method("nSetClipBoundsEmpty", "(J)Z", |_: &Env, n: N| n.set(None, |p| &mut p.clip_bounds))
        .method("nSetOutlineNone", "(J)Z", |_: &Env, n: N| n.set(Outline::None, |p| &mut p.outline))
        .method("nSetOutlineEmpty", "(J)Z", |_: &Env, n: N| n.set(Outline::Empty, |p| &mut p.outline))
        .method("nSetOutlineRoundRect", "(JIIIIFF)Z", round_outline)
        .method("nSetOutlinePath", "(JJF)Z", |_: &Env, n: N, path: Peer<PathPeer>, alpha: f32| {
            n.set(Outline::Path { path: path.get(), alpha }, |p| &mut p.outline)
        })
        .method("nSetRevealClip", "(JZFFF)Z", |_: &Env, n: N, on: bool, x: f32, y: f32, radius: f32| {
            n.set(on.then_some((x, y, radius)), |p| &mut p.reveal)
        })
        .method("nSetLayerPaint", "(JJ)Z", set_layer_paint)
        .method("nSetRenderEffect", "(JJ)Z", |_: &Env, n: N, effect: Option<Peer<EffectPeer>>| {
            let effect = effect.map(|e| e.0.clone());
            let changed = effect.is_some() || n.get(|p| p.effect.is_some());
            if changed {
                n.node.update(|p| p.effect = effect);
            }
            changed
        })
        .method("nStretch", "(JFFFF)Z", |_: &Env, n: N, x: f32, y: f32, width: f32, height: f32| {
            n.set(Stretch { x, y, max: (width, height) }, |p| &mut p.stretch)
        })
        .method("nClearStretch", "(J)Z", |_: &Env, n: N| n.set(Stretch::default(), |p| &mut p.stretch));
}

fn register_life(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nCreate", "(Ljava/lang/String;)J", |env: &Env, name: Option<String>| {
            Peer::new(env, NodePeer::new(&name.unwrap_or_default()))
        })
        .method("nGetNativeFinalizer", "()J", |env: &Env| Peer::<NodePeer>::finalizer(env))
        .method("nDiscardDisplayList", "(J)V", |_: &Env, n: N| n.node.set_list(None))
        .method("nIsValid", "(J)Z", |_: &Env, n: N| n.node.has_list())
        .method("nGetUniqueId", "(J)J", |_: &Env, n: N| Arc::as_ptr(&n.node) as i64)
        .method("nOutput", "(J)V", |_: &Env, _: N| {})
        .method("nGetUsageSize", "(J)I", |_: &Env, n: N| n.node.size() as i32)
        .method("nGetAllocatedSize", "(J)I", |_: &Env, n: N| n.node.size() as i32)
        // `RenderNode.USAGE_BACKGROUND`.
        .method("nSetUsageHint", "(JI)V", |_: &Env, n: N, hint: i32| {
            n.set(hint == 1, |p| &mut p.background);
        })
        .method("nSetIsTextureView", "(J)V", |_: &Env, _: N| {})
        .method("nSetAllowForceDark", "(JZ)Z", |_: &Env, n: N, on: bool| n.set(on, |p| &mut p.may_get_dark))
        .method("nGetAllowForceDark", "(J)Z", |_: &Env, n: N| n.get(|p| p.may_get_dark))
        .method("nGetTransformMatrix", "(JJ)V", |_: &Env, n: N, to: Peer<MatrixPeer>| {
            to.set(n.get(Properties::transform));
        })
        .method("nGetInverseTransformMatrix", "(JJ)V", |_: &Env, n: N, to: Peer<MatrixPeer>| {
            to.set(n.get(Properties::transform).invert().unwrap_or(Matrix::IDENTITY));
        })
        .method("nGetAnimationMatrix", "(JJ)Z", |_: &Env, n: N, to: Peer<MatrixPeer>| {
            let own = n.get(|p| p.animation_matrix);
            own.into_iter().for_each(|m| to.set(m));
            own.is_some()
        })
        .method(
            "nRequestPositionUpdates",
            "(JLjava/lang/ref/WeakReference;)V",
            |env: &Env, n: N, listener: Ref| places::watch(env, &n.node, listener),
        )
        .method("nAddAnimator", "(JJ)V", |_: &Env, n: N, animator: Peer<AnimatorPeer>| {
            animator.attach(&n.node);
        })
        .method("nEndAllAnimators", "(J)V", |_: &Env, n: N| {
            n.node.end_new_animators().0.iter().for_each(|ended| ended());
        })
        .method("nForceEndAnimators", "(J)V", |_: &Env, n: N| n.node.stop_animators());
}

pub(super) fn register(reg: &mut Registry) {
    register_setters(reg);
    register_getters(reg);
    register_shapes(reg);
    register_life(reg);
}
