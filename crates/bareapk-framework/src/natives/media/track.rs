//! `android.media.AudioTrack`.

use std::sync::Arc;
use std::time::Duration;

use bareapk_media::mixer::{Between, Curve, Event, Format, Options, Shaper, Track};
use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::events::Listener;
use super::outlets::{self, Wish};
use super::{
    BAD_VALUE, ERROR, INVALID_OPERATION, OUTPUT_LATENCY_MS, SUCCESS, WOULD_BLOCK, effect, mixer, new_number,
    places_of, sample_of, stream_of, system,
};
use crate::raw::{Words, nothing};

const CLASS: &str = "android/media/AudioTrack";
const TRACK: &str = "mNativeTrackInJavaObj";

const BAD_CHANNELS: i32 = -17;
const BAD_FORMAT: i32 = -18;
const NOT_MADE: i32 = -20;
const MODE_STATIC: i32 = 0;
const EVENT_MARKER: i32 = 3;
const EVENT_NEW_POSITION: i32 = 4;
/// `AudioSystem.NATIVE_EVENT_ROUTING_CHANGE`.
pub(super) const OTHER_WAY: i32 = 1000;

/// The Rust side of a track.
struct Player {
    track: Arc<Track>,
    /// The bytes of a track in static mode, which the app can write again.
    clip: Option<Mutex<Vec<u8>>>,
    next_shaper: Mutex<i32>,
    stream: i32,
    wish: Wish,
    listener: Arc<Listener>,
}

fn player(env: &Env, this: Ref) -> Result<Peer<Player>, Thrown> {
    let raw = env.field::<i64>(this, TRACK)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the AudioTrack was released"))
}

fn set_up(env: &Env, words: &[u32]) -> Result<i32, Thrown> {
    let mut w = Words::new(words);
    let (this, weak, attributes, rates) = (w.object(), w.object(), w.object(), w.object());
    let (mask, index_mask, encoding, bytes, mode) = (w.int(), w.int(), w.int(), w.int(), w.int());
    let session = w.object();
    if rates.is_null() || session.is_null() {
        return Ok(ERROR);
    }
    let Some(places) = places_of(mask, index_mask) else { return Ok(BAD_CHANNELS) };
    let Some(sample) = sample_of(encoding) else { return Ok(BAD_FORMAT) };
    let rates = env.elements::<i32>(rates)?;
    // Zero asks for the rate of the device.
    let rate = if rates.get(0) == 0 { outlets::rate_of(env.vm()) } else { rates.get(0) };
    if !(system::LOWEST_RATE..=system::HIGHEST_RATE).contains(&rate) {
        return Ok(NOT_MADE);
    }
    rates.set(0, rate);
    let format = Format { rate: rate as u32, places, sample };
    let frame = format.frame_size();
    let frames = bytes.max(0) as usize / frame;
    if frames == 0 {
        return Ok(NOT_MADE);
    }
    let stream = stream_of(env, attributes)?;
    let listener = Arc::new(Listener::new(env, CLASS, weak));
    let own = listener.clone();
    let tell = move |e: Event| match e {
        Event::Marker => own.tell(EVENT_MARKER, 0, 0),
        Event::Period => own.tell(EVENT_NEW_POSITION, 0, 0),
        Event::End => {}
    };
    let options = Options { format, frames, group: stream as usize, listener: Some(Box::new(tell)) };
    let mixer = mixer(env.vm());
    let (track, clip) = if mode == MODE_STATIC {
        let clip = vec![0; frames * frame];
        (mixer.clip(options, clip.as_slice().into()), Some(Mutex::new(clip)))
    } else {
        (mixer.stream(options), None)
    };
    let player = Player { track, clip, next_shaper: Mutex::new(16), stream, wish: Wish::default(), listener };
    let ids = env.elements::<i32>(session)?;
    if ids.get(0) == 0 {
        ids.set(0, new_number(env.vm()));
    }
    player.track.set_session(ids.get(0));
    env.set_field(this, TRACK, Peer::new(env, player).raw())?;
    env.set_field(this, "mStreamType", stream)?;
    Ok(SUCCESS)
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, TRACK)?;
    if let Some(p) = Peer::<Player>::from_raw(env, raw) {
        env.set_field(this, TRACK, 0i64)?;
        // A writer in another thread has to come back.
        p.track.pause();
        p.free();
    }
    Ok(())
}

/// Gives sound to the track and returns the number of bytes that it took.
fn write(env: &Env, this: Ref, bytes: &[u8], wait: bool) -> Result<usize, Thrown> {
    let player = player(env, this)?;
    if let Some(clip) = &player.clip {
        let mut clip = clip.lock();
        let count = bytes.len().min(clip.len());
        clip[..count].copy_from_slice(&bytes[..count]);
        player.track.set_clip(clip.as_slice().into());
        return Ok(count);
    }
    let track = player.track.clone();
    if !wait {
        return Ok(track.write(bytes, Some(Duration::ZERO)));
    }
    Ok(env.blocking(|| track.write(bytes, None)))
}

fn write_array<T: bareapk_vm::JavaType + bytemuck::Pod>(
    env: &Env,
    this: Ref,
    array: Ref,
    from: i32,
    count: i32,
    _encoding: i32,
    wait: bool,
) -> Result<i32, Thrown> {
    if array.is_null() {
        return Ok(BAD_VALUE);
    }
    let all = env.elements::<T>(array)?;
    let (from, count) = (from.max(0) as usize, count.max(0) as usize);
    let count = count.min(all.len().saturating_sub(from));
    let mut values = vec![T::zeroed(); count];
    all.read(from, &mut values);
    let done = write(env, this, bytemuck::cast_slice(&values), wait)?;
    Ok((done / size_of::<T>()) as i32)
}

fn write_buffer(
    env: &Env,
    this: Ref,
    buffer: Ref,
    from: i32,
    count: i32,
    _encoding: i32,
    wait: bool,
) -> Result<i32, Thrown> {
    let bytes = super::direct_bytes(env, buffer, from, count)?;
    match bytes {
        Some(bytes) => Ok(write(env, this, &bytes, wait)? as i32),
        None => Ok(BAD_VALUE),
    }
}

fn stamp(env: &Env, this: Ref, out: Ref) -> Result<i32, Thrown> {
    let Some((frames, at)) = player(env, this)?.track.stamp() else { return Ok(WOULD_BLOCK) };
    let out = env.elements::<i64>(out)?;
    let heard = env.vm().os().monotonic_nanos() - at.elapsed().as_nanos() as i64;
    out.set(0, frames as i64);
    out.set(1, heard + i64::from(OUTPUT_LATENCY_MS) * 1_000_000);
    Ok(SUCCESS)
}

fn set_speed(env: &Env, this: Ref, params: Ref) -> Result<(), Thrown> {
    let track = player(env, this)?.track.clone();
    let set = env.field::<i32>(params, "mSet")?;
    let (mut speed, mut pitch) = track.speed();
    // `PlaybackParams.SET_SPEED` and `SET_PITCH`.
    if set & 1 != 0 {
        speed = env.field(params, "mSpeed")?;
    }
    if set & 2 != 0 {
        pitch = env.field(params, "mPitch")?;
    }
    if !(0.01..=20.0).contains(&speed) || !(0.25..=8.0).contains(&pitch) {
        return Err(env.throw("java/lang/IllegalArgumentException", "arguments out of range"));
    }
    track.set_speed(speed, pitch);
    Ok(())
}

fn speed(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let (speed, pitch) = player(env, this)?.track.speed();
    super::playback_params(env, speed, pitch)
}

/// Starts, changes or ends a curve for the volume. Returns its number.
fn shape(env: &Env, this: Ref, config: Ref, operation: Ref) -> Result<i32, Thrown> {
    const INVALID: i32 = -38;
    const REVERSE: i32 = 1;
    const TERMINATE: i32 = 2;
    const JOIN: i32 = 4;
    const DELAY: i32 = 8;
    const CREATE: i32 = 16;
    let player = player(env, this)?;
    let id = env.field::<i32>(config, "mId")?;
    let flags = if operation.is_null() { 0 } else { env.field::<i32>(operation, "mFlags")? };
    let replaced = if operation.is_null() { -1 } else { env.field::<i32>(operation, "mReplaceId")? };
    let offset = if operation.is_null() { f32::NAN } else { env.field::<f32>(operation, "mXOffset")? };
    let curve = if env.field::<i32>(config, "mType")? == 1 {
        let times: Vec<f32> = env.read_array(env.field(config, "mTimes")?)?;
        let volumes: Vec<f32> = env.read_array(env.field(config, "mVolumes")?)?;
        Some(Curve {
            seconds: env.field::<f64>(config, "mDurationMs")? / 1000.0,
            between: match env.field::<i32>(config, "mInterpolatorType")? {
                0 => Between::Step,
                1 => Between::Linear,
                2 => Between::Cubic,
                _ => Between::Monotonic,
            },
            points: times.into_iter().zip(volumes).collect(),
            decibels: env.field::<i32>(config, "mOptionFlags")? & 1 != 0,
        })
    } else {
        None
    };
    let mut next = player.next_shaper.lock();
    Ok(player.track.shapers(|all| {
        let place = |all: &[(i32, Shaper)], id: i32| all.iter().position(|(n, _)| *n == id);
        let old = place(all, replaced).map(|at| all.remove(at).1);
        let id = match (curve, place(all, id)) {
            (_, Some(_)) => id,
            (Some(curve), None) if id < 0 || flags & CREATE != 0 => {
                *next += 1;
                let id = if id >= 0 { id } else { *next };
                let x = old.filter(|_| flags & JOIN != 0).map_or(0.0, |o| o.x);
                all.push((id, Shaper { curve, x, back: false, running: false }));
                id
            }
            _ => return INVALID,
        };
        let Some(at) = place(all, id) else { return INVALID };
        if flags & TERMINATE != 0 {
            all.remove(at);
            return id;
        }
        let s = &mut all[at].1;
        s.back = flags & REVERSE != 0;
        s.running = flags & DELAY == 0;
        if !offset.is_nan() {
            s.x = offset.clamp(0.0, 1.0);
        }
        id
    }))
}

fn shape_state(env: &Env, this: Ref, id: i32) -> Result<Ref, Thrown> {
    let state = player(env, this)?
        .track
        .shapers(|all| all.iter().find(|(n, _)| *n == id).map(|(_, s)| (s.volume(), s.x)));
    match state {
        Some((volume, x)) => env.new_object("android/media/VolumeShaper$State", "(FF)V", (volume, x)),
        None => Ok(Ref::NULL),
    }
}

/// Repeats a part of a clip.
fn set_loop(env: &Env, this: Ref, start: i32, end: i32, count: i32) -> Result<i32, Thrown> {
    let player = player(env, this)?;
    let frames = player.track.capacity() as i32;
    if player.clip.is_none() || player.track.is_playing() {
        return Ok(INVALID_OPERATION);
    }
    if count != 0 && !(0 <= start && start < end && end <= frames && count >= -1) {
        return Ok(BAD_VALUE);
    }
    player.track.set_loop(start.max(0) as u64, end.max(0) as u64, count);
    Ok(SUCCESS)
}

fn set_position(env: &Env, this: Ref, frame: i32) -> Result<i32, Thrown> {
    let player = player(env, this)?;
    if player.clip.is_none() || player.track.is_playing() {
        return Ok(INVALID_OPERATION);
    }
    if frame < 0 || frame as usize > player.track.capacity() {
        return Ok(BAD_VALUE);
    }
    player.track.set_position(frame as u64);
    Ok(SUCCESS)
}

/// Methods that ask the track for one number.
fn ask(f: impl Fn(&Track) -> i32 + Send + Sync + 'static) -> impl Fn(&Env, Ref) -> Result<i32, Thrown> {
    move |env, this| Ok(f(&player(env, this)?.track))
}

/// Methods that tell the track something.
fn tell(f: impl Fn(&Track) + Send + Sync + 'static) -> impl Fn(&Env, Ref) -> Result<(), Thrown> {
    move |env, this| {
        f(&player(env, this)?.track);
        Ok(())
    }
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS).raw(
        "native_setup",
        "(Ljava/lang/Object;Ljava/lang/Object;[IIIIII[ILandroid/os/Parcel;JZILjava/lang/Object;Ljava/lang/String;)I",
        NativeCode::raw(|env, _, words| Ok(set_up(env, words)? as u32 as u64)),
    );
    reg.class(CLASS)
        .method("native_finalize", "()V", release)
        .method("native_release", "()V", release)
        .method("native_start", "()V", tell(Track::start))
        .method("native_stop", "()V", tell(Track::stop))
        .method("native_pause", "()V", tell(Track::pause))
        .method("native_flush", "()V", tell(Track::flush))
        .method("native_setVolume", "(FF)V", |env: &Env, this: Ref, left: f32, right: f32| {
            player(env, this)?.track.set_volume(left, right);
            Ok::<_, Thrown>(())
        })
        .method("native_write_byte", "([BIIIZ)I", write_array::<i8>)
        .method("native_write_short", "([SIIIZ)I", write_array::<i16>)
        .method("native_write_float", "([FIIIZ)I", write_array::<f32>)
        .method("native_write_native_bytes", "(Ljava/nio/ByteBuffer;IIIZ)I", write_buffer)
        .method("native_reload_static", "()I", |env: &Env, this: Ref| {
            let player = player(env, this)?;
            let ready = player.clip.is_some() && !player.track.is_playing();
            if ready {
                player.track.set_position(0);
            }
            Ok::<_, Thrown>(if ready { SUCCESS } else { INVALID_OPERATION })
        })
        .method("native_set_loop", "(III)I", set_loop)
        .method("native_set_position", "(I)I", set_position)
        .method("native_get_position", "()I", ask(|t| t.position() as i32))
        .method("native_get_timestamp", "([J)I", stamp)
        .method("native_get_buffer_size_frames", "()I", ask(|t| t.limit() as i32))
        .method("native_get_buffer_capacity_frames", "()I", ask(|t| t.capacity() as i32))
        .method("native_set_buffer_size_frames", "(I)I", |env: &Env, this: Ref, frames: i32| {
            Ok::<_, Thrown>(player(env, this)?.track.set_limit(frames.max(0) as usize) as i32)
        })
        .method("native_getStartThresholdInFrames", "()I", ask(|t| t.threshold() as i32))
        .method("native_setStartThresholdInFrames", "(I)I", |env: &Env, this: Ref, frames: i32| {
            Ok::<_, Thrown>(player(env, this)?.track.set_threshold(frames.max(0) as usize) as i32)
        })
        .method("native_get_underrun_count", "()I", ask(|t| t.underruns() as i32))
        .method(
            "native_get_latency",
            "()I",
            ask(|t| (t.limit() * 1000 / t.format().rate as usize) as i32 + OUTPUT_LATENCY_MS),
        )
        .method("native_get_playback_rate", "()I", ask(|t| t.rate() as i32))
        .method("native_set_playback_rate", "(I)I", |env: &Env, this: Ref, rate: i32| {
            let track = player(env, this)?.track.clone();
            // At most twice the rate of the loudspeaker.
            if !(1..=system::HIGHEST_RATE).contains(&rate) {
                return Ok::<_, Thrown>(BAD_VALUE);
            }
            track.set_rate(rate as u32);
            Ok(SUCCESS)
        })
        .method("native_set_playback_params", "(Landroid/media/PlaybackParams;)V", set_speed)
        .method("native_get_playback_params", "()Landroid/media/PlaybackParams;", speed)
        .method("native_get_marker_pos", "()I", ask(|t| t.marker().unwrap_or(0) as i32))
        .method("native_set_marker_pos", "(I)I", |env: &Env, this: Ref, frame: i32| {
            player(env, this)?.track.set_marker((frame != 0).then_some(u64::from(frame as u32)));
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_get_pos_update_period", "()I", ask(|t| t.period() as i32))
        .method("native_set_pos_update_period", "(I)I", |env: &Env, this: Ref, frames: i32| {
            player(env, this)?.track.set_period(frames as u32);
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_get_min_buff_size", "(III)I", super::smallest_buffer)
        .method("native_get_output_sample_rate", "(I)I", |env: &Env, _: i32| outlets::rate_of(env.vm()))
        .method(
            "native_applyVolumeShaper",
            "(Landroid/media/VolumeShaper$Configuration;Landroid/media/VolumeShaper$Operation;)I",
            shape,
        )
        .method("native_getVolumeShaperState", "(I)Landroid/media/VolumeShaper$State;", shape_state)
        .method("native_getRoutedDeviceId", "()I", |env: &Env, this: Ref| {
            let player = player(env, this)?;
            Ok::<_, Thrown>(player.wish.output(env.vm(), player.stream))
        })
        .method("native_setOutputDevice", "(I)Z", |env: &Env, this: Ref, id: i32| {
            Ok::<_, Thrown>(player(env, this)?.wish.set(env.vm(), id, false))
        })
        .method("native_enableDeviceCallback", "()V", |env: &Env, this: Ref| {
            outlets::watch_way(env.vm(), &player(env, this)?.listener, OTHER_WAY);
            Ok::<_, Thrown>(())
        })
        .method("native_disableDeviceCallback", "()V", |env: &Env, this: Ref| {
            outlets::forget_way(env.vm(), &player(env, this)?.listener);
            Ok::<_, Thrown>(())
        })
        // Numbers that only tell two tracks apart.
        .method("native_getPortId", "()I", |env: &Env, this: Ref| {
            env.field::<i64>(this, TRACK).map(|t| t as i32)
        })
        .method("native_attachAuxEffect", "(I)I", |env: &Env, this: Ref, id: i32| {
            let to = effect::send(env.vm(), id);
            if id != 0 && to.is_none() {
                return Ok(BAD_VALUE);
            }
            player(env, this)?.track.set_send(to);
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_setAuxEffectSendLevel", "(F)I", |env: &Env, this: Ref, level: f32| {
            player(env, this)?.track.set_send_level(level);
            Ok::<_, Thrown>(SUCCESS)
        })
        // The device has no decoder of its own for compressed sound, and nobody describes pictures here.
        .method("native_get_flags", "()I", |_: &Env, _: Ref| 0)
        .method("native_setPresentation", "(II)I", |_: &Env, _: Ref, _: i32, _: i32| INVALID_OPERATION)
        .method("native_set_audio_description_mix_level_db", "(F)I", |_: &Env, _: Ref, _: f32| {
            INVALID_OPERATION
        })
        .method("native_get_audio_description_mix_level_db", "([F)I", |_: &Env, _: Ref, _: Ref| {
            INVALID_OPERATION
        })
        .method("native_set_dual_mono_mode", "(I)I", |_: &Env, _: Ref, _: i32| INVALID_OPERATION)
        .method("native_get_dual_mono_mode", "([I)I", |_: &Env, _: Ref, _: Ref| INVALID_OPERATION);
    // Compressed sound has no padding here, and nobody measures the app.
    nothing(
        reg,
        CLASS,
        &[
            ("native_is_direct_output_supported", "(IIIIIII)Z"),
            ("native_getMetrics", "()Landroid/os/PersistableBundle;"),
            ("native_setLogSessionId", "(Ljava/lang/String;)V"),
            ("native_setPlayerIId", "(I)V"),
            ("native_set_delay_padding", "(II)V"),
        ],
    );
}
