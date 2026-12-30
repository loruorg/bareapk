//! `android.media.MediaCodec`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_media::codec::BadMedia;
use bareapk_media::coder::Info;
use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::codec_list;
use super::events::Owner;
use super::format::{Format, Value, buffer_over, new_buffer};
use super::machine::{Got, Machine, News, Place, Tell, Trouble};
use super::screen;
use crate::natives::view::surface::{self, new_target};
use crate::raw::{Words, nothing};

const CLASS: &str = "android/media/MediaCodec";
const CONTEXT: &str = "mNativeContext";

/// Answers of `dequeueOutputBuffer`.
const TRY_AGAIN: i32 = -1;
const FORMAT_CHANGED: i32 = -2;
const BUFFERS_CHANGED: i32 = -3;
/// Events for the callback, and the event of a picture on the screen.
const CALLBACK: i32 = 1;
const RENDERED: i32 = 3;
const INPUT_AVAILABLE: i32 = 1;
const OUTPUT_AVAILABLE: i32 = 2;
const FAILED: i32 = 3;
const FORM_CHANGED: i32 = 4;

const ENCODE: i32 = 1;
/// `ERROR_MALFORMED` of the platform.
const MALFORMED: i32 = -1007;

/// A `MediaCodec` object.
struct Java {
    machine: Arc<Machine>,
    owner: Arc<Owner>,
    own: Mutex<Own>,
}

#[derive(Clone, Copy, Default)]
struct Own {
    /// How far the pictures are turned on the screen, in degrees.
    turned: u32,
    tells_shown: bool,
}

type J = Arc<Java>;

fn codec(env: &Env, this: Ref) -> Result<J, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    let peer = Peer::<J>::from_raw(env, raw);
    peer.map(|p| (*p).clone()).ok_or_else(|| env.throw_state("the codec was released"))
}

fn bad_argument(env: &Env) -> Thrown {
    env.throw("java/lang/IllegalArgumentException", "")
}

/// The exception for what went wrong.
fn thrown(env: &Env, t: Trouble) -> Thrown {
    match t {
        Trouble::State => env.throw("java/lang/IllegalStateException", ""),
        Trouble::Argument => bad_argument(env),
        Trouble::Broken(e) => match exception(env, &e) {
            Ok(object) => env.throw_object(object),
            Err(thrown) => thrown,
        },
    }
}

/// Does something with the codec, while the thread is outside of the runtime.
fn with<R>(env: &Env, this: Ref, f: impl FnOnce(&Arc<Machine>) -> Result<R, Trouble>) -> Result<R, Thrown> {
    let c = codec(env, this)?;
    env.blocking(|| f(&c.machine)).map_err(|t| thrown(env, t))
}

fn exception(env: &Env, e: &BadMedia) -> Result<Ref, Thrown> {
    let text = env.new_string(&e.to_string())?;
    env.new_object("android/media/MediaCodec$CodecException", "(IILjava/lang/String;)V", (MALFORMED, 0, text))
}

fn set_up(
    env: &Env,
    this: Ref,
    name: String,
    is_type: bool,
    encoder: bool,
    _pid: i32,
    _uid: i32,
) -> Result<(), Thrown> {
    let entry = if is_type { codec_list::by_mime(&name, encoder) } else { codec_list::by_name(&name) };
    let Some(entry) = entry else {
        env.vm().note_missing(&format!("the {} {name}", if encoder { "encoder" } else { "decoder" }));
        let text = format!("Failed to initialize {name}, error 0xfffffffe (NAME_NOT_FOUND)");
        return Err(env.throw("java/lang/IllegalArgumentException", &text));
    };
    let java =
        Java { machine: Machine::new(entry), owner: Arc::new(Owner::new(env, this)?), own: Mutex::default() };
    env.set_field(this, CONTEXT, Peer::new(env, Arc::new(java)).raw())
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(peer) = Peer::<J>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        peer.machine.stop();
        peer.free();
    }
    Ok(())
}

fn configure(env: &Env, words: &[u32]) -> Result<(), Thrown> {
    let mut w = Words::new(words);
    let (this, names, values, output) = (w.object(), w.object(), w.object(), w.object());
    let (crypto, _descrambler, flags) = (w.object(), w.object(), w.int());
    let c = codec(env, this)?;
    if !crypto.is_null() {
        env.vm().note_missing("encrypted streams for android.media.MediaCodec");
        return Err(env.throw("java/lang/IllegalArgumentException", "encrypted streams"));
    }
    let format = Format::from_arrays(env, names, values)?;
    let turned = format.get_int("rotation-degrees").unwrap_or(0).rem_euclid(360) as u32;
    c.own.lock().turned = turned;
    let show = if output.is_null() {
        None
    } else {
        let gone = "The surface has been released";
        let target = surface::target_of(env, output);
        let target = target.map_err(|_| env.throw("java/lang/IllegalArgumentException", gone))?;
        Some(screen::show_on((*target).clone(), turned))
    };
    c.machine.configure(format, show, flags & ENCODE != 0).map_err(|t| thrown(env, t))
}

/// Turns the news of the codec into the events of the callback.
fn tell(owner: Arc<Owner>) -> Tell {
    Arc::new(move |news| match news {
        News::Input(n) => owner.tell(CALLBACK, INPUT_AVAILABLE, n as i32, |_| Ok(Ref::NULL)),
        News::Output(n, info) => owner.tell(CALLBACK, OUTPUT_AVAILABLE, n as i32, move |env| {
            let object = env.new_object("android/media/MediaCodec$BufferInfo", "()V", ())?;
            set_info(env, object, info)?;
            Ok(object)
        }),
        News::Form(format) => owner.tell(CALLBACK, FORM_CHANGED, 0, move |env| format.to_map(env)),
        News::Failed(e) => owner.tell(CALLBACK, FAILED, 0, move |env| exception(env, &e)),
    })
}

fn set_info(env: &Env, object: Ref, info: Info) -> Result<(), Thrown> {
    env.call(object, "set", "(IIJI)V", (0, info.size as i32, info.time, info.flags as i32))
}

fn reset(env: &Env, this: Ref) -> Result<(), Thrown> {
    let c = codec(env, this)?;
    env.blocking(|| c.machine.stop());
    c.machine.set_listener(None);
    Ok(())
}

/// The time to wait in microseconds: a number below zero has no end.
fn patience(time: i64) -> Option<Duration> {
    u64::try_from(time).ok().map(Duration::from_micros)
}

fn dequeue_input(env: &Env, this: Ref, time: i64) -> Result<i32, Thrown> {
    let found = with(env, this, |m| m.dequeue_input(patience(time)))?;
    Ok(found.map_or(TRY_AGAIN, |n| n as i32))
}

fn queue_input(
    env: &Env,
    this: Ref,
    place: i32,
    start: i32,
    size: i32,
    time: i64,
    flags: i32,
) -> Result<(), Thrown> {
    let whole = |n: i32| usize::try_from(n).map_err(|_| bad_argument(env));
    let (place, start, size) = (whole(place)?, whole(start)?, whole(size)?);
    with(env, this, |m| m.queue(place, start, size, time, flags as u32))
}

fn dequeue_output(env: &Env, this: Ref, info: Ref, time: i64) -> Result<i32, Thrown> {
    Ok(match with(env, this, |m| m.dequeue_output(patience(time)))? {
        Got::Output(n, found) => {
            set_info(env, info, found)?;
            n as i32
        }
        Got::Form => FORMAT_CHANGED,
        Got::Places => BUFFERS_CHANGED,
        Got::Nothing => TRY_AGAIN,
    })
}

fn release_output(
    env: &Env,
    this: Ref,
    place: i32,
    show: bool,
    has_time: bool,
    nanos: i64,
) -> Result<(), Thrown> {
    let place = usize::try_from(place).map_err(|_| bad_argument(env))?;
    let now = env.vm().os().monotonic_nanos();
    let wait = Duration::from_nanos(nanos.saturating_sub(now).clamp(0, 1_000_000_000) as u64);
    let at = has_time.then(|| Instant::now() + wait);
    let info = with(env, this, |m| m.release(place, show.then_some(at)))?;
    let c = codec(env, this)?;
    if show && info.size > 0 && c.own.lock().tells_shown {
        let shown = now.max(nanos);
        c.owner.tell(RENDERED, 0, 0, move |env| {
            let mut f = Format::default();
            f.set("0-media-time-us", Value::Long(info.time));
            f.set("0-system-nano", Value::Long(shown));
            f.to_map(env)
        });
    }
    Ok(())
}

/// A buffer over the memory of a place.
fn buffer(env: &Env, this: Ref, input: bool, place: i32) -> Result<Ref, Thrown> {
    let Ok(n) = usize::try_from(place) else { return Ok(Ref::NULL) };
    let found = if input {
        with(env, this, |m| m.input(n))?.map(|place| (place, None))
    } else {
        with(env, this, |m| m.output(n))?.map(|(place, info)| (place, Some(info)))
    };
    found.map_or(Ok(Ref::NULL), |(place, info)| over(env, place, info))
}

fn over(env: &Env, (address, size): Place, info: Option<Info>) -> Result<Ref, Thrown> {
    let buffer = buffer_over(env, address, size)?;
    let order = env.call_static::<Ref>("java/nio/ByteOrder", "nativeOrder", "()Ljava/nio/ByteOrder;", ())?;
    env.call::<Ref>(buffer, "order", "(Ljava/nio/ByteOrder;)Ljava/nio/ByteBuffer;", (order,))?;
    if let Some(info) = info {
        env.call::<Ref>(buffer, "limit", "(I)Ljava/nio/Buffer;", (info.size.min(size) as i32,))?;
    }
    Ok(buffer)
}

/// All buffers of one side, for apps of old versions.
fn buffers(env: &Env, this: Ref, input: bool) -> Result<Ref, Thrown> {
    let refs = env.ref_vec();
    for place in with(env, this, |m| m.all(input))? {
        refs.push(over(env, place, None)?);
    }
    refs.to_array(env.find_class("java/nio/ByteBuffer")?)
}

/// A picture as an `Image` with three planes. The app writes into those that go to an encoder.
fn image(env: &Env, this: Ref, input: bool, place: i32) -> Result<Ref, Thrown> {
    let form = with(env, this, |m| if input { m.input_form() } else { m.picture_form() })?;
    let Some((width, height, mixed)) = form else { return Ok(Ref::NULL) };
    let n = usize::try_from(place).map_err(|_| bad_argument(env))?;
    let found = with(env, this, |m| {
        Ok(if input { m.input(n)?.map(|memory| (memory, Info::default())) } else { m.output(n)? })
    })?;
    let Some((memory, found)) = found else { return Ok(Ref::NULL) };
    let bytes = over(env, memory, (!input).then_some(found))?;
    let (light, half) = (width * height, width.div_ceil(2));
    // The kind (planes with brightness and color), their number, the size and the bits, and then for each plane its start, the
    // steps to the next pixel and row, and how many pixels one sample stands for.
    let mut words = vec![1, 3, width, height, 8, 8];
    words.extend([0, 1, width, 1, 1]);
    if mixed {
        words.extend([light, 2, 2 * half, 2, 2, light + 1, 2, 2 * half, 2, 2]);
    } else {
        words.extend([light, 1, half, 2, 2, light + half * height.div_ceil(2), 1, half, 2, 2]);
    }
    words.resize(26, 0);
    let info: Vec<u8> = words.iter().flat_map(|w| (*w as i32).to_ne_bytes()).collect();
    let info = new_buffer(env, &info)?;
    let order = env.call_static::<Ref>("java/nio/ByteOrder", "nativeOrder", "()Ljava/nio/ByteOrder;", ())?;
    env.call::<Ref>(info, "order", "(Ljava/nio/ByteOrder;)Ljava/nio/ByteBuffer;", (order,))?;
    env.new_object(
        "android/media/MediaCodec$MediaImage",
        "(Ljava/nio/ByteBuffer;Ljava/nio/ByteBuffer;ZJIILandroid/graphics/Rect;)V",
        (bytes, info, !input, found.time, 0, 0, Ref::NULL),
    )
}

fn set_surface(env: &Env, this: Ref, output: Ref) -> Result<(), Thrown> {
    if output.is_null() {
        return Err(bad_argument(env));
    }
    let target = surface::target_of(env, output).map_err(|_| bad_argument(env))?;
    let turned = codec(env, this)?.own.lock().turned;
    with(env, this, |m| m.set_show(screen::show_on((*target).clone(), turned)))
}

/// A surface for the pictures that an encoder gets.
fn input_surface(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let target = with(env, this, |m| m.input_surface(env.vm()))?;
    env.new_object("android/view/Surface", "(J)V", (new_target(env, &target.layer).raw(),))
}

fn set_parameters(env: &Env, this: Ref, names: Ref, values: Ref) -> Result<(), Thrown> {
    codec(env, this)?;
    if !names.is_null() && !values.is_null() {
        for name in env.elements::<Ref>(names)?.iter() {
            let name = env.string(name)?;
            if name == "request-sync" {
                with(env, this, |m| m.ask_for_key())?;
                continue;
            }
            // Wishes about speed that change nothing for a decoder that is always as fast as it can be.
            if !matches!(name.as_str(), "operating-rate" | "priority" | "low-latency" | "importance") {
                env.vm().note_missing(&format!("the parameter {name} of MediaCodec"));
            }
        }
    }
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS).raw(
        "native_configure",
        "([Ljava/lang/String;[Ljava/lang/Object;Landroid/view/Surface;Landroid/media/MediaCrypto;\
         Landroid/os/IHwBinder;I)V",
        NativeCode::raw(|env, _, words| configure(env, words).map(|()| 0)),
    );
    reg.class(CLASS)
        .method("native_setup", "(Ljava/lang/String;ZZII)V", set_up)
        .method("native_finalize", "()V", release)
        .method("native_release", "()V", release)
        .method("native_start", "()V", |env: &Env, this: Ref| with(env, this, Machine::start))
        .method("native_stop", "()V", |env: &Env, this: Ref| {
            with(env, this, |m| {
                m.stop();
                Ok(())
            })
        })
        .method("native_reset", "()V", reset)
        .method("native_flush", "()V", |env: &Env, this: Ref| with(env, this, |m| m.flush()))
        .method(
            "native_setCallback",
            "(Landroid/media/MediaCodec$Callback;)V",
            |env: &Env, this: Ref, c: Ref| {
                let j = codec(env, this)?;
                j.machine.set_listener((!c.is_null()).then(|| tell(j.owner.clone())));
                Ok::<_, Thrown>(())
            },
        )
        .method("native_dequeueInputBuffer", "(J)I", dequeue_input)
        .method("native_queueInputBuffer", "(IIIJI)V", queue_input)
        .method("native_dequeueOutputBuffer", "(Landroid/media/MediaCodec$BufferInfo;J)I", dequeue_output)
        .method("releaseOutputBuffer", "(IZZJ)V", release_output)
        .method("getBuffer", "(ZI)Ljava/nio/ByteBuffer;", buffer)
        .method("getBuffers", "(Z)[Ljava/nio/ByteBuffer;", buffers)
        .method("getImage", "(ZI)Landroid/media/Image;", image)
        .method("getFormatNative", "(Z)Ljava/util/Map;", |env: &Env, this: Ref, input: bool| {
            with(env, this, |m| if input { m.wishes() } else { m.format() })?.to_map(env)
        })
        .method("getOutputFormatNative", "(I)Ljava/util/Map;", |env: &Env, this: Ref, _place: i32| {
            with(env, this, |m| m.format())?.to_map(env)
        })
        .method("getCanonicalName", "()Ljava/lang/String;", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(codec(env, this)?.machine.entry.name.to_owned())
        })
        .method("getOwnCodecInfo", "()Landroid/media/MediaCodecInfo;", |env: &Env, this: Ref| {
            codec_list::info(env, codec(env, this)?.machine.entry)
        })
        .method("native_setSurface", "(Landroid/view/Surface;)V", set_surface)
        .method("createInputSurface", "()Landroid/view/Surface;", input_surface)
        .method("signalEndOfInputStream", "()V", |env: &Env, this: Ref| with(env, this, |m| m.end_input()))
        .method("setParameters", "([Ljava/lang/String;[Ljava/lang/Object;)V", set_parameters)
        .method("native_enableOnFrameRenderedListener", "(Z)V", |env: &Env, this: Ref, on: bool| {
            codec(env, this)?.own.lock().tells_shown = on;
            Ok::<_, Thrown>(())
        })
        // Pictures always fill the surface.
        .method("setVideoScalingMode", "(I)V", |env: &Env, this: Ref, _mode: i32| {
            codec(env, this).map(|_| ())
        });
    // Nobody measures the app, and no path goes around it to the screen.
    nothing(
        reg,
        CLASS,
        &[
            ("native_getMetrics", "()Landroid/os/PersistableBundle;"),
            ("native_enableOnFirstTunnelFrameReadyListener", "(Z)V"),
            ("native_closeMediaImage", "(J)V"),
        ],
    );
}
