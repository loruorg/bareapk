//! `RecordingCanvas`: canvases whose calls become the content of a node.

use std::sync::Arc;

use bareapk_gfx::animation::{LiveDraw, LiveShape};
use bareapk_gfx::canvas::{Op, Recorder};
use bareapk_gfx::color::Color;
use bareapk_vm::{Env, Peer, Registry};

use super::animator::{PaintValuePeer, ValuePeer};
use super::canvas::CanvasPeer;
use super::node::NodePeer;
use super::shader::Builder;
use super::texture::LayerPeer;

type C = Peer<CanvasPeer>;
type V = Peer<ValuePeer>;

/// Bitmaps with more pixels on one side cannot be drawn on most devices.
const LARGEST: i32 = 16384;

fn live(c: &CanvasPeer, shape: LiveShape, paint: &PaintValuePeer) {
    c.op(Op::Live(Arc::new(LiveDraw::new(shape, paint.0.clone()))));
}

fn draw_round_rect(_: &Env, c: C, l: V, t: V, r: V, b: V, rx: V, ry: V, paint: Peer<PaintValuePeer>) {
    live(&c, LiveShape::RoundRect([l, t, r, b, rx, ry].map(|v| v.0.clone())), &paint);
}

fn draw_ripple(
    _: &Env,
    c: C,
    x: V,
    y: V,
    radius: V,
    paint: Peer<PaintValuePeer>,
    progress: V,
    turbulence: V,
    color: i32,
    program: Peer<Builder>,
) {
    let values = [x, y, radius, progress, turbulence].map(|v| v.0.clone());
    let color = Color::from_argb(color as u32);
    live(&c, LiveShape::Ripple(values, color, Box::new(program.lock().clone())), &paint);
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/RecordingCanvas")
        .method(
            "nCreateDisplayListCanvas",
            "(JII)J",
            |env: &Env, _: Peer<NodePeer>, width: i32, height: i32| {
                Peer::new(env, CanvasPeer::recording(width, height))
            },
        )
        .method(
            "nResetDisplayListCanvas",
            "(JJII)V",
            |_: &Env, c: C, _: Peer<NodePeer>, width: i32, height: i32| {
                // Java uses a canvas again for another node.
                c.restart(width, height);
            },
        )
        .method("nFinishRecording", "(JJ)V", |_: &Env, c: C, n: Peer<NodePeer>| {
            n.node.set_list(c.record(Recorder::finish));
        })
        .method("nEnableZ", "(JZ)V", |_: &Env, c: C, on: bool| c.op(Op::ZOrder(on)))
        .method("nDrawRenderNode", "(JJ)V", |_: &Env, c: C, n: Peer<NodePeer>| {
            c.op(Op::Node(n.node.clone()));
        })
        .method("nDrawCircle", "(JJJJJ)V", |_: &Env, c: C, x: V, y: V, radius: V, p: Peer<PaintValuePeer>| {
            live(&c, LiveShape::Circle([x, y, radius].map(|v| v.0.clone())), &p);
        })
        .method("nDrawRoundRect", "(JJJJJJJJ)V", draw_round_rect)
        .method("nDrawRipple", "(JJJJJJJIJ)V", draw_ripple)
        .method("nDrawTextureLayer", "(JJ)V", |_: &Env, c: C, layer: Peer<LayerPeer>| {
            c.op(Op::Live(layer.0.clone()));
        })
        .method("nGetMaximumTextureWidth", "()I", |_: &Env| LARGEST)
        .method("nGetMaximumTextureHeight", "()I", |_: &Env| LARGEST);
}
