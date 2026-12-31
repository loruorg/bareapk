//! A film in the form of streaming servers: the header has no list of packets, and each part has the list of its own.
//!
//! It comes from the film that `make` writes, so the header of each stream is the same.

use std::sync::Arc;

use bareapk_media::codec::{Codec, start_codes};
use bareapk_media::container::{self, Packet};

/// Flags of `tfhd`: places count from the start of the part.
const FROM_PART: u32 = 0x2_0000;
/// Flags of `trun`: a place for the data, and for each packet its duration, its size and its flags.
const LISTED: u32 = 0x1 | 0x100 | 0x200 | 0x400;
/// A packet with which a decoder can start, and one that needs others.
const START: u32 = 0x200_0000;
const NEEDS_OTHERS: u32 = 0x101_0000;

type Name = [u8; 4];

fn number(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// The boxes in a piece of a file, with their names. A box that is cut short ends the list.
fn boxes(mut data: &[u8]) -> Vec<(Name, &[u8])> {
    let mut all = Vec::new();
    while let (Some(size), Some(name)) = (number(data, 0), data.get(4..8)) {
        let name = [name[0], name[1], name[2], name[3]];
        // The value 1 says that a size with 64 bits follows.
        let (head, size) = match size {
            1 => (16, number(data, 12).unwrap_or(0) as usize),
            size => (8, size as usize),
        };
        let Some(body) = data.get(head..size) else { break };
        all.push((name, body));
        data = &data[size..];
    }
    all
}

fn find<'a>(data: &'a [u8], path: &[&Name]) -> Option<&'a [u8]> {
    path.iter()
        .try_fold(data, |data, name| boxes(data).into_iter().find(|(n, _)| n == *name).map(|(_, body)| body))
}

fn one(name: &Name, body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat()
}

/// A box with a version, flags and numbers.
fn full(name: &Name, version: u32, flags: u32, numbers: &[u32]) -> Vec<u8> {
    let numbers = std::iter::once(version << 24 | flags).chain(numbers.iter().copied());
    let body = numbers.flat_map(u32::to_be_bytes);
    one(name, &body.collect::<Vec<_>>())
}

/// A stream without its packets.
fn track(from: &[u8]) -> Option<Vec<u8>> {
    let mdia = find(from, &[b"mdia"])?;
    let minf = find(mdia, &[b"minf"])?;
    let stsd = find(minf, &[b"stbl", b"stsd"])?;
    let empty = [
        full(b"stts", 0, 0, &[0]),
        full(b"stsc", 0, 0, &[0]),
        full(b"stsz", 0, 0, &[0, 0]),
        full(b"stco", 0, 0, &[0]),
    ];
    let stbl = one(b"stbl", &[one(b"stsd", stsd), empty.concat()].concat());
    let kept = |data: &[u8], without: &[&Name]| -> Vec<u8> {
        boxes(data)
            .into_iter()
            .filter(|(n, _)| !without.contains(&n))
            .flat_map(|(n, body)| one(&n, body))
            .collect()
    };
    let minf = one(b"minf", &[kept(minf, &[b"stbl"]), stbl].concat());
    let mdia = one(b"mdia", &[kept(mdia, &[b"minf"]), minf].concat());
    // The list of edits is about the packets that the header had.
    Some(one(b"trak", &[kept(from, &[b"mdia", b"edts"]), mdia].concat()))
}

/// The packets of one stream in one part.
struct Run {
    id: u32,
    /// Steps in a second.
    scale: u32,
    packets: Vec<Packet>,
}

impl Run {
    fn steps(&self, micros: i64) -> u32 {
        (micros * i64::from(self.scale) / 1_000_000) as u32
    }

    /// `traf`, with the place of its data in the part.
    fn list(&self, place: u32) -> Vec<u8> {
        let times: Vec<u32> = self.packets.iter().map(|p| self.steps(p.time)).collect();
        let mut lengths: Vec<u32> = times.windows(2).map(|w| w[1].saturating_sub(w[0])).collect();
        lengths.push(lengths.last().copied().unwrap_or(self.scale));
        let mut numbers = vec![self.packets.len() as u32, place];
        for (packet, length) in self.packets.iter().zip(lengths) {
            numbers.extend([length, packet.data.len() as u32, if packet.key { START } else { NEEDS_OTHERS }]);
        }
        let first = times.first().copied().unwrap_or(0);
        let head = [full(b"tfhd", 0, FROM_PART, &[self.id]), full(b"tfdt", 0, 0, &[first])].concat();
        one(b"traf", &[head, full(b"trun", 0, LISTED, &numbers)].concat())
    }
}

/// Lengths take the place of start codes in a file.
fn with_lengths(data: &[u8]) -> Vec<u8> {
    start_codes(data).flat_map(|unit| [&(unit.len() as u32).to_be_bytes()[..], unit].concat()).collect()
}

/// Makes a film with one part from one whose header has everything.
pub fn fragments(film: Vec<u8>) -> Result<Vec<u8>, String> {
    let wrong = || "the film has another form than expected".to_owned();
    let header = find(&film, &[b"moov"]).ok_or_else(wrong)?;
    let traks: Vec<&[u8]> =
        boxes(header).into_iter().filter(|(n, _)| n == b"trak").map(|(_, body)| body).collect();
    let mut file = container::open(Arc::new(film.clone())).map_err(|e| format!("the film: {e}"))?;
    let codecs: Vec<Option<Codec>> = file.tracks().iter().map(|t| t.codec).collect();
    let (mut runs, mut streams, mut defaults) = (Vec::new(), Vec::new(), Vec::new());
    for (n, (trak, codec)) in traks.iter().zip(codecs).enumerate() {
        let id = n as u32 + 1;
        // Version 0 has two times of 32 bits before the scale.
        let scale = find(trak, &[b"mdia", b"mdhd"]).and_then(|m| number(m, 12)).ok_or_else(wrong)?;
        let mut packets = Vec::new();
        while let Some(mut packet) = file.read(n).map_err(|e| format!("the film: {e}"))? {
            if codec == Some(Codec::H264) {
                packet.data = with_lengths(&packet.data);
            }
            packets.push(packet);
        }
        runs.push(Run { id, scale, packets });
        streams.extend(track(trak).ok_or_else(wrong)?);
        defaults.extend(full(b"trex", 0, 0, &[id, 1, 0, 0, 0]));
    }
    let mvhd = one(b"mvhd", find(header, &[b"mvhd"]).ok_or_else(wrong)?);
    let moov = one(b"moov", &[mvhd, streams, one(b"mvex", &defaults)].concat());
    // The places depend on the size of the list, which does not depend on the places.
    let list = |start: u32| {
        let mut at = start;
        let lists = runs.iter().flat_map(|run| {
            let place = at;
            at += run.packets.iter().map(|p| p.data.len() as u32).sum::<u32>();
            run.list(place)
        });
        let lists: Vec<u8> = lists.collect();
        one(b"moof", &[full(b"mfhd", 0, 0, &[1]), lists].concat())
    };
    let moof = list(list(0).len() as u32 + 8);
    let data: Vec<u8> =
        runs.iter().flat_map(|run| &run.packets).flat_map(|p| p.data.iter().copied()).collect();
    Ok([one(b"ftyp", b"iso6\0\0\0\0iso6mp42"), moov, moof, one(b"mdat", &data)].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::make::film;

    #[test]
    fn a_film_in_parts_has_the_same_packets() {
        let whole = film(160, 96, 1000).unwrap();
        let parts = fragments(whole.clone()).unwrap();
        let names: Vec<Name> = boxes(&parts).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, [*b"ftyp", *b"moov", *b"moof", *b"mdat"]);
        let mut before = container::open(Arc::new(whole)).unwrap();
        let mut after = container::open(Arc::new(parts)).unwrap();
        assert_eq!((before.tracks().len(), after.tracks().len()), (2, 2));
        for track in 0..2 {
            assert_eq!(before.tracks()[track].config, after.tracks()[track].config);
            let mut count = 0;
            while let Some(old) = before.read(track).unwrap() {
                let new = after.read(track).unwrap().unwrap();
                assert_eq!((new.key, &new.data), (old.key, &old.data), "packet {count} of stream {track}");
                assert!(new.time.abs_diff(old.time) < 100, "{} and {}", new.time, old.time);
                count += 1;
            }
            assert!(count >= 25 && after.read(track).unwrap().is_none());
        }
    }
}
