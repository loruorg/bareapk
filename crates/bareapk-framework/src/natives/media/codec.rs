//! `android.media.MediaCodec` for decoders.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_media::codec::BadMedia;
use bareapk_media::coder::{Coder, Event, Form, Info, Layout, Setup, Taken};
use bareapk_media::pcm::Sample;
use bareapk_native::user;
use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::codec_list::{self, Entry};
use super::events::Owner;
use super::format::{Format, Value, buffer_over, new_buffer};
use super::screen;
use crate::natives::view::surface;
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
/// `COLOR_FormatYUV420SemiPlanar`, `Planar` and `Flexible`.
const MIXED: i32 = 21;
const PLANAR: i32 = 19;
/// `AudioFormat.ENCODING_PCM_16BIT` and `FLOAT`.
const PCM_16: i32 = 2;
const PCM_FLOAT: i32 = 4;
/// `ERROR_MALFORMED` of the platform.
const MALFORMED: i32 = -1007;

const INPUTS: usize = 8;
const OUTPUTS: usize = 8;

/// Memory that Java code sees as a buffer. It stays at its place as long as the codec lives.
#[derive(Default)]
struct Memory(Vec<u8>);

impl Memory {
    fn grow(&mut self, size: usize) {
        if self.0.len() < size {
            // Zeroed memory costs nothing until somebody writes into it.
            self.0 = vec![0; size];
        }
    }

    fn address(&self) -> u64 {
        self.0.as_ptr() as u64
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    New,
    Configured,
    Running,
}

struct State {
    phase: Phase,
    format: Format,
    show: Option<bareapk_media::player::Show>,
    turned: u32,
    asynchronous: bool,
    /// After a flush, a codec with a callback waits for the next start.
    halted: bool,
    coder: Option<Arc<Coder>>,
    inputs: [Memory; INPUTS],
    input_size: usize,
    outputs: [Memory; OUTPUTS],
    infos: [Info; OUTPUTS],
    /// The app has the list of all outputs, so their places cannot change without a word.
    shares_outputs: bool,
    /// An output that waits until the app has heard of new places.
    waiting: Option<(usize, Info)>,
    tells_shown: bool,
}

struct Machine {
    entry: &'static Entry,
    owner: Arc<Owner>,
    state: Mutex<State>,
}

type M = Arc<Machine>;

fn machine(env: &Env, this: Ref) -> Result<M, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    let peer = Peer::<M>::from_raw(env, raw);
    peer.map(|p| (*p).clone()).ok_or_else(|| env.throw_state("the codec was released"))
}

fn wrong_state(env: &Env) -> Thrown {
    env.throw("java/lang/IllegalStateException", "")
}

fn exception(env: &Env, e: &BadMedia) -> Result<Ref, Thrown> {
    let text = env.new_string(&e.to_string())?;
    env.new_object("android/media/MediaCodec$CodecException", "(IILjava/lang/String;)V", (MALFORMED, 0, text))
}

fn failed(env: &Env, e: &BadMedia) -> Thrown {
    match exception(env, e) {
        Ok(object) => env.throw_object(object),
        Err(thrown) => thrown,
    }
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
    let entry = if encoder {
        env.vm().note_missing(&format!("the encoder {name}"));
        None
    } else if is_type {
        codec_list::by_mime(&name)
    } else {
        codec_list::by_name(&name)
    };
    let Some(entry) = entry else {
        let text = format!("Failed to initialize {name}, error 0xfffffffe (NAME_NOT_FOUND)");
        return Err(env.throw("java/lang/IllegalArgumentException", &text));
    };
    let state = State {
        phase: Phase::New,
        format: Format::default(),
        show: None,
        turned: 0,
        asynchronous: false,
        halted: false,
        coder: None,
        inputs: Default::default(),
        input_size: 0,
        outputs: Default::default(),
        infos: Default::default(),
        shares_outputs: false,
        waiting: None,
        tells_shown: false,
    };
    let machine = Machine { entry, owner: Arc::new(Owner::new(env, this)?), state: Mutex::new(state) };
    env.set_field(this, CONTEXT, Peer::new(env, Arc::new(machine)).raw())
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(peer) = Peer::<M>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        peer.state.lock().coder = None;
        peer.free();
    }
    Ok(())
}

fn configure(env: &Env, words: &[u32]) -> Result<(), Thrown> {
    let mut w = Words::new(words);
    let (this, names, values, output) = (w.object(), w.object(), w.object(), w.object());
    let (crypto, _descrambler, flags) = (w.object(), w.object(), w.int());
    let m = machine(env, this)?;
    if !crypto.is_null() {
        env.vm().note_missing("encrypted streams for android.media.MediaCodec");
        return Err(env.throw("java/lang/IllegalArgumentException", "encrypted streams"));
    }
    if flags & ENCODE != 0 {
        return Err(env.throw("java/lang/IllegalArgumentException", "a decoder cannot encode"));
    }
    let format = Format::from_arrays(env, names, values)?;
    let turned = format.get_int("rotation-degrees").unwrap_or(0).rem_euclid(360) as u32;
    let show = if output.is_null() {
        None
    } else {
        let gone = "The surface has been released";
        let target = surface::target_of(env, output);
        let target = target.map_err(|_| env.throw("java/lang/IllegalArgumentException", gone))?;
        Some(screen::show_on((*target).clone(), turned))
    };
    let mut s = m.state.lock();
    if s.phase != Phase::New {
        return Err(wrong_state(env));
    }
    let area = format.get_int("width").unwrap_or(0).max(0) as usize
        * format.get_int("height").unwrap_or(0).max(0) as usize;
    let usual = if m.entry.codec.is_sound() { 64 << 10 } else { (area * 3 / 4).max(1 << 20) };
    s.input_size = usual.max(format.get_int("max-input-size").unwrap_or(0).max(0) as usize).min(64 << 20);
    (s.format, s.show, s.turned, s.phase) = (format, show, turned, Phase::Configured);
    Ok(())
}

/// Turns the events of the decoder into those of the callback.
fn tell(owner: Arc<Owner>, format: Format, m: std::sync::Weak<Machine>) -> bareapk_media::coder::Tell {
    Arc::new(move |e| match e {
        Event::Input(n) => {
            if let Some(m) = m.upgrade() {
                let mut s = m.state.lock();
                let size = s.input_size;
                s.inputs[n].grow(size);
            }
            owner.tell(CALLBACK, INPUT_AVAILABLE, n as i32, |_| Ok(Ref::NULL));
        }
        Event::Output(n, info) => {
            if let Some(m) = m.upgrade() {
                let mut s = m.state.lock();
                s.infos[n] = info;
                m.fill(&mut s, n);
            }
            owner.tell(CALLBACK, OUTPUT_AVAILABLE, n as i32, move |env| {
                let object = env.new_object("android/media/MediaCodec$BufferInfo", "()V", ())?;
                set_info(env, object, info)?;
                Ok(object)
            });
        }
        Event::Form(form) => {
            let format = output_format(&format, Some(form));
            owner.tell(CALLBACK, FORM_CHANGED, 0, move |env| format.to_map(env));
        }
        Event::Failed(e) => owner.tell(CALLBACK, FAILED, 0, move |env| exception(env, &e)),
    })
}

fn set_info(env: &Env, object: Ref, info: Info) -> Result<(), Thrown> {
    env.call(object, "set", "(IIJI)V", (0, info.size as i32, info.time, info.flags as i32))
}

/// The format of what comes out, from the wishes of the app and the form that the decoder has found.
fn output_format(wishes: &Format, form: Option<Form>) -> Format {
    let mut f = Format::default();
    let int = |name: &str| wishes.get_int(name);
    match form {
        Some(Form::Sound { rate, channels }) => {
            f.text("mime", "audio/raw");
            f.int("sample-rate", rate);
            f.int("channel-count", channels);
            f.int("pcm-encoding", if int("pcm-encoding") == Some(PCM_FLOAT) { PCM_FLOAT } else { PCM_16 });
        }
        Some(Form::Pictures { width, height, colors }) => {
            f.text("mime", "video/raw");
            for (name, value) in
                [("width", width), ("height", height), ("stride", width), ("slice-height", height)]
            {
                f.int(name, value);
            }
            for (name, value) in
                [("crop-left", 0), ("crop-top", 0), ("crop-right", width - 1), ("crop-bottom", height - 1)]
            {
                f.int(name, value);
            }
            f.int("color-format", if int("color-format") == Some(MIXED) { MIXED } else { PLANAR });
            f.set_colors(colors);
            if let Some(turned) = int("rotation-degrees") {
                f.int("rotation-degrees", turned);
            }
        }
        None => {
            let sound = wishes.get_text("mime").is_some_and(|m| m.starts_with("audio/"));
            f.text("mime", if sound { "audio/raw" } else { "video/raw" });
            for name in ["sample-rate", "channel-count", "width", "height"] {
                if let Some(v) = int(name) {
                    f.int(name, v);
                }
            }
            if sound {
                f.int(
                    "pcm-encoding",
                    if int("pcm-encoding") == Some(PCM_FLOAT) { PCM_FLOAT } else { PCM_16 },
                );
            }
        }
    }
    f
}

impl Machine {
    /// Copies an output into the memory that the app sees. False when it has no room there.
    fn fill(&self, s: &mut State, n: usize) -> bool {
        if s.show.is_some() {
            return true;
        }
        let Some(bytes) = s.coder.as_ref().and_then(|c| c.bytes(n)) else { return true };
        if s.outputs[n].0.len() < bytes.len() {
            if s.shares_outputs {
                return false;
            }
            s.outputs[n].grow(bytes.len().next_multiple_of(4096));
        }
        // The memory is long enough.
        let _ = user::write_bytes(s.outputs[n].address(), &bytes);
        true
    }
}

fn start(env: &Env, this: Ref) -> Result<(), Thrown> {
    let m = machine(env, this)?;
    let mut s = m.state.lock();
    if s.phase == Phase::Running && s.halted {
        s.halted = false;
        let coder = s.coder.clone();
        drop(s);
        if let Some(c) = coder {
            c.go_on();
        }
        return Ok(());
    }
    if s.phase != Phase::Configured {
        return Err(wrong_state(env));
    }
    let f = &s.format;
    let number = |name: &str| f.get_int(name).unwrap_or(0).max(0) as usize;
    let config = f.config();
    let setup = Setup {
        codec: m.entry.codec,
        config,
        rate: number("sample-rate").max(1) as u32,
        channels: number("channel-count").max(1),
        delay: number("encoder-delay"),
        padding: number("encoder-padding"),
        sample: if f.get_int("pcm-encoding") == Some(PCM_FLOAT) { Sample::F32 } else { Sample::I16 },
        layout: if f.get_int("color-format") == Some(MIXED) { Layout::Mixed } else { Layout::Planar },
        show: s.show.clone(),
        tell: s.asynchronous.then(|| tell(m.owner.clone(), f.clone(), Arc::downgrade(&m))),
    };
    s.phase = Phase::Running;
    drop(s);
    match Coder::start(setup) {
        Ok(c) => {
            m.state.lock().coder = Some(Arc::new(c));
            Ok(())
        }
        Err(e) => {
            m.state.lock().phase = Phase::New;
            Err(failed(env, &e))
        }
    }
}

fn stop(env: &Env, this: Ref) -> Result<(), Thrown> {
    let m = machine(env, this)?;
    let mut s = m.state.lock();
    (s.coder, s.phase, s.waiting, s.shares_outputs, s.halted) = (None, Phase::New, None, false, false);
    s.show = None;
    Ok(())
}

fn reset(env: &Env, this: Ref) -> Result<(), Thrown> {
    stop(env, this)?;
    machine(env, this)?.state.lock().asynchronous = false;
    Ok(())
}

fn coder(env: &Env, m: &Machine) -> Result<Arc<Coder>, Thrown> {
    let s = m.state.lock();
    s.coder.clone().filter(|_| s.phase == Phase::Running).ok_or_else(|| wrong_state(env))
}

fn flush(env: &Env, this: Ref) -> Result<(), Thrown> {
    let m = machine(env, this)?;
    let c = coder(env, &m)?;
    let mut s = m.state.lock();
    s.waiting = None;
    s.halted = s.asynchronous;
    drop(s);
    c.flush();
    Ok(())
}

/// The time to wait in microseconds: a number below zero has no end.
fn patience(time: i64) -> Option<Duration> {
    u64::try_from(time).ok().map(Duration::from_micros)
}

fn dequeue_input(env: &Env, this: Ref, time: i64) -> Result<i32, Thrown> {
    let m = machine(env, this)?;
    let c = coder(env, &m)?;
    if m.state.lock().asynchronous {
        return Err(wrong_state(env));
    }
    match env.blocking(|| c.input(patience(time))) {
        Ok(Some(n)) => Ok(n as i32),
        Ok(None) => Ok(TRY_AGAIN),
        Err(e) => Err(failed(env, &e)),
    }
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
    let m = machine(env, this)?;
    let c = coder(env, &m)?;
    let bad = || env.throw("java/lang/IllegalArgumentException", "");
    let place = usize::try_from(place).ok().filter(|n| *n < INPUTS).ok_or_else(bad)?;
    let (start, size) =
        (usize::try_from(start).map_err(|_| bad())?, usize::try_from(size).map_err(|_| bad())?);
    let data = {
        let s = m.state.lock();
        if start + size > s.inputs[place].0.len() && size > 0 {
            return Err(bad());
        }
        user::read_bytes(s.inputs[place].address() + start as u64, size).map_err(|_| bad())?
    };
    let vorbis = m.entry.codec == bareapk_media::codec::Codec::Vorbis;
    // The length of the page stands behind each packet with sound.
    let config = flags as u32 & bareapk_media::coder::flag::CONFIG != 0;
    let data = if vorbis && !config && size > 4 { data[..size - 4].to_vec() } else { data };
    c.queue(place, data, time, flags as u32);
    Ok(())
}

fn dequeue_output(env: &Env, this: Ref, info: Ref, time: i64) -> Result<i32, Thrown> {
    let m = machine(env, this)?;
    let c = coder(env, &m)?;
    let waiting = {
        let mut s = m.state.lock();
        if s.asynchronous {
            return Err(wrong_state(env));
        }
        s.waiting.take()
    };
    let taken = match waiting {
        Some((n, info)) => Ok(Taken::Output(n, info)),
        None => env.blocking(|| c.output(patience(time))),
    };
    match taken {
        Ok(Taken::Output(n, found)) => {
            let mut s = m.state.lock();
            s.infos[n] = found;
            if !m.fill(&mut s, n) {
                (s.waiting, s.shares_outputs) = (Some((n, found)), false);
                return Ok(BUFFERS_CHANGED);
            }
            drop(s);
            set_info(env, info, found)?;
            Ok(n as i32)
        }
        Ok(Taken::Form(_)) => Ok(FORMAT_CHANGED),
        Ok(Taken::Nothing) => Ok(TRY_AGAIN),
        Err(e) => Err(failed(env, &e)),
    }
}

fn release_output(
    env: &Env,
    this: Ref,
    place: i32,
    show: bool,
    has_time: bool,
    nanos: i64,
) -> Result<(), Thrown> {
    let m = machine(env, this)?;
    let c = coder(env, &m)?;
    let Some(place) = usize::try_from(place).ok().filter(|n| *n < OUTPUTS) else {
        return Err(env.throw("java/lang/IllegalArgumentException", ""));
    };
    let now = env.vm().os().monotonic_nanos();
    let wait = Duration::from_nanos(nanos.saturating_sub(now).clamp(0, 1_000_000_000) as u64);
    let at = has_time.then(|| Instant::now() + wait);
    let (info, tells) = {
        let s = m.state.lock();
        (s.infos[place], s.tells_shown && show && s.infos[place].size > 0)
    };
    // The app draws through the runtime, and a picture is large.
    env.blocking(|| c.release(place, show.then_some(at)));
    if tells {
        let shown = now.max(nanos);
        m.owner.tell(RENDERED, 0, 0, move |env| {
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
    let m = machine(env, this)?;
    coder(env, &m)?;
    let mut s = m.state.lock();
    let Some(n) = usize::try_from(place).ok().filter(|n| *n < if input { INPUTS } else { OUTPUTS }) else {
        return Ok(Ref::NULL);
    };
    if input {
        let size = s.input_size;
        s.inputs[n].grow(size);
        return over(env, &s.inputs[n], None);
    }
    if s.show.is_some() {
        return Ok(Ref::NULL);
    }
    over(env, &s.outputs[n], Some(s.infos[n]))
}

fn over(env: &Env, memory: &Memory, info: Option<Info>) -> Result<Ref, Thrown> {
    let buffer = buffer_over(env, memory.address(), memory.0.len())?;
    let order = env.call_static::<Ref>("java/nio/ByteOrder", "nativeOrder", "()Ljava/nio/ByteOrder;", ())?;
    env.call::<Ref>(buffer, "order", "(Ljava/nio/ByteOrder;)Ljava/nio/ByteBuffer;", (order,))?;
    if let Some(info) = info {
        env.call::<Ref>(buffer, "limit", "(I)Ljava/nio/Buffer;", (info.size.min(memory.0.len()) as i32,))?;
    }
    Ok(buffer)
}

/// All buffers of one side, for apps of old versions.
fn buffers(env: &Env, this: Ref, input: bool) -> Result<Ref, Thrown> {
    let m = machine(env, this)?;
    coder(env, &m)?;
    let mut s = m.state.lock();
    if s.asynchronous {
        return Err(wrong_state(env));
    }
    let size = s.input_size;
    let refs = env.ref_vec();
    if input {
        for memory in &mut s.inputs {
            memory.grow(size);
            refs.push(over(env, memory, None)?);
        }
    } else {
        // Room for a second of sound, or for one more kind of picture than now.
        let waiting = s.waiting;
        let least = waiting.map_or(0, |w| w.1.size).max(if m.entry.codec.is_sound() { 128 << 10 } else { 0 });
        let shows = s.show.is_some();
        for memory in &mut s.outputs {
            if !shows {
                memory.grow(least);
            }
            refs.push(over(env, memory, None)?);
        }
        s.shares_outputs = true;
    }
    refs.to_array(env.find_class("java/nio/ByteBuffer")?)
}

/// A decoded picture as an `Image` with three planes.
fn image(env: &Env, this: Ref, input: bool, place: i32) -> Result<Ref, Thrown> {
    let m = machine(env, this)?;
    let c = coder(env, &m)?;
    let Some(Form::Pictures { width, height, .. }) = c.form().filter(|_| !input) else {
        return Ok(Ref::NULL);
    };
    let bytes = buffer(env, this, false, place)?;
    if bytes.is_null() {
        return Ok(Ref::NULL);
    }
    let (time, mixed) = {
        let s = m.state.lock();
        (s.infos[place as usize].time, s.format.get_int("color-format") == Some(MIXED))
    };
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
        (bytes, info, true, time, 0, 0, Ref::NULL),
    )
}

fn set_surface(env: &Env, this: Ref, output: Ref) -> Result<(), Thrown> {
    let m = machine(env, this)?;
    let c = coder(env, &m)?;
    let bad = || env.throw("java/lang/IllegalArgumentException", "");
    if output.is_null() {
        return Err(bad());
    }
    let target = surface::target_of(env, output).map_err(|_| bad())?;
    let mut s = m.state.lock();
    let show = screen::show_on((*target).clone(), s.turned);
    s.show = Some(show.clone());
    c.set_screen(show);
    Ok(())
}

fn set_parameters(env: &Env, this: Ref, names: Ref, values: Ref) -> Result<(), Thrown> {
    machine(env, this)?;
    if !names.is_null() && !values.is_null() {
        for name in env.elements::<Ref>(names)?.iter() {
            let name = env.string(name)?;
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
        .method("native_start", "()V", start)
        .method("native_stop", "()V", stop)
        .method("native_reset", "()V", reset)
        .method("native_flush", "()V", flush)
        .method(
            "native_setCallback",
            "(Landroid/media/MediaCodec$Callback;)V",
            |env: &Env, this: Ref, c: Ref| {
                machine(env, this)?.state.lock().asynchronous = !c.is_null();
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
            let m = machine(env, this)?;
            let (format, form) = {
                let s = m.state.lock();
                if s.phase == Phase::New {
                    return Err(wrong_state(env));
                }
                (s.format.clone(), s.coder.as_ref().and_then(|c| c.form()))
            };
            if input { format.to_map(env) } else { output_format(&format, form).to_map(env) }
        })
        .method("getOutputFormatNative", "(I)Ljava/util/Map;", |env: &Env, this: Ref, _place: i32| {
            let m = machine(env, this)?;
            let form = coder(env, &m)?.form();
            let format = m.state.lock().format.clone();
            output_format(&format, form).to_map(env)
        })
        .method("getCanonicalName", "()Ljava/lang/String;", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(machine(env, this)?.entry.name.to_owned())
        })
        .method("getOwnCodecInfo", "()Landroid/media/MediaCodecInfo;", |env: &Env, this: Ref| {
            codec_list::info(env, machine(env, this)?.entry)
        })
        .method("native_setSurface", "(Landroid/view/Surface;)V", set_surface)
        .method("setParameters", "([Ljava/lang/String;[Ljava/lang/Object;)V", set_parameters)
        .method("native_enableOnFrameRenderedListener", "(Z)V", |env: &Env, this: Ref, on: bool| {
            machine(env, this)?.state.lock().tells_shown = on;
            Ok::<_, Thrown>(())
        })
        // Pictures always fill the surface.
        .method("setVideoScalingMode", "(I)V", |env: &Env, this: Ref, _mode: i32| {
            machine(env, this).map(|_| ())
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
