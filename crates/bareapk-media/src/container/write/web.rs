//! Writes WebM files: clusters of packets as they come, and a list of the clusters at the end.

use super::{BadMedia, Output, Result, Sink, Tail, Track};
use crate::codec::Codec;

/// A cluster ends after this many milliseconds, or before a picture where a decoder can start.
const LONGEST: i64 = 5000;
/// Nanoseconds that a decoder of Opus needs after a jump.
const OPUS_RUN: u64 = 80_000_000;

struct Cluster {
    /// In milliseconds, as all times in the file.
    time: i64,
    blocks: Vec<u8>,
    /// The stream that a player can start with here.
    key: Option<usize>,
}

struct Cue {
    time: i64,
    track: usize,
    /// Place behind the start of the segment.
    at: u64,
}

/// A file with sound and pictures for the web.
pub struct Web<S: Sink> {
    tail: Tail<S>,
    tracks: Vec<Track>,
    /// Where the content of the segment begins, once there is one.
    segment: Option<u64>,
    /// Where the length of the film is.
    length: u64,
    cluster: Option<Cluster>,
    cues: Vec<Cue>,
    first: Option<i64>,
    last: i64,
}

/// An element with a length of eight bytes, so that it can change without moving anything.
fn long(id: u32, size: u64) -> Vec<u8> {
    let number = id.to_be_bytes();
    let start = number.iter().position(|b| *b != 0).unwrap_or(3);
    [&number[start..], &(1u64 << 56 | size).to_be_bytes()].concat()
}

fn one(id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = long(id, body.len() as u64);
    if body.len() < 127 {
        out.truncate(out.len() - 8);
        out.push(0x80 | body.len() as u8);
    }
    out.extend(body);
    out
}

fn number(id: u32, v: u64) -> Vec<u8> {
    let bytes = v.to_be_bytes();
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(7);
    one(id, &bytes[start..])
}

fn float(id: u32, v: f64) -> Vec<u8> {
    one(id, &v.to_be_bytes())
}

/// The head of the file: where the list of clusters is.
fn guide(cues: u64) -> Vec<u8> {
    let entry = [one(0x53ab, &0x1c53_bb6bu32.to_be_bytes()), one(0x53ac, &cues.to_be_bytes())].concat();
    one(0x114d_9b74, &one(0x4dbb, &entry))
}

fn entry(n: usize, t: &Track) -> Result<Vec<u8>> {
    let first = || t.config.first().cloned().unwrap_or_default();
    let (name, private) = match t.codec {
        Some(Codec::Vp8) => ("V_VP8", Vec::new()),
        Some(Codec::Vp9) => ("V_VP9", first()),
        Some(Codec::Av1) => ("V_AV1", first()),
        Some(Codec::Opus) => {
            let config = first();
            let at = config.windows(8).position(|w| w == b"OpusHead");
            (
                "A_OPUS",
                at.map(|at| config[at..].to_vec()).ok_or_else(|| BadMedia::new("Opus without its header"))?,
            )
        }
        _ => return Err(BadMedia(format!("a WebM file cannot have {}", t.mime))),
    };
    let id = n as u64 + 1;
    let mut body =
        [number(0xd7, id), number(0x73c5, id), number(0x9c, 0), one(0x86, name.as_bytes())].concat();
    if let Some(s) = t.sound {
        body.extend(number(0x83, 2));
        body.extend(one(0xe1, &[float(0xb5, s.rate.into()), number(0x9f, s.channels as u64)].concat()));
        // The start that nobody should hear.
        let skip = private.get(10..12).map_or(0, |b| u64::from(u16::from_le_bytes([b[0], b[1]])));
        body.extend(number(0x56aa, skip * 1_000_000_000 / 48_000));
        body.extend(number(0x56bb, OPUS_RUN));
    } else {
        let p = t.picture.unwrap_or_default();
        body.extend(number(0x83, 1));
        body.extend(one(0xe0, &[number(0xb0, p.width as u64), number(0xba, p.height as u64)].concat()));
    }
    if !private.is_empty() {
        body.extend(one(0x63a2, &private));
    }
    Ok(one(0xae, &body))
}

impl<S: Sink> Web<S> {
    pub fn new(sink: S) -> Web<S> {
        Web {
            tail: Tail { sink, at: 0 },
            tracks: Vec::new(),
            segment: None,
            length: 0,
            cluster: None,
            cues: Vec::new(),
            first: None,
            last: 0,
        }
    }

    /// Writes everything before the first cluster, and returns the start of the segment.
    fn begin(&mut self) -> Result<u64> {
        if let Some(at) = self.segment {
            return Ok(at);
        }
        let mut entries = Vec::new();
        for (n, t) in self.tracks.iter().enumerate() {
            entries.extend(entry(n, t)?);
        }
        let head = [
            number(0x4286, 1),
            number(0x42f7, 1),
            number(0x42f2, 4),
            number(0x42f3, 8),
            one(0x4282, b"webm"),
            number(0x4287, 4),
            number(0x4285, 2),
        ];
        self.tail.put(&one(0x1a45_dfa3, &head.concat()))?;
        self.tail.put(&long(0x1853_8067, 0))?;
        let segment = self.tail.at;
        self.tail.put(&guide(0))?;
        let facts = [number(0x2a_d7b1, 1_000_000), one(0x4d80, b"BareAPK"), one(0x5741, b"BareAPK")].concat();
        let info = one(0x1549_a966, &[&facts[..], &float(0x4489, 0.0)].concat());
        // The length stands at the end of it.
        self.length = self.tail.at + info.len() as u64 - 8;
        self.tail.put(&info)?;
        self.tail.put(&one(0x1654_ae6b, &entries))?;
        self.segment = Some(segment);
        Ok(segment)
    }

    fn flush(&mut self) -> Result<()> {
        let Some(c) = self.cluster.take() else { return Ok(()) };
        let segment = self.begin()?;
        if let Some(track) = c.key {
            self.cues.push(Cue { time: c.time, track, at: self.tail.at - segment });
        }
        self.tail.put(&one(0x1f43_b675, &[number(0xe7, c.time as u64), c.blocks].concat()))
    }

    fn end(mut self) -> Result<S> {
        let segment = self.begin()?;
        self.flush()?;
        let at = self.tail.at - segment;
        let cues: Vec<u8> = self
            .cues
            .iter()
            .flat_map(|c| {
                let place = [number(0xf7, c.track as u64 + 1), number(0xf1, c.at)].concat();
                one(0xbb, &[number(0xb3, c.time as u64), one(0xb7, &place)].concat())
            })
            .collect();
        self.tail.put(&one(0x1c53_bb6b, &cues))?;
        self.tail.change(segment, &guide(at))?;
        self.tail.change(self.length, &(self.last as f64).to_be_bytes())?;
        let size = self.tail.at - segment;
        self.tail.change(segment - 8, &(1u64 << 56 | size).to_be_bytes())?;
        Ok(self.tail.sink)
    }
}

impl<S: Sink> Output for Web<S> {
    fn add(&mut self, track: Track) -> Result<usize> {
        let known = [Codec::Vp8, Codec::Vp9, Codec::Av1, Codec::Opus];
        if self.segment.is_some() || !track.codec.is_some_and(|c| known.contains(&c)) {
            return Err(BadMedia(format!("a WebM file cannot have {}", track.mime)));
        }
        self.tracks.push(track);
        Ok(self.tracks.len() - 1)
    }

    fn set_config(&mut self, n: usize, config: Vec<Vec<u8>>) {
        if let Some(t) = self.tracks.get_mut(n) {
            t.config = config;
        }
    }

    fn write(&mut self, n: usize, data: &[u8], time: i64, key: bool) -> Result<()> {
        let track = self.tracks.get(n).ok_or_else(|| BadMedia(format!("there is no stream {n}")))?;
        let is_start = key && track.picture.is_some();
        let has_pictures = self.tracks.iter().any(|t| t.picture.is_some());
        let first = *self.first.get_or_insert(time);
        let time = ((time - first) / 1000).max(0);
        // Times in a cluster have 16 bits.
        let ends = |c: &Cluster| is_start || time - c.time >= LONGEST || time - c.time < i16::MIN.into();
        if self.cluster.as_ref().is_some_and(ends) {
            self.flush()?;
        }
        let starts = is_start || !has_pictures;
        let c = self.cluster.get_or_insert_with(|| Cluster {
            time,
            blocks: Vec::new(),
            key: starts.then_some(n),
        });
        let mut block = long(0xa3, data.len() as u64 + 4);
        block.push(0x80 | (n as u8 + 1));
        block.extend(((time - c.time) as i16).to_be_bytes());
        block.push(if key { 0x80 } else { 0 });
        c.blocks.extend(block);
        c.blocks.extend(data);
        self.last = self.last.max(time);
        Ok(())
    }

    fn size(&self) -> u64 {
        self.tail.at + self.cluster.as_ref().map_or(0, |c| c.blocks.len() as u64)
    }

    fn finish(self: Box<Self>) -> Result<()> {
        self.end().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::super::{Pictures, Seek, Sound, open};
    use super::*;

    #[test]
    fn a_file_can_be_read_again() {
        let head =
            [b"OpusHead\x01\x01", &312u16.to_le_bytes()[..], &48_000u32.to_le_bytes(), &[0; 3]].concat();
        let picture = Some(Pictures { width: 320, height: 200, ..Pictures::default() });
        let sound = Some(Sound { rate: 48_000, channels: 1, ..Sound::default() });
        let mut w = Web::new(Vec::new());
        assert!(w.add(Track { codec: Some(Codec::H264), ..Track::default() }).is_err());
        w.add(Track { codec: Some(Codec::Vp8), picture, ..Track::default() }).unwrap();
        w.add(Track { codec: Some(Codec::Opus), sound, config: vec![head.clone()], ..Track::default() })
            .unwrap();
        // 10 s with 10 pictures in a second. A decoder can start at each 40th.
        for n in 0..100i64 {
            let time = 700_000 + n * 100_000;
            w.write(0, &vec![n as u8; 300], time, n % 40 == 0).unwrap();
            w.write(1, &[n as u8; 9], time + 5000, true).unwrap();
        }
        let mut f = open(Arc::new(w.end().unwrap())).unwrap();
        assert_eq!(f.mime(), "video/webm");
        let t = f.tracks().to_vec();
        assert_eq!((t[0].codec, t[1].codec), (Some(Codec::Vp8), Some(Codec::Opus)));
        assert_eq!(t[0].picture.map(|p| (p.width, p.height)), Some((320, 200)));
        assert_eq!((t[1].config.first(), t[0].duration), (Some(&head), Some(9_905_000)));
        let mut all = |n| std::iter::from_fn(|| f.read(n).unwrap()).collect::<Vec<_>>();
        let (pictures, sound) = (all(0), all(1));
        assert_eq!((pictures.len(), sound.len()), (100, 100));
        assert_eq!(
            (pictures[57].time, pictures[57].key, &pictures[57].data),
            (5_700_000, false, &vec![57; 300])
        );
        assert!(pictures[80].key && sound[99].time == 9_905_000 && sound[99].data == [99; 9]);
        assert_eq!(f.seek(0, 7_000_000, Seek::Before).unwrap(), Some(4_000_000));
    }

    #[test]
    fn sound_alone_has_places_to_start() {
        let head = [b"OpusHead\x01\x01", &[0; 9][..]].concat();
        let mut w = Web::new(Vec::new());
        w.add(Track {
            codec: Some(Codec::Opus),
            sound: Some(Sound { rate: 48_000, channels: 1, ..Sound::default() }),
            ..Track::default()
        })
        .unwrap();
        // This encoder tells its header with the first packet.
        w.set_config(0, vec![head]);
        (0..600).for_each(|n| w.write(0, &[1, 2, 3], n * 20_000, true).unwrap());
        assert_eq!(w.cues.len(), 2);
        let mut f = open(Arc::new(w.end().unwrap())).unwrap();
        assert_eq!(std::iter::from_fn(|| f.read(0).unwrap()).count(), 600);
    }
}
