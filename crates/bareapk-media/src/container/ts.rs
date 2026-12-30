//! MPEG transport streams, as television and HLS have them: packets of the same length, each with the number of its stream.

use std::collections::VecDeque;

use super::reader::Reader;
use super::{BadMedia, Container, Packet, Pictures, Result, Seek, Sound, Track, aac, mp3};
use crate::codec::{Codec, h264, h265, start_codes};

const SIZE: usize = 188;
const SYNC: u8 = 0x47;
/// Discs have a time of four bytes in front of each packet.
const SKIPS: [usize; 2] = [0, 4];
/// The first times and headers of all streams are looked for in this much of the file, and the last times at its end.
const START: u64 = 4 << 20;
const END: u64 = 1 << 20;
/// Times have this many bits, and steps of 1/90 ms.
const WRAP: i64 = 1 << 33;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Aac,
    Mp3,
    H264,
    H265,
    /// There is no decoder for it, but it has a name.
    Other(&'static str),
}

impl Kind {
    fn new(number: u8) -> Option<Kind> {
        Some(match number {
            0x02 => Kind::Other("video/mpeg2"),
            0x03 | 0x04 => Kind::Mp3,
            0x0f => Kind::Aac,
            0x1b => Kind::H264,
            0x24 => Kind::H265,
            0x81 => Kind::Other("audio/ac3"),
            0x87 => Kind::Other("audio/eac3"),
            _ => return None,
        })
    }

    fn codec(self) -> Option<Codec> {
        Some(match self {
            Kind::Aac => Codec::Aac,
            Kind::Mp3 => Codec::Mp3,
            Kind::H264 => Codec::H264,
            Kind::H265 => Codec::H265,
            Kind::Other(_) => return None,
        })
    }
}

/// One packet of the file.
struct Part {
    pid: u16,
    /// A block begins here.
    begins: bool,
    /// A decoder can start here.
    key: bool,
    data: Vec<u8>,
}

/// What belongs to one time: a picture, or some frames of sound.
struct Block {
    time: Option<i64>,
    key: bool,
    /// Its length, when the block says it.
    size: Option<usize>,
    data: Vec<u8>,
}

impl Block {
    /// Reads the header in the first part of a block.
    fn new(part: &Part) -> Option<Block> {
        let d = &part.data;
        if !d.starts_with(&[0, 0, 1]) || d.len() < 9 {
            return None;
        }
        let head = 9 + usize::from(d[8]);
        let time = d.get(9..14).filter(|_| d[7] & 0x80 != 0).map(|t| {
            let part = |n: usize| i64::from(t[n]);
            (part(0) >> 1 & 7) << 30 | part(1) << 22 | (part(2) >> 1) << 15 | part(3) << 7 | part(4) >> 1
        });
        let size = usize::from(d[4]) << 8 | usize::from(d[5]);
        Some(Block {
            time,
            key: part.key,
            size: (size + 6).checked_sub(head).filter(|_| size > 0),
            data: d.get(head..).unwrap_or_default().to_vec(),
        })
    }

    fn is_whole(&self) -> bool {
        self.size.is_some_and(|s| self.data.len() >= s)
    }
}

struct Stream {
    pid: u16,
    kind: Kind,
    /// Where this stream goes on.
    at: u64,
    open: Option<Block>,
    /// The start of a frame of sound that ends in the next block.
    rest: Vec<u8>,
    /// When the next frame of sound is heard.
    next: i64,
    ready: VecDeque<Packet>,
    over: bool,
}

pub struct File {
    reader: Reader,
    /// Bytes from one packet to the next, and those in front of each.
    step: u64,
    skip: u64,
    tracks: Vec<Track>,
    streams: Vec<Stream>,
    /// The time that counts as zero.
    first: i64,
}

/// Bytes in front of each packet.
fn form(head: &[u8]) -> Option<usize> {
    let fits = |skip: &usize| {
        let mut places = (0..5).map(|n| head.get(n * (SIZE + skip) + skip));
        // A short file has fewer of them, but one is not enough to be sure.
        head.len() > 2 * SIZE && places.all(|b| b.is_none_or(|b| *b == SYNC))
    };
    SKIPS.into_iter().find(fits)
}

pub fn is_here(head: &[u8]) -> bool {
    form(head).is_some()
}

/// Steps of 1/90 ms from one time to another, which can be before it.
fn steps(from: i64, to: i64) -> i64 {
    let d = (to - from).rem_euclid(WRAP);
    if d >= WRAP / 2 { d - WRAP } else { d }
}

fn micros(steps: i64) -> i64 {
    steps * 100 / 9
}

/// The units of a picture without those that only separate pictures, and whether a decoder can start with it.
fn units(kind: Kind, data: &[u8]) -> (Vec<u8>, bool) {
    let (mut out, mut key) = (Vec::with_capacity(data.len() + 16), false);
    for u in start_codes(data) {
        let (separates, starts) = match kind {
            Kind::H264 => (u[0] & 31 == 9, u[0] & 31 == 5),
            _ => (u[0] >> 1 & 63 == 35, matches!(u[0] >> 1 & 63, 16..=21)),
        };
        key |= starts;
        if !separates {
            out.extend([0, 0, 0, 1]);
            out.extend(u);
        }
    }
    (out, key)
}

impl Stream {
    /// Makes packets of the block that is complete. `first` is the time that counts as zero.
    fn finish(&mut self, first: i64) {
        let Some(block) = self.open.take() else { return };
        let time = block.time.map(|t| micros(steps(first, t)));
        match self.kind {
            Kind::H264 | Kind::H265 => {
                let (data, key) = units(self.kind, &block.data);
                self.next = time.unwrap_or(self.next);
                if !data.is_empty() {
                    self.ready.push_back(Packet { time: self.next, key: key || block.key, data });
                }
            }
            Kind::Aac | Kind::Mp3 => self.frames(&block.data, time),
            Kind::Other(_) => {
                self.next = time.unwrap_or(self.next);
                self.ready.push_back(Packet { time: self.next, key: true, data: block.data });
            }
        }
    }

    fn frames(&mut self, data: &[u8], mut time: Option<i64>) {
        let old = self.rest.len();
        self.rest.extend_from_slice(data);
        let mut at = 0;
        while let Some(rest) = self.rest.get(at..).filter(|r| r.len() >= aac::HEAD) {
            let measure = if self.kind == Kind::Aac { aac::measure } else { mp3::measure };
            let Some((size, head, micros)) = measure(rest) else {
                // Something else lies between the frames.
                at += 1;
                continue;
            };
            let Some(frame) = rest.get(head..size) else { break };
            // The time belongs to the first frame that begins in the block.
            if at >= old
                && let Some(t) = time.take()
            {
                self.next = t;
            }
            self.ready.push_back(Packet { time: self.next, key: true, data: frame.to_vec() });
            self.next += micros;
            at += size;
        }
        self.rest.drain(..at.min(self.rest.len()));
    }
}

impl File {
    pub fn open(r: Reader) -> Result<File> {
        let mut file = File::begin(r)?;
        let duration = file.length()?;
        file.tracks.iter_mut().for_each(|t| t.duration = duration);
        Ok(file)
    }

    /// The same without a look at the end, for a part of a longer film.
    pub fn begin(mut r: Reader) -> Result<File> {
        let head = r.up_to(0, 5 * (SIZE + 4))?;
        let skip = form(&head).ok_or_else(|| BadMedia::new("no transport stream"))? as u64;
        let mut file = File {
            reader: r,
            step: SIZE as u64 + skip,
            skip,
            tracks: Vec::new(),
            streams: Vec::new(),
            first: 0,
        };
        let programs = file.section(0)?;
        // Number zero is for the network. The last four bytes are a check sum.
        let entries = programs.get(8..programs.len() - 4).unwrap_or_default().as_chunks::<4>().0;
        let program = entries.iter().find(|e| e[..2] != [0, 0]);
        let program = program.ok_or_else(|| BadMedia::new("a transport stream without programs"))?;
        let program = u16::from(program[2] & 31) << 8 | u16::from(program[3]);
        let list = file.section(program)?;
        let length =
            |at: usize| list.get(at..at + 2).map(|b| usize::from(b[0] & 15) << 8 | usize::from(b[1]));
        let mut at = 12 + length(10).unwrap_or(0);
        while at + 5 <= list.len().saturating_sub(4) {
            let pid = u16::from(list[at + 1] & 31) << 8 | u16::from(list[at + 2]);
            if let Some(kind) = Kind::new(list[at]) {
                file.streams.push(Stream {
                    pid,
                    kind,
                    at: 0,
                    open: None,
                    rest: Vec::new(),
                    next: 0,
                    ready: VecDeque::new(),
                    over: false,
                });
            }
            at += 5 + length(at + 3).unwrap_or(0);
        }
        file.first = file.earliest()?;
        for n in 0..file.streams.len() {
            // The first packets tell what the stream is like. Pictures say it only where a decoder can start.
            let waits = |s: &Stream| {
                let is_known = |p: &Packet| p.key || !matches!(s.kind, Kind::H264 | Kind::H265);
                !s.ready.iter().any(is_known) && !s.over && s.at < START
            };
            while waits(&file.streams[n]) {
                file.advance(n)?;
            }
            let track = file.track(n)?;
            file.tracks.push(track);
        }
        // A stream that the list names can have no packets.
        let mut has_packets = file.streams.iter().map(|s| !s.ready.is_empty()).collect::<VecDeque<_>>();
        file.tracks.retain(|_| has_packets.pop_front().unwrap_or(false));
        file.streams.retain(|s| !s.ready.is_empty());
        if file.tracks.is_empty() {
            return Err(BadMedia::new("a transport stream without streams"));
        }
        Ok(file)
    }

    /// The packet at a place. `None` at the end.
    fn part(&mut self, at: u64) -> Result<Option<Part>> {
        let b = self.reader.up_to(at + self.skip, SIZE)?;
        if b.len() < SIZE {
            return Ok(None);
        }
        let (mut start, mut key) = (4, false);
        if b[3] & 0x20 != 0 {
            key = b[4] > 0 && b[5] & 0x40 != 0;
            start = 5 + usize::from(b[4]);
        }
        // A packet that is damaged, encrypted or without content belongs to nobody.
        let good = b[0] == SYNC && b[1] & 0x80 == 0 && b[3] >> 6 == 0 && b[3] & 0x10 != 0 && start < SIZE;
        Ok(Some(Part {
            pid: if good { u16::from(b[1] & 31) << 8 | u16::from(b[2]) } else { 0x1fff },
            begins: b[1] & 0x40 != 0,
            key,
            data: if good { b[start..].to_vec() } else { Vec::new() },
        }))
    }

    /// The first table of a stream.
    fn section(&mut self, pid: u16) -> Result<Vec<u8>> {
        let (mut at, mut table) = (0, Vec::new());
        while at < START {
            let Some(part) = self.part(at)? else { break };
            at += self.step;
            if part.pid != pid || (table.is_empty() && !part.begins) {
                continue;
            }
            // The first byte is the distance to the table.
            let start = if table.is_empty() { 1 + usize::from(part.data[0]) } else { 0 };
            table.extend_from_slice(part.data.get(start..).unwrap_or_default());
            let size = table.get(1..3).map(|b| 3 + (usize::from(b[0] & 15) << 8 | usize::from(b[1])));
            if let Some(size) = size.filter(|s| table.len() >= *s) {
                table.truncate(size);
                return Ok(table);
            }
        }
        Err(BadMedia::new("a transport stream without its tables"))
    }

    /// The first time of all streams.
    fn earliest(&mut self) -> Result<i64> {
        let (mut at, mut seen) = (0, vec![None; self.streams.len()]);
        while at < START && seen.iter().any(Option::is_none) {
            let Some(part) = self.part(at)? else { break };
            at += self.step;
            if part.begins
                && let Some(n) = self.streams.iter().position(|s| s.pid == part.pid)
                && let Some(time) = Block::new(&part).and_then(|b| b.time)
            {
                // Pictures can be shown in another order.
                seen[n] = Some(seen[n].map_or(time, |old| if steps(old, time) < 0 { time } else { old }));
            }
        }
        let times = seen.into_iter().flatten();
        Ok(times.reduce(|a, b| if steps(a, b) < 0 { b } else { a }).unwrap_or(0))
    }

    /// How long the file is, in microseconds. Nobody knows that of a live stream.
    fn length(&mut self) -> Result<Option<i64>> {
        let Some(size) = self.reader.size() else { return Ok(None) };
        let mut at = size.saturating_sub(END) / self.step * self.step;
        let mut last = 0;
        while let Some(part) = self.part(at)? {
            at += self.step;
            if part.begins
                && self.streams.iter().any(|s| s.pid == part.pid)
                && let Some(time) = Block::new(&part).and_then(|b| b.time)
            {
                last = last.max(micros(steps(self.first, time)));
            }
        }
        Ok(Some(last))
    }

    /// Reads one packet of the file for a stream.
    fn advance(&mut self, n: usize) -> Result<()> {
        let part = self.part(self.streams[n].at)?;
        let (first, step) = (self.first, self.step);
        let s = &mut self.streams[n];
        let Some(part) = part else {
            s.finish(first);
            s.over = true;
            return Ok(());
        };
        s.at += step;
        if part.pid != s.pid {
            return Ok(());
        }
        if part.begins {
            s.finish(first);
            s.open = Block::new(&part);
        } else if let Some(block) = &mut s.open {
            block.data.extend_from_slice(&part.data);
        }
        if s.open.as_ref().is_some_and(Block::is_whole) {
            s.finish(first);
        }
        Ok(())
    }

    fn track(&mut self, n: usize) -> Result<Track> {
        let s = &self.streams[n];
        let codec = s.kind.codec();
        let mut track = Track {
            codec,
            mime: match s.kind {
                Kind::Other(name) => name.into(),
                _ => codec.map(Codec::mime).unwrap_or_default().into(),
            },
            longest: 1 << 20,
            is_default: true,
            ..Track::default()
        };
        match s.kind {
            Kind::H264 | Kind::H265 => {
                let is_header = |u: &&[u8]| match s.kind {
                    Kind::H264 => matches!(u[0] & 31, 7 | 8),
                    _ => matches!(u[0] >> 1 & 63, 32..=34),
                };
                let first = s.ready.iter().find(|p| p.key).map_or(&[][..], |p| &p.data);
                let headers: Vec<&[u8]> = start_codes(first).filter(is_header).collect();
                let size = headers.iter().find_map(|u| match s.kind {
                    Kind::H264 => h264::Header::read(u).map(|h| (h.width, h.height)),
                    _ => h265::size(u),
                });
                let (width, height) = size.unwrap_or_default();
                track.picture = Some(Pictures { width, height, ..Pictures::default() });
                track.config = headers.iter().map(|u| [&[0, 0, 0, 1][..], *u].concat()).collect();
            }
            Kind::Aac | Kind::Mp3 => {
                // The header of the first frame lies in the block, and not in the packet.
                let mut at = 0;
                while at < START
                    && let Some(part) = self.part(at)?
                {
                    at += self.step;
                    let s = &self.streams[n];
                    let block = if part.pid == s.pid && part.begins { Block::new(&part) } else { None };
                    let facts = block.and_then(|b| {
                        let read = if s.kind == Kind::Aac { aac::facts } else { mp3::facts };
                        (0..b.data.len()).find_map(|at| read(&b.data[at..]))
                    });
                    if let Some((config, rate, channels)) = facts {
                        track.config = config;
                        track.sound = Some(Sound { rate, channels, ..Sound::default() });
                        break;
                    }
                }
            }
            Kind::Other(_) => {}
        }
        Ok(track)
    }

    /// Goes to a place of the file, for one stream.
    fn go(&mut self, n: usize, at: u64) {
        let s = &mut self.streams[n];
        (s.at, s.open, s.over) = (at, None, false);
        s.ready.clear();
        s.rest.clear();
    }

    /// Reads on until there is a packet.
    fn load(&mut self, n: usize) -> Result<()> {
        while self.streams[n].ready.is_empty() && !self.streams[n].over {
            self.advance(n)?;
        }
        Ok(())
    }

    /// The first time of a stream behind a place.
    fn time_at(&mut self, n: usize, at: u64) -> Result<Option<i64>> {
        self.go(n, at);
        self.load(n)?;
        Ok(self.streams[n].ready.front().map(|p| p.time))
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        "video/mp2ts"
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        if track >= self.streams.len() {
            return Err(BadMedia(format!("there is no stream {track}")));
        }
        self.load(track)?;
        Ok(self.streams[track].ready.pop_front())
    }

    fn seek(&mut self, track: usize, time: i64, how: Seek) -> Result<Option<i64>> {
        if track >= self.streams.len() {
            return Err(BadMedia(format!("there is no stream {track}")));
        }
        // Halves the file until the place is near, because it has no list of times.
        let (mut low, mut high) = (0, self.reader.size().unwrap_or(0) / self.step);
        while high - low > 1000 {
            let middle = low + (high - low) / 2;
            match self.time_at(track, middle * self.step)? {
                Some(t) if t <= time => low = middle,
                _ => high = middle,
            }
        }
        // The start before the time can be far away.
        let mut back = 4000;
        loop {
            let from = low.saturating_sub(back);
            self.go(track, from * self.step);
            let (mut before, mut after) = (None, None);
            loop {
                self.load(track)?;
                let Some(p) = self.streams[track].ready.front() else { break };
                let (t, key) = (p.time, p.key);
                if key && t <= time {
                    before = Some(t);
                } else if key {
                    after = Some(t);
                }
                if after.is_some() || (t > time + 10_000_000 && before.is_some()) {
                    break;
                }
                self.streams[track].ready.pop_front();
            }
            if before.is_none() && from > 0 {
                back *= 8;
                continue;
            }
            let found = match how {
                Seek::Before => before.or(after),
                Seek::After => before.filter(|b| *b == time).or(after),
                Seek::Closest => match (before, after) {
                    (Some(b), Some(a)) => Some(if time - b <= a - time { b } else { a }),
                    (b, a) => b.or(a),
                },
            };
            let Some(found) = found else {
                self.streams[track].over = true;
                self.streams[track].ready.clear();
                return Ok(None);
            };
            self.go(track, from * self.step);
            loop {
                self.load(track)?;
                match self.streams[track].ready.front() {
                    Some(p) if p.key && p.time == found => return Ok(Some(found)),
                    Some(_) => _ = self.streams[track].ready.pop_front(),
                    None => return Ok(None),
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;

    use super::super::open;
    use super::*;

    /// A block in packets of the file. Each stream counts its own.
    fn put(out: &mut Vec<u8>, pid: u16, body: &[u8], count: &mut u8) {
        let mut rest = body;
        let mut begins = true;
        while !rest.is_empty() {
            let room = SIZE - 4;
            let take = rest.len().min(room);
            out.extend([SYNC, (pid >> 8) as u8 | if begins { 0x40 } else { 0 }, pid as u8]);
            // What is missing in the last packet becomes a field in front of the content.
            let missing = room - take;
            out.push(if missing > 0 { 0x30 } else { 0x10 } | *count & 15);
            *count = count.wrapping_add(1);
            if missing > 0 {
                out.push(missing as u8 - 1);
                if missing > 1 {
                    out.push(0);
                    out.extend(std::iter::repeat_n(0xff, missing - 2));
                }
            }
            let (part, after) = rest.split_at(take);
            out.extend(part);
            (rest, begins) = (after, false);
        }
    }

    fn block(kind: u8, time: i64, data: &[u8]) -> Vec<u8> {
        let t = time & (WRAP - 1);
        let size = if kind == 0xc0 { data.len() as u16 + 8 } else { 0 };
        let mut out = vec![0, 0, 1, kind, (size >> 8) as u8, size as u8, 0x80, 0x80, 5];
        out.extend([
            0x21 | (t >> 29) as u8 & 14,
            (t >> 22) as u8,
            (t >> 14) as u8 | 1,
            (t >> 7) as u8,
            (t << 1) as u8 | 1,
        ]);
        out.extend(data);
        out
    }

    /// A film with 25 pictures in a second and sound. `start` is its first time in steps, and `number` is in each picture.
    pub fn film(start: i64, seconds: i64, number: u8) -> Vec<u8> {
        let mut out = Vec::new();
        let mut counts = [0; 3];
        let table = |body: &[u8]| [&[0][..], body, &[0; 4]].concat();
        put(&mut out, 0, &table(&[0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xe1, 0]), &mut counts[0]);
        let list =
            [2, 0xb0, 23, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0, 0x0f, 0xe1, 2, 0xf0, 0];
        put(&mut out, 0x100, &table(&list), &mut counts[0]);
        // 1024 frames at 48 kHz in 107 bytes.
        let sound = [&[0xff, 0xf1, 0x4c, 0x80, 0x0d, 0x7f, 0xfc][..], &[number; 100]].concat();
        for n in 0..seconds * 25 {
            let time = start + n * 3600;
            let mut picture = vec![0, 0, 0, 1, 9, 0xf0];
            if n % 25 == 0 {
                // 64 x 48 pixels.
                picture.extend([
                    0, 0, 0, 1, 0x67, 0x42, 0, 0x0a, 0xf8, 0x8f, 0x20, 0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80,
                ]);
            }
            picture.extend([0, 0, 0, 1, if n % 25 == 0 { 0x65 } else { 0x41 }, n as u8 | 1, number | 1]);
            picture.extend([0x55; 400]);
            put(&mut out, 0x101, &block(0xe0, time, &picture), &mut counts[1]);
            if n % 8 == 0 {
                // 15 frames last as long as 8 pictures.
                put(&mut out, 0x102, &block(0xc0, time, &sound.repeat(15)), &mut counts[2]);
            }
        }
        out
    }

    #[test]
    fn a_film_has_its_times() {
        // The times of the file start again in the middle of it.
        let mut f = open(Arc::new(film(WRAP - 90_000 * 3, 10, 7))).unwrap();
        assert_eq!(f.mime(), "video/mp2ts");
        let t = f.tracks().to_vec();
        assert_eq!((t[0].codec, t[1].codec), (Some(Codec::H264), Some(Codec::Aac)));
        assert_eq!(t[0].picture.map(|p| (p.width, p.height)), Some((64, 48)));
        assert_eq!((t[0].config.len(), &t[1].config), (2, &vec![vec![0x11, 0x90]]));
        assert_eq!(t[1].sound.map(|s| (s.rate, s.channels)), Some((48_000, 2)));
        assert_eq!(t[0].duration, Some(9_960_000));
        let mut all = |n| std::iter::from_fn(|| f.read(n).unwrap()).collect::<Vec<_>>();
        let (pictures, sound) = (all(0), all(1));
        assert_eq!((pictures.len(), sound.len()), (250, 480));
        assert_eq!((pictures[100].time, pictures[100].key, pictures[101].key), (4_000_000, true, false));
        // Without the unit that separates pictures.
        assert!(pictures[101].data.starts_with(&[0, 0, 0, 1, 0x41, 101, 7, 0x55]));
        assert_eq!((sound[1].time, sound[1].data.len()), (21_333, 100));
        assert!((sound[479].time - 479 * 21_333).abs() < 400);
    }

    #[test]
    fn jumps_find_the_starts() {
        let mut f = open(Arc::new(film(500, 60, 1))).unwrap();
        for (time, how, found) in [
            (31_500_000, Seek::Before, 31_000_000),
            (31_500_000, Seek::After, 32_000_000),
            (31_700_000, Seek::Closest, 32_000_000),
            (0, Seek::Before, 0),
            (59_000_000, Seek::After, 59_000_000),
        ] {
            assert_eq!(f.seek(0, time, how).unwrap(), Some(found), "{time} {how:?}");
            assert_eq!(f.read(0).unwrap().map(|p| (p.time, p.key)), Some((found, true)));
        }
        let sound = f.seek(1, 31_500_000, Seek::Before).unwrap().unwrap();
        assert!((31_478_000..=31_500_000).contains(&sound), "{sound}");
    }

    #[test]
    fn times_go_around() {
        assert_eq!((steps(10, 5), steps(WRAP - 5, 10), steps(0, 100)), (-5, 15, 100));
        assert!(!is_here(&[SYNC; 100]) && is_here(&film(0, 1, 0)));
    }
}
