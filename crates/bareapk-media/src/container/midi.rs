//! Standard MIDI files. A file has notes and no sound, so the packets are what the [synthesizer](synth) plays.

mod score;
mod synth;

use super::reader::Reader;
use super::{BadMedia, Container, Packet, Result, Seek, Sound, Track, only_one};
use crate::codec::Codec;
use crate::pcm::Sample;
use score::Event;
use synth::Synth;

/// The largest file. A song of an hour has less than a tenth of it.
const LARGEST: usize = 16 << 20;
const RATE: u32 = 44_100;
/// Frames of a packet.
const PART: usize = 1024;
/// How long the last note can be heard after its end, in microseconds.
const TAIL: i64 = 1_000_000;

pub struct File {
    events: Vec<(i64, Event)>,
    next: usize,
    synth: Synth,
    /// Frames that were played.
    frames: u64,
    track: [Track; 1],
}

pub fn is_here(head: &[u8]) -> bool {
    head.starts_with(b"MThd")
}

fn time(frames: u64) -> i64 {
    (u128::from(frames) * 1_000_000 / u128::from(RATE)) as i64
}

impl File {
    pub fn open(mut r: Reader) -> Result<File> {
        let data = r.up_to(0, LARGEST)?;
        let events = score::read(&data).ok_or_else(|| BadMedia::new("a MIDI file without notes"))?;
        let duration = events.last().map_or(0, |e| e.0) + TAIL;
        let track = Track {
            codec: Some(Codec::Pcm(Sample::I16)),
            mime: "audio/raw".into(),
            duration: Some(duration),
            bit_rate: Some(RATE * 32),
            longest: PART * 4,
            sound: Some(Sound { rate: RATE, channels: 2, bits: 16, ..Sound::default() }),
            is_default: true,
            ..Track::default()
        };
        Ok(File { events, next: 0, synth: Synth::new(RATE), frames: 0, track: [track] })
    }

    /// Gives the synthesizer everything that happens before a time.
    fn play_until(&mut self, end: i64) {
        while let Some((_, event)) = self.events.get(self.next).filter(|e| e.0 < end) {
            self.synth.take(*event);
            self.next += 1;
        }
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        "audio/midi"
    }

    fn tracks(&self) -> &[Track] {
        &self.track
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        only_one(track)?;
        let now = time(self.frames);
        if self.track[0].duration.is_none_or(|d| now >= d) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(PART * 4);
        // Notes start at every 64th frame, which is 1.5 ms.
        for _ in 0..PART / synth::STEP {
            self.play_until(time(self.frames + synth::STEP as u64));
            for v in self.synth.step().iter().flatten() {
                Sample::I16.write(*v, &mut out);
            }
            self.frames += synth::STEP as u64;
        }
        Ok(Some(Packet { time: now, key: true, data: out }))
    }

    fn seek(&mut self, track: usize, to: i64, _how: Seek) -> Result<Option<i64>> {
        only_one(track)?;
        let part = (to.max(0) as u128 * u128::from(RATE) / 1_000_000) as u64 / PART as u64;
        (self.frames, self.next, self.synth) = (part * PART as u64, 0, Synth::new(RATE));
        let now = time(self.frames);
        // The notes before that time are silent, but their instruments and volumes stay.
        self.play_until(now);
        self.synth.silence();
        Ok(self.track[0].duration.filter(|d| now < *d).map(|_| now))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::container::open;

    #[test]
    fn a_song_becomes_sound() {
        // An organ plays one note for half a second.
        let events = [&[0, 0xc0, 16][..], &[0, 0x90, 69, 110], &[0x60, 0x80, 69, 0]].concat();
        let mut f = open(Arc::new(score::tests::file(&events))).unwrap();
        assert_eq!((f.mime(), f.tracks()[0].duration), ("audio/midi", Some(1_500_000)));
        let loud =
            |data: &[u8]| data.as_chunks().0.iter().map(|b| i16::from_ne_bytes(*b).unsigned_abs()).max();
        let (mut last, mut levels) = (-1, vec![]);
        while let Some(p) = f.read(0).unwrap() {
            assert!(p.time > last && p.data.len() == PART * 4);
            last = p.time;
            levels.push(loud(&p.data).unwrap());
        }
        assert!((1_470_000..1_500_000).contains(&last), "{last}");
        // It is loud for 21 packets, and silent at the end.
        assert!(
            levels[2..20].iter().all(|l| *l > 2000) && levels[40..].iter().all(|l| *l == 0),
            "{levels:?}"
        );
        assert_eq!(f.seek(0, 700_000, Seek::Before).unwrap(), Some(696_598));
        assert_eq!(loud(&f.read(0).unwrap().unwrap().data), Some(0));
        assert_eq!(f.seek(0, 9_000_000, Seek::Before).unwrap(), None);
    }
}
