//! Writes MP4 files: first the packets as they come, and the list of them at the end.

use super::{BadMedia, Result, Track};
use crate::codec::{Codec, start_codes};

/// Where a file goes.
pub trait Sink: Send {
    fn write_at(&mut self, at: u64, data: &[u8]) -> std::io::Result<()>;
}

struct Sample {
    at: u64,
    size: u32,
    /// In microseconds.
    time: i64,
    key: bool,
}

struct Stream {
    track: Track,
    samples: Vec<Sample>,
}

/// A file that is being written.
pub struct Mp4<S: Sink> {
    sink: S,
    streams: Vec<Stream>,
    at: u64,
    /// Start of the box with the packets.
    start: u64,
    /// Degrees by which the pictures must be turned to the right.
    pub rotation: u32,
    pub location: Option<(f32, f32)>,
}

/// Steps of time in a second, for streams with pictures and for the file.
const SCALE: u32 = 90_000;

fn one(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat()
}

/// A box with a version and flags.
fn full(name: &[u8; 4], flags: u32, body: &[u8]) -> Vec<u8> {
    one(name, &[&flags.to_be_bytes()[..], body].concat())
}

fn numbers(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|n| n.to_be_bytes()).collect()
}

const UNITY: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];

fn matrix(rotation: u32) -> [u32; 9] {
    let (one, minus) = (0x1_0000, 0xffff_0000);
    let (a, b, c, d) = match rotation % 360 {
        90 => (0, one, minus, 0),
        180 => (minus, 0, 0, minus),
        270 => (0, minus, one, 0),
        _ => return UNITY,
    };
    [a, b, 0, c, d, 0, 0, 0, 0x4000_0000]
}

fn bad(e: std::io::Error) -> BadMedia {
    BadMedia(format!("the file cannot be written: {e}"))
}

impl<S: Sink> Mp4<S> {
    pub fn new(sink: S) -> Result<Mp4<S>> {
        let mut file = Mp4 { sink, streams: Vec::new(), at: 0, start: 0, rotation: 0, location: None };
        let head = one(b"ftyp", b"mp42\0\0\0\0isommp42");
        file.put(&head)?;
        file.start = file.at;
        // The length has 64 bits, and is known at the end.
        file.put(&[&[0, 0, 0, 1][..], b"mdat", &[0; 8]].concat())?;
        Ok(file)
    }

    fn put(&mut self, data: &[u8]) -> Result<()> {
        self.sink.write_at(self.at, data).map_err(bad)?;
        self.at += data.len() as u64;
        Ok(())
    }

    /// Adds a stream and returns its number.
    pub fn add(&mut self, track: Track) -> Result<usize> {
        let known = [
            Codec::Aac,
            Codec::Opus,
            Codec::AmrNb,
            Codec::AmrWb,
            Codec::H264,
            Codec::H265,
            Codec::Vp9,
            Codec::Av1,
        ];
        if !track.codec.is_some_and(|c| known.contains(&c)) {
            return Err(BadMedia(format!("an MP4 file cannot have {}", track.mime)));
        }
        self.streams.push(Stream { track, samples: Vec::new() });
        Ok(self.streams.len() - 1)
    }

    /// Bytes that were written until now.
    pub fn size(&self) -> u64 {
        self.at
    }

    /// Changes what a decoder must see first, which some encoders tell late.
    pub fn set_config(&mut self, n: usize, config: Vec<Vec<u8>>) {
        if let Some(s) = self.streams.get_mut(n) {
            s.track.config = config;
        }
    }

    /// Writes a packet of a stream. `time` is in microseconds.
    pub fn write(&mut self, n: usize, data: &[u8], time: i64, key: bool) -> Result<()> {
        let codec =
            self.streams.get(n).ok_or_else(|| BadMedia(format!("there is no stream {n}")))?.track.codec;
        let units;
        let data = if matches!(codec, Some(Codec::H264 | Codec::H265)) {
            // The file has lengths in front of the units, and the headers in another place.
            let is_header = |u: &[u8]| match codec {
                Some(Codec::H264) => matches!(u[0] & 31, 7 | 8),
                _ => matches!(u[0] >> 1 & 63, 32..=34),
            };
            units = start_codes(data)
                .filter(|u| !is_header(u))
                .flat_map(|u| [&(u.len() as u32).to_be_bytes()[..], u].concat())
                .collect::<Vec<u8>>();
            &units[..]
        } else {
            data
        };
        let at = self.at;
        self.put(data)?;
        self.streams[n].samples.push(Sample { at, size: data.len() as u32, time, key });
        Ok(())
    }

    /// Writes the list, and closes the file.
    pub fn finish(mut self) -> Result<S> {
        let size = self.at - self.start;
        self.sink.write_at(self.start + 8, &size.to_be_bytes()).map_err(bad)?;
        let begin = self.streams.iter().filter_map(|s| s.samples.first()).map(|s| s.time).min().unwrap_or(0);
        let mut longest = 0;
        let mut tracks = Vec::new();
        for (n, s) in self.streams.iter().enumerate().filter(|(_, s)| !s.samples.is_empty()) {
            let (track, length) = self.track(n as u32 + 1, s, begin)?;
            longest = longest.max(length);
            tracks.extend(track);
        }
        let mut head = numbers(&[0, 0, 1000, longest, 0x1_0000, 0x100_0000, 0, 0]);
        head.extend(numbers(&UNITY));
        head.extend(numbers(&[0, 0, 0, 0, 0, 0, self.streams.len() as u32 + 1]));
        let mut moov = full(b"mvhd", 0, &head);
        moov.extend(tracks);
        if let Some((north, east)) = self.location {
            let text = format!("{north:+08.4}{east:+09.4}/");
            let body = [&(text.len() as u16).to_be_bytes()[..], &[0x15, 0xc7], text.as_bytes()].concat();
            moov.extend(one(b"udta", &one(b"\xa9xyz", &body)));
        }
        let moov = one(b"moov", &moov);
        self.put(&moov)?;
        Ok(self.sink)
    }

    /// The box of a stream, and its length in milliseconds.
    fn track(&self, id: u32, s: &Stream, begin: i64) -> Result<(Vec<u8>, u32)> {
        let sound = s.track.sound;
        let scale = sound.map_or(SCALE, |f| f.rate.max(1));
        let steps = |micros: i64| (i128::from(micros) * i128::from(scale) / 1_000_000) as i64;
        // Packets are decoded in their order, and shown by their times.
        let mut shown: Vec<i64> = s.samples.iter().map(|p| p.time).collect();
        shown.sort_unstable();
        let decoded: Vec<i64> = shown.iter().map(|t| steps(t - shown[0])).collect();
        let last = match decoded.len() {
            0 | 1 => i64::from(scale) / 30,
            n => decoded[n - 1] - decoded[n - 2],
        };
        let durations: Vec<u32> =
            decoded.windows(2).map(|w| (w[1] - w[0]) as u32).chain([last as u32]).collect();
        let later: Vec<i64> =
            s.samples.iter().zip(&decoded).map(|(p, d)| steps(p.time - shown[0]) - d).collect();
        // No picture may be shown before it is decoded.
        let shift = -later.iter().copied().min().unwrap_or(0);
        let total: u64 = durations.iter().map(|d| u64::from(*d)).sum();
        let gap = ((shown[0] - begin) / 1000).max(0) as u32;
        let length = (total * 1000 / u64::from(scale)) as u32;

        let runs = |all: &mut dyn Iterator<Item = u32>| {
            let mut out: Vec<(u32, u32)> = Vec::new();
            for v in all {
                match out.last_mut() {
                    Some((count, value)) if *value == v => *count += 1,
                    _ => out.push((1, v)),
                }
            }
            let mut body = numbers(&[out.len() as u32]);
            body.extend(out.iter().flat_map(|(count, value)| numbers(&[*count, *value])));
            body
        };
        let mut stbl = full(b"stsd", 0, &[numbers(&[1]), entry(&s.track)?].concat());
        stbl.extend(full(b"stts", 0, &runs(&mut durations.iter().copied())));
        if later.iter().any(|l| *l != 0) {
            stbl.extend(full(b"ctts", 0, &runs(&mut later.iter().map(|l| (l + shift) as u32))));
        }
        if s.samples.iter().any(|p| !p.key) {
            let keys: Vec<u32> =
                s.samples.iter().enumerate().filter(|(_, p)| p.key).map(|(n, _)| n as u32 + 1).collect();
            stbl.extend(full(b"stss", 0, &[numbers(&[keys.len() as u32]), numbers(&keys)].concat()));
        }
        // One packet in each chunk.
        stbl.extend(full(b"stsc", 0, &numbers(&[1, 1, 1, 1])));
        let sizes: Vec<u32> = s.samples.iter().map(|p| p.size).collect();
        stbl.extend(full(b"stsz", 0, &[numbers(&[0, sizes.len() as u32]), numbers(&sizes)].concat()));
        let places: Vec<u8> = s.samples.iter().flat_map(|p| p.at.to_be_bytes()).collect();
        stbl.extend(full(b"co64", 0, &[numbers(&[sizes.len() as u32]), places].concat()));

        let media = if sound.is_some() { full(b"smhd", 0, &[0; 4]) } else { full(b"vmhd", 1, &[0; 8]) };
        let place = one(b"dinf", &full(b"dref", 0, &[numbers(&[1]), full(b"url ", 1, &[])].concat()));
        let minf = one(b"minf", &[media, place, one(b"stbl", &stbl)].concat());
        let (kind, name): (&[u8; 4], &[u8]) =
            if sound.is_some() { (b"soun", b"SoundHandle\0") } else { (b"vide", b"VideoHandle\0") };
        let handler = full(b"hdlr", 0, &[&[0; 4][..], kind, &[0; 12], name].concat());
        // The language is not known: "und".
        let head =
            full(b"mdhd", 0, &[numbers(&[0, 0, scale, total as u32]), vec![0x55, 0xc4, 0, 0]].concat());
        let mdia = one(b"mdia", &[head, handler, minf].concat());

        let picture = s.track.picture.unwrap_or_default();
        let mut head = numbers(&[0, 0, id, 0, length + gap, 0, 0, 0, 0]);
        if sound.is_some() {
            // Full volume.
            head[32..].copy_from_slice(&[1, 0, 0, 0]);
        }
        head.extend(numbers(&if sound.is_some() { UNITY } else { matrix(self.rotation) }));
        head.extend(numbers(&[(picture.width as u32) << 16, (picture.height as u32) << 16]));
        let mut out = full(b"tkhd", 7, &head);
        if gap > 0 || shift > 0 {
            let mut edits = Vec::new();
            if gap > 0 {
                edits.extend(numbers(&[gap, u32::MAX, 0x1_0000]));
            }
            edits.extend(numbers(&[length, shift as u32, 0x1_0000]));
            let count = edits.len() as u32 / 12;
            out.extend(one(b"edts", &full(b"elst", 0, &[numbers(&[count]), edits].concat())));
        }
        out.extend(mdia);
        Ok((one(b"trak", &out), length + gap))
    }
}

/// The units of the headers with a kind, without start codes.
fn units(config: &[Vec<u8>], kind: impl Fn(u8) -> bool) -> Vec<Vec<u8>> {
    config.iter().flat_map(|c| start_codes(c)).filter(|u| kind(u[0])).map(<[u8]>::to_vec).collect()
}

fn avc_header(config: &[Vec<u8>]) -> Result<Vec<u8>> {
    let first = units(config, |b| b & 31 == 7);
    let second = units(config, |b| b & 31 == 8);
    let sps =
        first.first().filter(|s| s.len() > 3).ok_or_else(|| BadMedia::new("H.264 without its headers"))?;
    let mut out = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe0 | first.len() as u8];
    for u in &first {
        out.extend((u.len() as u16).to_be_bytes());
        out.extend(u);
    }
    out.push(second.len() as u8);
    for u in &second {
        out.extend((u.len() as u16).to_be_bytes());
        out.extend(u);
    }
    Ok(out)
}

fn hevc_header(config: &[Vec<u8>]) -> Result<Vec<u8>> {
    let kinds = [32, 33, 34].map(|k| (k, units(config, |b| b >> 1 & 63 == k)));
    let sps = kinds[1]
        .1
        .first()
        .filter(|s| s.len() > 15)
        .ok_or_else(|| BadMedia::new("H.265 without its headers"))?;
    // The profile and the level stand in the header with a byte between them and its start.
    let mut out = vec![1];
    out.extend(&sps[3..15]);
    out.extend([0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
    for (kind, all) in kinds {
        out.push(0x80 | kind);
        out.extend((all.len() as u16).to_be_bytes());
        for u in all {
            out.extend((u.len() as u16).to_be_bytes());
            out.extend(u);
        }
    }
    Ok(out)
}

/// The box that names the kind of a stream.
fn entry(t: &Track) -> Result<Vec<u8>> {
    let first = t.config.first().cloned().unwrap_or_default();
    if let Some(s) = t.sound {
        let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        body.extend((s.channels as u16).to_be_bytes());
        body.extend([0, 16, 0, 0, 0, 0]);
        body.extend((s.rate.min(0xffff) << 16).to_be_bytes());
        return Ok(match t.codec {
            Some(Codec::Opus) => {
                let h = first.get(..19).ok_or_else(|| BadMedia::new("Opus without its header"))?;
                let facts = [0, h[9], h[11], h[10], h[15], h[14], h[13], h[12], h[17], h[16], h[18]];
                body.extend(one(b"dOps", &facts));
                one(b"Opus", &body)
            }
            Some(c @ (Codec::AmrNb | Codec::AmrWb)) => {
                body.extend(one(b"damr", b"bare\0\x81\xff\0\x01"));
                one(if c == Codec::AmrNb { b"samr" } else { b"sawb" }, &body)
            }
            _ => {
                let bits = t.bit_rate.unwrap_or(0);
                let inner = [&[5, first.len() as u8][..], &first].concat();
                let mut config = vec![0x40, 0x15, 0, 3, 0];
                config.extend(numbers(&[bits, bits]));
                config.extend(inner);
                let mut all = vec![0, 0, 0, 4, config.len() as u8];
                all.extend(config);
                all.extend([6, 1, 2]);
                body.extend(full(b"esds", 0, &[&[3, all.len() as u8][..], &all].concat()));
                one(b"mp4a", &body)
            }
        });
    }
    let p = t.picture.unwrap_or_default();
    let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
    body.extend([0; 16]);
    body.extend((p.width as u16).to_be_bytes());
    body.extend((p.height as u16).to_be_bytes());
    // 72 dots in an inch, one picture in each packet, and no name.
    body.extend(numbers(&[0x48_0000, 0x48_0000, 0]));
    body.extend([0, 1]);
    body.extend([0; 32]);
    body.extend([0, 0x18, 0xff, 0xff]);
    Ok(match t.codec {
        Some(Codec::H264) => {
            body.extend(one(b"avcC", &avc_header(&t.config)?));
            one(b"avc1", &body)
        }
        Some(Codec::H265) => {
            body.extend(one(b"hvcC", &hevc_header(&t.config)?));
            one(b"hvc1", &body)
        }
        Some(Codec::Vp9) => {
            body.extend(full(b"vpcC", 0x100_0000, &[0, 10, 0x82, 2, 2, 2, 0, 0]));
            one(b"vp09", &body)
        }
        _ => {
            body.extend(one(b"av1C", &first));
            one(b"av01", &body)
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::{Pictures, Sound, open};
    use super::*;

    impl Sink for Vec<u8> {
        fn write_at(&mut self, at: u64, data: &[u8]) -> std::io::Result<()> {
            let end = at as usize + data.len();
            if self.len() < end {
                self.resize(end, 0);
            }
            self[at as usize..end].copy_from_slice(data);
            Ok(())
        }
    }

    #[test]
    fn files_can_be_read_again() {
        let sps = [0, 0, 0, 1, 0x67, 0x64, 0, 31, 1, 2, 3];
        let pps = [0, 0, 0, 1, 0x68, 9];
        let video = Track {
            codec: Some(Codec::H264),
            config: vec![sps.to_vec(), pps.to_vec()],
            picture: Some(Pictures { width: 640, height: 360, ..Pictures::default() }),
            ..Track::default()
        };
        let sound = Track {
            codec: Some(Codec::Aac),
            config: vec![vec![0x12, 0x10]],
            sound: Some(Sound { rate: 44_100, channels: 2, ..Sound::default() }),
            ..Track::default()
        };
        let mut w = Mp4::new(Vec::new()).unwrap();
        w.rotation = 90;
        w.location = Some((48.8577, -2.295));
        assert_eq!((w.add(video).unwrap(), w.add(sound).unwrap()), (0, 1));
        // The third picture is shown before the second one.
        for (time, key) in [(1_000_000, true), (1_080_000, false), (1_040_000, false), (1_120_000, true)] {
            w.write(0, &[0, 0, 0, 1, if key { 0x65 } else { 0x41 }, (time / 40_000) as u8], time, key)
                .unwrap();
        }
        for n in 0..5 {
            w.write(1, &[n; 7], 1_100_000 + i64::from(n) * 23_220, true).unwrap();
        }
        let mut c = open(Arc::new(w.finish().unwrap())).unwrap();
        let t = c.tracks().to_vec();
        assert_eq!((t[0].codec, t[1].codec), (Some(Codec::H264), Some(Codec::Aac)));
        let p = t[0].picture.unwrap();
        assert_eq!((p.width, p.height, p.rotation), (640, 360, 90));
        assert_eq!(t[0].config, [sps.to_vec(), pps.to_vec()]);
        let s = t[1].sound.unwrap();
        assert_eq!((s.rate, s.channels, &t[1].config), (44_100, 2, &vec![vec![0x12, 0x10]]));
        assert_eq!(c.tags().location.as_deref(), Some("+48.8577-002.2950/"));
        let mut all = |n| {
            std::iter::from_fn(|| c.read(n).unwrap())
                .map(|p| (p.time / 1000, p.key, p.data))
                .collect::<Vec<_>>()
        };
        let unit = |kind, n| vec![0, 0, 0, 1, kind, n];
        let pictures = all(0);
        let times: Vec<_> = pictures.iter().map(|p| (p.0, p.1)).collect();
        assert_eq!(times, [(0, true), (80, false), (40, false), (120, true)]);
        assert_eq!((&pictures[0].2, &pictures[1].2), (&unit(0x65, 25), &unit(0x41, 27)));
        let sound = all(1);
        assert_eq!((sound.len(), sound[0].0, &sound[4].2), (5, 100, &vec![4; 7]));
    }
}
