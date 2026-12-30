//! FLAC files.

use super::reader::{Bytes, Reader};
use super::{BadMedia, Container, Packet, Result, Seek, Sound, Tags, Track, ogg, only_one};
use crate::codec::Codec;

/// Bytes that are looked at for the next frame.
const STEP: usize = 16 << 10;

pub struct File {
    reader: Reader,
    track: [Track; 1],
    tags: Tags,
    rate: u32,
    channels: u8,
    /// Frames of sound in each packet but the last. Zero when they have different lengths.
    fixed: u32,
    /// Start of the packets that were seen, with the number of their first frame of sound.
    places: Vec<(u64, u64)>,
    next: usize,
    points: Vec<(u64, u64)>,
}

/// The facts block, as the decoder wants it in front of the packets.
pub fn header(info: &[u8]) -> Vec<u8> {
    [b"fLaC\x80\0\0\x22", info].concat()
}

/// Rate, channels, bits and number of frames in the facts block.
pub fn facts(info: &[u8]) -> Option<(u32, usize, u32, u64)> {
    let n = u64::from_be_bytes(*info.get(10..18)?.first_chunk()?);
    let rate = (n >> 44) as u32;
    (rate > 0).then_some((rate, (n >> 41 & 7) as usize + 1, (n >> 36 & 31) as u32 + 1, n & ((1 << 36) - 1)))
}

fn check(data: &[u8]) -> u8 {
    data.iter().fold(0, |sum, b| (0..8).fold(sum ^ b, |s, _| if s & 0x80 != 0 { s << 1 ^ 7 } else { s << 1 }))
}

/// Reads the header of a packet: the number of its first frame or of the packet itself, and its length in frames.
fn packet_header(b: &[u8], channels: u8) -> Option<(u64, u32, bool)> {
    if b.len() < 6 || b[0] != 0xff || b[1] & 0xfe != 0xf8 || b[2] & 15 == 15 || b[3] & 1 != 0 {
        return None;
    }
    let count = b[3] >> 4;
    if count > 10 || (count < 8 && count + 1 != channels) || (count >= 8 && channels != 2) {
        return None;
    }
    // A number in the way of UTF-8, with up to 7 bytes.
    let extra = match b[4].leading_ones() {
        0 => 0,
        n @ 2..=7 => n as usize - 1,
        _ => return None,
    };
    let mut number = u64::from(b[4]) & (0x7f >> extra);
    for c in b.get(5..5 + extra)? {
        number = number << 6 | u64::from(c & 0x3f);
    }
    let mut at = 5 + extra;
    let length = match b[2] >> 4 {
        0 => return None,
        1 => 192,
        n @ 2..=5 => 576 << (n - 2),
        6 => {
            at += 1;
            u32::from(*b.get(at - 1)?) + 1
        }
        7 => {
            at += 2;
            u32::from(u16::from_be_bytes([*b.get(at - 2)?, *b.get(at - 1)?])) + 1
        }
        n => 256 << (n - 8),
    };
    at += match b[2] & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    (*b.get(at)? == check(&b[..at])).then_some((number, length, b[1] & 1 != 0))
}

impl File {
    pub fn open(mut r: Reader, start: u64) -> Result<File> {
        let mut at = start + 4;
        let (mut info, mut tags, mut points) = (Vec::new(), Tags::default(), Vec::new());
        loop {
            let head = r.exactly(at, 4)?;
            let size = Bytes(&head[1..]).number(3) as usize;
            let body = |r: &mut Reader| r.exactly(at + 4, size);
            match head[0] & 0x7f {
                0 => info = body(&mut r)?,
                3 => {
                    points = body(&mut r)?
                        .as_chunks::<18>()
                        .0
                        .iter()
                        .map(|c| (Bytes(c).u64(), Bytes(&c[8..]).u64()))
                        .collect();
                    points.retain(|p| p.0 != u64::MAX);
                }
                4 => ogg::read_texts(&body(&mut r)?, &mut tags),
                6 => tags.cover = picture(&body(&mut r)?),
                _ => {}
            }
            at += 4 + size as u64;
            if head[0] & 0x80 != 0 {
                break;
            }
        }
        let (rate, channels, bits, frames) =
            facts(&info).ok_or_else(|| BadMedia::new("a FLAC file without facts"))?;
        let mut b = Bytes(&info);
        let (shortest, longest) = (b.u16(), b.u16());
        for p in &mut points {
            p.1 += at;
        }
        let duration = (frames > 0).then(|| (u128::from(frames) * 1_000_000 / u128::from(rate)) as i64);
        let track = Track {
            codec: Some(Codec::Flac),
            mime: Codec::Flac.mime().into(),
            config: vec![header(&info)],
            duration,
            longest: usize::from(longest).max(4096) * channels * 4,
            sound: Some(Sound { rate, channels, bits, ..Sound::default() }),
            is_default: true,
            ..Track::default()
        };
        let fixed = if shortest == longest { longest.into() } else { 0 };
        let places = vec![(at, 0)];
        Ok(File {
            reader: r,
            track: [track],
            tags,
            rate,
            channels: channels as u8,
            fixed,
            places,
            next: 0,
            points,
        })
    }

    fn header_at(&mut self, at: u64) -> Result<Option<(u64, u32)>> {
        let head = self.reader.up_to(at, 16)?;
        Ok(packet_header(&head, self.channels).map(|(number, length, by_frame)| {
            (if by_frame { number } else { number * u64::from(self.fixed.max(length)) }, length)
        }))
    }

    /// The end of the packet at `at`, whose first frame is `first`: the next place with a header that goes on from it.
    fn end(&mut self, at: u64, next_frame: u64) -> Result<u64> {
        let mut from = at + 6;
        loop {
            let part = self.reader.up_to(from, STEP)?;
            for n in 0..part.len().saturating_sub(16) {
                if part[n] == 0xff
                    && part[n + 1] & 0xfe == 0xf8
                    && self.header_at(from + n as u64)?.is_some_and(|(number, _)| number == next_frame)
                {
                    return Ok(from + n as u64);
                }
            }
            if part.len() < STEP {
                return Ok(from + part.len() as u64);
            }
            from += (STEP - 16) as u64;
        }
    }

    fn time(&self, frame: u64) -> i64 {
        (u128::from(frame) * 1_000_000 / u128::from(self.rate)) as i64
    }
}

/// The image in a picture block.
fn picture(body: &[u8]) -> Option<Vec<u8>> {
    let mut b = Bytes(body);
    b.u32();
    for _ in 0..2 {
        let size = b.u32() as usize;
        b.take(size);
    }
    b.take(16);
    let size = b.u32() as usize;
    Some(b.take(size).to_vec()).filter(|p| !p.is_empty())
}

impl Container for File {
    fn mime(&self) -> &'static str {
        "audio/flac"
    }

    fn tracks(&self) -> &[Track] {
        &self.track
    }

    fn tags(&self) -> Tags {
        self.tags.clone()
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        only_one(track)?;
        let (at, frame) = self.places[self.next];
        let Some((_, length)) = self.header_at(at)? else { return Ok(None) };
        let after = frame + u64::from(length);
        let end = match self.places.get(self.next + 1) {
            Some(p) => p.0,
            None => {
                let end = self.end(at, after)?;
                self.places.push((end, after));
                end
            }
        };
        self.next += 1;
        let data = self.reader.up_to(at, (end - at) as usize)?;
        Ok(Some(Packet { time: self.time(frame), key: true, data }))
    }

    fn seek(&mut self, track: usize, time: i64, _: Seek) -> Result<Option<i64>> {
        only_one(track)?;
        let want = (time.max(0) as u128 * u128::from(self.rate) / 1_000_000) as u64;
        // The file can name some places, so that not everything before has to be read.
        let known = self.places.iter().rposition(|p| p.1 <= want).unwrap_or(0);
        self.next = known;
        if let Some(&(frame, at)) =
            self.points.iter().rev().find(|p| p.0 <= want).filter(|p| p.0 > self.places[known].1)
            && self.header_at(at)?.is_some()
        {
            self.places = vec![(at, frame)];
            self.next = 0;
        }
        loop {
            let (at, frame) = self.places[self.next];
            let Some((_, length)) = self.header_at(at)? else { return Ok(None) };
            if want < frame + u64::from(length) {
                return Ok(Some(self.time(frame)));
            }
            if self.next + 1 == self.places.len() {
                let end = self.end(at, frame + u64::from(length))?;
                self.places.push((end, frame + u64::from(length)));
            }
            self.next += 1;
        }
    }
}
