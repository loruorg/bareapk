//! `android.media.MediaRecorder`: writes what the microphone hears and what the app draws into a file. The pictures can come from
//! a camera of the old interface.

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;

use bareapk_media::codec::encode::sound_encoder;
use bareapk_media::codec::film::{self, PictureEncoder};
use bareapk_media::codec::{BadMedia, Codec};
use bareapk_media::container::aac::RATES;
use bareapk_media::container::write::{Mp4, Ogg, Output, Sink, Web};
use bareapk_media::container::{Pictures, Sound, Track};
use bareapk_media::mixer::Format;
use bareapk_media::pcm::{Sample, places_for};
use bareapk_os::Fd;
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::events::Listener;
use super::microphone::{self, Microphone};
use super::muxer::File;
use super::outlets::{self, Wish};
use super::recording::{Door, Film, Out, Phase, Shared, Voice, Work};
use crate::natives::camera::{begin_film, end_film};
use crate::natives::view::surface::{new_target, target_of};
use crate::raw::nothing;

/// `MEDIA_RECORDER_AUDIO_ROUTING_CHANGED`.
const OTHER_WAY: i32 = 10_000;
const CLASS: &str = "android/media/MediaRecorder";
const CONTEXT: &str = "mNativeContext";
const RUNTIME: &str = "java/lang/RuntimeException";

/// `MediaRecorder.OutputFormat`.
mod output {
    pub const DEFAULT: i32 = 0;
    pub const GPP: i32 = 1;
    pub const MP4: i32 = 2;
    pub const AMR: i32 = 3;
    pub const ADTS: i32 = 6;
    pub const WEB: i32 = 9;
    pub const OGG: i32 = 11;
}
/// `MediaRecorder.AudioEncoder`.
const ENCODER_DEFAULT: i32 = 0;
const ENCODER_AMR: i32 = 1;
const ENCODER_AAC: i32 = 3;
const ENCODER_OPUS: i32 = 7;
/// The rates that Opus has.
const OPUS_RATES: [u32; 5] = [8000, 12_000, 16_000, 24_000, 48_000];
/// `MediaRecorder.VideoSource`.
const SOURCE_DEFAULT: i32 = 0;
const CAMERA: i32 = 1;
const SURFACE: i32 = 2;
/// `MediaRecorder.VideoEncoder`.
const VIDEO_DEFAULT: i32 = 0;
const VIDEO_H264: i32 = 2;

/// What the pictures are to be like, with what the platform takes when the app says nothing.
struct Wanted {
    has_encoder: bool,
    width: i32,
    height: i32,
    /// Pictures in a second.
    rate: i32,
    bits: u32,
    /// Degrees to the right.
    turn: u32,
    /// The camera of the old interface gives the pictures, and not a surface.
    is_camera: bool,
}

impl Default for Wanted {
    fn default() -> Self {
        Wanted {
            has_encoder: false,
            width: 176,
            height: 144,
            rate: 30,
            bits: 192_000,
            turn: 0,
            is_camera: false,
        }
    }
}

/// What the app has asked for.
#[derive(Default)]
struct Wishes {
    source: bool,
    /// Pictures from a surface.
    film: Option<Wanted>,
    format: Option<i32>,
    encoder: Option<i32>,
    rate: u32,
    channels: u32,
    bits: u32,
    /// The copy of a descriptor.
    file: Option<File>,
    /// An `android.hardware.Camera`.
    camera: Option<Arc<Global>>,
    place: (f32, f32),
    has_place: bool,
    /// In milliseconds and in bytes. Zero is no limit.
    longest: u64,
    largest: u64,
    private: bool,
}

struct State {
    wishes: Wishes,
    work: Option<Work>,
    /// The way for the pictures of the app, from `prepare` to the end.
    door: Option<Arc<Door>>,
    /// The camera that gives the pictures, from `start` to the end.
    camera: Option<Arc<Global>>,
    shared: Option<Arc<Shared>>,
    thread: Option<JoinHandle<bool>>,
}

struct Recorder {
    state: Mutex<State>,
    weak: Global,
    wish: Wish,
    /// Hears when the sound comes from another microphone.
    ear: Mutex<Option<Arc<Listener>>>,
}

impl State {
    /// Tells the thread to end the file.
    fn end(&mut self) {
        self.door = None;
        if let Some(shared) = self.shared.take() {
            shared.end();
        }
    }
}

impl Drop for Recorder {
    /// A runtime can end while the app records. The microphone must not stay on.
    fn drop(&mut self) {
        self.state.get_mut().end();
    }
}

fn recorder(env: &Env, this: Ref) -> Result<Peer<Recorder>, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    Peer::from_raw(env, raw).ok_or_else(|| wrong_state(env))
}

fn wrong_state(env: &Env) -> Thrown {
    env.throw("java/lang/IllegalStateException", "")
}

/// Changes the wishes, which is only possible before `prepare`.
fn wish(env: &Env, this: Ref, f: impl FnOnce(&Env, &mut Wishes) -> Result<(), Thrown>) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let mut s = r.state.lock();
    if s.work.is_some() || s.shared.is_some() {
        return Err(wrong_state(env));
    }
    f(env, &mut s.wishes)
}

fn set_format(env: &Env, w: &mut Wishes, format: i32) -> Result<(), Thrown> {
    if (!w.source && w.film.is_none()) || w.format.is_some() {
        return Err(wrong_state(env));
    }
    use output::*;
    if !matches!(format, DEFAULT | GPP | MP4 | AMR | ADTS | WEB | OGG) {
        env.vm().note_missing(&format!("the file kind {format} of MediaRecorder"));
        return Err(env.throw(RUNTIME, "setOutputFormat failed."));
    }
    w.format = Some(format);
    Ok(())
}

fn set_encoder(env: &Env, w: &mut Wishes, encoder: i32) -> Result<(), Thrown> {
    if w.format.is_none() || w.encoder.is_some() {
        return Err(wrong_state(env));
    }
    // The two kinds of better AAC are for low rates. Every player reads the usual one.
    let known = match encoder {
        ENCODER_DEFAULT | ENCODER_AMR => ENCODER_AMR,
        ENCODER_AAC..=5 => ENCODER_AAC,
        ENCODER_OPUS => ENCODER_OPUS,
        _ => {
            env.vm().note_missing(&format!("the sound encoder {encoder} of MediaRecorder"));
            return Err(env.throw(RUNTIME, "setAudioEncoder failed."));
        }
    };
    w.encoder = Some(known);
    Ok(())
}

fn set_film_source(env: &Env, w: &mut Wishes, source: i32) -> Result<(), Thrown> {
    if w.film.is_some() || w.format.is_some() {
        return Err(wrong_state(env));
    }
    // Without `setCamera`, a phone opens a camera by itself. Nobody has asked for that yet.
    let is_camera = matches!(source, SOURCE_DEFAULT | CAMERA);
    if !is_camera && source != SURFACE || is_camera && w.camera.is_none() {
        env.vm().note_missing(&format!("the source {source} of MediaRecorder without a camera"));
        return Err(env.throw(RUNTIME, "setVideoSource failed."));
    }
    w.film = Some(Wanted { is_camera, ..Wanted::default() });
    Ok(())
}

/// Changes what the pictures are to be like, after the kind of the file.
fn want(env: &Env, this: Ref, f: impl FnOnce(&Env, &mut Wanted) -> Result<(), Thrown>) -> Result<(), Thrown> {
    wish(env, this, |env, w| {
        let film = w.film.as_mut().filter(|_| w.format.is_some()).ok_or_else(|| wrong_state(env))?;
        f(env, film)
    })
}

fn set_film_encoder(env: &Env, film: &mut Wanted, encoder: i32) -> Result<(), Thrown> {
    if film.has_encoder {
        return Err(wrong_state(env));
    }
    if !matches!(encoder, VIDEO_DEFAULT | VIDEO_H264) {
        env.vm().note_missing(&format!("the picture encoder {encoder} of MediaRecorder"));
        return Err(env.throw(RUNTIME, "setVideoEncoder failed."));
    }
    film.has_encoder = true;
    Ok(())
}

/// A wish as text, `name=value`.
fn set_parameter(env: &Env, w: &mut Wishes, text: &str) -> Result<(), Thrown> {
    let (name, value) = text.split_once('=').unwrap_or((text, ""));
    let number = value.parse::<i64>().unwrap_or(0).clamp(0, i64::from(u32::MAX)) as u32;
    let place = value.parse::<f32>().unwrap_or(0.0) / 10_000.0;
    match name {
        "audio-param-sampling-rate" => w.rate = number,
        "audio-param-number-of-channels" => w.channels = number,
        "audio-param-encoding-bitrate" => w.bits = number,
        "video-param-encoding-bitrate" => w.film.iter_mut().for_each(|f| f.bits = number),
        "video-param-rotation-angle-degrees" => w.film.iter_mut().for_each(|f| f.turn = number % 360),
        // The encoder has one profile, and takes the lowest level that is enough.
        "video-param-encoder-profile" | "video-param-encoder-level" => (),
        "param-geotag-latitude" => (w.place.0, w.has_place) = (place, true),
        "param-geotag-longitude" => (w.place.1, w.has_place) = (place, true),
        "log-session-id" => (),
        _ => env.vm().note_missing(&format!("the parameter {name} of MediaRecorder")),
    }
    Ok(())
}

fn set_file(env: &Env, this: Ref, descriptor: Ref) -> Result<(), Thrown> {
    if descriptor.is_null() {
        return Err(env.throw("java/lang/IllegalArgumentException", ""));
    }
    let fd: Fd = env.field(descriptor, "descriptor")?;
    // The disk can take long, so the file is not touched while the recorder is locked.
    wish(env, this, |env, w| if w.format.is_none() { Err(wrong_state(env)) } else { Ok(()) })?;
    let file = env.blocking(|| {
        let os = env.vm().os();
        // An older recording can be longer than this one.
        os.ftruncate(fd, 0).ok().and_then(|()| File::copy_of(os, fd))
    });
    let file = file.ok_or_else(|| env.throw("java/io/IOException", "setOutputFile failed."))?;
    wish(env, this, |_, w| {
        w.file = Some(file);
        Ok(())
    })
}

/// An encoder for the sound with its rate, its channels and the bits in a second.
fn voice(w: &Wishes) -> Result<(Codec, Voice, u32), BadMedia> {
    // The rates that the platform takes when the app says nothing.
    let (codec, rate) = match w.encoder {
        Some(ENCODER_AAC) => (Codec::Aac, nearest(&RATES, w.rate, 8000)),
        Some(ENCODER_OPUS) => (Codec::Opus, nearest(&OPUS_RATES, w.rate, 48_000)),
        _ => (Codec::AmrNb, 8000),
    };
    let channels = if codec == Codec::AmrNb { 1 } else { w.channels.clamp(1, 2) as usize };
    let bits = if w.bits == 0 { 12_200 } else { w.bits };
    // The pictures are the first stream.
    let track = usize::from(w.film.is_some());
    Ok((codec, Voice::new(sound_encoder(codec, rate, channels, bits)?, track, rate, channels), bits))
}

/// An encoder for pictures, and the surface that they come from.
fn film(vm: &Vm, w: &Wanted) -> Result<Film, BadMedia> {
    let (width, height) = (w.width.max(0) as usize, w.height.max(0) as usize);
    let film = film::Film { width, height, bits: w.bits, rate: w.rate as f32, key_every: 1.0 };
    let encoder = PictureEncoder::new(Codec::H264, film)?;
    let door = Door::new(vm, width, height).ok_or_else(|| BadMedia("the session has ended".into()))?;
    Ok(Film::new(encoder, 0, door))
}

/// Makes the encoders and starts the file.
fn build(vm: &Vm, w: &mut Wishes) -> Result<Work, BadMedia> {
    let format = w.format.unwrap_or(output::DEFAULT);
    if w.film.is_some() && matches!(format, output::AMR | output::ADTS | output::WEB | output::OGG) {
        return Err(BadMedia(format!("a file of the kind {format} cannot have pictures with H.264")));
    }
    let film = w.film.as_ref().map(|f| film(vm, f)).transpose()?;
    let voice = if w.source { Some(voice(w)?) } else { None };
    let file = w.file.take().ok_or_else(|| BadMedia("no file was chosen".into()))?;
    let bad = |e: io::Error| BadMedia(e.to_string());
    let out = match (format, &voice) {
        (output::AMR, _) => {
            const HEAD: &[u8] = b"#!AMR\n";
            let mut file = file;
            file.write_at(0, HEAD).map_err(bad)?;
            Out::Plain(file, HEAD.len() as u64, None)
        }
        (output::ADTS, Some((_, v, _))) => {
            let code = RATES.iter().position(|r| *r == v.rate).unwrap_or(4) << 4 | v.channels;
            Out::Plain(file, 0, Some(code))
        }
        _ => {
            let mut file: Box<dyn Output> = match format {
                output::WEB => Box::new(Web::new(file)),
                output::OGG => Box::new(Ogg::new(file)),
                _ => Box::new(Mp4::new(file)?),
            };
            if w.has_place {
                file.set_location(w.place.0, w.place.1);
            }
            if let (Some(film), Some(wanted)) = (&film, &w.film) {
                file.set_rotation(wanted.turn);
                let &film::Film { width, height, rate, .. } = film.encoder.film();
                file.add(Track {
                    codec: Some(Codec::H264),
                    mime: Codec::H264.mime().to_owned(),
                    config: film.encoder.config(),
                    picture: Some(Pictures { width, height, rate: Some(rate), ..Pictures::default() }),
                    bit_rate: Some(wanted.bits),
                    ..Track::default()
                })?;
            }
            if let Some((codec, v, bits)) = &voice {
                file.add(Track {
                    codec: Some(*codec),
                    mime: codec.mime().to_owned(),
                    config: v.encoder.config(),
                    sound: Some(Sound { rate: v.rate, channels: v.channels, ..Sound::default() }),
                    bit_rate: Some(*bits),
                    ..Track::default()
                })?;
            }
            Out::Packed(file)
        }
    };
    let voice = voice.map(|(_, voice, _)| voice);
    Ok(Work { voice, film, out, longest: w.longest, largest: w.largest })
}

/// The next rate that an encoder has. 0 takes the usual one.
fn nearest(rates: &[u32], rate: u32, usual: u32) -> u32 {
    let rate = if rate == 0 { usual } else { rate };
    rates.iter().copied().min_by_key(|r| r.abs_diff(rate)).unwrap_or(usual)
}

fn prepare(env: &Env, this: Ref) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let mut s = r.state.lock();
    let w = &s.wishes;
    let is_ready = (w.source || w.film.is_some())
        && (!w.source || w.encoder.is_some())
        && w.film.as_ref().is_none_or(|f| f.has_encoder);
    if !is_ready || s.work.is_some() || s.shared.is_some() {
        return Err(wrong_state(env));
    }
    // Nobody may wait for the lock while the disk does its work.
    let mut wishes = std::mem::take(&mut s.wishes);
    drop(s);
    let work = env.blocking(|| build(env.vm(), &mut wishes));
    let mut s = r.state.lock();
    s.wishes = wishes;
    let work = work.map_err(|e| {
        crate::session::session(env).log_error("MediaRecorder", &e.to_string());
        env.throw("java/io/IOException", "prepare failed.")
    })?;
    s.door = work.film.as_ref().map(|f| f.door.clone());
    s.work = Some(work);
    Ok(())
}

fn start(env: &Env, this: Ref) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let mut s = r.state.lock();
    let work = s.work.take().ok_or_else(|| wrong_state(env))?;
    let listen = |v: &Voice| {
        let format = Format { rate: v.rate, places: places_for(v.channels), sample: Sample::F32 };
        Microphone::new(env.vm(), format, v.rate as usize).ok_or_else(|| env.throw(RUNTIME, "start failed."))
    };
    let microphone = work.voice.as_ref().map(listen).transpose()?;
    let listener = Listener::new(env, CLASS, r.weak.get(env));
    let now = env.vm().os().monotonic_nanos();
    let shared = Arc::new(Shared::new(microphone, s.door.clone(), listener, now));
    s.shared = Some(shared.clone());
    let thread = std::thread::Builder::new().name("recorder".into()).spawn(move || work.run(&shared));
    s.thread = Some(thread.map_err(|_| env.throw(RUNTIME, "start failed."))?);
    let has_camera = s.wishes.film.as_ref().is_some_and(|film| film.is_camera);
    let camera = s.wishes.camera.clone().filter(|_| has_camera);
    let Some((camera, door)) = camera.zip(s.door.clone()) else { return Ok(()) };
    s.camera = Some(camera.clone());
    drop(s);
    // `setPreviewDisplay`.
    let screen: Ref = env.field(this, "mSurface")?;
    let preview = screen.non_null().map(|screen| target_of(env, screen)).transpose()?;
    begin_film(env, camera.get(env), door.target.clone(), preview.map(|target| (*target).clone()))
}

/// Ends a recording. True when there is a file.
fn finish(env: &Env, r: &Recorder) -> bool {
    let (work, wishes, thread, camera) = {
        let mut s = r.state.lock();
        s.end();
        (s.work.take(), std::mem::take(&mut s.wishes), s.thread.take(), s.camera.take())
    };
    // The app can have closed the camera before.
    if let Some(Err(gone)) = camera.map(|camera| end_film(env, camera.get(env))) {
        env.catch(gone);
    }
    env.blocking(|| {
        drop((work, wishes));
        thread.is_some_and(|t| t.join().unwrap_or(false))
    })
}

fn stop(env: &Env, this: Ref) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    if r.state.lock().shared.is_none() {
        return Err(wrong_state(env));
    }
    if finish(env, &r) { Ok(()) } else { Err(env.throw(RUNTIME, "stop failed.")) }
}

/// Goes from one phase to the other, and does nothing when it is there already.
fn turn(env: &Env, this: Ref, to: Phase) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let s = r.state.lock();
    let now = env.vm().os().monotonic_nanos();
    let goes_on = s.shared.as_ref().is_some_and(|shared| shared.turn(to, now));
    if goes_on { Ok(()) } else { Err(wrong_state(env)) }
}

/// Where the app draws, from `prepare` to `stop`.
fn surface(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let r = recorder(env, this)?;
    let door = {
        let s = r.state.lock();
        let has_camera = s.wishes.film.as_ref().is_some_and(|film| film.is_camera);
        s.door.clone().filter(|_| !has_camera)
    };
    let door = door.ok_or_else(|| wrong_state(env))?;
    env.new_object("android/view/Surface", "(J)V", (new_target(env, &door.target.layer).raw(),))
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(r) = Peer::<Recorder>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        finish(env, &r);
        r.free();
    }
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method(
            "native_setup",
            "(Ljava/lang/Object;Ljava/lang/String;Landroid/os/Parcel;)V",
            |env: &Env, this: Ref, weak: Ref, _: Ref, _: Ref| {
                let state = State {
                    wishes: Wishes::default(),
                    work: None,
                    door: None,
                    camera: None,
                    shared: None,
                    thread: None,
                };
                let recorder = Recorder {
                    state: Mutex::new(state),
                    weak: env.global(weak),
                    wish: Wish::default(),
                    ear: Mutex::default(),
                };
                env.set_field(this, CONTEXT, Peer::new(env, recorder).raw())
            },
        )
        .method("native_finalize", "()V", release)
        .method("release", "()V", release)
        .method("setAudioSource", "(I)V", |env: &Env, this: Ref, _source: i32| {
            if !microphone::is_allowed(env.vm()) {
                return Err(env.throw(RUNTIME, "setAudioSource failed."));
            }
            wish(env, this, |env, w| {
                if w.source || w.format.is_some() {
                    return Err(wrong_state(env));
                }
                w.source = true;
                Ok(())
            })
        })
        .method("setOutputFormat", "(I)V", |env: &Env, this: Ref, format: i32| {
            wish(env, this, |env, w| set_format(env, w, format))
        })
        .method("setAudioEncoder", "(I)V", |env: &Env, this: Ref, encoder: i32| {
            wish(env, this, |env, w| set_encoder(env, w, encoder))
        })
        .method("setParameter", "(Ljava/lang/String;)V", |env: &Env, this: Ref, text: String| {
            wish(env, this, |env, w| set_parameter(env, w, &text))
        })
        .method("setMaxDuration", "(I)V", |env: &Env, this: Ref, millis: i32| {
            wish(env, this, |_, w| {
                w.longest = millis.max(0) as u64;
                Ok(())
            })
        })
        .method("setMaxFileSize", "(J)V", |env: &Env, this: Ref, bytes: i64| {
            wish(env, this, |_, w| {
                w.largest = bytes.max(0) as u64;
                Ok(())
            })
        })
        .method("setPrivacySensitive", "(Z)V", |env: &Env, this: Ref, on: bool| {
            wish(env, this, |_, w| {
                w.private = on;
                Ok(())
            })
        })
        .method("isPrivacySensitive", "()Z", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(recorder(env, this)?.state.lock().wishes.private)
        })
        .method("_setOutputFile", "(Ljava/io/FileDescriptor;)V", set_file)
        .method("_prepare", "()V", prepare)
        .method("start", "()V", start)
        .method("stop", "()V", stop)
        .method("pause", "()V", |env: &Env, this: Ref| turn(env, this, Phase::Paused))
        .method("resume", "()V", |env: &Env, this: Ref| turn(env, this, Phase::Running))
        .method("native_reset", "()V", |env: &Env, this: Ref| {
            let r = recorder(env, this)?;
            finish(env, &r);
            Ok::<_, Thrown>(())
        })
        .method("getMaxAmplitude", "()I", |env: &Env, this: Ref| {
            let r = recorder(env, this)?;
            let s = r.state.lock();
            Ok::<_, Thrown>(s.shared.as_ref().map_or(0, |s| s.loudest.swap(0, Ordering::Relaxed)))
        })
        .method("setCamera", "(Landroid/hardware/Camera;)V", |env: &Env, this: Ref, camera: Ref| {
            let camera = camera.non_null().map(|camera| Arc::new(env.global(camera)));
            wish(env, this, |_, w| {
                w.camera = camera;
                Ok(())
            })
        })
        .method("setVideoSource", "(I)V", |env: &Env, this: Ref, source: i32| {
            wish(env, this, |env, w| set_film_source(env, w, source))
        })
        .method("setVideoEncoder", "(I)V", |env: &Env, this: Ref, encoder: i32| {
            want(env, this, |env, film| set_film_encoder(env, film, encoder))
        })
        .method("setVideoSize", "(II)V", |env: &Env, this: Ref, width: i32, height: i32| {
            want(env, this, |_, film| {
                (film.width, film.height) = (width, height);
                Ok(())
            })
        })
        .method("setVideoFrameRate", "(I)V", |env: &Env, this: Ref, rate: i32| {
            want(env, this, |env, film| {
                film.rate = rate;
                if rate > 0 { Ok(()) } else { Err(env.throw(RUNTIME, "setVideoFrameRate failed.")) }
            })
        })
        .method("getSurface", "()Landroid/view/Surface;", surface)
        .method("native_getRoutedDeviceId", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(recorder(env, this)?.wish.input(env.vm()))
        })
        .method("native_setInputDevice", "(I)Z", |env: &Env, this: Ref, id: i32| {
            Ok::<_, Thrown>(recorder(env, this)?.wish.set(env.vm(), id, true))
        })
        .method("native_enableDeviceCallback", "(Z)V", |env: &Env, this: Ref, on: bool| {
            let r = recorder(env, this)?;
            let mut ear = r.ear.lock();
            *ear = on.then(|| Arc::new(Listener::new(env, CLASS, r.weak.get(env))));
            if let Some(ear) = &*ear {
                outlets::watch_way(env.vm(), ear, OTHER_WAY);
            }
            Ok::<_, Thrown>(())
        });
    // Nobody measures the app.
    nothing(
        reg,
        CLASS,
        &[("native_getMetrics", "()Landroid/os/PersistableBundle;"), ("native_getPortId", "()I")],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_becomes_one_that_the_encoder_has() {
        let aac = |rate| nearest(&RATES, rate, 8000);
        assert_eq!((aac(0), aac(43_000), aac(1)), (8000, 44_100, 7350));
    }
}
