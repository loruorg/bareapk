//! `android.media.AudioRecord`. The microphone gives silence, at the speed of a real one: the program does not listen to the
//! room of the user.

use std::time::{Duration, Instant};

use bareapk_media::pcm::Sample;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::events::Listener;
use super::{BAD_VALUE, ERROR, SUCCESS, new_number, places_of, sample_of, system};
use crate::raw::nothing;

const CLASS: &str = "android/media/AudioRecord";
const RECORDER: &str = "mNativeAudioRecordHandle";
const NOT_MADE: i32 = -20;
const BAD_CHANNELS: i32 = -17;
const BAD_FORMAT: i32 = -18;
const EVENT_MARKER: i32 = 2;
const EVENT_NEW_POSITION: i32 = 3;

struct State {
    /// When the microphone was turned on, or `None`.
    since: Option<Instant>,
    /// Frames that the app has read since then, or that were lost because it did not.
    read: u64,
    /// Frames of all recordings, which positions count.
    total: u64,
    marker: u32,
    period: u32,
    next_period: u64,
}

struct Recorder {
    rate: u32,
    sample: Sample,
    frame: usize,
    /// Frames of the buffer.
    frames: usize,
    state: Mutex<State>,
    listener: Listener,
}

impl Recorder {
    /// Takes up to `count` frames that the microphone has made. `None` when it is off.
    fn take(&self, count: usize) -> Option<usize> {
        let mut s = self.state.lock();
        let made = (s.since?.elapsed().as_secs_f64() * f64::from(self.rate)) as u64;
        // What does not fit into the buffer is lost.
        s.read = s.read.max(made.saturating_sub(self.frames as u64));
        let taken = (made.saturating_sub(s.read) as usize).min(count);
        s.read += taken as u64;
        s.total += taken as u64;
        if s.marker != 0 && s.total >= u64::from(s.marker) {
            s.marker = 0;
            self.listener.tell(EVENT_MARKER, 0, 0);
        }
        if s.period != 0 && s.total >= s.next_period {
            s.next_period = s.total + u64::from(s.period);
            self.listener.tell(EVENT_NEW_POSITION, 0, 0);
        }
        Some(taken)
    }

    /// Reads whole frames and returns their number.
    fn read(&self, count: usize, wait: bool) -> usize {
        let mut done = 0;
        while let Some(taken) = self.take(count - done) {
            done += taken;
            if done == count || !wait {
                break;
            }
            let left = (count - done) as f64 / f64::from(self.rate);
            std::thread::sleep(Duration::from_secs_f64(left.clamp(0.001, 0.02)));
        }
        done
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
    _attributes: Ref,
    rates: Ref,
    mask: i32,
    index_mask: i32,
    encoding: i32,
    bytes: i32,
    session: Ref,
    _source: Ref,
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
    let rate = if rates.get(0) == 0 { 48_000 } else { rates.get(0) };
    let frame = places.count_ones() as usize * sample.size();
    let frames = bytes.max(0) as usize / frame;
    if frames == 0 || !(system::LOWEST_RATE..=system::HIGHEST_RATE).contains(&rate) {
        return Ok(NOT_MADE);
    }
    rates.set(0, rate);
    let state = State { since: None, read: 0, total: 0, marker: 0, period: 0, next_period: 0 };
    let listener = Listener::new(env, CLASS, weak);
    let recorder = Recorder { rate: rate as u32, sample, frame, frames, state: Mutex::new(state), listener };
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
        r.state.lock().since = None;
        r.free();
    }
    Ok(())
}

/// Reads silence, and returns its bytes.
fn read(env: &Env, this: Ref, bytes: usize, wait: bool) -> Result<Vec<u8>, Thrown> {
    let r = recorder(env, this)?;
    let count = bytes / r.frame;
    let done = env.blocking(|| r.read(count, wait));
    // Samples of one byte have their middle at 128.
    let quiet = if r.sample == Sample::U8 { 128 } else { 0 };
    Ok(vec![quiet; done * r.frame])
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
    if bareapk_native::user::write_bytes(at, &bytes).is_err() {
        return Ok(BAD_VALUE);
    }
    Ok(bytes.len() as i32)
}

fn stamp(env: &Env, this: Ref, out: Ref, _base: i32) -> Result<i32, Thrown> {
    let r = recorder(env, this)?;
    let since = r.state.lock().since;
    let Some(since) = since else { return Ok(super::INVALID_OPERATION) };
    env.set_field(out, "framePosition", (since.elapsed().as_secs_f64() * f64::from(r.rate)) as i64)?;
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
            let mut s = r.state.lock();
            (s.since, s.read) = (Some(Instant::now()), 0);
            s.next_period = s.total + u64::from(s.period);
            Ok::<_, Thrown>(SUCCESS)
        })
        .method("native_stop", "()V", |env: &Env, this: Ref| {
            recorder(env, this)?.state.lock().since = None;
            Ok::<_, Thrown>(())
        })
        .method("native_read_in_byte_array", "([BIIZ)I", read_array::<i8>)
        .method("native_read_in_short_array", "([SIIZ)I", read_array::<i16>)
        .method("native_read_in_float_array", "([FIIZ)I", read_array::<f32>)
        .method("native_read_in_direct_buffer", "(Ljava/lang/Object;IZ)I", read_buffer)
        .method("native_get_buffer_size_in_frames", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(recorder(env, this)?.frames as i32)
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
        .method("native_getRoutedDeviceId", "()I", |_: &Env, _: Ref| system::MICROPHONE)
        .method("native_setInputDevice", "(I)Z", |_: &Env, _: Ref, id: i32| {
            id == 0 || id == system::MICROPHONE
        })
        .method("native_getPortId", "()I", |env: &Env, this: Ref| {
            env.field::<i64>(this, RECORDER).map(|r| r as i32)
        })
        .method("native_shareAudioHistory", "(Ljava/lang/String;J)I", |_: &Env, _: Ref, _: Ref, _: i64| {
            super::INVALID_OPERATION
        });
    // The microphone never changes, has no direction, and nobody measures the app.
    nothing(
        reg,
        CLASS,
        &[
            ("native_enableDeviceCallback", "()V"),
            ("native_disableDeviceCallback", "()V"),
            ("native_getMetrics", "()Landroid/os/PersistableBundle;"),
            ("native_setLogSessionId", "(Ljava/lang/String;)V"),
            ("native_get_active_microphones", "(Ljava/util/ArrayList;)I"),
            ("native_set_preferred_microphone_direction", "(I)I"),
            ("native_set_preferred_microphone_field_dimension", "(F)I"),
        ],
    );
}
