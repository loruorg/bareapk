//! Ogg files with Vorbis, Opus or FLAC.

use super::reader::{Bytes, Reader};
use super::{BadMedia, Container, Packet, Result, Seek, Sound, Tags, Track, flac};
use crate::codec::Codec;

struct Page {
    /// Frames of sound that have ended with this page. -1 when no packet ends in it.
    end: i64,
    serial: u32,
    /// It begins with the rest of a packet.
    goes_on: bool,
    last: bool,
    start: u64,
    sizes: Vec<u8>,
    /// Bytes with the header.
    length: u64,
}

fn page(r: &mut Reader, at: u64) -> Result<Option<Page>> {
    let head = r.up_to(at, 27 + 255)?;
    if head.len() < 27 || !head.starts_with(b"OggS") {
        return Ok(None);
    }
    let count = usize::from(head[26]);
    let Some(sizes) = head.get(27..27 + count) else { return Ok(None) };
    let body: u64 = sizes.iter().map(|s| u64::from(*s)).sum();
    Ok(Some(Page {
        end: i64::from_le_bytes(*head[6..].first_chunk().unwrap_or(&[0; 8])),
        serial: u32::from_le_bytes(*head[14..].first_chunk().unwrap_or(&[0; 4])),
        goes_on: head[5] & 1 != 0,
        last: head[5] & 4 != 0,
        start: at + 27 + count as u64,
        sizes: sizes.to_vec(),
        length: 27 + count as u64 + body,
    }))
}

/// Finds a page of a stream at or behind a place.
fn find_page(r: &mut Reader, mut at: u64, serial: u32) -> Result<Option<(u64, Page)>> {
    loop {
        let part = r.up_to(at, 16 << 10)?;
        let Some(n) = part.windows(4).position(|w| w == b"OggS") else {
            if part.len() < 16 << 10 {
                return Ok(None);
            }
            at += part.len() as u64 - 3;
            continue;
        };
        at += n as u64;
        match page(r, at)? {
            Some(p) if p.serial == serial => return Ok(Some((at, p))),
            Some(p) => at += p.length,
            None => at += 4,
        }
    }
}

/// Reads texts as Vorbis, Opus and FLAC have them: `NAME=text`.
pub fn read_texts(block: &[u8], tags: &mut Tags) {
    fn next<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (size, after) = rest.split_first_chunk::<4>()?;
        let (text, after) = after.split_at_checked(u32::from_le_bytes(*size) as usize)?;
        *rest = after;
        Some(text)
    }
    let mut rest = block;
    // The name of the program, and how many texts there are.
    if next(&mut rest).is_none() {
        return;
    }
    rest = rest.get(4..).unwrap_or_default();
    while let Some(text) = next(&mut rest) {
        let text = String::from_utf8_lossy(text);
        let Some((name, value)) = text.split_once('=') else { continue };
        let value = Some(value.to_owned()).filter(|v| !v.is_empty());
        match name.to_ascii_uppercase().as_str() {
            "TITLE" => tags.title = value,
            "ARTIST" => tags.artist = value,
            "ALBUM" => tags.album = value,
            "ALBUMARTIST" => tags.album_artist = value,
            "COMPOSER" => tags.composer = value,
            "GENRE" => tags.genre = value,
            "DATE" => tags.date = value,
            "TRACKNUMBER" => tags.track_number = value,
            "DISCNUMBER" => tags.disc_number = value,
            _ => {}
        }
    }
}

pub struct File {
    reader: Reader,
    track: [Track; 1],
    tags: Tags,
    serial: u32,
    rate: u32,
    /// Where the packets with sound begin.
    first: u64,
    /// The page that is read next.
    at: u64,
    /// Packets of the present page that are not given out yet, and the start of one that goes on in the next page.
    ready: std::collections::VecDeque<Vec<u8>>,
    part: Vec<u8>,
    /// Frames of sound that have ended before the next packet.
    done: i64,
    vorbis: Option<Blocks>,
}

/// The two lengths of Vorbis packets, and which modes have the long one.
struct Blocks {
    sizes: [i64; 2],
    long: Vec<bool>,
    last: i64,
}

impl Blocks {
    /// Finds the modes at the end of the third header, by reading it from the end.
    fn new(first: &[u8], setup: &[u8]) -> Option<Blocks> {
        let b = *first.get(28)?;
        let bit = |n: usize| setup.get(n / 8).is_some_and(|b| b >> (n % 8) & 1 != 0);
        let bits = |at: usize, count: usize| (0..count).fold(0u32, |v, n| v | u32::from(bit(at + n)) << n);
        let mut end = setup.len() * 8;
        while end > 0 && !bit(end - 1) {
            end -= 1;
        }
        // The last bit that is set ends the header.
        end = end.checked_sub(1)?;
        // Each mode has a flag, two numbers of 16 bits that are zero, and one of 8.
        let (mut count, mut found) = (0, 0);
        while end >= (count + 1) * 41 + 6 && count < 64 {
            let at = end - (count + 1) * 41;
            if bits(at + 1, 16) != 0 || bits(at + 17, 16) != 0 || bits(at + 33, 8) > 63 {
                break;
            }
            count += 1;
            if bits(at - 6, 6) as usize == count - 1 {
                found = count;
            }
        }
        let long = (0..found).map(|n| bit(end - (found - n) * 41)).collect::<Vec<_>>();
        (found > 0).then(|| Blocks { sizes: [1 << (b & 15), 1 << (b >> 4)], long, last: 0 })
    }

    /// Frames of sound that a packet ends.
    fn length(&mut self, packet: &[u8]) -> i64 {
        let Some(&b) = packet.first().filter(|b| **b & 1 == 0) else { return 0 };
        let count = usize::BITS - (self.long.len() - 1).leading_zeros();
        let mode = usize::from(b >> 1) & ((1 << count) - 1);
        let size = self.sizes[usize::from(self.long.get(mode).copied().unwrap_or(false))];
        let length = if self.last == 0 { 0 } else { (self.last + size) / 4 };
        self.last = size;
        length
    }
}

/// Frames of 48 kHz in an Opus packet.
pub fn opus_length(packet: &[u8]) -> i64 {
    let Some(&b) = packet.first() else { return 0 };
    let one = match b >> 3 {
        n @ 0..=11 => [480, 960, 1920, 2880][usize::from(n & 3)],
        n @ 12..=15 => [480, 960][usize::from(n & 1)],
        n => 120 << (n & 3),
    };
    one * match b & 3 {
        0 => 1,
        3 => i64::from(packet.get(1).copied().unwrap_or(0) & 63),
        _ => 2,
    }
}

/// The three parts of `csd` for Opus: the head, then the delay and the time before a jump in nanoseconds.
pub fn opus_config(head: Vec<u8>) -> Vec<Vec<u8>> {
    let skip = head.get(10..12).map_or(0, |s| u64::from(u16::from_le_bytes([s[0], s[1]])));
    vec![head, (skip * 1_000_000_000 / 48_000).to_ne_bytes().to_vec(), 80_000_000u64.to_ne_bytes().to_vec()]
}

/// What an encoder of Opus says first. It is its only part of `csd`: the facts of [`opus_config`], each behind a name and its length.
pub fn opus_block(head: Vec<u8>) -> Vec<u8> {
    let names = [b"AOPUSHDR", b"AOPUSDLY", b"AOPUSPRL"];
    let named =
        |(name, fact): (&[u8; 8], Vec<u8>)| [name, &(fact.len() as u64).to_ne_bytes()[..], &fact].concat();
    names.into_iter().zip(opus_config(head)).flat_map(named).collect()
}

/// The head in the first part of `csd`, where it is alone or in such a block.
pub fn opus_head(config: &[u8]) -> Option<&[u8]> {
    let head = &config[config.windows(8).position(|w| w == b"OpusHead")?..];
    // More than two channels have a table.
    let table = if *head.get(18)? == 0 { 0 } else { 2 + usize::from(head[9]) };
    head.get(..19 + table)
}

impl File {
    pub fn open(mut r: Reader) -> Result<File> {
        // The first page of each stream has the first header of it. Streams with pictures have others that are not for us.
        let mut at = 0;
        let mut found = None;
        while let Some(p) = page(&mut r, at)? {
            let head = r.up_to(p.start, p.sizes.iter().map(|s| usize::from(*s)).sum())?;
            let codec = if head.starts_with(b"\x01vorbis") {
                Codec::Vorbis
            } else if head.starts_with(b"OpusHead") {
                Codec::Opus
            } else if head.starts_with(b"\x7fFLAC") {
                Codec::Flac
            } else {
                at += p.length;
                continue;
            };
            found = Some((codec, p.serial, head));
            break;
        }
        let (codec, serial, head) = found.ok_or_else(|| BadMedia::new("an Ogg file without known sound"))?;
        let mut file = File {
            reader: r,
            track: [Track::default()],
            tags: Tags::default(),
            serial,
            rate: 48_000,
            first: 0,
            at,
            ready: Default::default(),
            part: Vec::new(),
            done: 0,
            vorbis: None,
        };
        let mut tags = Tags::default();
        file.next_packet()?;
        let mut missing =
            || file.next_packet()?.ok_or_else(|| BadMedia::new("an Ogg file with half of its headers"));
        let (sound, config) = match codec {
            Codec::Vorbis => {
                let (texts, setup) = (missing()?, missing()?);
                read_texts(texts.get(7..).unwrap_or_default(), &mut tags);
                let b = head.get(..30).ok_or_else(|| BadMedia::new("a Vorbis header is cut off"))?;
                let rate = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
                file.vorbis = Blocks::new(&head, &setup);
                (Sound { rate, channels: b[11].into(), ..Sound::default() }, vec![head, setup])
            }
            Codec::Opus => {
                read_texts(missing()?.get(8..).unwrap_or_default(), &mut tags);
                let channels = head.get(9).copied().unwrap_or(2).into();
                (Sound { rate: 48_000, channels, ..Sound::default() }, opus_config(head))
            }
            _ => {
                let info = head.get(17..51).ok_or_else(|| BadMedia::new("a FLAC header is cut off"))?;
                let (rate, channels, bits, _) =
                    flac::facts(info).ok_or_else(|| BadMedia::new("a FLAC header without a rate"))?;
                for _ in 0..u16::from_be_bytes([head[7], head[8]]) {
                    let block = missing()?;
                    if block.first().is_some_and(|b| b & 0x7f == 4) {
                        read_texts(block.get(4..).unwrap_or_default(), &mut tags);
                    }
                }
                (Sound { rate, channels, bits, ..Sound::default() }, vec![flac::header(info)])
            }
        };
        file.tags = tags;
        if sound.rate == 0 || sound.channels == 0 {
            return Err(BadMedia::new("an Ogg file with sound that has no rate"));
        }
        file.rate = sound.rate;
        file.first = file.at;
        file.done = file.start_of_page(file.at)?.unwrap_or(0).max(0);
        let duration = file.last_end()?.map(|end| file.time(end));
        file.track = [Track {
            codec: Some(codec),
            mime: codec.mime().into(),
            config,
            duration,
            longest: 65_025,
            sound: Some(sound),
            is_default: true,
            ..Track::default()
        }];
        Ok(file)
    }

    fn time(&self, frame: i64) -> i64 {
        (i128::from(frame) * 1_000_000 / i128::from(self.rate)) as i64
    }

    /// The number behind the last frame of the stream.
    fn last_end(&mut self) -> Result<Option<i64>> {
        let Some(size) = self.reader.size() else { return Ok(None) };
        let mut at = size.saturating_sub(128 << 10).max(self.first);
        let mut end = None;
        while let Some((place, p)) = find_page(&mut self.reader, at, self.serial)? {
            end = Some(p.end).filter(|e| *e >= 0).or(end);
            at = place + p.length;
        }
        Ok(end)
    }

    /// The packets of the page at `at`, and the place behind it.
    fn load_page(&mut self) -> Result<bool> {
        loop {
            let Some((place, p)) = find_page(&mut self.reader, self.at, self.serial)? else {
                return Ok(false);
            };
            self.at = place + p.length;
            if !p.goes_on {
                self.part.clear();
            }
            let mut start = p.start;
            // A packet whose start was not seen is left out.
            let mut lost = p.goes_on && self.part.is_empty();
            for size in &p.sizes {
                let bytes = self.reader.up_to(start, usize::from(*size))?;
                start += u64::from(*size);
                self.part.extend(bytes);
                if *size < 255 {
                    let packet = std::mem::take(&mut self.part);
                    if !std::mem::take(&mut lost) {
                        self.ready.push_back(packet);
                    }
                }
            }
            if !self.ready.is_empty() || p.last {
                return Ok(!self.ready.is_empty());
            }
        }
    }

    fn next_packet(&mut self) -> Result<Option<Vec<u8>>> {
        while self.ready.is_empty() {
            if !self.load_page()? {
                return Ok(None);
            }
        }
        Ok(self.ready.pop_front())
    }

    fn length(&mut self, packet: &[u8]) -> i64 {
        match (&mut self.vorbis, self.track[0].codec) {
            (Some(v), _) => v.length(packet),
            (None, Some(Codec::Flac)) => {
                let Some(&b) = packet.get(2) else { return 0 };
                match b >> 4 {
                    1 => 192,
                    n @ 2..=5 => 576 << (n - 2),
                    n @ 8..=15 => 256 << (n - 8),
                    _ => 4096,
                }
            }
            _ => opus_length(packet),
        }
    }

    /// The number of the first frame of the page at a place, from its end and the lengths of its packets.
    fn start_of_page(&mut self, at: u64) -> Result<Option<i64>> {
        let kept = (self.at, std::mem::take(&mut self.ready), std::mem::take(&mut self.part));
        self.at = at;
        let Some((_, p)) = find_page(&mut self.reader, at, self.serial)? else {
            (self.at, self.ready, self.part) = kept;
            return Ok(None);
        };
        self.load_page()?;
        let packets = std::mem::take(&mut self.ready);
        if let Some(v) = &mut self.vorbis {
            v.last = 0;
        }
        let sum: i64 = packets.iter().map(|p| self.length(p)).sum();
        if let Some(v) = &mut self.vorbis {
            v.last = 0;
        }
        (self.at, self.ready, self.part) = kept;
        Ok((p.end >= 0).then_some(if p.last { 0 } else { p.end - sum }))
    }
}

impl Container for File {
    fn mime(&self) -> &'static str {
        "audio/ogg"
    }

    fn tracks(&self) -> &[Track] {
        &self.track
    }

    fn tags(&self) -> Tags {
        self.tags.clone()
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        super::only_one(track)?;
        let Some(data) = self.next_packet()? else { return Ok(None) };
        let time = self.time(self.done);
        self.done += self.length(&data);
        Ok(Some(Packet { time, key: true, data }))
    }

    fn seek(&mut self, track: usize, time: i64, _: Seek) -> Result<Option<i64>> {
        super::only_one(track)?;
        let want = (i128::from(time.max(0)) * i128::from(self.rate) / 1_000_000) as i64;
        let (mut low, mut high) = (self.first, self.reader.size().unwrap_or(self.first));
        // The last page that begins before the time lies between the two.
        while high.saturating_sub(low) > 8 << 10 {
            let middle = low + (high - low) / 2;
            match find_page(&mut self.reader, middle, self.serial)? {
                Some((place, p)) if place < high => {
                    if p.end >= 0 && p.end > want {
                        high = middle
                    } else {
                        low = place
                    }
                }
                _ => high = middle,
            }
        }
        self.at = low;
        self.ready.clear();
        self.part.clear();
        while let Some((place, p)) = find_page(&mut self.reader, self.at, self.serial)? {
            if p.end > want || p.last {
                self.at = place;
                break;
            }
            self.at = place + p.length;
        }
        self.done =
            if self.at <= self.first { 0 } else { self.start_of_page(self.at)?.unwrap_or(want).max(0) };
        while let Some(packet) = self.next_packet()? {
            let length = self.length(&packet);
            if self.done + length > want {
                self.ready.push_front(packet);
                if let Some(v) = &mut self.vorbis {
                    v.last = 0;
                }
                return Ok(Some(self.time(self.done)));
            }
            self.done += length;
        }
        Ok(None)
    }
}

/// The three packets that start a Vorbis stream, as Matroska keeps them in one block.
pub fn vorbis_config(block: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut rest = block.strip_prefix(&[2])?;
    let mut size = || {
        let mut n = 0;
        loop {
            let (b, after) = rest.split_first()?;
            rest = after;
            n += usize::from(*b);
            if *b < 255 {
                return Some(n);
            }
        }
    };
    let (first, texts) = (size()?, size()?);
    let mut b = Bytes(rest);
    let head = b.take(first).to_vec();
    b.take(texts);
    Some(vec![head, b.0.to_vec()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_packets_tell_their_length() {
        assert_eq!(
            [opus_length(&[0x78]), opus_length(&[0xfc]), opus_length(&[0xff, 3]), opus_length(&[8])],
            [960, 960, 2880, 960]
        );
    }

    #[test]
    fn a_head_is_found_alone_and_in_a_block() {
        let head =
            [b"OpusHead\x01\x02", &312u16.to_le_bytes()[..], &48_000u32.to_le_bytes(), &[0; 3]].concat();
        let block = opus_block(head.clone());
        let length = |at: usize| u64::from_ne_bytes(block[at..at + 8].try_into().unwrap());
        assert_eq!((&block[..8], length(8), &block[16..35]), (&b"AOPUSHDR"[..], 19, &head[..]));
        assert_eq!((&block[35..43], length(43), length(51)), (&b"AOPUSDLY"[..], 8, 6_500_000));
        assert_eq!((&block[59..67], length(67), length(75)), (&b"AOPUSPRL"[..], 8, 80_000_000));
        assert_eq!(block.len(), 83);
        assert_eq!((opus_head(&block), opus_head(&head)), (Some(&head[..]), Some(&head[..])));
        // Three channels, two streams, and the places of the channels.
        let more = [b"OpusHead\x01\x03", &[0; 8][..], &[1, 2, 1, 0, 1, 2]].concat();
        assert_eq!(opus_head(&opus_block(more.clone())), Some(&more[..]));
        assert_eq!((opus_head(&more[..20]), opus_head(b"OpusHead"), opus_head(b"")), (None, None, None));
    }

    #[test]
    fn texts_are_read() {
        let mut block = vec![1, 0, 0, 0, b'x', 2, 0, 0, 0];
        for t in ["title=One", "Artist=Zoë"] {
            block.extend((t.len() as u32).to_le_bytes());
            block.extend(t.as_bytes());
        }
        let mut tags = Tags::default();
        read_texts(&block, &mut tags);
        assert_eq!((tags.title.as_deref(), tags.artist.as_deref()), (Some("One"), Some("Zoë")));
    }
}
