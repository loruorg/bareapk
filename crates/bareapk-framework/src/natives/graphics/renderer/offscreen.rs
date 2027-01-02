//! Nodes that are drawn into memory: `HardwareRenderer.createHardwareBitmap` and `HardwareBufferRenderer`.

use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Node, Painter, Renderer};
use bareapk_gfx::filter::Light;
use bareapk_gfx::geom::Matrix;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::super::bitmap::{NewBitmap, new_object, no_memory};
use super::super::hardware_buffer::{self, BufferPeer};
use super::super::node::NodePeer;
use super::super::peers::SpacePeer;

type N = Peer<NodePeer>;

/// The Rust side of a `HardwareBufferRenderer`.
struct OffscreenPeer {
    root: Arc<Node>,
    buffer: BufferPeer,
    light: Mutex<Light>,
}

type O = Peer<OffscreenPeer>;

/// No shadows, until the app says where the light is.
fn dark() -> Light {
    Light { ambient_alpha: 0.0, spot_alpha: 0.0, ..Light::default() }
}

/// Draws a node that belongs to no window. What was in the bitmap is gone.
fn draw(env: &Env, node: &Arc<Node>, to: &Bitmap, m: &Matrix, light: Light) {
    let nanos = env.vm().os().monotonic_nanos();
    env.blocking(|| {
        node.sync(nanos);
        let all = to.info().bounds();
        let mut painter = Painter::new(to.info(), all);
        painter.light = light;
        painter.concat(m);
        node.draw(&mut painter);
        let stride = to.stride();
        let mut pixels = to.write();
        pixels.bytes_mut().fill(0);
        Renderer::default().draw(&painter, pixels.bytes_mut(), stride, &[all]);
    });
}

pub(super) fn hardware_bitmap(env: &Env, n: N, width: i32, height: i32) -> Result<Ref, Thrown> {
    if width <= 0 || height <= 0 {
        return Ok(Ref::NULL);
    }
    let (width, height) = (width as u32, height as u32);
    let bitmap = Bitmap::new(ImageInfo::rgba(width, height)).ok_or_else(|| no_memory(env, width, height))?;
    draw(env, &n.node, &bitmap, &Matrix::IDENTITY, dark());
    new_object(env, bitmap, NewBitmap { hardware: true, ..NewBitmap::default() })
}

/// The matrix for a `SurfaceControl.BufferTransform`. The size is the one before the turn.
fn turned(transform: i32, width: f32, height: f32) -> Matrix {
    match transform {
        3 => Matrix([-1.0, 0.0, width, 0.0, -1.0, height, 0.0, 0.0, 1.0]),
        4 => Matrix([0.0, -1.0, height, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]),
        7 => Matrix([0.0, 1.0, 0.0, -1.0, 0.0, width, 0.0, 0.0, 1.0]),
        _ => Matrix::IDENTITY,
    }
}

const DONE: i32 = 0;

fn render(
    env: &Env,
    o: O,
    transform: i32,
    width: i32,
    height: i32,
    space: Option<Peer<SpacePeer>>,
    consumer: Ref,
) -> Result<i32, Thrown> {
    let mut to = o.buffer.bitmap.clone();
    if let Some(space) = space {
        to.set_color_space(space.0);
    }
    let light = *o.light.lock();
    draw(env, &o.root, &to, &turned(transform, width as f32, height as f32), light);
    env.blocking(|| o.buffer.changed());
    // The pixels are ready, so nobody has to wait for a fence.
    const NO_FENCE: i32 = -1;
    const CLASS: &str = "android/graphics/HardwareBufferRenderer";
    let descriptor = "(Ljava/util/function/Consumer;II)V";
    env.call_static::<()>(CLASS, "invokeRenderCallback", descriptor, (consumer, NO_FENCE, DONE))?;
    Ok(DONE)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/HardwareBufferRenderer")
        .method("nCreateRootRenderNode", "()J", |env: &Env| Peer::new(env, NodePeer::new("root")))
        .method("nDestroyRootRenderNode", "(J)V", |_: &Env, node: N| node.free())
        .method(
            "nCreateHardwareBufferRenderer",
            "(Landroid/hardware/HardwareBuffer;J)J",
            |env: &Env, buffer: Ref, root: N| {
                let buffer = hardware_buffer::of_object(env, buffer)?.share();
                let made = OffscreenPeer { root: root.node.clone(), buffer, light: Mutex::new(dark()) };
                Ok::<_, Thrown>(Peer::new(env, made))
            },
        )
        .method("nGetFinalizer", "()J", |env: &Env| Peer::<OffscreenPeer>::finalizer(env))
        .method("nRender", "(JIIIJLjava/util/function/Consumer;)I", render)
        .method("nSetLightGeometry", "(JFFFF)V", |_: &Env, o: O, x: f32, y: f32, z: f32, radius: f32| {
            let mut light = o.light.lock();
            (light.center, light.radius) = ([x, y, z], radius);
        })
        .method("nSetLightAlpha", "(JFF)V", |_: &Env, o: O, ambient: f32, spot: f32| {
            let mut light = o.light.lock();
            (light.ambient_alpha, light.spot_alpha) = (ambient, spot);
        });
}
