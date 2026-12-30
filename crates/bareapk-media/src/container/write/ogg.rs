//! Writes Ogg files with Opus.

use super::super::ogg::opus_length;
use super::{BadMedia, Output, Result, Sink, Tail, Track};
use crate::codec::Codec;

/// A page ends after this many frames, at 48 kHz. A player that starts in the middle waits no longer than that.
const LONGEST: i64 = 48_000;
/// Most parts of 255 bytes in a page.
const PARTS: usize = 255;
/// The number of the only stream. Any number is good.
const SERIAL: u32 = 0x6261_7265;
const BEGIN: u8 = 2;
const END: u8 = 4;

/// A file with one stream of Opus.
pub struct Ogg<S: Sink> {
    tail: Tail<S>,
    track: Option<Track>,
    /// Number of the next page.
    page: u32,
    /// Packets of the page that is not written yet. There is always one after the first, because the last page has a sign.
    waiting: Vec<Vec<u8>>,
    /// Frames in all packets, and in those of the pages that are written.
    frames: i64,
    written: i64,
}

fn parts(packet: &[u8]) -> usize {
    packet.len() / 255 + 1
}

/// The check sum of a page, whose own place has zeros.
fn check(page: &[u8]) -> u32 {
    page.iter().fold(0, |sum, b| {
        (0..8).fold(sum ^ u32::from(*b) << 24, |s, _| s << 1 ^ if s >> 31 != 0 { 0x04c1_1db7 } else { 0 })
    })
}

impl<S: Sink> Ogg<S> {
    pub fn new(sink: S) -> Ogg<S> {
        let tail = Tail { sink, at: 0 };
        Ogg { tail, track: None, page: 0, waiting: Vec::new(), frames: 0, written: 0 }
    }

    /// Writes one page. `end` counts the frames until its last packet.
    fn put(&mut self, packets: &[Vec<u8>], end: i64, flags: u8) -> Result<()> {
        let mut page = b"OggS\0".to_vec();
        page.push(flags);
        page.extend(end.to_le_bytes());
        page.extend(SERIAL.to_le_bytes());
        page.extend(self.page.to_le_bytes());
        page.extend([0; 4]);
        page.push(packets.iter().map(|p| parts(p)).sum::<usize>() as u8);
        for p in packets {
            page.extend(std::iter::repeat_n(255, p.len() / 255));
            page.push((p.len() % 255) as u8);
        }
        packets.iter().for_each(|p| page.extend(p));
        let sum = check(&page);
        page[22..26].copy_from_slice(&sum.to_le_bytes());
        self.page += 1;
        self.tail.put(&page)
    }

    /// Writes the two headers, before the first packet.
    fn begin(&mut self) -> Result<()> {
        if self.page > 0 {
            return Ok(());
        }
        let config = self.track.as_ref().and_then(|t| t.config.first());
        // Some encoders put it into a block with other facts.
        let head = config.and_then(|c| c.windows(8).position(|w| w == b"OpusHead").map(|at| &c[at..]));
        let head = head.and_then(|h| Some(if *h.get(18)? == 0 { &h[..19] } else { h }));
        let head = head.ok_or_else(|| BadMedia::new("Opus without its header"))?.to_vec();
        self.put(&[head], 0, BEGIN)?;
        const NAME: &[u8] = b"BareAPK";
        let texts = [b"OpusTags", &(NAME.len() as u32).to_le_bytes()[..], NAME, &[0; 4]].concat();
        self.put(&[texts], 0, 0)
    }

    fn flush(&mut self, flags: u8) -> Result<()> {
        let packets = std::mem::take(&mut self.waiting);
        self.written = self.frames;
        self.put(&packets, self.frames, flags)
    }

    fn end(mut self) -> Result<S> {
        self.begin()?;
        self.flush(END)?;
        Ok(self.tail.sink)
    }
}

impl<S: Sink> Output for Ogg<S> {
    fn add(&mut self, track: Track) -> Result<usize> {
        if self.track.is_some() || track.codec != Some(Codec::Opus) {
            return Err(BadMedia(format!("an Ogg file has one stream of Opus, and not {}", track.mime)));
        }
        self.track = Some(track);
        Ok(0)
    }

    fn set_config(&mut self, _: usize, config: Vec<Vec<u8>>) {
        if let Some(t) = &mut self.track {
            t.config = config;
        }
    }

    fn write(&mut self, n: usize, data: &[u8], _time: i64, _key: bool) -> Result<()> {
        if n != 0 || self.track.is_none() {
            return Err(BadMedia(format!("there is no stream {n}")));
        }
        if parts(data) > PARTS {
            return Err(BadMedia::new("a packet of Opus that is too long"));
        }
        self.begin()?;
        let used: usize = self.waiting.iter().map(|p| parts(p)).sum();
        if used + parts(data) > PARTS || self.frames - self.written >= LONGEST {
            self.flush(0)?;
        }
        self.frames += opus_length(data);
        self.waiting.push(data.to_vec());
        Ok(())
    }

    fn size(&self) -> u64 {
        self.tail.at + self.waiting.iter().map(|p| p.len() as u64).sum::<u64>()
    }

    fn finish(self: Box<Self>) -> Result<()> {
        self.end().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::super::{Sound, open};
    use super::*;

    #[test]
    fn a_file_can_be_read_again() {
        let head =
            [b"OpusHead\x01\x02", &312u16.to_le_bytes()[..], &48_000u32.to_le_bytes(), &[0; 3]].concat();
        let sound = Some(Sound { rate: 48_000, channels: 2, ..Sound::default() });
        let mut w = Ogg::new(Vec::new());
        assert!(w.add(Track { codec: Some(Codec::Aac), ..Track::default() }).is_err());
        // The way the encoders of the platform tell it, with facts around it.
        let config = vec![[&b"AOPUSHDR\x13\0\0\0\0\0\0\0"[..], &head].concat()];
        assert_eq!(w.add(Track { codec: Some(Codec::Opus), config, sound, ..Track::default() }).unwrap(), 0);
        // 20 ms each. Some are as long as a part, and some need two.
        let packets: Vec<Vec<u8>> =
            (0..150usize).map(|n| [&[0xfc][..], &vec![n as u8; [3, 254, 300][n % 3]]].concat()).collect();
        for (n, p) in packets.iter().enumerate() {
            w.write(0, p, n as i64 * 20_000, true).unwrap();
        }
        let mut f = open(Arc::new(w.end().unwrap())).unwrap();
        let t = f.tracks()[0].clone();
        assert_eq!((t.codec, t.config.first()), (Some(Codec::Opus), Some(&head)));
        assert_eq!(t.sound.map(|s| s.channels), Some(2));
        // 3 s, without the start that nobody hears.
        assert!(t.duration.is_some_and(|d| (2_990_000..=3_000_000).contains(&d)), "{:?}", t.duration);
        let read: Vec<Vec<u8>> = std::iter::from_fn(|| f.read(0).unwrap()).map(|p| p.data).collect();
        assert!(read == packets);
    }

    #[test]
    fn check_sums_are_those_of_ogg() {
        // The sum of a single one is the polynomial itself.
        assert_eq!((check(&[0; 9]), check(&[1])), (0, 0x04c1_1db7));
    }
}
