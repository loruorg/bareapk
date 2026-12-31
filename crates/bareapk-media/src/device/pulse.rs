//! PulseAudio, and PipeWire, which speaks the same language. The program talks to the server over its socket, so no library
//! of the system is necessary.

use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};

use pulseaudio::protocol::{
    ChannelMap, ChannelVolume, DEFAULT_SINK, DEFAULT_SOURCE, PlaybackStreamParams, RecordStreamParams,
    SampleFormat, SampleSpec,
    stream::{BufferAttr, StreamFlags},
};
use pulseaudio::{
    AsPlaybackSource, Client, ClientError, PlaybackStream, RecordStream, cookie_path_from_env,
    socket_path_from_env,
};

use super::{Care, Device, Fill, Hear, NoDevice};
use crate::mixer::Frame;

/// Sound that waits at the server.
const LATENCY_MS: u32 = 40;
/// Parts in which the server sends a second of the microphone.
const PARTS: u32 = 50;
/// A server that does not answer is no server.
const PATIENCE: Duration = Duration::from_secs(2);
/// The mixer does not wait longer for a server that has a stream already.
const SHORT_PATIENCE: Duration = Duration::from_millis(50);

struct Speaker {
    _client: Client,
    stream: PlaybackStream,
    gaps: Arc<AtomicU32>,
    /// Bytes that have played without a gap, as the server said last.
    playing: AtomicU64,
}

impl Device for Speaker {
    fn is_lost(&self) -> bool {
        let now = match wait_for(self.stream.timing_info(), SHORT_PATIENCE) {
            // The server answers as long as the stream exists.
            Some(Ok(now)) => now,
            Some(Err(_)) => return true,
            // It is busy, or it stands still. Whoever waits for the sound sees that.
            None => return false,
        };
        // It begins to count again after each gap.
        if now.playing_for < self.playing.swap(now.playing_for, Ordering::Relaxed) {
            self.gaps.fetch_add(1, Ordering::Relaxed);
        }
        false
    }
}

struct Microphone {
    _client: Client,
    stream: RecordStream,
}

impl Device for Microphone {
    fn is_lost(&self) -> bool {
        wait(self.stream.timing_info()).is_none_or(|r| r.is_err())
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn wait<T>(future: impl Future<Output = T>) -> Option<T> {
    wait_for(future, PATIENCE)
}

/// Runs a future on this thread. `None` when it takes too long.
fn wait_for<T>(future: impl Future<Output = T>, patience: Duration) -> Option<T> {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let (mut future, end) = (pin!(future), Instant::now() + patience);
    loop {
        if let Poll::Ready(v) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return Some(v);
        }
        let left = end.checked_duration_since(Instant::now())?;
        std::thread::park_timeout(left);
    }
}

fn bad(e: ClientError) -> NoDevice {
    NoDevice(e.to_string())
}

fn no_answer() -> NoDevice {
    NoDevice("the sound server does not answer".into())
}

/// The server may be there and say nothing.
fn connect() -> Result<Client, NoDevice> {
    let path = socket_path_from_env().ok_or_else(|| NoDevice("no sound server runs".into()))?;
    let socket = UnixStream::connect(path).map_err(|e| bad(e.into()))?;
    socket.set_read_timeout(Some(PATIENCE)).map_err(|e| bad(e.into()))?;
    socket.set_write_timeout(Some(PATIENCE)).map_err(|e| bad(e.into()))?;
    let cookie = cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
    Client::new_unix(c"BareAPK", socket, cookie).map_err(bad)
}

pub fn open(rate: u32, mut fill: Fill, care: Care) -> Result<Box<dyn Device>, NoDevice> {
    let client = connect()?;
    let frame = size_of::<Frame>() as u32;
    let params = PlaybackStreamParams {
        sample_spec: SampleSpec { format: SampleFormat::Float32Le, channels: 2, sample_rate: rate },
        channel_map: ChannelMap::stereo(),
        cvolume: Some(ChannelVolume::norm(2)),
        sink_name: Some(DEFAULT_SINK.to_owned()),
        buffer_attr: BufferAttr { target_length: rate * LATENCY_MS / 1000 * frame, ..BufferAttr::default() },
        flags: StreamFlags { adjust_latency: true, ..StreamFlags::default() },
        ..PlaybackStreamParams::default()
    };
    let mut frames: Vec<Frame> = Vec::new();
    let mut is_ready = false;
    let source = move |out: &mut [u8]| {
        if !is_ready {
            (care.prepare)();
            is_ready = true;
        }
        frames.resize(out.len() / frame as usize, [0.0; 2]);
        fill(&mut frames);
        for (to, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(frames.iter().flatten()) {
            *to = v.to_le_bytes();
        }
        frames.len() * frame as usize
    };
    let made = wait(client.create_playback_stream(params, source.as_playback_source()));
    let stream = made.ok_or_else(no_answer)?.map_err(bad)?;
    Ok(Box::new(Speaker { _client: client, stream, gaps: care.gaps, playing: AtomicU64::new(0) }))
}

pub fn listen(rate: u32, mut hear: Hear) -> Result<Box<dyn Device>, NoDevice> {
    let client = connect()?;
    let frame = size_of::<Frame>() as u32;
    let params = RecordStreamParams {
        sample_spec: SampleSpec { format: SampleFormat::Float32Le, channels: 2, sample_rate: rate },
        channel_map: ChannelMap::stereo(),
        cvolume: Some(ChannelVolume::norm(2)),
        source_name: Some(DEFAULT_SOURCE.to_owned()),
        buffer_attr: BufferAttr { fragment_size: rate / PARTS * frame, ..BufferAttr::default() },
        flags: StreamFlags { adjust_latency: true, ..StreamFlags::default() },
        ..RecordStreamParams::default()
    };
    // The parts of the server can end in the middle of a frame.
    let (mut rest, mut frames): (Vec<u8>, Vec<Frame>) = Default::default();
    let sink = move |heard: &[u8]| {
        rest.extend_from_slice(heard);
        let (whole, _) = rest.as_chunks::<8>();
        let sample = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        frames.clear();
        frames.extend(whole.iter().map(|b| [sample(&b[..4]), sample(&b[4..])]));
        hear(&frames);
        rest.drain(..frames.len() * frame as usize);
    };
    let stream = wait(client.create_record_stream(params, sink)).ok_or_else(no_answer)?.map_err(bad)?;
    Ok(Box::new(Microphone { _client: client, stream }))
}
