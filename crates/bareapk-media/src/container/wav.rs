//! WAV files.

use super::reader::Reader;
use super::{BadMedia, Container, Packet, Result, Seek, Sound, Track, only_one};
use crate::codec::Codec;
use crate::pcm::Sample;

/// Frames of sound in a packet.
const LENGTH: u64 = 1024;

pub struct File {
    reader: Reader,
    track: [Track; 1],
    start: u64,
    frames: u64,
    size: u64,
    rate: u64,
    next: u64,
}

impl File {
    pub fn open(mut r: Reader) -> Result<File> {
        let mut at = 12;
        let mut format = None;
        let (start, length) = loop {
            let head = r.exactly(at, 8)?;
            let size = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
            if head.starts_with(b"fmt ") {
                format = Some(r.up_to(at + 8, size.min(64) as usize)?);
            }
            if head.starts_with(b"data") {
                // Programs that write to a pipe do not know the length, and a live stream has none.
                break match r.size() {
                    Some(s) => (at + 8, Some(size.min(s.saturating_sub(at + 8)))),
                    None => (at + 8, Some(size).filter(|s| (1..0xffff_0000).contains(s))),
                };
            }
            at += 8 + size + size % 2;
        };
        let f =
            format.filter(|f| f.len() >= 16).ok_or_else(|| BadMedia::new("a WAV file without a format"))?;
        let short = |at: usize| u16::from_le_bytes([f[at], f[at + 1]]);
        let (channels, bits) = (usize::from(short(2)), short(14));
        let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
        // The long form has the kind at another place.
        let kind = if short(0) == 0xfffe && f.len() >= 26 { short(24) } else { short(0) };
        let codec = match (kind, bits) {
            (1, 8) => Codec::Pcm(Sample::U8),
            (1, 16) => Codec::Pcm(Sample::I16),
            (1, 24) => Codec::Pcm(Sample::I24),
            (1, 32) => Codec::Pcm(Sample::I32),
            (3, 32) => Codec::Pcm(Sample::F32),
            (6, _) => Codec::ALaw,
            (7, _) => Codec::MuLaw,
            _ => return Err(BadMedia(format!("a WAV file of kind {kind} with {bits} bits"))),
        };
        if channels == 0 || channels > 32 || rate == 0 {
            return Err(BadMedia::new("a WAV file without channels"));
        }
        let size = (channels * usize::from(bits.div_ceil(8))) as u64;
        let frames = length.map(|l| l / size);
        let track = Track {
            codec: Some(codec),
            mime: codec.mime().into(),
            duration: frames.map(|n| (u128::from(n) * 1_000_000 / u128::from(rate)) as i64),
            bit_rate: Some((size * 8 * u64::from(rate)).min(u32::MAX.into()) as u32),
            longest: (LENGTH * size) as usize,
            sound: Some(Sound { rate, channels, bits: bits.into(), ..Sound::default() }),
            is_default: true,
            ..Track::default()
        };
        let frames = frames.unwrap_or(u64::MAX / 1024);
        Ok(File { reader: r, track: [track], start, frames, size, rate: rate.into(), next: 0 })
    }

    fn time(&self) -> i64 {
        (u128::from(self.next) * 1_000_000 / u128::from(self.rate)) as i64
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        "audio/x-wav"
    }

    fn tracks(&self) -> &[Track] {
        &self.track
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        only_one(track)?;
        let count = LENGTH.min(self.frames.saturating_sub(self.next));
        if count == 0 {
            return Ok(None);
        }
        let data = self.reader.up_to(self.start + self.next * self.size, (count * self.size) as usize)?;
        let time = self.time();
        self.next += count;
        Ok((!data.is_empty()).then_some(Packet { time, key: true, data }))
    }

    fn seek(&mut self, track: usize, time: i64, _: Seek) -> Result<Option<i64>> {
        only_one(track)?;
        self.next = ((time.max(0) as u128 * u128::from(self.rate) / 1_000_000) as u64).min(self.frames);
        Ok((self.next < self.frames).then(|| self.time()))
    }
}
