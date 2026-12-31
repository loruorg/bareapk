//! MP4, M4A, MOV and 3GP.

mod boxes;
mod table;

use super::reader::{Bytes, Reader};
use super::{BadMedia, Container, Packet, Result, Seek, Tags, Track};
use boxes::{Box4, children};
pub use boxes::{avc_config, hevc_config};
use table::Place;

struct Stream {
    id: u32,
    /// Steps of time in a second.
    scale: u32,
    /// Steps that are taken from each time, because the file begins later or in the middle of a packet.
    shift: i64,
    length_size: usize,
    places: Vec<Place>,
    next: usize,
    defaults: table::Defaults,
}

pub struct File {
    reader: Reader,
    tracks: Vec<Track>,
    streams: Vec<Stream>,
    tags: Tags,
    /// Where the next part of a file in parts is looked for, if it is one.
    parts: Option<u64>,
    has_pictures: bool,
}

impl File {
    pub fn open(mut r: Reader) -> Result<File> {
        let (mut at, mut found) = (0, None);
        while let Some(b) = boxes::at(&mut r, at)? {
            if b.name == *b"moov" {
                found = Some(b);
                break;
            }
            at = b.end;
        }
        let moov = found.ok_or_else(|| BadMedia::new("an MP4 file without a list of streams"))?;
        let block = r.exactly(moov.start, (moov.end - moov.start) as usize)?;
        let mut file = File {
            reader: r,
            tracks: Vec::new(),
            streams: Vec::new(),
            tags: Tags::default(),
            parts: None,
            has_pictures: false,
        };
        let movie_scale = children(&block).find(|b| b.0 == *b"mvhd").map_or(1000, |b| {
            Bytes(b.1.get(if b.1.first() == Some(&1) { 20 } else { 12 }..).unwrap_or_default()).u32()
        });
        file.tags.made = children(&block).find(|b| b.0 == *b"mvhd").and_then(|b| boxes::made(b.1));
        for (_, b) in children(&block).filter(|b| b.0 == *b"trak") {
            if let Some((track, stream)) = boxes::track(b, movie_scale.max(1)) {
                file.has_pictures |= track.picture.is_some();
                file.tracks.push(track);
                file.streams.push(stream);
            }
        }
        for (name, b) in children(&block) {
            match &name {
                b"udta" => boxes::texts(b, &mut file.tags),
                b"mvex" => {
                    // Its packets come in parts behind the list of streams.
                    file.parts = Some(moov.end);
                    for (_, d) in children(b).filter(|d| d.0 == *b"trex") {
                        let mut d = Bytes(d.get(4..).unwrap_or_default());
                        let id = d.u32();
                        d.u32();
                        let defaults = table::Defaults { duration: d.u32(), size: d.u32(), flags: d.u32() };
                        if let Some(s) = file.streams.iter_mut().find(|s| s.id == id) {
                            s.defaults = defaults;
                        }
                    }
                }
                _ => {}
            }
        }
        if file.tracks.is_empty() {
            return Err(BadMedia::new("an MP4 file without streams"));
        }
        for (track, stream) in file.tracks.iter_mut().zip(&file.streams) {
            track.longest = stream.places.iter().map(|p| p.size as usize).max().unwrap_or(0) + 64;
            let duration = track.duration.unwrap_or(0);
            if let Some(p) = track.picture.as_mut().filter(|_| duration > 0 && !stream.places.is_empty()) {
                p.rate = Some((stream.places.len() as f64 * 1e6 / duration as f64) as f32);
            }
            let bytes: u64 = stream.places.iter().map(|p| u64::from(p.size)).sum();
            if duration > 0 && bytes > 0 {
                track.bit_rate = Some((bytes as i128 * 8_000_000 / i128::from(duration)) as u32);
            }
        }
        Ok(file)
    }

    /// Reads the list of the next part. False when there is none.
    fn load_part(&mut self) -> Result<bool> {
        while let Some(at) = self.parts {
            let Some(b) = boxes::at(&mut self.reader, at)? else {
                self.parts = None;
                break;
            };
            self.parts = Some(b.end);
            if b.name == *b"moof" {
                let block = self.reader.exactly(b.start, (b.end - b.start) as usize)?;
                for (_, traf) in children(&block).filter(|b| b.0 == *b"traf") {
                    table::read_part(traf, at, &mut self.streams);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn time(&self, track: usize, n: usize) -> i64 {
        let s = &self.streams[track];
        (i128::from(s.places[n].shown() - s.shift) * 1_000_000 / i128::from(s.scale)) as i64
    }

    fn check(&self, track: usize) -> Result<()> {
        if track < self.streams.len() { Ok(()) } else { Err(BadMedia(format!("there is no stream {track}"))) }
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        if self.has_pictures { "video/mp4" } else { "audio/mp4" }
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn tags(&self) -> Tags {
        self.tags.clone()
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        self.check(track)?;
        while self.streams[track].next >= self.streams[track].places.len() {
            if !self.load_part()? {
                return Ok(None);
            }
        }
        let n = self.streams[track].next;
        let Place { at, size, key, .. } = self.streams[track].places[n];
        let mut data = self.reader.exactly(at, size as usize)?;
        let s = &mut self.streams[track];
        s.next += 1;
        if s.length_size > 0 {
            data = crate::codec::to_start_codes(&data, s.length_size)
                .ok_or_else(|| BadMedia::new("a packet with wrong lengths"))?;
        }
        Ok(Some(Packet { time: self.time(track, n), key, data }))
    }

    fn seek(&mut self, track: usize, time: i64, how: Seek) -> Result<Option<i64>> {
        self.check(track)?;
        loop {
            let last = self.streams[track].places.len().checked_sub(1);
            if last.is_some_and(|n| self.time(track, n) >= time) || !self.load_part()? {
                break;
            }
        }
        let keys = || (0..self.streams[track].places.len()).filter(|n| self.streams[track].places[*n].key);
        let before = keys().rfind(|n| self.time(track, *n) <= time);
        let after = keys().find(|n| self.time(track, *n) >= time);
        let found = match how {
            Seek::Before => before.or(after),
            Seek::After => after,
            Seek::Closest => match (before, after) {
                (Some(b), Some(a)) => {
                    Some(if time - self.time(track, b) <= self.time(track, a) - time { b } else { a })
                }
                (b, a) => b.or(a),
            },
        };
        self.streams[track].next = found.unwrap_or(self.streams[track].places.len());
        Ok(found.map(|n| self.time(track, n)))
    }
}

/// The box around a place, for the parts of this module.
type Part<'a> = (Box4, &'a [u8]);
