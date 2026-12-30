//! `android.media.MediaRecorder`: writes what the microphone hears into a file. There is no camera, so no pictures.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use bareapk_media::codec::encode::{Coded, SoundEncoder, sound_encoder};
use bareapk_media::codec::{BadMedia, Codec};
use bareapk_media::container::aac::RATES;
use bareapk_media::container::write::{Mp4, Ogg, Output, Sink, Web};
use bareapk_media::container::{Sound, Track};
use bareapk_media::mixer::Format;
use bareapk_media::pcm::{Sample, places_for};
use bareapk_os::Fd;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::{Condvar, Mutex};

use super::events::Listener;
use super::microphone::{self, Microphone};
use super::muxer::File;
use super::system;
use crate::raw::nothing;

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
/// Events: news about the recording, with the reason why it has ended.
const INFO: i32 = 2;
const TOO_LONG: i32 = 800;
const TOO_LARGE: i32 = 801;

/// What the app has asked for.
#[derive(Default)]
struct Wishes {
    source: bool,
    format: Option<i32>,
    encoder: Option<i32>,
    rate: u32,
    channels: u32,
    bits: u32,
    /// The copy of a descriptor.
    file: Option<File>,
    place: (f32, f32),
    has_place: bool,
    /// In milliseconds and in bytes. Zero is no limit.
    longest: u64,
    largest: u64,
    private: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Running,
    Paused,
    /// The recording has ended by itself, or because of the app.
    Over,
}

struct Shared {
    phase: Mutex<Phase>,
    changed: Condvar,
    microphone: Microphone,
    /// The loudest sample since the app asked for it, from 0 to 32767.
    loudest: AtomicI32,
    listener: Listener,
}

struct State {
    wishes: Wishes,
    work: Option<Work>,
    shared: Option<Arc<Shared>>,
    thread: Option<JoinHandle<bool>>,
}

struct Recorder {
    state: Mutex<State>,
    weak: bareapk_vm::Global,
}

impl State {
    /// Tells the thread to end the file.
    fn end(&mut self) {
        if let Some(shared) = self.shared.take() {
            *shared.phase.lock() = Phase::Over;
            shared.changed.notify_all();
        }
    }
}

impl Drop for Recorder {
    /// A runtime can end while the app records. The microphone must not stay on.
    fn drop(&mut self) {
        self.state.get_mut().end();
    }
}

/// The file that gets the packets.
enum Out {
    Packed(Box<dyn Output>),
    /// Packets without a container, with the place of the next one.
    Plain(File, u64, Option<usize>),
}

/// Everything that the thread needs.
struct Work {
    encoder: Box<dyn SoundEncoder>,
    out: Out,
    rate: u32,
    channels: usize,
    longest: u64,
    largest: u64,
}

impl Out {
    fn write(&mut self, data: &[u8], time: i64) -> Result<u64, BadMedia> {
        match self {
            Out::Packed(file) => {
                file.write(0, data, time, true)?;
                Ok(file.size())
            }
            Out::Plain(file, at, adts) => {
                let head = adts.map(|code| adts_head(code, data.len()));
                let packet = [head.as_ref().map_or(&[][..], |h| h), data].concat();
                file.write_at(*at, &packet).map_err(|e| BadMedia(e.to_string()))?;
                *at += packet.len() as u64;
                Ok(*at)
            }
        }
    }

    fn finish(self) -> bool {
        match self {
            Out::Packed(file) => file.finish().is_ok(),
            Out::Plain(_, at, _) => at > 0,
        }
    }
}

/// The seven bytes before a packet of AAC. `code` has the number of the rate and of the channels.
fn adts_head(code: usize, size: usize) -> [u8; 7] {
    let (rate, channels, all) = (code >> 4, code & 15, size + 7);
    let last = 0x1fu8;
    [
        0xff,
        0xf1,
        (1 << 6 | rate << 2 | channels >> 2) as u8,
        ((channels & 3) << 6 | all >> 11) as u8,
        (all >> 3) as u8,
        ((all & 7) << 5) as u8 | last,
        0xfc,
    ]
}

impl Work {
    /// Records until the app ends it or a limit is reached. True when there is a file.
    fn run(mut self, shared: &Shared) -> bool {
        let (mut packets, mut frames, mut heard) = (VecDeque::new(), 0u64, 0u64);
        let end = loop {
            {
                let mut phase = shared.phase.lock();
                while *phase == Phase::Paused {
                    shared.changed.wait(&mut phase);
                }
                if *phase != Phase::Running {
                    break None;
                }
            }
            let bytes = shared.microphone.read(1024, Some(Duration::from_millis(50)), |_| ());
            let sound: Vec<f32> = bytemuck::pod_collect_to_vec(&bytes);
            let peak = sound.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            shared.loudest.fetch_max((peak * 32768.0).min(32767.0) as i32, Ordering::Relaxed);
            heard += (sound.len() / self.channels) as u64;
            if self.encoder.encode(&sound, &mut packets).is_err() {
                break None;
            }
            match self.put(&mut packets, &mut frames) {
                Some(size) if self.largest > 0 && size >= self.largest => break Some(TOO_LARGE),
                None => break None,
                Some(_) => (),
            }
            if self.longest > 0 && heard * 1000 / u64::from(self.rate) >= self.longest {
                break Some(TOO_LONG);
            }
        };
        shared.microphone.stop();
        let rest = self.encoder.finish(&mut packets).is_ok() && self.put(&mut packets, &mut frames).is_some();
        let done = rest && frames > 0 && self.out.finish();
        if let Some(reason) = end {
            *shared.phase.lock() = Phase::Over;
            shared.listener.tell(INFO, reason, 0);
        }
        done
    }

    /// Writes packets, and returns the size of the file.
    fn put(&mut self, packets: &mut VecDeque<Coded>, frames: &mut u64) -> Option<u64> {
        let mut size = 0;
        while let Some(p) = packets.pop_front() {
            let time = (*frames * 1_000_000 / u64::from(self.rate)) as i64;
            size = self.out.write(&p.data, time).ok()?;
            *frames += p.frames as u64;
        }
        Some(size)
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
    if !w.source || w.format.is_some() {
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

/// A wish as text, `name=value`.
fn set_parameter(env: &Env, w: &mut Wishes, text: &str) -> Result<(), Thrown> {
    let (name, value) = text.split_once('=').unwrap_or((text, ""));
    let number = value.parse::<i64>().unwrap_or(0).clamp(0, i64::from(u32::MAX)) as u32;
    let place = value.parse::<f32>().unwrap_or(0.0) / 10_000.0;
    match name {
        "audio-param-sampling-rate" => w.rate = number,
        "audio-param-number-of-channels" => w.channels = number,
        "audio-param-encoding-bitrate" => w.bits = number,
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
    wish(env, this, |env, w| {
        if w.format.is_none() {
            return Err(wrong_state(env));
        }
        let os = env.vm().os();
        // An older recording can be longer than this one.
        let file = os.ftruncate(fd, 0).ok().and_then(|()| File::copy_of(os, fd));
        w.file = Some(file.ok_or_else(|| env.throw("java/io/IOException", "setOutputFile failed."))?);
        Ok(())
    })
}

/// Makes the encoder and starts the file.
fn build(w: &mut Wishes) -> Result<Work, BadMedia> {
    let format = w.format.unwrap_or(output::DEFAULT);
    // The rates that the platform takes when the app says nothing.
    let (codec, rate) = match w.encoder {
        Some(ENCODER_AAC) => (Codec::Aac, nearest(&RATES, w.rate, 8000)),
        Some(ENCODER_OPUS) => (Codec::Opus, nearest(&OPUS_RATES, w.rate, 48_000)),
        _ => (Codec::AmrNb, 8000),
    };
    let channels = if codec == Codec::AmrNb { 1 } else { w.channels.clamp(1, 2) as usize };
    let bits = if w.bits == 0 { 12_200 } else { w.bits };
    let encoder = sound_encoder(codec, rate, channels, bits)?;
    let file = w.file.take().ok_or_else(|| BadMedia("no file was chosen".into()))?;
    let bad = |e: io::Error| BadMedia(e.to_string());
    let out = match format {
        output::AMR => {
            const HEAD: &[u8] = b"#!AMR\n";
            let mut file = file;
            file.write_at(0, HEAD).map_err(bad)?;
            Out::Plain(file, HEAD.len() as u64, None)
        }
        output::ADTS => {
            let code = RATES.iter().position(|r| *r == rate).unwrap_or(4) << 4 | channels;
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
            file.add(Track {
                codec: Some(codec),
                mime: codec.mime().to_owned(),
                config: encoder.config(),
                sound: Some(Sound { rate, channels, ..Sound::default() }),
                bit_rate: Some(bits),
                ..Track::default()
            })?;
            Out::Packed(file)
        }
    };
    Ok(Work { encoder, out, rate, channels, longest: w.longest, largest: w.largest })
}

/// The next rate that an encoder has. 0 takes the usual one.
fn nearest(rates: &[u32], rate: u32, usual: u32) -> u32 {
    let rate = if rate == 0 { usual } else { rate };
    rates.iter().copied().min_by_key(|r| r.abs_diff(rate)).unwrap_or(usual)
}

fn prepare(env: &Env, this: Ref) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let mut s = r.state.lock();
    if s.wishes.encoder.is_none() || s.work.is_some() || s.shared.is_some() {
        return Err(wrong_state(env));
    }
    let work = env.blocking(|| build(&mut s.wishes));
    s.work = Some(work.map_err(|e| {
        crate::session::session(env).log_error("MediaRecorder", &e.to_string());
        env.throw("java/io/IOException", "prepare failed.")
    })?);
    Ok(())
}

fn start(env: &Env, this: Ref) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let mut s = r.state.lock();
    let work = s.work.take().ok_or_else(|| wrong_state(env))?;
    let format = Format { rate: work.rate, places: places_for(work.channels), sample: Sample::F32 };
    let microphone = Microphone::new(env.vm(), format, work.rate as usize);
    let shared = Arc::new(Shared {
        phase: Mutex::new(Phase::Running),
        changed: Condvar::new(),
        microphone: microphone.ok_or_else(|| env.throw(RUNTIME, "start failed."))?,
        loudest: AtomicI32::new(0),
        listener: Listener::new(env, CLASS, r.weak.get(env)),
    });
    shared.microphone.start();
    s.shared = Some(shared.clone());
    let thread = std::thread::Builder::new().name("recorder".into()).spawn(move || work.run(&shared));
    s.thread = Some(thread.map_err(|_| env.throw(RUNTIME, "start failed."))?);
    Ok(())
}

/// Ends a recording. True when there is a file.
fn finish(env: &Env, s: &mut State) -> bool {
    s.end();
    s.work = None;
    s.wishes = Wishes::default();
    let thread = s.thread.take();
    env.blocking(|| thread.is_some_and(|t| t.join().unwrap_or(false)))
}

fn stop(env: &Env, this: Ref) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let mut s = r.state.lock();
    if s.shared.is_none() {
        return Err(wrong_state(env));
    }
    if finish(env, &mut s) { Ok(()) } else { Err(env.throw(RUNTIME, "stop failed.")) }
}

/// Goes from one phase to the other, and does nothing when it is there already.
fn turn(env: &Env, this: Ref, to: Phase) -> Result<(), Thrown> {
    let r = recorder(env, this)?;
    let s = r.state.lock();
    let shared = s.shared.as_ref().ok_or_else(|| wrong_state(env))?;
    let mut phase = shared.phase.lock();
    if *phase == Phase::Over {
        return Err(wrong_state(env));
    }
    if *phase != to {
        *phase = to;
        if to == Phase::Running {
            shared.microphone.start();
        } else {
            shared.microphone.stop();
        }
        shared.changed.notify_all();
    }
    Ok(())
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(r) = Peer::<Recorder>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        finish(env, &mut r.state.lock());
        r.free();
    }
    Ok(())
}

fn no_pictures(env: &Env) -> Thrown {
    env.vm().note_missing("pictures for MediaRecorder");
    env.throw(RUNTIME, "setVideoSource failed.")
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method(
            "native_setup",
            "(Ljava/lang/Object;Ljava/lang/String;Landroid/os/Parcel;)V",
            |env: &Env, this: Ref, weak: Ref, _: Ref, _: Ref| {
                let state = State { wishes: Wishes::default(), work: None, shared: None, thread: None };
                let recorder = Recorder { state: Mutex::new(state), weak: env.global(weak) };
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
            finish(env, &mut r.state.lock());
            Ok::<_, Thrown>(())
        })
        .method("getMaxAmplitude", "()I", |env: &Env, this: Ref| {
            let r = recorder(env, this)?;
            let s = r.state.lock();
            Ok::<_, Thrown>(s.shared.as_ref().map_or(0, |s| s.loudest.swap(0, Ordering::Relaxed)))
        })
        .method("setVideoSource", "(I)V", |env: &Env, _: Ref, _: i32| Err::<(), _>(no_pictures(env)))
        .method("setVideoEncoder", "(I)V", |env: &Env, _: Ref, _: i32| Err::<(), _>(no_pictures(env)))
        .method("native_getRoutedDeviceId", "()I", |_: &Env, _: Ref| system::MICROPHONE)
        .method("native_setInputDevice", "(I)Z", |_: &Env, _: Ref, id: i32| {
            id == 0 || id == system::MICROPHONE
        });
    // The microphone never changes, and nobody measures the app.
    nothing(
        reg,
        CLASS,
        &[
            ("native_enableDeviceCallback", "(Z)V"),
            ("native_getMetrics", "()Landroid/os/PersistableBundle;"),
            ("native_getPortId", "()I"),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_has_the_size_of_its_packet() {
        // 44100 Hz has the number 4.
        let head = adts_head(4 << 4 | 2, 1000);
        assert_eq!(head, [0xff, 0xf1, 0x50, 0x80, 125, 0xff, 0xfc]);
        let aac = |rate| nearest(&RATES, rate, 8000);
        assert_eq!((aac(0), aac(43_000), aac(1)), (8000, 44_100, 7350));
    }
}
