//! Core Audio and WASAPI.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};

use super::{Device, Fill, Hear, NoDevice};
use crate::mixer::{Frame, Resampler};

struct Open {
    _stream: cpal::Stream,
    lost: Arc<AtomicBool>,
}

impl Device for Open {
    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

fn bad(e: impl std::fmt::Display) -> NoDevice {
    NoDevice(e.to_string())
}

pub fn open(rate: u32, fill: Fill) -> Result<Box<dyn Device>, NoDevice> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or_else(|| bad("the system names none"))?;
    let config = device.default_output_config().map_err(bad)?;
    let format = config.sample_format();
    let config: StreamConfig = config.into();
    match format {
        SampleFormat::F32 => start::<f32>(&device, config, rate, fill),
        SampleFormat::I16 => start::<i16>(&device, config, rate, fill),
        SampleFormat::I32 => start::<i32>(&device, config, rate, fill),
        SampleFormat::U8 => start::<u8>(&device, config, rate, fill),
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
    mut fill: Fill,
) -> Result<Box<dyn Device>, NoDevice> {
    let channels = usize::from(config.channels).max(1);
    let step = f64::from(rate) / f64::from(config.sample_rate);
    let lost = Arc::new(AtomicBool::new(false));
    let failed = lost.clone();
    let mut resampler = Resampler::default();
    let (mut old, mut at) = ([[0.0f32; 2]; BLOCK], BLOCK);
    let mut new: Vec<Frame> = Vec::new();
    let play = move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
        new.resize(out.len() / channels, [0.0; 2]);
        if step == 1.0 {
            fill(&mut new);
        } else {
            resampler.run(step, &mut new, || {
                if at == BLOCK {
                    fill(&mut old);
                    at = 0;
                }
                at += 1;
                Some(old[at - 1])
            });
        }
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
    let error = move |_| failed.store(true, Ordering::Relaxed);
    let stream = device.build_output_stream(config, play, error, None).map_err(bad)?;
    stream.play().map_err(bad)?;
    Ok(Box::new(Open { _stream: stream, lost }))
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
    let error = move |_| failed.store(true, Ordering::Relaxed);
    let stream = device.build_input_stream(config, take, error, None).map_err(bad)?;
    stream.play().map_err(bad)?;
    Ok(Box::new(Open { _stream: stream, lost }))
}
