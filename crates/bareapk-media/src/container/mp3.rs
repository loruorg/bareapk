//! MP3 files.

use super::reader::{Bytes, Reader};
use super::{BadMedia, Container, Frames, Packet, Result, Seek, Sound, Tags, Track, id3, only_one};
use crate::codec::Codec;

const HEAD: usize = 4;

struct Header {
    size: usize,
    rate: u32,
    channels: usize,
    /// Frames of sound in it.
    length: u32,
    kbps: u32,
    /// Bytes between the header and what programs write into the first frame.
    side: usize,
}

fn header(h: &[u8]) -> Option<Header> {
    /// Kilobits in a second for versions 1 and 2 of layer 3.
    const FIRST: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const SECOND: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let h = h.first_chunk::<HEAD>()?;
    // Only the third layer.
    if h[0] != 0xff || h[1] & 0xe6 != 0xe2 {
        return None;
    }
    let version = h[1] >> 3 & 3;
    let (at, bits) = (usize::from(h[2] >> 2 & 3), usize::from(h[2] >> 4));
    let first = version == 3;
    let rate = [44_100u32, 48_000, 32_000].get(at)?
        >> match version {
            3 => 0,
            2 => 1,
            0 => 2,
            _ => return None,
        };
    let kbps = *(if first { FIRST } else { SECOND }).get(bits).filter(|k| **k > 0)?;
    let length = if first { 1152 } else { 576 };
    let size = (length / 8 * kbps * 1000 / rate + u32::from(h[2] >> 1 & 1)) as usize;
    let mono = h[3] >> 6 == 3;
    let side = match (first, mono) {
        (true, false) => 32,
        (true, true) | (false, false) => 17,
        (false, true) => 9,
    };
    Some(Header { size, rate, channels: if mono { 1 } else { 2 }, length, kbps, side })
}

fn frame(h: &[u8]) -> Option<usize> {
    header(h).map(|h| h.size)
}

/// A frame at the start of some bytes: its size, and how long it lasts in microseconds. The decoder sees its header.
pub fn measure(h: &[u8]) -> Option<(usize, usize, i64)> {
    header(h).map(|h| (h.size, 0, i64::from(h.length) * 1_000_000 / i64::from(h.rate)))
}

/// What a decoder must see first, the rate and the channels of such a frame.
pub fn facts(h: &[u8]) -> Option<(Vec<Vec<u8>>, u32, usize)> {
    header(h).map(|h| (Vec::new(), h.rate, h.channels))
}

/// The place of the first frame that has others behind it.
pub fn find(head: &[u8]) -> Option<usize> {
    (0..head.len().saturating_sub(HEAD)).find(|at| {
        let mut next = *at;
        for n in 0..3 {
            let Some(size) = head.get(next..).and_then(frame) else {
                return n > 0 && next + HEAD > head.len();
            };
            next += size;
        }
        true
    })
}

/// What encoders write into the first frame, which has no sound then.
#[derive(Default)]
struct Notes {
    frames: Option<u32>,
    delay: u32,
    padding: u32,
}

fn notes(data: &[u8], h: &Header) -> Option<Notes> {
    let place = data.get(HEAD + h.side..)?;
    if let Some(vbr) = data.get(HEAD + 32..).filter(|d| d.starts_with(b"VBRI")) {
        return Some(Notes { frames: Some(Bytes(vbr.get(14..18)?).u32()), ..Notes::default() });
    }
    if !place.starts_with(b"Xing") && !place.starts_with(b"Info") {
        return None;
    }
    let mut b = Bytes(&place[4..]);
    let flags = b.u32();
    let mut notes = Notes::default();
    if flags & 1 != 0 {
        notes.frames = Some(b.u32());
    }
    if flags & 2 != 0 {
        b.u32();
    }
    if flags & 4 != 0 {
        b.take(100);
    }
    if flags & 8 != 0 {
        b.u32();
    }
    b.take(21);
    let gap = b.number(3) as u32;
    (notes.delay, notes.padding) = (gap >> 12, gap & 0xfff);
    Some(notes)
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
        let h = header(&head).ok_or_else(|| BadMedia::new("no MP3 frame"))?;
        let first = r.up_to(start, h.size)?;
        let notes = notes(&first, &h);
        let begin = if notes.is_some() { start + h.size as u64 } else { start };
        let bytes = r.size().map_or(0, |s| s.saturating_sub(begin));
        let time =
            |frames: u64| (u128::from(frames) * u128::from(h.length) * 1_000_000 / u128::from(h.rate)) as i64;
        let duration = match notes.as_ref().and_then(|n| n.frames) {
            Some(n) => Some(time(n.into())),
            // Nobody knows how long a live stream is.
            None => r.size().map(|_| (u128::from(bytes) * 8000 / u128::from(h.kbps)) as i64),
        };
        let notes = notes.unwrap_or_default();
        let sound =
            Sound { rate: h.rate, channels: h.channels, bits: 0, delay: notes.delay, padding: notes.padding };
        let track = Track {
            codec: Some(Codec::Mp3),
            mime: Codec::Mp3.mime().into(),
            duration,
            bit_rate: Some(match duration.filter(|d| *d > 0 && bytes > 0) {
                Some(d) => (bytes as i128 * 8_000_000 / i128::from(d)) as u32,
                None => h.kbps * 1000,
            }),
            longest: 4096,
            sound: Some(sound),
            is_default: true,
            ..Track::default()
        };
        let frames = Frames {
            places: vec![begin],
            next: 0,
            length: h.length,
            rate: h.rate,
            measure: frame,
            head: HEAD,
        };
        let tags = if start > 0 { id3::read(&r.up_to(0, start as usize)?) } else { Tags::default() };
        Ok(File { reader: r, frames, track: [track], tags })
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        "audio/mpeg"
    }

    fn tracks(&self) -> &[Track] {
        &self.track
    }

    fn tags(&self) -> Tags {
        self.tags.clone()
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        only_one(track)?;
        self.frames.read(&mut self.reader)
    }

    fn seek(&mut self, track: usize, time: i64, how: Seek) -> Result<Option<i64>> {
        only_one(track)?;
        self.frames.seek(&mut self.reader, time, how)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_have_their_size() {
        let h = header(&[0xff, 0xfb, 0x90, 0x00]).unwrap();
        assert_eq!((h.size, h.rate, h.channels, h.length, h.kbps), (417, 44_100, 2, 1152, 128));
        let h = header(&[0xff, 0xf3, 0x48, 0xc4]).unwrap();
        assert_eq!((h.size, h.rate, h.channels, h.length, h.kbps), (144, 16_000, 1, 576, 32));
        assert!(header(&[0xff, 0xfd, 0x90, 0]).is_none() && header(&[0xff, 0xfb, 0xf0, 0]).is_none());
    }
}
