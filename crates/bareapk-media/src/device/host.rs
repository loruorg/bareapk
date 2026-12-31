//! Core Audio and WASAPI.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample, StreamConfig};

use super::queue::Queue;
use super::{Care, Device, Fill, Hear, NoDevice};
use crate::mixer::{Frame, Resampler};

struct Open {
    _stream: cpal::Stream,
    lost: Arc<AtomicBool>,
}

/// The thread that fills the queue of a loudspeaker. The system calls for the sound on a thread that must never wait, and the
/// mixer waits for others.
struct Feeder {
    thread: JoinHandle<()>,
    over: Arc<AtomicBool>,
}

struct Speaker {
    open: Open,
    _feeder: Feeder,
}

impl Device for Speaker {
    fn is_lost(&self) -> bool {
        self.open.is_lost()
    }
}

impl Feeder {
    fn new(queue: Arc<Queue>, mut fill: Fill, prepare: fn()) -> std::io::Result<Feeder> {
        let mut block = [[0.0; 2]; BLOCK];
        let mut feed = move || {
            let missing = queue.missing().min(BLOCK);
            fill(&mut block[..missing]);
            queue.put(&block[..missing]);
            missing > 0
        };
        // The first call of the system finds sound.
        while feed() {}
        let over = Arc::new(AtomicBool::new(false));
        let end = over.clone();
        let thread = std::thread::Builder::new().name("speaker".into()).spawn(move || {
            prepare();
            while !end.load(Ordering::Relaxed) {
                if !feed() {
                    // A computer that sleeps does not call.
                    std::thread::park_timeout(Duration::from_millis(500));
                }
            }
        })?;
        Ok(Feeder { thread, over })
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        self.thread.thread().unpark();
    }
}

impl Device for Open {
    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

/// What the system says about a stream that goes on is no reason to open it again.
fn ends_stream(error: &cpal::Error) -> bool {
    !matches!(error.kind(), ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun)
}

fn bad(e: impl std::fmt::Display) -> NoDevice {
    NoDevice(e.to_string())
}

pub fn open(rate: u32, fill: Fill, care: Care) -> Result<Box<dyn Device>, NoDevice> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or_else(|| bad("the system names none"))?;
    let config = device.default_output_config().map_err(bad)?;
    let format = config.sample_format();
    let config: StreamConfig = config.into();
    match format {
        SampleFormat::F32 => start::<f32>(&device, config, rate, fill, care),
        SampleFormat::I16 => start::<i16>(&device, config, rate, fill, care),
        SampleFormat::I32 => start::<i32>(&device, config, rate, fill, care),
        SampleFormat::U8 => start::<u8>(&device, config, rate, fill, care),
        other => Err(bad(format!("it wants samples of the kind {other}"))),
    }
}

pub fn listen(rate: u32, hear: Hear) -> Result<Box<dyn Device>, NoDevice> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or_else(|| bad("the system names no microphone"))?;
    let config = device.default_input_config().map_err(bad)?;
    let format = config.sample_format();
    let config: StreamConfig = config.into();
    match format {
        SampleFormat::F32 => record::<f32>(&device, config, rate, hear),
        SampleFormat::I16 => record::<i16>(&device, config, rate, hear),
        SampleFormat::I32 => record::<i32>(&device, config, rate, hear),
        SampleFormat::U8 => record::<u8>(&device, config, rate, hear),
        other => Err(bad(format!("it has samples of the kind {other}"))),
    }
}

/// Frames that are asked for at once.
const BLOCK: usize = 256;

fn start<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    rate: u32,
    fill: Fill,
    care: Care,
) -> Result<Box<dyn Device>, NoDevice> {
    let channels = usize::from(config.channels).max(1);
    let step = f64::from(rate) / f64::from(config.sample_rate);
    let lost = Arc::new(AtomicBool::new(false));
    let failed = lost.clone();
    let queue = Arc::new(Queue::new(rate, care.gaps));
    let feeder = Feeder::new(queue.clone(), fill, care.prepare).map_err(bad)?;
    let thread = feeder.thread.thread().clone();
    let mut resampler = Resampler::default();
    let (mut old, mut at) = ([[0.0f32; 2]; BLOCK], BLOCK);
    let mut new: Vec<Frame> = Vec::new();
    // macOS calls on a thread that goes before all others. On Windows it is a thread like each other one.
    let mut is_ready = cfg!(target_os = "macos");
    let play = move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
        if !is_ready {
            (care.prepare)();
            is_ready = true;
        }
        new.resize(out.len() / channels, [0.0; 2]);
        if step == 1.0 {
            queue.take(&mut new);
        } else {
            resampler.run(step, &mut new, || {
                if at == BLOCK {
                    queue.take(&mut old);
                    at = 0;
                }
                at += 1;
                Some(old[at - 1])
            });
        }
        thread.unpark();
        for (to, from) in out.chunks_mut(channels).zip(&new) {
            to.fill(T::EQUILIBRIUM);
            if let [one] = to {
                *one = T::from_sample((from[0] + from[1]) / 2.0);
            } else {
                to[0] = T::from_sample(from[0]);
                to[1] = T::from_sample(from[1]);
            }
        }
    };
    let error = move |e| {
        if ends_stream(&e) {
            failed.store(true, Ordering::Relaxed);
        }
    };
    let stream = device.build_output_stream(config, play, error, None).map_err(bad)?;
    stream.play().map_err(bad)?;
    Ok(Box::new(Speaker { open: Open { _stream: stream, lost }, _feeder: feeder }))
}

fn record<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    rate: u32,
    mut hear: Hear,
) -> Result<Box<dyn Device>, NoDevice>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let step = f64::from(config.sample_rate) / f64::from(rate);
    let lost = Arc::new(AtomicBool::new(false));
    let failed = lost.clone();
    let mut resampler = Resampler::default();
    let take = move |heard: &[T], _: &cpal::InputCallbackInfo| {
        let mut old = heard.chunks_exact(channels).map(|c| {
            let last = c.len().min(2) - 1;
            [f32::from_sample(c[0]), f32::from_sample(c[last])]
        });
        let mut new = [[0.0f32; 2]; BLOCK];
        loop {
            let made = resampler.run(step, &mut new, || old.next());
            hear(&new[..made]);
            if made < BLOCK {
                break;
            }
        }
    };
    let error = move |e| {
        if ends_stream(&e) {
            failed.store(true, Ordering::Relaxed);
        }
    };
    let stream = device.build_input_stream(config, take, error, None).map_err(bad)?;
    stream.play().map_err(bad)?;
    Ok(Box::new(Open { _stream: stream, lost }))
}
