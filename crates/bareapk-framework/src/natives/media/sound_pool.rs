//! `android.media.SoundPool`: short sounds that are decoded once and played often.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};

use bareapk_media::codec::{Codec, Pcm, sound_decoder};
use bareapk_media::container::{Result as Media, Source, open};
use bareapk_media::mixer::{Format, Options, Track};
use bareapk_media::pcm::{Sample, places_for};
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::source::File;
use super::{mixer, stream_of};
use crate::natives::os::looper;

const CLASS: &str = "android/media/SoundPool";
const CONTEXT: &str = "mNativeContext";
/// The event for a sound that is ready.
const LOADED: i32 = 1;
/// Bytes of the longest sound. The rest of it is cut off, as on a phone.
const MOST: usize = 1 << 20;

struct Clip {
    format: Format,
    data: Arc<[u8]>,
}

struct Stream {
    id: i32,
    priority: i32,
    track: Arc<Track>,
    /// Frames in a second of the original.
    rate: f32,
    volume: (f32, f32),
    /// `autoPause` has stopped it.
    held: bool,
    paused: bool,
}

struct State {
    clips: HashMap<i32, Arc<Clip>>,
    /// The last one began last.
    streams: Vec<Stream>,
    next_clip: i32,
    next_stream: i32,
    muted: bool,
    /// Files that wait for the one thread that decodes, and whether it runs.
    files: VecDeque<(i32, File)>,
    decoding: bool,
}

struct Pool {
    vm: Weak<Vm>,
    most: usize,
    group: usize,
    state: Mutex<State>,
    /// A `WeakReference` to the Java object.
    object: Arc<Global>,
}

/// Decodes a whole file, up to the longest sound that is allowed.
fn decode(source: Arc<dyn Source>) -> Media<Clip> {
    let mut file = open(source)?;
    let none = || bareapk_media::codec::BadMedia("there is no sound in it".into());
    let n = file.tracks().iter().position(|t| t.sound.is_some() && t.codec.is_some()).ok_or_else(none)?;
    let stream = file.tracks()[n].clone();
    let facts = stream.sound.unwrap_or_default();
    let codec = stream.codec.unwrap_or(Codec::Pcm(Sample::I16));
    let mut decoder = sound_decoder(codec, &stream.config, facts.rate, facts.channels)?;
    let (mut pcm, mut data) = (Pcm::default(), Vec::new());
    let mut skip = if codec == Codec::Opus { 0 } else { facts.delay as usize };
    while data.len() < MOST
        && let Some(packet) = file.read(n)?
    {
        pcm.samples.clear();
        decoder.decode(&packet.data, &mut pcm)?;
        let cut = (skip * pcm.channels).min(pcm.samples.len());
        skip -= cut / pcm.channels.max(1);
        for v in &pcm.samples[cut..] {
            Sample::I16.write(*v, &mut data);
        }
    }
    if pcm.channels == 0 || data.is_empty() {
        return Err(none());
    }
    data.truncate(MOST / (2 * pcm.channels) * 2 * pcm.channels);
    let format = Format { rate: pcm.rate, places: places_for(pcm.channels), sample: Sample::I16 };
    Ok(Clip { format, data: data.into() })
}

fn pool(env: &Env, this: Ref) -> Result<Option<Arc<Pool>>, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    Ok(Peer::<Arc<Pool>>::from_raw(env, raw).map(|p| (*p).clone()))
}

fn set_up(env: &Env, this: Ref, most: i32, attributes: Ref, _package: Ref) -> Result<i32, Thrown> {
    let state = State {
        clips: HashMap::new(),
        streams: Vec::new(),
        next_clip: 0,
        next_stream: 0,
        muted: false,
        files: VecDeque::new(),
        decoding: false,
    };
    let weak = env.new_object("java/lang/ref/WeakReference", "(Ljava/lang/Object;)V", (this,))?;
    let pool = Pool {
        vm: Arc::downgrade(env.vm()),
        most: most.clamp(1, 32) as usize,
        group: stream_of(env, attributes)? as usize,
        state: Mutex::new(state),
        object: Arc::new(env.global(weak)),
    };
    env.set_field(this, CONTEXT, Peer::new(env, Arc::new(pool)).raw())?;
    Ok(0)
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(peer) = Peer::<Arc<Pool>>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        let mut state = peer.state.lock();
        state.streams.clear();
        state.files.clear();
        drop(state);
        peer.free();
    }
    Ok(())
}

impl Pool {
    /// Decodes the files that wait, in their order.
    fn decode_all(&self) {
        loop {
            let (id, file) = {
                let mut state = self.state.lock();
                let Some(next) = state.files.pop_front() else {
                    state.decoding = false;
                    return;
                };
                next
            };
            let status = match decode(Arc::new(file)) {
                Ok(clip) => {
                    self.state.lock().clips.insert(id, Arc::new(clip));
                    0
                }
                Err(e) => {
                    if let Some(session) = self.vm.upgrade().and_then(|vm| crate::session::of(&vm)) {
                        session.log_error("SoundPool", &e.to_string());
                    }
                    // `UNKNOWN_ERROR` of the platform.
                    i32::MIN
                }
            };
            self.tell(id, status);
        }
    }

    fn tell(&self, id: i32, status: i32) {
        let Some(main) = self.vm.upgrade().and_then(|vm| looper::main(&vm)) else { return };
        let object = self.object.clone();
        main.post(move |env| {
            let pool = env.call::<Ref>(object.get(env), "get", "()Ljava/lang/Object;", ())?;
            if pool.is_null() {
                return Ok(());
            }
            env.call(pool, "postEventFromNative", "(IIILjava/lang/Object;)V", (LOADED, id, status, Ref::NULL))
        });
    }

    fn with(&self, id: i32, f: impl FnOnce(&mut Stream)) {
        if let Some(s) = self.state.lock().streams.iter_mut().find(|s| s.id == id) {
            f(s);
        }
    }
}

fn load(env: &Env, this: Ref, descriptor: Ref, start: i64, size: i64, _priority: i32) -> Result<i32, Thrown> {
    let Some(pool) = pool(env, this)? else { return Ok(0) };
    if descriptor.is_null() {
        return Ok(0);
    }
    let fd = env.field::<i32>(descriptor, "descriptor")?;
    let Ok(file) = File::new(env.vm().os(), fd, start, size) else { return Ok(0) };
    let mut state = pool.state.lock();
    state.next_clip += 1;
    let id = state.next_clip;
    state.files.push_back((id, file));
    if !state.decoding {
        let own = pool.clone();
        // Decoders have some of their tables on the stack.
        let thread = std::thread::Builder::new().name("sound pool".into()).stack_size(4 << 20);
        state.decoding = thread.spawn(move || own.decode_all()).is_ok();
        if !state.decoding {
            state.files.clear();
            return Ok(0);
        }
    }
    Ok(id)
}

#[allow(clippy::too_many_arguments)] // Java code gives them all.
fn play(
    env: &Env,
    this: Ref,
    clip: i32,
    left: f32,
    right: f32,
    priority: i32,
    turns: i32,
    rate: f32,
    _player: i32,
) -> Result<i32, Thrown> {
    let Some(pool) = pool(env, this)? else { return Ok(0) };
    let mut state = pool.state.lock();
    let Some(clip) = state.clips.get(&clip).cloned() else { return Ok(0) };
    state.streams.retain(|s| s.track.is_playing() || s.paused || s.held);
    if state.streams.len() >= pool.most {
        // The least important one gives its place, and of several the oldest.
        let Some((at, least)) =
            state.streams.iter().map(|s| s.priority).enumerate().min_by_key(|(n, p)| (*p, *n))
        else {
            return Ok(0);
        };
        if least > priority {
            return Ok(0);
        }
        state.streams.remove(at);
    }
    let options = Options { format: clip.format.clone(), frames: 0, group: pool.group, listener: None };
    let track = mixer(env.vm()).clip(options, clip.data.clone());
    state.next_stream += 1;
    let id = state.next_stream;
    let own = clip.format.rate as f32;
    set_turns(&track, turns);
    track.set_rate((own * rate.clamp(0.125, 8.0)) as u32);
    let quiet = state.muted;
    track.set_volume(if quiet { 0.0 } else { left }, if quiet { 0.0 } else { right });
    track.start();
    state.streams.push(Stream {
        id,
        priority,
        track,
        rate: own,
        volume: (left, right),
        held: false,
        paused: false,
    });
    Ok(id)
}

fn set_turns(track: &Track, turns: i32) {
    track.set_loop(0, track.capacity() as u64, turns.max(-1));
}

/// Methods for one stream.
fn one<A: bareapk_vm::Arg>(
    f: impl Fn(&mut Stream, A) + Send + Sync + 'static,
) -> impl Fn(&Env, Ref, i32, A) -> Result<(), Thrown> {
    move |env, this, id, value| {
        if let Some(pool) = pool(env, this)? {
            pool.with(id, |s| f(s, value));
        }
        Ok(())
    }
}

fn pause_all(env: &Env, this: Ref) -> Result<(), Thrown> {
    if let Some(pool) = pool(env, this)? {
        for s in pool.state.lock().streams.iter_mut().filter(|s| s.track.is_playing()) {
            s.held = true;
            s.track.pause();
        }
    }
    Ok(())
}

fn resume_all(env: &Env, this: Ref) -> Result<(), Thrown> {
    if let Some(pool) = pool(env, this)? {
        for s in pool.state.lock().streams.iter_mut().filter(|s| s.held) {
            s.held = false;
            s.track.start();
        }
    }
    Ok(())
}

fn mute(env: &Env, this: Ref, on: bool) -> Result<(), Thrown> {
    if let Some(pool) = pool(env, this)? {
        let mut state = pool.state.lock();
        state.muted = on;
        for s in &state.streams {
            let (left, right) = if on { (0.0, 0.0) } else { s.volume };
            s.track.set_volume(left, right);
        }
    }
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("native_setup", "(ILjava/lang/Object;Ljava/lang/String;)I", set_up)
        .method("native_release", "()V", release)
        .method("_load", "(Ljava/io/FileDescriptor;JJI)I", load)
        .method("unload", "(I)Z", |env: &Env, this: Ref, id: i32| {
            let Some(pool) = pool(env, this)? else { return Ok::<_, Thrown>(false) };
            let known = pool.state.lock().clips.remove(&id).is_some();
            Ok(known)
        })
        .method("_play", "(IFFIIFI)I", play)
        .method("stop", "(I)V", |env: &Env, this: Ref, id: i32| {
            if let Some(pool) = pool(env, this)? {
                pool.state.lock().streams.retain(|s| s.id != id);
            }
            Ok::<_, Thrown>(())
        })
        .method("pause", "(I)V", |env: &Env, this: Ref, id: i32| {
            if let Some(pool) = pool(env, this)? {
                pool.with(id, |s| {
                    if s.track.is_playing() {
                        s.paused = true;
                        s.track.pause();
                    }
                });
            }
            Ok::<_, Thrown>(())
        })
        .method("resume", "(I)V", |env: &Env, this: Ref, id: i32| {
            if let Some(pool) = pool(env, this)? {
                pool.with(id, |s| {
                    if std::mem::take(&mut s.paused) {
                        s.track.start();
                    }
                });
            }
            Ok::<_, Thrown>(())
        })
        .method("autoPause", "()V", pause_all)
        .method("autoResume", "()V", resume_all)
        .method("_setVolume", "(IFF)V", |env: &Env, this: Ref, id: i32, left: f32, right: f32| {
            if let Some(pool) = pool(env, this)? {
                let muted = pool.state.lock().muted;
                pool.with(id, |s| {
                    s.volume = (left, right);
                    if !muted {
                        s.track.set_volume(left, right);
                    }
                });
            }
            Ok::<_, Thrown>(())
        })
        .method("_mute", "(Z)V", mute)
        .method("setPriority", "(II)V", one(|s, priority: i32| s.priority = priority))
        .method("setLoop", "(II)V", one(|s, turns: i32| set_turns(&s.track, turns)))
        .method(
            "setRate",
            "(IF)V",
            one(|s, rate: f32| {
                s.track.set_rate((s.rate * rate.clamp(0.125, 8.0)) as u32);
            }),
        );
}
