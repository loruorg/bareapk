//! `android.media.AudioRecord`.

use std::sync::Arc;
use std::time::Duration;

use bareapk_media::mixer::Format;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::events::Listener;
use super::microphone::Microphone;
use super::outlets::{self, Wish};
use super::track::OTHER_WAY;
use super::{BAD_VALUE, ERROR, SUCCESS, new_number, places_of, sample_of, system};
use crate::raw::nothing;

const CLASS: &str = "android/media/AudioRecord";
const RECORDER: &str = "mNativeAudioRecordHandle";
const NOT_MADE: i32 = -20;
const BAD_CHANNELS: i32 = -17;
const BAD_FORMAT: i32 = -18;
/// A source of `MediaRecorder.AudioSource`.
const REMOTE_SUBMIX: i32 = 8;
const EVENT_MARKER: i32 = 2;
const EVENT_NEW_POSITION: i32 = 3;

struct State {
    /// Frames of all recordings, which positions count.
    total: u64,
    marker: u32,
    period: u32,
    next_period: u64,
}

struct Recorder {
    microphone: Microphone,
    state: Mutex<State>,
    listener: Arc<Listener>,
    wish: Wish,
}

impl Recorder {
    fn count(&self, frames: usize) {
        let mut s = self.state.lock();
        s.total += frames as u64;
        if s.marker != 0 && s.total >= u64::from(s.marker) {
            s.marker = 0;
            self.listener.tell(EVENT_MARKER, 0, 0);
        }
        if s.period != 0 && s.total >= s.next_period {
            s.next_period = s.total + u64::from(s.period);
            self.listener.tell(EVENT_NEW_POSITION, 0, 0);
        }
    }
}

fn recorder(env: &Env, this: Ref) -> Result<Peer<Recorder>, Thrown> {
    let raw = env.field::<i64>(this, RECORDER)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the AudioRecord was released"))
}

#[allow(clippy::too_many_arguments)] // Java code gives them all.
fn set_up(
    env: &Env,
    this: Ref,
    weak: Ref,
    attributes: Ref,
    rates: Ref,
    mask: i32,
    index_mask: i32,
    encoding: i32,
    bytes: i32,
    session: Ref,
    _who: Ref,
    _existing: i64,
    _flags: i32,
    _history: i32,
) -> Result<i32, Thrown> {
    if rates.is_null() || session.is_null() {
        return Ok(ERROR);
    }
    // The masks of the input have the first channel at another place. Only their number matters.
    let Some(places) = places_of(mask << 2, index_mask) else { return Ok(BAD_CHANNELS) };
    let Some(sample) = sample_of(encoding) else { return Ok(BAD_FORMAT) };
    let rates = env.elements::<i32>(rates)?;
    let rate = if rates.get(0) == 0 { outlets::rate_of(env.vm()) } else { rates.get(0) };
    let format = Format { rate: rate.max(0) as u32, places, sample };
    let frames = bytes.max(0) as usize / format.frame_size();
    if frames == 0 || !(system::LOWEST_RATE..=system::HIGHEST_RATE).contains(&rate) {
        return Ok(NOT_MADE);
    }
    let is_of_device = !attributes.is_null() && env.field::<i32>(attributes, "mSource")? == REMOTE_SUBMIX;
    let make = if is_of_device { Microphone::of_device } else { Microphone::new };
    let Some(microphone) = make(env.vm(), format, frames) else { return Ok(NOT_MADE) };
    rates.set(0, rate);
    let state = State { total: 0, marker: 0, period: 0, next_period: 0 };
    let listener = Arc::new(Listener::new(env, CLASS, weak));
    let recorder = Recorder { microphone, state: Mutex::new(state), listener, wish: Wish::default() };
    let ids = env.elements::<i32>(session)?;
    if ids.get(0) == 0 {
        ids.set(0, new_number(env.vm()));
    }
    env.set_field(this, RECORDER, Peer::new(env, recorder).raw())?;
    Ok(SUCCESS)
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, RECORDER)?;
    if let Some(r) = Peer::<Recorder>::from_raw(env, raw) {
        env.set_field(this, RECORDER, 0i64)?;
        r.microphone.stop();
        r.free();
    }
    Ok(())
}

/// Reads whole frames, and returns their bytes.
fn read(env: &Env, this: Ref, bytes: usize, wait: bool) -> Result<Vec<u8>, Thrown> {
    let r = recorder(env, this)?;
    let count = bytes / r.microphone.format.frame_size();
    let wait = if wait { None } else { Some(Duration::ZERO) };
    Ok(env.blocking(|| r.microphone.read(count, wait, |n| r.count(n))))
}

fn read_array<T: bareapk_vm::JavaType + bytemuck::Pod>(
    env: &Env,
    this: Ref,
    array: Ref,
    from: i32,
    count: i32,
    wait: bool,
) -> Result<i32, Thrown> {
    if array.is_null() {
        return Ok(BAD_VALUE);
    }
    let all = env.elements::<T>(array)?;
    let from = from.max(0) as usize;
    let count = (count.max(0) as usize).min(all.len().saturating_sub(from));
    let bytes = read(env, this, count * size_of::<T>(), wait)?;
    let values: Vec<T> = bytes.chunks_exact(size_of::<T>()).map(bytemuck::pod_read_unaligned).collect();
    all.write(from, &values);
    Ok(values.len() as i32)
}

fn read_buffer(env: &Env, this: Ref, buffer: Ref, count: i32, wait: bool) -> Result<i32, Thrown> {
    let room = if buffer.is_null() { 0 } else { env.field::<i32>(buffer, "capacity")? };
    let count = count.min(room);
    let Some(at) = super::direct_place(env, buffer, 0, count)? else { return Ok(BAD_VALUE) };
    let bytes = read(env, this, count as usize, wait)?;
    if bareapk_os::user::write_bytes(at, &bytes).is_err() {
        return Ok(BAD_VALUE);
    }
    Ok(bytes.len() as i32)
}

fn stamp(env: &Env, this: Ref, out: Ref, _base: i32) -> Result<i32, Thrown> {
    let r = recorder(env, this)?;
    let Some(made) = r.microphone.made() else { return Ok(super::INVALID_OPERATION) };
    env.set_field(out, "framePosition", made as i64)?;
    env.set_field(out, "nanoTime", env.vm().os().monotonic_nanos())?;
    Ok(SUCCESS)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method(
            "native_setup",
            "(Ljava/lang/Object;Ljava/lang/Object;[IIIII[ILandroid/os/Parcel;JII)I",
            set_up,
        )
        .method("native_finalize", "()V", release)
        .method("native_release", "()V", release)
        .method("native_start", "(II)I", |env: &Env, this: Ref, _: i32, _: i32| {
            let r = recorder(env, this)?;
            r.microphone.start();
            let mut s = r.state.lock();
            s.next_period = s.total + u64::from(s.period);
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_stop", "()V", |env: &Env, this: Ref| {
            recorder(env, this)?.microphone.stop();
            Ok::<_, Thrown>(())
        })
        .method("native_read_in_byte_array", "([BIIZ)I", read_array::<i8>)
        .method("native_read_in_short_array", "([SIIZ)I", read_array::<i16>)
        .method("native_read_in_float_array", "([FIIZ)I", read_array::<f32>)
        .method("native_read_in_direct_buffer", "(Ljava/lang/Object;IZ)I", read_buffer)
        .method("native_get_buffer_size_in_frames", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(recorder(env, this)?.microphone.frames as i32)
        })
        .method("native_get_marker_pos", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(recorder(env, this)?.state.lock().marker as i32)
        })
        .method("native_set_marker_pos", "(I)I", |env: &Env, this: Ref, frame: i32| {
            recorder(env, this)?.state.lock().marker = frame as u32;
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_get_pos_update_period", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(recorder(env, this)?.state.lock().period as i32)
        })
        .method("native_set_pos_update_period", "(I)I", |env: &Env, this: Ref, frames: i32| {
            let r = recorder(env, this)?;
            let mut s = r.state.lock();
            (s.period, s.next_period) = (frames as u32, s.total + u64::from(frames as u32));
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_get_min_buff_size", "(III)I", super::smallest_buffer)
        .method("native_get_timestamp", "(Landroid/media/AudioTimestamp;I)I", stamp)
        .method("native_getRoutedDeviceId", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(recorder(env, this)?.wish.input(env.vm()))
        })
        .method("native_setInputDevice", "(I)Z", |env: &Env, this: Ref, id: i32| {
            Ok::<_, Thrown>(recorder(env, this)?.wish.set(env.vm(), id, true))
        })
        .method("native_enableDeviceCallback", "()V", |env: &Env, this: Ref| {
            outlets::watch_way(env.vm(), &recorder(env, this)?.listener, OTHER_WAY);
            Ok::<_, Thrown>(())
        })
        .method("native_disableDeviceCallback", "()V", |env: &Env, this: Ref| {
            outlets::forget_way(env.vm(), &recorder(env, this)?.listener);
            Ok::<_, Thrown>(())
        })
        .method("native_getPortId", "()I", |env: &Env, this: Ref| {
            env.field::<i64>(this, RECORDER).map(|r| r as i32)
        })
        .method("native_shareAudioHistory", "(Ljava/lang/String;J)I", |_: &Env, _: Ref, _: Ref, _: i64| {
            super::INVALID_OPERATION
        });
    // The microphone has no direction, and nobody measures the app.
    nothing(
        reg,
        CLASS,
        &[
            ("native_getMetrics", "()Landroid/os/PersistableBundle;"),
            ("native_setLogSessionId", "(Ljava/lang/String;)V"),
            ("native_get_active_microphones", "(Ljava/util/ArrayList;)I"),
            ("native_set_preferred_microphone_direction", "(I)I"),
            ("native_set_preferred_microphone_field_dimension", "(F)I"),
        ],
    );
}
