//! Encoders for sound.

use std::collections::VecDeque;

use opus_pure::{Application, OpusEncoder};
use rusty_aac::{AacEncoder, AacEncoderConfig};

use super::{BadMedia, Codec, Result, guard};
use crate::container::{aac, ogg};

/// Compressed sound of a fixed length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coded {
    pub data: Vec<u8>,
    /// Frames of sound in it.
    pub frames: usize,
}

/// Turns sound into packets. The rate and the number of channels never change.
pub trait SoundEncoder: Send {
    /// What a decoder must see before the packets, as Android has it in `csd-0` and so on.
    fn config(&self) -> Vec<Vec<u8>>;
    /// Takes any number of samples, with those of all channels by turns.
    fn encode(&mut self, samples: &[f32], out: &mut VecDeque<Coded>) -> Result<()>;
    /// The sound has ended. What is left becomes the last packets.
    fn finish(&mut self, out: &mut VecDeque<Coded>) -> Result<()>;
}

/// Makes an encoder. `bits` is the size of a second of sound.
pub fn sound_encoder(codec: Codec, rate: u32, channels: usize, bits: u32) -> Result<Box<dyn SoundEncoder>> {
    Ok(match codec {
        Codec::Aac => Box::new(Aac::new(rate, channels, bits)?),
        Codec::Opus => Box::new(Opus::new(rate, channels, bits)?),
        Codec::AmrNb => Box::new(AmrNb::new(rate, channels, bits)?),
        other => return Err(BadMedia(format!("there is no encoder for {}", other.mime()))),
    })
}

struct Aac {
    encoder: AacEncoder,
    rate: u32,
    channels: usize,
}

impl Aac {
    fn new(rate: u32, channels: usize, bits: u32) -> Result<Aac> {
        if !(1..=2).contains(&channels) || !aac::RATES.contains(&rate) {
            return Err(BadMedia(format!("AAC with {rate} Hz and {channels} channels")));
        }
        let config =
            AacEncoderConfig { bitrate_bps: bits.clamp(8000, 512_000), ..AacEncoderConfig::default() };
        let mut encoder = AacEncoder::new(config);
        encoder.set_streaming(true);
        Ok(Aac { encoder, rate, channels })
    }

    fn take(&mut self, out: &mut VecDeque<Coded>) {
        while let Ok(p) = self.encoder.next_packet() {
            out.push_back(Coded { data: p.data, frames: p.duration as usize });
        }
    }
}

impl SoundEncoder for Aac {
    fn config(&self) -> Vec<Vec<u8>> {
        let rate = aac::RATES.iter().position(|r| *r == self.rate).unwrap_or(4) as u16;
        // The kind (2 for LC), the rate and the channels.
        vec![(2 << 11 | rate << 7 | (self.channels as u16) << 3).to_be_bytes().to_vec()]
    }

    fn encode(&mut self, samples: &[f32], out: &mut VecDeque<Coded>) -> Result<()> {
        guard("AAC", || {
            self.encoder.push_pcm(samples, self.channels as u16, self.rate).map_err(BadMedia::new)?;
            self.take(out);
            Ok(())
        })
    }

    fn finish(&mut self, out: &mut VecDeque<Coded>) -> Result<()> {
        guard("AAC", || {
            self.encoder.finish();
            self.take(out);
            Ok(())
        })
    }
}

/// Collects samples until they fill a packet.
struct Whole {
    kept: Vec<f32>,
    /// Samples of a packet, of all channels.
    size: usize,
}

impl Whole {
    fn split(&mut self, samples: &[f32], mut each: impl FnMut(&[f32]) -> Result<()>) -> Result<()> {
        self.kept.extend(samples);
        let whole = self.kept.len() / self.size * self.size;
        let rest = self.kept.split_off(whole);
        let full = std::mem::replace(&mut self.kept, rest);
        full.chunks(self.size).try_for_each(&mut each)
    }

    /// The rest, with silence behind it.
    fn last(&mut self) -> Option<Vec<f32>> {
        let mut rest = std::mem::take(&mut self.kept);
        (!rest.is_empty()).then(|| {
            rest.resize(self.size, 0.0);
            rest
        })
    }
}

/// Frames that a decoder of Opus throws away at the start, at 48 kHz.
const OPUS_SKIP: u16 = 312;

struct Opus {
    encoder: OpusEncoder,
    whole: Whole,
    rate: u32,
    channels: usize,
}

impl Opus {
    fn new(rate: u32, channels: usize, bits: u32) -> Result<Opus> {
        if !(1..=2).contains(&channels) {
            return Err(BadMedia(format!("Opus with {channels} channels")));
        }
        let mut encoder = guard("Opus", || {
            OpusEncoder::new(rate as i32, channels, Application::Audio).map_err(BadMedia::new)
        })?;
        encoder.bitrate_bps = bits.clamp(6000, 510_000) as i32;
        // Packets of 20 ms.
        let whole = Whole { kept: Vec::new(), size: rate as usize / 50 * channels };
        Ok(Opus { encoder, whole, rate, channels })
    }
}

fn opus_packet(encoder: &mut OpusEncoder, samples: &[f32], channels: usize) -> Result<Coded> {
    let frames = samples.len() / channels;
    let mut data = vec![0; 1500];
    let size = guard("Opus", || encoder.encode(samples, frames, &mut data).map_err(BadMedia::new))?;
    data.truncate(size);
    Ok(Coded { data, frames })
}

impl SoundEncoder for Opus {
    fn config(&self) -> Vec<Vec<u8>> {
        let mut head = b"OpusHead\x01".to_vec();
        head.push(self.channels as u8);
        head.extend(OPUS_SKIP.to_le_bytes());
        head.extend(self.rate.to_le_bytes());
        head.extend([0, 0, 0]);
        vec![ogg::opus_block(head)]
    }

    fn encode(&mut self, samples: &[f32], out: &mut VecDeque<Coded>) -> Result<()> {
        let (encoder, channels) = (&mut self.encoder, self.channels);
        self.whole.split(samples, |s| {
            out.push_back(opus_packet(encoder, s, channels)?);
            Ok(())
        })
    }

    fn finish(&mut self, out: &mut VecDeque<Coded>) -> Result<()> {
        if let Some(last) = self.whole.last() {
            out.push_back(opus_packet(&mut self.encoder, &last, self.channels)?);
        }
        Ok(())
    }
}

struct AmrNb {
    encoder: amr_nb::Encoder,
    mode: amr_nb::Mode,
    whole: Whole,
}

impl AmrNb {
    fn new(rate: u32, channels: usize, bits: u32) -> Result<AmrNb> {
        use amr_nb::Mode::*;
        if (rate, channels) != (8000, 1) {
            return Err(BadMedia(format!("AMR with {rate} Hz and {channels} channels")));
        }
        let modes = [
            (4750, MR475),
            (5150, MR515),
            (5900, MR59),
            (6700, MR67),
            (7400, MR74),
            (7950, MR795),
            (10_200, MR102),
            (12_200, MR122),
        ];
        let mode = modes.iter().rfind(|m| m.0 <= bits).map_or(MR475, |m| m.1);
        let whole = Whole { kept: Vec::new(), size: amr_nb::L_FRAME };
        Ok(AmrNb { encoder: amr_nb::Encoder::new(amr_nb::Dtx::Off), mode, whole })
    }
}

fn amr_packet(encoder: &mut amr_nb::Encoder, mode: amr_nb::Mode, samples: &[f32]) -> Result<Coded> {
    let mut pcm = [0i16; amr_nb::L_FRAME];
    for (to, v) in pcm.iter_mut().zip(samples) {
        *to = (v * 32768.0).clamp(-32768.0, 32767.0) as i16;
    }
    guard("AMR", || {
        let frame = encoder.encode(mode, &pcm);
        let file = amr_nb::rfc4867::write_storage(&[frame]).map_err(BadMedia::new)?;
        // Without the name of the file kind.
        let data = file[amr_nb::rfc4867::STORAGE_MAGIC.len()..].to_vec();
        Ok(Coded { data, frames: amr_nb::L_FRAME })
    })
}

impl SoundEncoder for AmrNb {
    fn config(&self) -> Vec<Vec<u8>> {
        Vec::new()
    }

    fn encode(&mut self, samples: &[f32], out: &mut VecDeque<Coded>) -> Result<()> {
        let (encoder, mode) = (&mut self.encoder, self.mode);
        self.whole.split(samples, |s| {
            out.push_back(amr_packet(encoder, mode, s)?);
            Ok(())
        })
    }

    fn finish(&mut self, out: &mut VecDeque<Coded>) -> Result<()> {
        if let Some(last) = self.whole.last() {
            out.push_back(amr_packet(&mut self.encoder, self.mode, &last)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Pcm, sound_decoder};

    /// A tone through an encoder and back, and how strong it is against everything else, in decibels.
    fn quality(codec: Codec, rate: u32, channels: usize, bits: u32) -> f64 {
        let tone =
            |n: usize| 0.5 * (std::f64::consts::TAU * 1000.0 * n as f64 / f64::from(rate)).sin() as f32;
        let samples: Vec<f32> = (0..rate as usize).flat_map(|n| vec![tone(n); channels]).collect();
        let mut e = sound_encoder(codec, rate, channels, bits).unwrap();
        let mut coded = VecDeque::new();
        samples.chunks(777 * channels).for_each(|c| e.encode(c, &mut coded).unwrap());
        e.finish(&mut coded).unwrap();
        let frames: usize = coded.iter().map(|c| c.frames).sum();
        assert!(frames >= rate as usize && frames < rate as usize + 4096, "{frames}");
        let size: usize = coded.iter().map(|c| c.data.len()).sum();
        assert!(size * 8 < bits as usize * 5 / 4 + 4000, "{codec:?} has {size} bytes");
        let mut d = sound_decoder(codec, &e.config(), rate, channels).unwrap();
        let mut pcm = Pcm::default();
        coded.iter().for_each(|c| d.decode(&c.data, &mut pcm).unwrap());
        assert_eq!(pcm.channels, channels);
        // The part of the tone in the middle of the sound.
        let all: Vec<f64> = pcm.samples.iter().step_by(channels).map(|v| f64::from(*v)).collect();
        let part = &all[all.len() / 4..all.len() * 3 / 4];
        let step = std::f64::consts::TAU * 1000.0 / f64::from(pcm.rate);
        let (mut s, mut c, mut power) = (0.0, 0.0, 0.0);
        for (n, v) in part.iter().enumerate() {
            s += v * (step * n as f64).sin();
            c += v * (step * n as f64).cos();
            power += v * v;
        }
        let tone = 2.0 * (s * s + c * c) / part.len() as f64;
        10.0 * (tone / (power - tone).max(1e-9)).log10()
    }

    #[test]
    fn tones_survive() {
        for (codec, rate, channels, bits, least) in [
            (Codec::Aac, 44_100, 2, 128_000, 30.0),
            (Codec::Aac, 16_000, 1, 32_000, 25.0),
            (Codec::Opus, 48_000, 2, 96_000, 20.0),
            (Codec::Opus, 16_000, 1, 24_000, 10.0),
            (Codec::AmrNb, 8000, 1, 12_200, 5.0),
        ] {
            let q = quality(codec, rate, channels, bits);
            assert!(q > least, "{codec:?} at {rate}: {q:.1} dB");
        }
    }
}
