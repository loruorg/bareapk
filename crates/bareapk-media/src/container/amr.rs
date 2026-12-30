//! Files with speech in AMR.

use super::reader::Reader;
use super::{BadMedia, Container, Frames, Packet, Result, Seek, Sound, Track, only_one};
use crate::codec::Codec;

/// Bytes behind the first one, for each kind of frame.
const NARROW: [usize; 16] = [12, 13, 15, 17, 19, 20, 26, 31, 5, 0, 0, 0, 0, 0, 0, 0];
const WIDE: [usize; 16] = [17, 23, 32, 36, 40, 46, 50, 58, 60, 5, 0, 0, 0, 0, 0, 0];

fn narrow(h: &[u8]) -> Option<usize> {
    h.first().map(|b| 1 + NARROW[usize::from(b >> 3 & 15)])
}

fn wide(h: &[u8]) -> Option<usize> {
    h.first().map(|b| 1 + WIDE[usize::from(b >> 3 & 15)])
}

type Measure = fn(&[u8]) -> Option<usize>;

pub struct File {
    reader: Reader,
    frames: Frames,
    track: [Track; 1],
    wide: bool,
}

impl File {
    pub fn open(mut r: Reader) -> Result<File> {
        let head = r.up_to(0, 9)?;
        let (codec, start, rate, length, measure): (_, _, _, _, Measure) = if head.starts_with(b"#!AMR-WB\n")
        {
            (Codec::AmrWb, 9, 16_000, 320, wide)
        } else if head.starts_with(b"#!AMR\n") {
            (Codec::AmrNb, 6, 8000, 160, narrow)
        } else {
            return Err(BadMedia::new("an AMR file with several channels"));
        };
        let mut frames = Frames { places: vec![start], next: 0, length, rate, measure, head: 1 };
        // Such files are short, and each second has only 50 frames.
        frames.seek(&mut r, i64::from(u32::MAX) * 1000, Seek::Before)?;
        frames.next = 0;
        let track = Track {
            codec: Some(codec),
            mime: codec.mime().into(),
            duration: Some(frames.time(frames.places.len() - 1)),
            longest: 64,
            sound: Some(Sound { rate, channels: 1, ..Sound::default() }),
            is_default: true,
            ..Track::default()
        };
        Ok(File { reader: r, frames, track: [track], wide: codec == Codec::AmrWb })
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        if self.wide { "audio/amr-wb" } else { "audio/amr" }
    }

    fn tracks(&self) -> &[Track] {
        &self.track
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
