//! `android.media`: sound and moving pictures.

mod codec;
pub(crate) mod codec_list;
mod drm;
mod dynamics;
mod echo;
mod effect;
mod events;
pub(crate) mod extractor;
pub(crate) mod film;
pub(crate) mod format;
mod image_reader;
mod image_writer;
pub(crate) mod images;
pub(crate) mod machine;
pub(crate) mod microphone;
pub(crate) mod muxer;
mod player;
mod policy;
mod profiles;
mod record;
mod recorder;
mod recording;
pub(crate) mod retriever;
pub(crate) mod screen;
mod sound_pool;
pub(crate) mod source;
pub(crate) mod system;
mod tones;
mod track;
mod visualizer;

pub(crate) use system::{OUT_SPEAKER, SPEAKER};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bareapk_control::LogLevel;
use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_media::mixer::{GROUPS, Gaps, Host, Mixer};
use bareapk_media::pcm::{Sample, places_for};
use bareapk_os::user;
use bareapk_vm::{Env, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use crate::natives::graphics::bitmap::{self, NewBitmap};
use crate::raw::nothing;
use crate::screen::Picture;
use crate::session::Session;

pub(super) fn register(reg: &mut Registry) {
    codec::register(reg);
    codec_list::register(reg);
    drm::register(reg);
    effect::register(reg);
    extractor::register(reg);
    image_reader::register(reg);
    image_writer::register(reg);
    muxer::register(reg);
    policy::register(reg);
    profiles::register(reg);
    player::register(reg);
    record::register(reg);
    recorder::register(reg);
    retriever::register(reg);
    sound_pool::register(reg);
    source::register(reg);
    system::register(reg);
    tones::register(reg);
    track::register(reg);
    visualizer::register(reg);
    // These look for fields and methods in the platform, which is not necessary here.
    let classes = [
        "MediaRecorder",
        "MediaPlayer",
        "MediaExtractor",
        "MediaCodec",
        "MediaMetadataRetriever",
        "MediaSync",
        "MediaDescrambler",
    ];
    for class in classes {
        nothing(reg, &format!("android/media/{class}"), &[("native_init", "()V")]);
    }
}

/// Results of audio methods, as `AudioSystem` has them.
const SUCCESS: i32 = 0;
const ERROR: i32 = -1;
const BAD_VALUE: i32 = -2;
const INVALID_OPERATION: i32 = -3;
const WOULD_BLOCK: i32 = -7;

/// Frames that the loudspeaker takes at once, as phones report it.
pub(crate) const OUTPUT_FRAMES: i32 = 960;
/// Time between the mixer and the ear.
pub(crate) const OUTPUT_LATENCY_MS: i32 = 40;

/// The mixer of a session. It makes a sound only when the session has one.
pub(crate) struct Sound {
    mixer: Mixer,
    /// Players that open a file while the app waits for them.
    waiting: AtomicUsize,
    /// When a player had news for the app the last time.
    told: Mutex<Option<Instant>>,
}

/// An app that has heard of its player starts it in this time.
const FRESH: Duration = Duration::from_secs(2);

/// A player that the app waits for, as long as this exists.
struct Waiting(Arc<Sound>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Sound {
    fn wait(self: &Arc<Self>) -> Waiting {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        Waiting(self.clone())
    }

    fn note_news(&self) {
        *self.told.lock() = Some(Instant::now());
    }

    /// True while something plays, or will soon.
    fn is_in_use(&self) -> bool {
        self.mixer.is_active()
            || self.waiting.load(Ordering::Relaxed) > 0
            || self.told.lock().is_some_and(|t| t.elapsed() < FRESH)
    }
}

fn host(vm: &Vm) -> Host {
    let session = crate::session::of(vm);
    let own = session.as_ref().map(Arc::downgrade);
    Host {
        audible: session.is_some_and(|s| crate::launch::is_heard(&s.options)),
        prepare: || bareapk_os::priority::make_urgent(true),
        tell: Box::new(move |gaps| {
            let Some(session) = own.as_ref().and_then(std::sync::Weak::upgrade) else { return };
            let text = if gaps.app > 0 {
                "The sound broke off, because the app gave it too late. The app may now give more of it in advance."
            } else {
                "The sound broke off, because this computer is busy. More of it now waits for the loudspeaker."
            };
            session.log.write(0, LogLevel::Warn, "Sound".into(), text.into());
        }),
    }
}

/// What a person has set for the sound of the device. Each process has a mixer and recordings of its own, which follow it.
struct Device {
    levels: Mutex<[f32; GROUPS]>,
    is_deaf: AtomicBool,
}

impl Default for Device {
    fn default() -> Self {
        Self { levels: Mutex::new([1.0; GROUPS]), is_deaf: AtomicBool::new(false) }
    }
}

fn device(vm: &Vm) -> Option<Arc<Device>> {
    crate::session::of(vm).map(|session| session.state::<Device>())
}

/// Sets how loud a group is in all processes.
pub(crate) fn set_level(session: &Session, group: usize, level: f32) {
    // A process that begins now reads it there.
    session.state::<Device>().levels.lock()[group] = level;
    for vm in session.processes.runtimes() {
        if let Some(sound) = vm.known_extension::<Sound>() {
            sound.set_level(group, level);
        }
    }
}

/// If some process plays a sound of a group.
pub(crate) fn is_group_active(session: &Session, group: usize) -> bool {
    let runtimes = session.processes.runtimes();
    runtimes.iter().any(|vm| vm.known_extension::<Sound>().is_some_and(|sound| sound.is_group_active(group)))
}

/// Turns the microphone off or on for all processes. True when that changes something.
pub(crate) fn set_deaf(session: &Session, on: bool) -> bool {
    let was = session.state::<Device>().is_deaf.swap(on, Ordering::Relaxed);
    session.processes.runtimes().iter().for_each(|vm| microphone::set_muted(vm, on));
    was != on
}

pub(crate) fn mixer(vm: &Vm) -> Arc<Sound> {
    vm.extension_or(|| {
        let mixer = Mixer::with(host(vm));
        if let Some(device) = device(vm) {
            let levels = *device.levels.lock();
            levels.into_iter().enumerate().for_each(|(group, level)| mixer.set_level(group, level));
        }
        Sound { mixer, waiting: AtomicUsize::new(0), told: Mutex::default() }
    })
}

impl std::ops::Deref for Sound {
    type Target = Mixer;

    fn deref(&self) -> &Mixer {
        &self.mixer
    }
}

/// How often the sound of the app broke off and went on.
pub(crate) fn gaps(vm: &Vm) -> u64 {
    let gaps = vm.known_extension::<Sound>().map_or(Gaps::default(), |sound| sound.gaps());
    u64::from(gaps.app) + u64::from(gaps.speaker)
}

/// True while the app plays a sound, or waits for a player.
pub(crate) fn is_playing(vm: &Vm) -> bool {
    vm.known_extension::<Sound>().is_some_and(|sound| sound.is_in_use())
}

impl AsRef<Mixer> for Sound {
    fn as_ref(&self) -> &Mixer {
        &self.mixer
    }
}

/// Nobody hears this runtime any more, and it hears nothing. Its threads still get the time that a sound takes, so that none
/// waits for ever.
pub(crate) fn silence(vm: &Vm) {
    if let Some(sound) = vm.known_extension::<Sound>() {
        (0..GROUPS).for_each(|group| sound.set_level(group, 0.0));
    }
    microphone::set_muted(vm, true);
}

/// A `PlaybackParams` object.
fn playback_params(env: &Env, speed: f32, pitch: f32) -> Result<Ref, Thrown> {
    let params = env.new_object("android/media/PlaybackParams", "()V", ())?;
    let same = "Landroid/media/PlaybackParams;";
    env.call::<Ref>(params, "setSpeed", &format!("(F){same}"), (speed,))?;
    env.call::<Ref>(params, "setPitch", &format!("(F){same}"), (pitch,))?;
    env.call::<Ref>(params, "allowDefaults", &format!("(){same}"), ())?;
    Ok(params)
}

/// A `Bitmap` object that the app can change.
fn picture_to_bitmap(env: &Env, picture: Picture) -> Result<Ref, Thrown> {
    let info = ImageInfo::rgba(picture.width, picture.height);
    let bitmap = Bitmap::from_bytes(info, &picture.pixels);
    let bitmap = bitmap.ok_or_else(|| bitmap::no_memory(env, picture.width, picture.height))?;
    let how = NewBitmap {
        mutable: true,
        hardware: false,
        shared: false,
        density: None,
        nine_patch: None,
        insets: None,
    };
    bitmap::new_object(env, bitmap, how)
}

/// Numbers for audio sessions, players and ports. The lower bits say what they are for.
#[derive(Default)]
struct Numbers(AtomicI32);

pub(crate) fn new_number(vm: &Vm) -> i32 {
    vm.extension::<Numbers>().0.fetch_add(8, Ordering::Relaxed) + 9
}

/// The sample format behind `AudioFormat.ENCODING_*`. `None` for compressed sound.
fn sample_of(encoding: i32) -> Option<Sample> {
    Some(match encoding {
        // The default is 16 bits.
        1 | 2 => Sample::I16,
        3 => Sample::U8,
        4 => Sample::F32,
        21 => Sample::I24,
        22 => Sample::I32,
        _ => return None,
    })
}

/// The mask of the mixer for the two masks of `AudioFormat`. The second one only counts channels.
fn places_of(mask: i32, index_mask: i32) -> Option<u32> {
    if index_mask != 0 {
        return Some(places_for(index_mask.count_ones() as usize));
    }
    match mask as u32 >> 2 {
        0 => None,
        // Mono is the left front channel, and both sides hear it.
        m => Some(m),
    }
}

/// The smallest buffer with which a stream plays or records without gaps, in bytes.
fn smallest_buffer(_: &Env, rate: i32, channels: i32, encoding: i32) -> i32 {
    let Some(sample) = sample_of(encoding) else { return BAD_VALUE };
    if !(system::LOWEST_RATE..=system::HIGHEST_RATE).contains(&rate) || channels < 1 {
        return BAD_VALUE;
    }
    // Two turns of the loudspeaker, at the rate of the track.
    let frames = (2 * OUTPUT_FRAMES as u64 * rate as u64).div_ceil(48_000) as i32;
    frames * channels * sample.size() as i32
}

/// `AudioManager.STREAM_*`, whose volume holds for a use of `AudioAttributes.USAGE_*`.
pub(crate) fn stream_for(usage: i32) -> i32 {
    match usage {
        2 => 0,
        3 => 8,
        4 => 4,
        5 | 7..=10 => 5,
        6 => 2,
        11 => 10,
        13 => 1,
        _ => 3,
    }
}

/// The volume group for an `AudioAttributes` object.
fn stream_of(env: &Env, attributes: Ref) -> Result<i32, Thrown> {
    if attributes.is_null() { Ok(3) } else { Ok(stream_for(env.field(attributes, "mUsage")?)) }
}

/// A part of a direct `ByteBuffer`. `None` when the buffer has no address or the part lies outside.
fn direct_bytes(env: &Env, buffer: Ref, from: i32, count: i32) -> Result<Option<Vec<u8>>, Thrown> {
    let Some(at) = direct_place(env, buffer, from, count)? else { return Ok(None) };
    Ok(user::read_bytes(at, count as usize).ok())
}

/// A part of any `ByteBuffer`, counted from its start. `None` when the part lies outside.
fn buffer_bytes(env: &Env, buffer: Ref, from: i32, count: i32) -> Result<Option<Vec<u8>>, Thrown> {
    if buffer.is_null() || from < 0 || count < 0 {
        return Ok(None);
    }
    let array = env.field::<Ref>(buffer, "hb")?;
    if array.is_null() {
        return direct_bytes(env, buffer, from, count);
    }
    let start = env.field::<i32>(buffer, "offset")?.max(0) as usize + from as usize;
    let all = env.elements::<i8>(array)?;
    if start + count as usize > all.len() {
        return Ok(None);
    }
    let mut out = vec![0i8; count as usize];
    all.read(start, &mut out);
    Ok(Some(bytemuck::cast_vec(out)))
}

/// The address of a part of a direct `ByteBuffer`.
fn direct_place(env: &Env, buffer: Ref, from: i32, count: i32) -> Result<Option<u64>, Thrown> {
    if buffer.is_null() || from < 0 || count < 0 {
        return Ok(None);
    }
    let address = env.field::<i64>(buffer, "address")?;
    let room = env.field::<i32>(buffer, "capacity")?;
    let fits = address != 0 && i64::from(from) + i64::from(count) <= i64::from(room);
    Ok(fits.then_some((address + i64::from(from)) as u64))
}
