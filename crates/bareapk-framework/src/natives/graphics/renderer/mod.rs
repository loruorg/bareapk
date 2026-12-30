//! `HardwareRenderer`: draws the nodes of a window on its surface.

mod buffers;
mod metrics;
mod thread;
mod window;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Node, Painter, Renderer, Surface};
use bareapk_gfx::geom::{IRect, Rect};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use self::metrics::{Observer, Times};
use self::window::Window;
use super::bitmap::{BitmapPeer, NewBitmap, new_object, no_memory};
use super::node::NodePeer;
use super::texture::{self, LayerPeer};
use super::vector::VectorAnimatorPeer;
use crate::natives::view::surface::target_of;
use crate::raw::nothing;

/// The Rust side of a `HardwareRenderer`.
struct WindowPeer(Arc<Window>);
/// The Rust side of a `HardwareRendererObserver`.
struct ObserverPeer(Arc<Observer>);

/// What holds for all windows of an app.
#[derive(Default)]
struct Settings {
    /// `HardwareRenderer.setDrawingEnabled` was called with false.
    paused: AtomicBool,
}

type W = Peer<WindowPeer>;
type N = Peer<NodePeer>;
const CLASS: &str = "android/graphics/HardwareRenderer";

/// The place of the time of a frame in the numbers that Java gives.
const VSYNC: usize = 3;

fn draw_frame(env: &Env, w: W, info: Ref, count: i32) -> Result<i32, Thrown> {
    let numbers = env.array_range::<i64>(info, 0, count)?.to_vec();
    let nanos = numbers.get(VSYNC).copied().filter(|n| *n > 0);
    let nanos = nanos.unwrap_or_else(|| env.vm().os().monotonic_nanos());
    if env.vm().extension::<Settings>().paused.load(Ordering::Relaxed) {
        return Ok(window::DROPPED);
    }
    Ok(w.0.frame(env, nanos, Times::new(env, &numbers)))
}

fn set_surface(env: &Env, w: W, surface: Ref, _discard: bool) -> Result<(), Thrown> {
    let target = surface.non_null().map(|s| target_of(env, s)).transpose()?;
    w.0.set_target(env, target.map(|t| Arc::new((*t).clone())));
    Ok(())
}

fn add_node(_: &Env, w: W, n: N, front: bool) {
    w.0.change(|s| {
        // The newest node is at the outside.
        if front {
            s.front.push(n.node.clone());
        } else {
            s.behind.insert(0, n.node.clone());
        }
        s.force = true;
    });
}

fn remove_node(_: &Env, w: W, n: N) {
    w.0.change(|s| {
        s.front.retain(|own| !Arc::ptr_eq(own, &n.node));
        s.behind.retain(|own| !Arc::ptr_eq(own, &n.node));
        s.force = true;
    });
}

/// Draws a node that belongs to no window.
fn picture_of(env: &Env, node: &Arc<Node>, width: u32, height: u32) -> Result<Bitmap, Thrown> {
    let nanos = env.vm().os().monotonic_nanos();
    let made = env.blocking(|| {
        let bitmap = Bitmap::new(ImageInfo::rgba(width, height))?;
        node.sync(nanos);
        let all = bitmap.info().bounds();
        let mut painter = Painter::new(bitmap.info(), all);
        (painter.light.ambient_alpha, painter.light.spot_alpha) = (0.0, 0.0);
        node.draw(&mut painter);
        let stride = bitmap.stride();
        Renderer::default().draw(&painter, bitmap.write().bytes_mut(), stride, &[all]);
        Some(bitmap)
    });
    made.ok_or_else(|| no_memory(env, width, height))
}

fn hardware_bitmap(env: &Env, n: N, width: i32, height: i32) -> Result<Ref, Thrown> {
    if width <= 0 || height <= 0 {
        return Ok(Ref::NULL);
    }
    let bitmap = picture_of(env, &n.node, width as u32, height as u32)?;
    new_object(env, bitmap, NewBitmap { hardware: true, ..NewBitmap::default() })
}

/// Results of `PixelCopy`.
const COPIED: i32 = 0;
const NO_DATA: i32 = 3;
const BAD_TARGET: i32 = 5;

/// `PixelCopy`: the last picture of a surface, scaled into a bitmap.
fn copy_surface(env: &Env, surface: Ref, l: i32, t: i32, r: i32, b: i32, request: Ref) -> Result<(), Thrown> {
    let picture = target_of(env, surface)?.layer.picture();
    let result = match picture {
        None => NO_DATA,
        Some(picture) => {
            let info = ImageInfo::rgba(picture.width, picture.height);
            let all = info.bounds();
            let part = IRect::new(l, t, r, b);
            let part = if part.is_empty() { all } else { part.intersect(&all) };
            let size = (part.width().max(0), part.height().max(0));
            let raw: i64 = env.call(request, "getDestinationBitmap", "(II)J", size)?;
            let to = Peer::<BitmapPeer>::from_raw(env, raw).and_then(|b| b.get());
            let from = Bitmap::from_bytes(info, &picture.pixels);
            match (from, to) {
                (Some(from), Some(to)) => {
                    env.blocking(|| copy_part(&from, &part.to_rect(), &to));
                    COPIED
                }
                _ => BAD_TARGET,
            }
        }
    };
    env.call(request, "onCopyFinished", "(I)V", (result,))
}

fn copy_part(from: &Bitmap, part: &Rect, to: &Bitmap) {
    use bareapk_gfx::canvas::Paint;
    use bareapk_gfx::raster::BlendMode;
    let paint = Paint { filter_bitmap: true, anti_alias: false, ..Paint::default() };
    let all = to.info().bounds().to_rect();
    Surface::new(to).draw(|p| p.draw_bitmap_rect(from, part, &all, &paint.with_blend(BlendMode::Src)));
}

fn register_window(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nCreateRootRenderNode", "()J", |env: &Env| Peer::new(env, NodePeer::new("root")))
        .method("nCreateProxy", "(ZJ)J", |env: &Env, translucent: bool, root: N| {
            Peer::new(
                env,
                WindowPeer(Arc::new(Window::new(root.node.clone(), root.vectors.clone(), !translucent))),
            )
        })
        .method("nDeleteProxy", "(J)V", |env: &Env, w: W| {
            w.0.close(env);
            w.free();
        })
        .method("nSetSurface", "(JLandroid/view/Surface;Z)V", set_surface)
        .method("nSyncAndDrawFrame", "(J[JI)I", draw_frame)
        .method("nDestroy", "(JJ)V", |env: &Env, w: W, _: Option<N>| w.0.close(env))
        .method("nDestroyHardwareResources", "(J)V", |env: &Env, w: W| {
            w.0.wait(env);
            bareapk_gfx::canvas::clear_glyph_cache();
        })
        .method("nPause", "(J)Z", |env: &Env, w: W| {
            w.0.wait(env);
            false
        })
        .method("nSetStopped", "(JZ)V", |env: &Env, w: W, stopped: bool| {
            w.0.wait(env);
            w.0.change(|s| s.stopped = stopped);
        })
        .method("nFence", "(J)V", |env: &Env, w: W| w.0.wait(env))
        .method("nStopDrawing", "(J)V", |env: &Env, w: W| w.0.wait(env))
        .method("nSetOpaque", "(JZ)V", |_: &Env, w: W, opaque: bool| {
            w.0.change(|s| (s.opaque, s.force) = (opaque, true));
        })
        .method("nSetLightGeometry", "(JFFFF)V", |_: &Env, w: W, x: f32, y: f32, z: f32, radius: f32| {
            w.0.change(|s| (s.light.center, s.light.radius) = ([x, y, z], radius));
        })
        .method("nSetLightAlpha", "(JFF)V", |_: &Env, w: W, ambient: f32, spot: f32| {
            w.0.change(|s| (s.light.ambient_alpha, s.light.spot_alpha) = (ambient, spot));
        })
        .method("nSetColorMode", "(JI)F", |_: &Env, _: W, _: i32| 1.0f32)
        .method("nForceDrawNextFrame", "(J)V", |_: &Env, w: W| w.0.change(|s| s.force = true))
        .method("nAddRenderNode", "(JJZ)V", add_node)
        .method("nRemoveRenderNode", "(JJ)V", remove_node)
        .method("nDrawRenderNode", "(JJ)V", |_: &Env, _: W, _: N| {})
        // Animators belong to their nodes, and every frame visits all nodes.
        .method("nRegisterAnimatingRenderNode", "(JJ)V", |_: &Env, _root: N, _: N| {})
        .method(
            "nRegisterVectorDrawableAnimator",
            "(JJ)V",
            |_: &Env, root: N, animator: Peer<VectorAnimatorPeer>| {
                let mut vectors = root.vectors.lock();
                if !vectors.iter().any(|own| Arc::ptr_eq(own, &animator.0)) {
                    vectors.push(animator.0.clone());
                }
            },
        )
        .method("nLoadSystemProperties", "(J)Z", |_: &Env, _: W| false)
        .method("nIsDrawingEnabled", "()Z", |env: &Env| {
            !env.vm().extension::<Settings>().paused.load(Ordering::Relaxed)
        })
        .method("nSetDrawingEnabled", "(Z)V", |env: &Env, on: bool| {
            env.vm().extension::<Settings>().paused.store(!on, Ordering::Relaxed);
        })
        .method("isWebViewOverlaysEnabled", "()Z", |_: &Env| false)
        .method("nGetRenderThreadTid", "(J)I", |env: &Env, _: W| env.vm().os().gettid())
        .method("nCreateHardwareBitmap", "(JII)Landroid/graphics/Bitmap;", hardware_bitmap)
        .method(
            "nCopySurfaceInto",
            "(Landroid/view/Surface;IIIILandroid/graphics/HardwareRenderer$CopyRequest;)V",
            copy_surface,
        );
}

fn register_calls(reg: &mut Registry) {
    reg.class(CLASS)
        .method(
            "nSetFrameCallback",
            "(JLandroid/graphics/HardwareRenderer$FrameDrawingCallback;)V",
            |env: &Env, w: W, call: Ref| {
                let call = call.non_null().map(|c| env.global(c));
                w.0.change(|s| s.calls.draw = call);
            },
        )
        .method(
            "nSetFrameCommitCallback",
            "(JLandroid/graphics/HardwareRenderer$FrameCommitCallback;)V",
            |env: &Env, w: W, call: Ref| {
                let call = call.non_null().map(|c| env.global(c));
                w.0.change(|s| s.calls.commit.extend(call));
            },
        )
        .method(
            "nSetFrameCompleteCallback",
            "(JLandroid/graphics/HardwareRenderer$FrameCompleteCallback;)V",
            |env: &Env, w: W, call: Ref| {
                let call = call.non_null().map(|c| env.global(c));
                w.0.change(|s| s.calls.complete = call);
            },
        )
        .method("nAddObserver", "(JJ)V", |_: &Env, w: W, observer: Peer<ObserverPeer>| {
            w.0.change(|s| s.observers.push(observer.0.clone()));
        })
        .method("nRemoveObserver", "(JJ)V", |_: &Env, w: W, observer: Peer<ObserverPeer>| {
            w.0.change(|s| s.observers.retain(|own| !Arc::ptr_eq(own, &observer.0)));
        });
    reg.class("android/graphics/HardwareRendererObserver")
        .method(
            "nCreateObserver",
            "(Ljava/lang/ref/WeakReference;Z)J",
            |env: &Env, listener: Ref, _: bool| {
                Peer::new(env, ObserverPeer(Arc::new(Observer::new(env.global(listener)))))
            },
        )
        .method("nGetNextBuffer", "(J[J)I", |env: &Env, observer: Peer<ObserverPeer>, to: Ref| {
            observer.0.next(env, to)
        });
}

fn register_layers(reg: &mut Registry) {
    type L = Peer<LayerPeer>;
    reg.class(CLASS)
        .method("nCreateTextureLayer", "(J)J", |env: &Env, _: W| texture::new_layer(env))
        // The next frame reads the newest picture of every layer by itself.
        .method("nPushLayerUpdate", "(JJ)V", |_: &Env, _: W, _: L| {})
        .method("nCancelLayerUpdate", "(JJ)V", |_: &Env, _: W, _: L| {})
        .method("nDetachSurfaceTexture", "(JJ)V", |_: &Env, _: W, layer: L| layer.0.detach())
        .method("nCopyLayerInto", "(JJJ)Z", |env: &Env, _: W, layer: L, to: Peer<BitmapPeer>| {
            let to = to.live(env)?;
            Ok::<bool, Thrown>(env.blocking(|| layer.0.copy_into(&to)))
        })
        .method("nBuildLayer", "(JJ)V", |_: &Env, _: W, _: N| {});
}

pub(super) fn register(reg: &mut Registry) {
    register_window(reg);
    register_calls(reg);
    register_layers(reg);
    // Hints for a graphics card, tools for developers, and settings of a screen with more colors than this one has.
    nothing(
        reg,
        CLASS,
        &[
            ("nSetSurfaceControl", "(JJ)V"),
            ("nSetName", "(JLjava/lang/String;)V"),
            ("nSetSdrWhitePoint", "(JF)V"),
            ("nSetTargetSdrHdrRatio", "(JF)V"),
            ("nSetIsHighEndGfx", "(Z)V"),
            ("nSetIsLowRam", "(Z)V"),
            ("nSetIsSystemOrPersistent", "(Z)V"),
            ("nSetContentDrawBounds", "(JIIII)V"),
            ("nSetForceDark", "(JZ)V"),
            ("nSetHighContrastText", "(Z)V"),
            ("nSetDebuggingEnabled", "(Z)V"),
            ("nSetIsolatedProcess", "(Z)V"),
            ("nSetContextPriority", "(I)V"),
            ("nSetDisplayDensityDpi", "(I)V"),
            ("nSetRtAnimationsEnabled", "(Z)V"),
            ("nSetProcessStatsBuffer", "(I)V"),
            ("nRotateProcessStatsBuffer", "()V"),
            ("nInitDisplayInfo", "(IIFIJJZZ)V"),
            ("nNotifyFramePending", "(J)V"),
            ("nNotifyCallbackPending", "(J)V"),
            ("nNotifyExpensiveFrame", "(J)V"),
            ("nAllocateBuffers", "(J)V"),
            ("nTrimMemory", "(I)V"),
            ("nTrimCaches", "(I)V"),
            ("nOverrideProperty", "(Ljava/lang/String;Ljava/lang/String;)V"),
            ("nDumpProfileInfo", "(JLjava/io/FileDescriptor;I)V"),
            ("nDumpGlobalProfileInfo", "(Ljava/io/FileDescriptor;I)V"),
            (
                "nSetASurfaceTransactionCallback",
                "(JLandroid/graphics/HardwareRenderer$ASurfaceTransactionCallback;)V",
            ),
            (
                "nSetPrepareSurfaceControlForWebviewCallback",
                "(JLandroid/graphics/HardwareRenderer$PrepareSurfaceControlForWebviewCallback;)V",
            ),
            ("nSetPictureCaptureCallback", "(JLandroid/graphics/HardwareRenderer$PictureCapturedCallback;)V"),
            ("disableVsync", "()V"),
            ("preload", "()V"),
            ("setupShadersDiskCache", "(Ljava/lang/String;Ljava/lang/String;)V"),
        ],
    );
}
