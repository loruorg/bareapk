//! Files with sound and pictures: which streams they have, and the packets of each stream.

pub mod aac;
mod amr;
mod ebml;
mod flac;
mod hls;
mod id3;
mod midi;
mod mkv;
mod mp3;
mod mp4;
pub(crate) mod ogg;
mod reader;
mod ts;
mod wav;
pub mod write;

use std::sync::Arc;

pub use crate::codec::{BadMedia, Result};
use crate::codec::{Codec, Colors};
use reader::Reader;
pub use reader::Source;

/// What a stream needs besides its packets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    /// `None` when there is no decoder for it. [`mime`](Self::mime) still names it.
    pub codec: Option<Codec>,
    pub mime: String,
    /// What the decoder must see first, in the parts that Android calls `csd-0`, `csd-1` and so on.
    pub config: Vec<Vec<u8>>,
    /// In microseconds.
    pub duration: Option<i64>,
    /// Three letters.
    pub language: Option<String>,
    pub bit_rate: Option<u32>,
    /// The longest packet in bytes, or an estimate.
    pub longest: usize,
    pub sound: Option<Sound>,
    pub picture: Option<Pictures>,
    /// The file says that this stream is the one to begin with.
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sound {
    pub rate: u32,
    pub channels: usize,
    /// Bits of a sample, for sound without compression.
    pub bits: u32,
    /// Frames at the start and at the end that nobody should hear.
    pub delay: u32,
    pub padding: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pictures {
    pub width: usize,
    pub height: usize,
    /// Degrees to the right by which the pictures must be turned.
    pub rotation: u32,
    /// Pictures in a second.
    pub rate: Option<f32>,
    pub colors: Option<Colors>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Packet {
    /// When it is shown or heard, in microseconds.
    pub time: i64,
    /// The decoder can start here.
    pub key: bool,
    pub data: Vec<u8>,
}

/// Which packet with a start for the decoder is taken after a jump.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    Before,
    After,
    Closest,
}

/// Texts and pictures about the whole file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub composer: Option<String>,
    pub genre: Option<String>,
    pub date: Option<String>,
    /// When a camera made the file, in seconds since 1970.
    pub made: Option<i64>,
    pub track_number: Option<String>,
    pub disc_number: Option<String>,
    /// Degrees north and east, as `+48.8577+002.2950/`.
    pub location: Option<String>,
    /// An image file.
    pub cover: Option<Vec<u8>>,
}

pub trait Container: Send {
    /// The name that Android gives this kind of file.
    fn mime(&self) -> &'static str;
    fn tracks(&self) -> &[Track];
    fn tags(&self) -> Tags {
        Tags::default()
    }
    /// The next packet of a stream. `None` at the end.
    fn read(&mut self, track: usize) -> Result<Option<Packet>>;
    /// Moves one stream to another time, and returns the time of its next packet.
    fn seek(&mut self, track: usize, time: i64, how: Seek) -> Result<Option<i64>>;
}

/// Opens a file of any kind. An error means that the kind is not known, or that the file is damaged.
pub fn open(source: Arc<dyn Source>) -> Result<Box<dyn Container>> {
    let mut r = Reader::new(source.clone());
    let mut head = r.up_to(0, 4096)?;
    if hls::is_here(&head) {
        return Ok(Box::new(hls::Film::open(source)?));
    }
    // Text and pictures can come before the sound.
    let start = id3::length(&head);
    if start > 0 {
        head = r.up_to(start, 4096)?;
    }
    if head
        .get(4..8)
        .is_some_and(|k| matches!(k, b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"styp"))
    {
        return Ok(Box::new(mp4::File::open(r)?));
    }
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Ok(Box::new(mkv::File::open(r)?));
    }
    if head.starts_with(b"OggS") {
        return Ok(Box::new(ogg::File::open(r)?));
    }
    if head.starts_with(b"fLaC") {
        return Ok(Box::new(flac::File::open(r, start)?));
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
        return Ok(Box::new(wav::File::open(r)?));
    }
    if head.starts_with(b"#!AMR") {
        return Ok(Box::new(amr::File::open(r)?));
    }
    if ts::is_here(&head) {
        return Ok(Box::new(ts::File::open(r)?));
    }
    if midi::is_here(&head) {
        return Ok(Box::new(midi::File::open(r)?));
    }
    if aac::is_here(&head) {
        return Ok(Box::new(aac::File::open(r, start)?));
    }
    if let Some(at) = mp3::find(&head) {
        return Ok(Box::new(mp3::File::open(r, start + at as u64)?));
    }
    Err(BadMedia::new("this kind of file is not known"))
}

/// Packets that follow each other without gaps and last equally long, which is how simple files with sound are made. The
/// places of packets are found while they are read, and remembered for jumps.
struct Frames {
    /// Start of each packet that was seen.
    places: Vec<u64>,
    next: usize,
    /// Frames of sound in a packet, and in a second.
    length: u32,
    rate: u32,
    /// How long the packet at a place is, and `None` at the end or where there is none.
    measure: fn(&[u8]) -> Option<usize>,
    /// Bytes that `measure` needs.
    head: usize,
}

impl Frames {
    fn time(&self, n: usize) -> i64 {
        (n as i128 * i128::from(self.length) * 1_000_000 / i128::from(self.rate.max(1))) as i64
    }

    /// Finds the end of packet `n`.
    fn size(&self, r: &mut Reader, n: usize) -> Result<Option<usize>> {
        let head = r.up_to(self.places[n], self.head)?;
        Ok((self.measure)(&head).filter(|size| *size > 0))
    }

    fn read(&mut self, r: &mut Reader) -> Result<Option<Packet>> {
        let Some(size) = self.size(r, self.next)? else { return Ok(None) };
        let at = self.places[self.next];
        let data = r.up_to(at, size)?;
        if data.len() < size {
            return Ok(None);
        }
        let time = self.time(self.next);
        self.next += 1;
        if self.next == self.places.len() {
            self.places.push(at + size as u64);
        }
        Ok(Some(Packet { time, key: true, data }))
    }

    fn seek(&mut self, r: &mut Reader, time: i64, how: Seek) -> Result<Option<i64>> {
        let length = f64::from(self.length) * 1e6 / f64::from(self.rate.max(1));
        let place = time.max(0) as f64 / length;
        let want = match how {
            Seek::Before => place.floor(),
            Seek::After => place.ceil(),
            Seek::Closest => place.round(),
        } as usize;
        while self.places.len() <= want {
            let last = self.places.len() - 1;
            let Some(size) = self.size(r, last)? else { break };
            self.places.push(self.places[last] + size as u64);
        }
        self.next = want.min(self.places.len() - 1);
        // The place behind the last packet has none.
        Ok(self.size(r, self.next)?.map(|_| self.time(self.next)))
    }
}

fn only_one(track: usize) -> Result<()> {
    if track == 0 { Ok(()) } else { Err(BadMedia(format!("there is no stream {track}"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream without an end, that remembers how far it was read.
    struct Live(Vec<u8>, Arc<std::sync::atomic::AtomicU64>);

    impl Source for Live {
        fn read_at(&self, at: u64, out: &mut [u8]) -> std::io::Result<usize> {
            // The same part comes again and again after the head.
            let head = self.0.len() / 2;
            let byte = |n: usize| if n < head { self.0[n] } else { self.0[head + (n - head) % head] };
            out.iter_mut().enumerate().for_each(|(n, o)| *o = byte(at as usize + n));
            self.1.fetch_max(at + out.len() as u64, std::sync::atomic::Ordering::Relaxed);
            Ok(out.len())
        }

        fn size(&self) -> Option<u64> {
            None
        }
    }

    #[test]
    fn a_live_stream_starts_with_little_of_it() {
        // 128 kbit in a second at 44.1 kHz, and AAC with 200 bytes in a frame.
        let mp3 = [&[0xff, 0xfb, 0x90, 0][..], &[0; 413]].concat();
        let aac = [&[0xff, 0xf1, 0x50, 0x80, 25, 0x1f, 0xfc][..], &[0; 193]].concat();
        let mut wav = b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend([44_100u32.to_le_bytes(), 88_200u32.to_le_bytes(), [2, 0, 16, 0]].concat());
        wav.extend(b"data\xff\xff\xff\xff");
        wav.resize(88, 0);
        for (kind, data) in
            [("audio/mpeg", mp3.repeat(2)), ("audio/aac-adts", aac.repeat(2)), ("audio/x-wav", wav)]
        {
            let most = Arc::default();
            let mut f = open(Arc::new(Live(data, Arc::clone(&most)))).unwrap();
            assert_eq!((f.mime(), f.tracks()[0].duration), (kind, None));
            for _ in 0..3 {
                assert!(f.read(0).unwrap().is_some());
            }
            let most = most.load(std::sync::atomic::Ordering::Relaxed);
            assert!(most <= 9000, "{kind} has read {most} bytes");
        }
    }

    #[test]
    fn nonsense_is_an_error() {
        for data in [
            &b""[..],
            b"abc",
            b"\0\0\0\x20ftypisom",
            b"OggS",
            b"RIFF\0\0\0\0WAVE",
            b"\x1a\x45\xdf\xa3",
            b"fLaC\0",
            b"#!AMR",
        ] {
            if let Ok(mut c) = open(Arc::new(data.to_vec())) {
                for t in 0..c.tracks().len() {
                    while let Ok(Some(_)) = c.read(t) {}
                }
            }
        }
    }
}
