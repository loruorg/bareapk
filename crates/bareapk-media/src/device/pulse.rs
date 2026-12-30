//! PulseAudio, and PipeWire, which speaks the same language. The program talks to the server over its socket, so no library
//! of the system is necessary.

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};

use pulseaudio::protocol::{
    ChannelMap, ChannelVolume, DEFAULT_SINK, PlaybackStreamParams, SampleFormat, SampleSpec,
    stream::{BufferAttr, StreamFlags},
};
use pulseaudio::{AsPlaybackSource, Client, PlaybackStream};

use super::{Device, Fill, NoDevice};
use crate::mixer::Frame;

/// Sound that waits at the server.
const LATENCY_MS: u32 = 40;
/// A server that does not answer is no server.
const PATIENCE: Duration = Duration::from_secs(2);

struct Speaker {
    _client: Client,
    stream: PlaybackStream,
}

impl Device for Speaker {
    fn is_lost(&self) -> bool {
        // The server answers as long as the stream exists.
        wait(self.stream.timing_info()).is_none_or(|r| r.is_err())
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs a future on this thread. `None` when it takes too long.
fn wait<T>(future: impl Future<Output = T>) -> Option<T> {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let (mut future, end) = (pin!(future), Instant::now() + PATIENCE);
    loop {
        if let Poll::Ready(v) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return Some(v);
        }
        let left = end.checked_duration_since(Instant::now())?;
        std::thread::park_timeout(left);
    }
}

pub fn open(rate: u32, mut fill: Fill) -> Result<Box<dyn Device>, NoDevice> {
    let bad = |e: pulseaudio::ClientError| NoDevice(e.to_string());
    let client = Client::from_env(c"BareAPK").map_err(bad)?;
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
    let source = move |out: &mut [u8]| {
        frames.resize(out.len() / frame as usize, [0.0; 2]);
        fill(&mut frames);
        for (to, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(frames.iter().flatten()) {
            *to = v.to_le_bytes();
        }
        frames.len() * frame as usize
    };
    let made = wait(client.create_playback_stream(params, source.as_playback_source()));
    let stream = made.ok_or_else(|| NoDevice("the sound server does not answer".into()))?.map_err(bad)?;
    Ok(Box::new(Speaker { _client: client, stream }))
}
