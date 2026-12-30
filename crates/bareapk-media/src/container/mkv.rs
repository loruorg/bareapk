//! Matroska and WebM.

use std::collections::VecDeque;

use super::ebml::{self, Element, UNKNOWN, float, inside, text, unsigned};
use super::reader::Reader;
use super::{BadMedia, Container, Packet, Pictures, Result, Seek, Sound, Tags, Track, mp4, ogg};
use crate::codec::{Codec, Colors};
use crate::pcm::Sample;

const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_a966;
const TRACKS: u32 = 0x1654_ae6b;
const CUES: u32 = 0x1c53_bb6b;
const TAGS: u32 = 0x1254_c367;
const SEEK_HEAD: u32 = 0x114d_9b74;
const CLUSTER: u32 = 0x1f43_b675;
const CLUSTER_TIME: u32 = 0xe7;
const BLOCK_GROUP: u32 = 0xa0;
const BLOCK: u32 = 0xa1;
const SIMPLE_BLOCK: u32 = 0xa3;
const REFERENCE: u32 = 0xfb;

struct Stream {
    number: u64,
    /// Bytes that each packet has in common, and that the file leaves out.
    prefix: Vec<u8>,
    /// Bytes of the length in front of each unit, for H.264 and H.265.
    length_size: usize,
    /// Nanoseconds of a packet, for blocks with several.
    packet_time: u64,
    /// Where this stream goes on: a place in the file, and the time of the cluster around it.
    at: u64,
    cluster_time: i64,
    cluster_end: u64,
    ready: VecDeque<Packet>,
    over: bool,
}

pub struct File {
    reader: Reader,
    web: bool,
    tracks: Vec<Track>,
    streams: Vec<Stream>,
    tags: Tags,
    /// Nanoseconds of a step of time.
    scale: u64,
    first: u64,
    end: u64,
    /// Time and place of clusters with a start for the decoder, by stream.
    cues: Vec<(i64, u64, u64)>,
}

impl File {
    pub fn open(mut r: Reader) -> Result<File> {
        let head = ebml::at(&mut r, 0)?.ok_or_else(|| BadMedia::new("a Matroska file without a head"))?;
        let web = inside(&ebml::content(&mut r, &head)?).any(|(id, b)| id == 0x4282 && b == b"webm");
        let segment = ebml::at(&mut r, head.end())?
            .filter(|s| s.id == SEGMENT)
            .ok_or_else(|| BadMedia::new("a Matroska file without content"))?;
        let end = r.size().map_or(segment.end(), |s| s.min(segment.end()));
        let mut file = File {
            reader: r,
            web,
            tracks: Vec::new(),
            streams: Vec::new(),
            tags: Tags::default(),
            scale: 1_000_000,
            first: 0,
            end,
            cues: Vec::new(),
        };
        let (mut at, mut length, mut later) = (segment.start, None, Vec::new());
        while at < end {
            let Some(e) = ebml::at(&mut file.reader, at)? else { break };
            match e.id {
                CLUSTER => {
                    file.first = at;
                    break;
                }
                SEEK_HEAD => {
                    for (_, entry) in inside(&ebml::content(&mut file.reader, &e)?) {
                        let find = |want| inside(entry).find(|(id, _)| *id == want).map(|(_, b)| unsigned(b));
                        if let (Some(id), Some(place)) = (find(0x53ab), find(0x53ac)) {
                            later.push((id as u32, segment.start + place));
                        }
                    }
                }
                _ => file.header(&e, &mut length)?,
            }
            at = e.end();
        }
        // Parts behind the content are named at its start.
        for (id, place) in later {
            if matches!(id, CUES | TAGS)
                && place > file.first
                && place < end
                && let Some(e) = ebml::at(&mut file.reader, place)?.filter(|e| e.id == id)
            {
                file.header(&e, &mut length)?;
            }
        }
        if file.tracks.is_empty() || file.first == 0 {
            return Err(BadMedia::new("a Matroska file without streams"));
        }
        for t in &mut file.tracks {
            t.duration = length.map(|l| (l * file.scale as f64 / 1000.0) as i64);
        }
        for s in &mut file.streams {
            s.at = file.first;
        }
        for c in &mut file.cues {
            c.2 += segment.start;
        }
        Ok(file)
    }

    fn header(&mut self, e: &Element, length: &mut Option<f64>) -> Result<()> {
        if !matches!(e.id, INFO | TRACKS | CUES | TAGS) {
            return Ok(());
        }
        let block = ebml::content(&mut self.reader, e)?;
        match e.id {
            INFO => {
                for (id, b) in inside(&block) {
                    match id {
                        0x2a_d7b1 => self.scale = unsigned(b).max(1),
                        0x4489 => *length = Some(float(b)),
                        0x7ba9 => self.tags.title = Some(text(b)),
                        _ => {}
                    }
                }
            }
            TRACKS => {
                for (_, entry) in inside(&block).filter(|(id, _)| *id == 0xae) {
                    if let Some((track, stream)) = track(entry) {
                        self.tracks.push(track);
                        self.streams.push(stream);
                    }
                }
            }
            CUES => {
                for (_, point) in inside(&block).filter(|(id, _)| *id == 0xbb) {
                    let time =
                        inside(point).find(|(id, _)| *id == 0xb3).map_or(0, |(_, b)| unsigned(b) as i64);
                    for (_, place) in inside(point).filter(|(id, _)| *id == 0xb7) {
                        let find = |want| inside(place).find(|(id, _)| *id == want).map(|(_, b)| unsigned(b));
                        if let (Some(number), Some(at)) = (find(0xf7), find(0xf1)) {
                            self.cues.push((time, number, at));
                        }
                    }
                }
            }
            _ => {
                for (_, tag) in inside(&block).filter(|(id, _)| *id == 0x7373) {
                    for (_, one) in inside(tag).filter(|(id, _)| *id == 0x67c8) {
                        let find = |want| inside(one).find(|(id, _)| *id == want).map(|(_, b)| text(b));
                        let (name, value) = (find(0x45a3).unwrap_or_default(), find(0x4487));
                        match name.to_ascii_uppercase().as_str() {
                            "TITLE" => self.tags.title = value,
                            "ARTIST" => self.tags.artist = value,
                            "ALBUM" => self.tags.album = value,
                            "GENRE" => self.tags.genre = value,
                            "COMPOSER" => self.tags.composer = value,
                            "DATE" | "DATE_RELEASED" => self.tags.date = value,
                            "PART_NUMBER" => self.tags.track_number = value,
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn time(&self, steps: i64) -> i64 {
        (i128::from(steps) * i128::from(self.scale) / 1000) as i64
    }

    /// Reads on until the stream has a packet. Those of other streams are read again when somebody asks for them.
    fn load(&mut self, n: usize) -> Result<()> {
        while self.streams[n].ready.is_empty() && !self.streams[n].over {
            let place = self.streams[n].at;
            let e = if place < self.end { ebml::at(&mut self.reader, place)? } else { None };
            let Some(e) = e else {
                self.streams[n].over = true;
                break;
            };
            let s = &mut self.streams[n];
            if place >= s.cluster_end {
                s.cluster_end = UNKNOWN;
            }
            match e.id {
                CLUSTER => {
                    (s.at, s.cluster_time) = (e.start, 0);
                    s.cluster_end = e.end();
                    continue;
                }
                CLUSTER_TIME => {
                    let time = unsigned(&ebml::content(&mut self.reader, &e)?) as i64;
                    self.streams[n].cluster_time = time;
                }
                SIMPLE_BLOCK => self.block(n, &e, None)?,
                BLOCK_GROUP => {
                    let (mut at, mut block, mut key) = (e.start, None, true);
                    while at < e.end() {
                        let Some(part) = ebml::at(&mut self.reader, at)? else { break };
                        match part.id {
                            BLOCK => block = Some(part),
                            REFERENCE => key = false,
                            _ => {}
                        }
                        at = part.end();
                    }
                    if let Some(block) = block {
                        self.block(n, &block, Some(key))?;
                    }
                }
                _ => {}
            }
            self.streams[n].at = e.end();
        }
        Ok(())
    }

    /// Takes the packets of a block, if it belongs to the stream.
    fn block(&mut self, n: usize, e: &Element, key: Option<bool>) -> Result<()> {
        let head = self.reader.up_to(e.start, 12)?;
        let Some((number, used)) = ebml::number(&head, false) else { return Ok(()) };
        if number != self.streams[n].number || head.len() < used + 3 {
            return Ok(());
        }
        let data = ebml::content(&mut self.reader, e)?;
        let steps = i64::from(i16::from_be_bytes([data[used], data[used + 1]]));
        let flags = data[used + 2];
        let start = self.time(self.streams[n].cluster_time + steps);
        let key = key.unwrap_or(flags & 0x80 != 0);
        let s = &mut self.streams[n];
        for (count, body) in parts(&data[used + 3..], flags >> 1 & 3).into_iter().enumerate() {
            let data = if s.length_size > 0 {
                crate::codec::to_start_codes(body, s.length_size)
                    .ok_or_else(|| BadMedia::new("a packet with wrong lengths"))?
            } else {
                [&s.prefix, body].concat()
            };
            let time = start + (count as u64 * s.packet_time / 1000) as i64;
            s.ready.push_back(Packet { time, key, data });
        }
        Ok(())
    }
}

/// Splits a block with several packets.
fn parts(data: &[u8], kind: u8) -> Vec<&[u8]> {
    let Some((&count, rest)) = data.split_first().filter(|_| kind != 0) else { return vec![data] };
    let count = usize::from(count) + 1;
    let (mut sizes, mut rest) = (Vec::with_capacity(count), rest);
    match kind {
        1 => {
            for _ in 1..count {
                let mut size = 0;
                while let Some((b, after)) = rest.split_first() {
                    rest = after;
                    size += usize::from(*b);
                    if *b < 255 {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
        3 => {
            let mut size = 0i64;
            for n in 1..count {
                let Some((v, used)) = ebml::number(rest, false) else { return Vec::new() };
                rest = &rest[used..];
                // From the second one on it is the difference, with a sign.
                size = if n == 1 { v as i64 } else { size + v as i64 - ((1i64 << (7 * used - 1)) - 1) };
                sizes.push(size.max(0) as usize);
            }
        }
        _ => sizes = vec![rest.len() / count; count - 1],
    }
    let mut out = Vec::with_capacity(count);
    for size in sizes {
        let Some((one, after)) = rest.split_at_checked(size) else { return out };
        out.push(one);
        rest = after;
    }
    out.push(rest);
    out
}

fn track(entry: &[u8]) -> Option<(Track, Stream)> {
    let find = |want: u32| inside(entry).find(|(id, _)| *id == want).map(|(_, b)| b);
    let number = |want: u32| find(want).map(unsigned);
    let private = find(0x63a2).unwrap_or_default();
    let name = find(0x86).map(text).unwrap_or_default();
    let mut track = Track {
        language: find(0x22_b59c).map(text).or_else(|| Some("eng".into())),
        is_default: number(0x88) != Some(0),
        longest: 1 << 20,
        ..Track::default()
    };
    let (mut prefix, mut length_size) = (Vec::new(), 0);
    // A compression that only takes away the same first bytes of all packets.
    if let Some(e) =
        find(0x6d80).and_then(|b| inside(b).next()).and_then(|(_, b)| inside(b).find(|(id, _)| *id == 0x5034))
    {
        let get = |want: u32| inside(e.1).find(|(id, _)| *id == want).map(|(_, b)| b);
        match get(0x4254).map_or(0, unsigned) {
            3 => prefix = get(0x4255).unwrap_or_default().to_vec(),
            _ => return None,
        }
    }
    let raw = |bits: u64, float: bool| match (bits, float) {
        (8, _) => Some(Codec::Pcm(Sample::U8)),
        (16, _) => Some(Codec::Pcm(Sample::I16)),
        (24, _) => Some(Codec::Pcm(Sample::I24)),
        (32, false) => Some(Codec::Pcm(Sample::I32)),
        (32, true) => Some(Codec::Pcm(Sample::F32)),
        _ => None,
    };
    let sound = find(0xe1).map(|a| {
        let get = |want: u32| inside(a).find(|(id, _)| *id == want).map(|(_, b)| b);
        let bits = get(0x6264).map_or(0, unsigned);
        let rate = get(0xb5).map_or(8000.0, float);
        (
            Sound {
                rate: rate as u32,
                channels: get(0x9f).map_or(1, unsigned) as usize,
                bits: bits as u32,
                ..Sound::default()
            },
            bits,
        )
    });
    let bits = sound.map_or(0, |s| s.1);
    track.sound = sound.map(|s| s.0);
    track.codec = match name.as_str() {
        "V_MPEG4/ISO/AVC" => {
            (track.config, length_size) = mp4::avc_config(private)?;
            Some(Codec::H264)
        }
        "V_MPEGH/ISO/HEVC" => {
            (track.config, length_size) = mp4::hevc_config(private)?;
            Some(Codec::H265)
        }
        "V_VP8" => Some(Codec::Vp8),
        "V_VP9" => Some(Codec::Vp9),
        "V_AV1" => {
            track.config = vec![private.to_vec()];
            Some(Codec::Av1)
        }
        "A_VORBIS" => {
            track.config = ogg::vorbis_config(private)?;
            Some(Codec::Vorbis)
        }
        "A_OPUS" => {
            track.config = ogg::opus_config(private.to_vec());
            Some(Codec::Opus)
        }
        "A_FLAC" => {
            track.config = vec![private.to_vec()];
            Some(Codec::Flac)
        }
        "A_MPEG/L3" => Some(Codec::Mp3),
        n if n.starts_with("A_AAC") => {
            track.config = vec![private.to_vec()];
            Some(Codec::Aac)
        }
        "A_PCM/INT/LIT" => raw(bits, false),
        "A_PCM/FLOAT/IEEE" => raw(bits, true),
        _ => None,
    };
    track.mime = match (track.codec, name.as_str()) {
        (Some(c), _) => c.mime().into(),
        (None, "A_AC3") => "audio/ac3".into(),
        (None, "A_EAC3") => "audio/eac3".into(),
        (None, "S_TEXT/UTF8") => "application/x-subrip".into(),
        (None, "S_TEXT/WEBVTT") => "text/vtt".into(),
        (None, n) => format!("application/x-{}", n.to_ascii_lowercase().replace('/', "-")),
    };
    if let Some(v) = find(0xe0) {
        let get = |want: u32| inside(v).find(|(id, _)| *id == want).map(|(_, b)| b);
        let turn =
            get(0x7670).and_then(|p| inside(p).find(|(id, _)| *id == 0x7675)).map_or(0.0, |(_, b)| float(b));
        track.picture = Some(Pictures {
            width: get(0xb0).map_or(0, unsigned) as usize,
            height: get(0xba).map_or(0, unsigned) as usize,
            rotation: (-turn).rem_euclid(360.0).round() as u32,
            rate: number(0x23_e383).filter(|t| *t > 0).map(|t| (1e9 / t as f64) as f32),
            colors: get(0x55b0).map(|c| {
                let get =
                    |want: u32| inside(c).find(|(id, _)| *id == want).map_or(0, |(_, b)| unsigned(b) as u8);
                Colors {
                    full: get(0x55b9) == 2,
                    matrix: get(0x55b1),
                    transfer: get(0x55ba),
                    primaries: get(0x55bb),
                }
            }),
        });
    }
    let stream = Stream {
        number: number(0xd7)?,
        prefix,
        length_size,
        packet_time: number(0x23_e383).unwrap_or(0),
        at: 0,
        cluster_time: 0,
        cluster_end: UNKNOWN,
        ready: VecDeque::new(),
        over: false,
    };
    Some((track, stream))
}

impl Container for File {
    fn mime(&self) -> &'static str {
        if self.web { "video/webm" } else { "video/x-matroska" }
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn tags(&self) -> Tags {
        self.tags.clone()
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        if track >= self.streams.len() {
            return Err(BadMedia(format!("there is no stream {track}")));
        }
        self.load(track)?;
        Ok(self.streams[track].ready.pop_front())
    }

    fn seek(&mut self, track: usize, time: i64, how: Seek) -> Result<Option<i64>> {
        let number =
            self.streams.get(track).ok_or_else(|| BadMedia(format!("there is no stream {track}")))?.number;
        // Files name places for the pictures only. The sound has a start everywhere.
        let has_cues = |c: &&(i64, u64, u64)| c.1 == number || !self.cues.iter().any(|c| c.1 == number);
        let start = self.cues.iter().filter(has_cues).filter(|c| self.time(c.0) <= time).max_by_key(|c| c.0);
        let place = start.map_or(self.first, |c| c.2);
        let s = &mut self.streams[track];
        (s.at, s.cluster_end, s.over) = (place, UNKNOWN, false);
        s.ready.clear();
        // From there on, the last start before the time or the first one after it.
        let mut before: Option<(Packet, u64, i64, VecDeque<Packet>)> = None;
        loop {
            self.load(track)?;
            let (at, cluster) = (self.streams[track].at, self.streams[track].cluster_time);
            let Some(p) = self.streams[track].ready.pop_front() else { break };
            if !p.key {
                continue;
            }
            if p.time >= time && (how != Seek::Before || p.time == time || before.is_none()) {
                let nearer = match (&before, how) {
                    (Some((b, ..)), Seek::Closest) => time - b.time > p.time - time,
                    _ => true,
                };
                if nearer {
                    let t = p.time;
                    self.streams[track].ready.push_front(p);
                    return Ok(Some(t));
                }
            }
            if p.time > time {
                break;
            }
            before = Some((p, at, cluster, self.streams[track].ready.clone()));
        }
        let Some((p, at, cluster, mut ready)) = before.filter(|_| how != Seek::After) else {
            self.streams[track].over = true;
            return Ok(None);
        };
        let t = p.time;
        ready.push_front(p);
        let s = &mut self.streams[track];
        (s.at, s.cluster_time, s.over, s.ready) = (at, cluster, false, ready);
        Ok(Some(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_with_several_packets() {
        assert_eq!(parts(&[1, 2, 3], 0), [&[1, 2, 3]]);
        assert_eq!(parts(&[2, 1, 2, 7, 8, 8, 9], 1), [&[7][..], &[8, 8], &[9]]);
        assert_eq!(parts(&[1, 5, 5, 6, 6], 2), [&[5, 5], &[6, 6]]);
        // 2 bytes, then one more, then the rest.
        assert_eq!(parts(&[2, 0x82, 0xc0, 1, 1, 2, 2, 2, 3], 3), [&[1, 1][..], &[2, 2, 2], &[3]]);
    }
}
