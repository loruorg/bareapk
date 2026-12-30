//! `Picture`: recorded drawing calls, and `YuvImage`.

use std::sync::Arc;

use bareapk_gfx::canvas::{DisplayList, Op, Recorder};
use bareapk_gfx::color::{ColorSpace, Transfer};
use bareapk_gfx::picture::{YuvLayout, YuvPair, encode_yuv};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::canvas::CanvasPeer;
use super::streams::JavaOutput;

#[derive(Clone, Default)]
struct State {
    width: i32,
    height: i32,
    list: Arc<DisplayList>,
    /// The number of the canvas while the app records.
    canvas: i64,
}

type P = Peer<Mutex<State>>;

/// Ends the recording and keeps its calls.
fn end(env: &Env, picture: &Mutex<State>) {
    let raw = std::mem::take(&mut picture.lock().canvas);
    let Some(canvas) = Peer::<CanvasPeer>::from_raw(env, raw) else { return };
    if let Some(list) = canvas.record(Recorder::finish) {
        picture.lock().list = Arc::new(list);
    }
}

fn begin(env: &Env, picture: P, width: i32, height: i32) -> Peer<CanvasPeer> {
    let canvas = Peer::new(env, CanvasPeer::for_picture(width.max(1), height.max(1)));
    *picture.lock() = State { width, height, list: Arc::default(), canvas: canvas.raw() };
    canvas
}

/// Files with drawing calls have a form that only one version of the platform can read, and nobody else writes them.
const NO_FILES: &str = "files of android.graphics.Picture";

fn register_picture(reg: &mut Registry) {
    reg.class("android/graphics/Picture")
        .method("nativeConstructor", "(J)J", |env: &Env, from: Option<P>| {
            let state = from.map(|p| p.lock().clone()).unwrap_or_default();
            Peer::new(env, Mutex::new(State { canvas: 0, ..state }))
        })
        .method("nativeDestructor", "(J)V", |_: &Env, picture: P| picture.free())
        .method("nativeGetWidth", "(J)I", |_: &Env, picture: P| picture.lock().width)
        .method("nativeGetHeight", "(J)I", |_: &Env, picture: P| picture.lock().height)
        .method("nativeBeginRecording", "(JII)J", begin)
        .method("nativeEndRecording", "(J)V", |env: &Env, picture: P| end(env, &picture))
        .method("nativeDraw", "(JJ)V", |env: &Env, canvas: Peer<CanvasPeer>, picture: P| {
            end(env, &picture);
            let list = picture.lock().list.clone();
            canvas.op(Op::Picture(list));
        })
        .method("nativeCreateFromStream", "(Ljava/io/InputStream;[B)J", |env: &Env, _: Ref, _: Ref| {
            env.vm().note_missing(NO_FILES);
            0i64
        })
        .method("nativeWriteToStream", "(JLjava/io/OutputStream;[B)Z", |env: &Env, _: P, _: Ref, _: Ref| {
            env.vm().note_missing(NO_FILES);
            false
        });
}

/// Numbers of `ImageFormat`.
const NV21: i32 = 17;
const YUY2: i32 = 20;

fn compress(
    env: &Env,
    from: Ref,
    format: i32,
    width: i32,
    height: i32,
    offsets: Ref,
    strides: Ref,
    quality: i32,
    stream: Ref,
    storage: Ref,
) -> Result<bool, Thrown> {
    let bytes = env.read_array::<i8>(from)?;
    let numbers = |array: Ref| -> Result<Vec<usize>, Thrown> {
        Ok(env.read_array::<i32>(array)?.into_iter().map(|v| v.max(0) as usize).collect())
    };
    let (offsets, strides) = (numbers(offsets)?, numbers(strides)?);
    let layout = match (format, &offsets[..], &strides[..]) {
        (NV21, [y, vu, ..], [row, vu_row, ..]) => {
            YuvLayout::Planes { luma: (*y, *row), chroma: (*vu, *vu_row) }
        }
        (YUY2, [start, ..], [row, ..]) => YuvLayout::Packed { start: *start, row: *row },
        _ => return Ok(false),
    };
    let size = (width.max(0) as u32, height.max(0) as u32);
    let quality = quality.clamp(0, 100) as u8;
    let made = env.blocking(|| encode_yuv(bytemuck::cast_slice(&bytes), layout, size, quality));
    let Some(made) = made else { return Ok(false) };
    JavaOutput::new(env, stream, storage).write(&made)?;
    Ok(true)
}

/// The color space of a `DataSpace` that pictures with a high range can have.
fn space_of(number: i32) -> Option<ColorSpace> {
    let gamut = match number >> 16 & 0x3f {
        1 => ColorSpace::SRGB,
        6 => ColorSpace::BT2020,
        10 => ColorSpace::DISPLAY_P3,
        _ => return None,
    };
    let transfer = match number >> 22 & 0x1f {
        2 => Transfer::SRGB,
        7 => Transfer::PQ_CURVE,
        8 => Transfer::HLG_CURVE,
        _ => return None,
    };
    Some(ColorSpace { transfer, ..gamut })
}

fn compress_pair(
    env: &Env,
    hdr: Ref,
    hdr_space: i32,
    sdr: Ref,
    sdr_space: i32,
    width: i32,
    height: i32,
    quality: i32,
    stream: Ref,
    storage: Ref,
) -> Result<bool, Thrown> {
    let (Some(hdr_space), Some(sdr_space)) = (space_of(hdr_space), space_of(sdr_space)) else {
        return Ok(false);
    };
    let (hdr, sdr) = (env.read_array::<i8>(hdr)?, env.read_array::<i8>(sdr)?);
    let pair = YuvPair {
        hdr: bytemuck::cast_slice(&hdr),
        hdr_space,
        sdr: bytemuck::cast_slice(&sdr),
        sdr_space,
        width: width.max(0) as u32,
        height: height.max(0) as u32,
    };
    let Some(made) = env.blocking(|| pair.encode(quality.clamp(0, 100) as u8)) else { return Ok(false) };
    JavaOutput::new(env, stream, storage).write(&made)?;
    Ok(true)
}

pub(super) fn register(reg: &mut Registry) {
    register_picture(reg);
    reg.class("android/graphics/YuvImage")
        .method("nativeCompressToJpeg", "([BIII[I[IILjava/io/OutputStream;[B)Z", compress)
        .method("nativeCompressToJpegR", "([BI[BIIIILjava/io/OutputStream;[B)Z", compress_pair);
}
