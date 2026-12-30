//! Files with nothing but AAC, where each frame has a header.

use super::reader::Reader;
use super::{BadMedia, Container, Frames, Packet, Result, Seek, Sound, Tags, Track, id3, only_one};
use crate::codec::Codec;

pub const RATES: [u32; 13] =
    [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8000, 7350];
pub const HEAD: usize = 7;

/// Kind, rate and channels, as the first two bytes of the header for a decoder.
fn config(h: &[u8]) -> Option<([u8; 2], u32, usize)> {
    let at = usize::from(h.get(2)? >> 2 & 15);
    let channels = usize::from((h[2] & 1) << 2 | h.get(3)? >> 6);
    let kind = (h[2] >> 6) + 1;
    let bytes = [kind << 3 | (at as u8) >> 1, (at as u8 & 1) << 7 | (channels as u8) << 3];
    Some((bytes, *RATES.get(at)?, if channels == 7 { 8 } else { channels.max(1) }))
}

fn frame(h: &[u8]) -> Option<usize> {
    if h.len() < HEAD || h[0] != 0xff || h[1] & 0xf6 != 0xf0 || config(h).is_none() {
        return None;
    }
    let size = usize::from(h[3] & 3) << 11 | usize::from(h[4]) << 3 | usize::from(h[5]) >> 5;
    (size > HEAD).then_some(size)
}

fn head(h: &[u8]) -> usize {
    if h[1] & 1 == 0 { HEAD + 2 } else { HEAD }
}

/// A frame at the start of some bytes: its size, the size of its header, and how long it lasts in microseconds.
pub fn measure(h: &[u8]) -> Option<(usize, usize, i64)> {
    let size = frame(h)?;
    Some((size, head(h), 1_024_000_000 / i64::from(config(h)?.1)))
}

/// What a decoder must see first, the rate and the channels of such a frame.
pub fn facts(h: &[u8]) -> Option<(Vec<Vec<u8>>, u32, usize)> {
    frame(h)?;
    config(h).map(|(bytes, rate, channels)| (vec![bytes.to_vec()], rate, channels))
}

/// Several frames follow each other.
pub fn is_here(head: &[u8]) -> bool {
    let mut at = 0;
    for _ in 0..3 {
        let Some(size) = head.get(at..).and_then(frame) else { return false };
        at += size;
        if at + HEAD > head.len() {
            return true;
        }
    }
    true
}

pub struct File {
    reader: Reader,
    frames: Frames,
    track: [Track; 1],
    tags: Tags,
}

impl File {
    pub fn open(mut r: Reader, start: u64) -> Result<File> {
        let head = r.up_to(start, HEAD)?;
        let (config, rate, channels) = config(&head).ok_or_else(|| BadMedia::new("no AAC frame"))?;
        let tags = if start > 0 { id3::read(&r.up_to(0, start as usize)?) } else { Tags::default() };
        let mut frames =
            Frames { places: vec![start], next: 0, length: 1024, rate, measure: frame, head: HEAD };
        // The mean of some frames tells how long the file is. A live stream has no end, and its frames are not there yet.
        if r.size().is_some() {
            frames.seek(&mut r, 5_000_000, Seek::Before)?;
        }
        let (seen, last) = (frames.places.len() as u64 - 1, *frames.places.last().unwrap_or(&start));
        frames.next = 0;
        let bytes = r.size().map_or(0, |s| s.saturating_sub(start));
        let duration = (seen > 0).then(|| {
            let count = u128::from(bytes) * u128::from(seen) / u128::from((last - start).max(1));
            frames.time(count as usize)
        });
        let track = Track {
            codec: Some(Codec::Aac),
            mime: Codec::Aac.mime().into(),
            config: vec![config.to_vec()],
            duration,
            bit_rate: duration.filter(|d| *d > 0).map(|d| (bytes as i64 * 8_000_000 / d) as u32),
            longest: 8192,
            sound: Some(Sound { rate, channels, ..Sound::default() }),
            is_default: true,
            ..Track::default()
        };
        Ok(File { reader: r, frames, track: [track], tags })
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        "audio/aac-adts"
    }

    fn tracks(&self) -> &[Track] {
        &self.track
    }

    fn tags(&self) -> Tags {
        self.tags.clone()
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        only_one(track)?;
        let packet = self.frames.read(&mut self.reader)?;
        // The decoder has the facts of the header already.
        Ok(packet.map(|mut p| {
            p.data.drain(..head(&p.data).min(p.data.len()));
            p
        }))
    }

    fn seek(&mut self, track: usize, time: i64, how: Seek) -> Result<Option<i64>> {
        only_one(track)?;
        self.frames.seek(&mut self.reader, time, how)
    }
}
