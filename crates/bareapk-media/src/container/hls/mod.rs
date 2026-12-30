//! HTTP Live Streaming: a list of short files that play one after the other. The list of a live stream grows.

mod playlist;

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, KeyInit};

use super::reader::{Reader, Source};
use super::{BadMedia, Container, Packet, Result, Seek, Track, ts};
pub use playlist::is_here;
use playlist::{Key, List, Playlist, Segment};

/// A list is never longer than this.
const LONGEST_LIST: usize = 16 << 20;
/// The largest pictures and the most bits of a second that are chosen from several.
const MOST_HEIGHT: u64 = 1080;
const MOST_BITS: u64 = 8_000_000;
/// A live stream starts this many files before its end, so that the next one is there in time.
const BEHIND: usize = 3;
/// A live stream without anything new for this long has ended.
const PATIENCE: Duration = Duration::from_secs(60);

type File = Arc<dyn Source>;

fn failed(e: &io::Error) -> BadMedia {
    BadMedia(format!("the file cannot be read: {e}"))
}

/// Opens a file that another one names.
fn open_from(base: &File, address: &str) -> Result<File> {
    base.other(address).map_err(|e| BadMedia(format!("{address}: {e}")))
}

/// All bytes of a file, up to a limit.
fn all_of(file: &File, most: usize) -> Result<Vec<u8>> {
    let (mut out, mut part) = (Vec::new(), vec![0; 64 << 10]);
    while out.len() < most {
        match file.read_at(out.len() as u64, &mut part) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&part[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(failed(&e)),
        }
    }
    Err(BadMedia::new("a part of a film that is longer than any real one"))
}

fn list_of(file: &File) -> Result<Playlist> {
    Ok(playlist::read(&String::from_utf8_lossy(&all_of(file, LONGEST_LIST)?)))
}

/// A part of a file, or all of it, with something in front.
struct Piece {
    head: Vec<u8>,
    rest: File,
    start: u64,
    size: Option<u64>,
}

impl Source for Piece {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        if let Some(head) =
            usize::try_from(at).ok().and_then(|at| self.head.get(at..)).filter(|h| !h.is_empty())
        {
            let count = head.len().min(out.len());
            out[..count].copy_from_slice(&head[..count]);
            return Ok(count);
        }
        let at = at - self.head.len() as u64;
        let count = self.size.map_or(out.len() as u64, |s| s.saturating_sub(at)).min(out.len() as u64);
        self.rest.read_at(self.start + at, &mut out[..count as usize])
    }

    fn size(&self) -> Option<u64> {
        let rest = self.size.or_else(|| self.rest.size().map(|s| s.saturating_sub(self.start)));
        rest.map(|r| r + self.head.len() as u64)
    }
}

/// Each block of 16 bytes was mixed with the one before it. The last one says how many bytes are too many.
fn decrypt(mut data: Vec<u8>, key: &[u8], start: u128) -> Result<Vec<u8>> {
    let cipher = Aes128::new_from_slice(key).map_err(|_| BadMedia::new("a key of the wrong length"))?;
    let mut last = start.to_be_bytes();
    let (blocks, rest) = data.as_chunks_mut::<16>();
    if blocks.is_empty() || !rest.is_empty() {
        return Err(BadMedia::new("an encrypted file that is cut off"));
    }
    for block in blocks {
        let old = *block;
        cipher.decrypt_block((&mut *block).into());
        block.iter_mut().zip(last).for_each(|(b, l)| *b ^= l);
        last = old;
    }
    let extra = data.last().copied().filter(|n| (1..=16).contains(n));
    let extra = extra.ok_or_else(|| BadMedia::new("a file with another key"))?;
    data.truncate(data.len() - usize::from(extra));
    Ok(data)
}

/// A file that is being played.
struct Open {
    number: usize,
    file: Box<dyn Container>,
    /// The first packet of each stream, which tells when the file begins.
    ready: Vec<Option<Packet>>,
    /// What brings the times of the file to those of the film.
    shift: i64,
}

/// A list, with the files of it that are needed now.
struct Flow {
    source: File,
    list: List,
    /// When each file begins.
    starts: Vec<i64>,
    open: VecDeque<Open>,
    /// The file that each stream reads.
    places: Vec<usize>,
    keys: Vec<(String, Vec<u8>)>,
    /// When the list was read, and when it had something new.
    read: Instant,
    grown: Instant,
}

impl Flow {
    fn new(source: File, mut list: List) -> Result<Flow> {
        if !list.is_whole {
            let old = list.segments.len().saturating_sub(BEHIND);
            list.segments.drain(..old);
            list.first += old as u64;
        }
        let now = Instant::now();
        let mut flow = Flow {
            source,
            list: List { segments: Vec::new(), ..list.clone() },
            starts: vec![0],
            open: VecDeque::new(),
            places: Vec::new(),
            keys: Vec::new(),
            read: now,
            grown: now,
        };
        flow.add(list.segments);
        let first = flow.segment(0)?.ok_or_else(|| BadMedia::new("a list without files"))?;
        flow.places = vec![0; first.file.tracks().len()];
        Ok(flow)
    }

    fn add(&mut self, new: Vec<Segment>) {
        for s in new {
            let end = self.starts.last().copied().unwrap_or(0) + s.length;
            self.starts.push(end);
            self.list.segments.push(s);
        }
    }

    /// Reads the list again until it has a file with this number. False when there will be none.
    fn wait_for(&mut self, number: usize) -> Result<bool> {
        while number >= self.list.segments.len() {
            if self.list.is_whole || self.grown.elapsed() > PATIENCE {
                return Ok(false);
            }
            // A server does not want to be asked more often.
            let pause = Duration::from_micros(self.list.longest.max(1_000_000) as u64 / 2);
            std::thread::sleep(pause.saturating_sub(self.read.elapsed()));
            self.read = Instant::now();
            let source = open_from(&self.source, "")?;
            let Playlist::List(new) = list_of(&source)? else { return Ok(false) };
            let known = self.list.first + self.list.segments.len() as u64;
            let skip = known.saturating_sub(new.first) as usize;
            self.list.is_whole = new.is_whole;
            if new.segments.len() > skip {
                self.add(new.segments[skip..].to_vec());
                self.grown = Instant::now();
            }
        }
        Ok(true)
    }

    fn key(&mut self, key: &Key, number: usize) -> Result<(Vec<u8>, u128)> {
        let known = self.keys.iter().find(|k| k.0 == key.address).map(|k| k.1.clone());
        let bytes = match known {
            Some(k) => k,
            None => {
                let k = all_of(&open_from(&self.source, &key.address)?, 1024)?;
                self.keys.push((key.address.clone(), k.clone()));
                k
            }
        };
        Ok((bytes, key.start.unwrap_or(u128::from(self.list.first) + number as u128)))
    }

    /// The file with a number. `None` when there is none.
    fn segment(&mut self, number: usize) -> Result<Option<&mut Open>> {
        if let Some(at) = self.open.iter().position(|o| o.number == number) {
            return Ok(self.open.get_mut(at));
        }
        if !self.wait_for(number)? {
            return Ok(None);
        }
        let s = self.list.segments[number].clone();
        let part = |file: File, range: Option<(u64, u64)>, head: Vec<u8>| {
            let (size, start) = range.map_or((None, 0), |(length, start)| (Some(length), start));
            Arc::new(Piece { head, rest: file, start, size })
        };
        let head = match &s.head {
            Some((address, range)) => {
                all_of(&(part(open_from(&self.source, address)?, *range, Vec::new()) as File), LONGEST_LIST)?
            }
            None => Vec::new(),
        };
        let mut file = part(open_from(&self.source, &s.address)?, s.range, head) as File;
        if let Some(key) = &s.key {
            let (bytes, start) = self.key(key, number)?;
            file = Arc::new(decrypt(all_of(&file, usize::MAX)?, &bytes, start)?);
        }
        let mut reader = Reader::new(file.clone());
        let mut file: Box<dyn Container> = if ts::is_here(&reader.up_to(0, 1024)?) {
            Box::new(ts::File::begin(reader)?)
        } else {
            super::open(file)?
        };
        let ready = (0..file.tracks().len()).map(|n| file.read(n)).collect::<Result<Vec<_>>>()?;
        let first = ready.iter().flatten().map(|p| p.time).min().unwrap_or(0);
        self.open.push_back(Open { number, file, ready, shift: self.starts[number] - first });
        Ok(self.open.back_mut())
    }

    fn read(&mut self, n: usize) -> Result<Option<Packet>> {
        loop {
            let number = self.places[n];
            let Some(open) = self.segment(number)? else { return Ok(None) };
            // A file can have fewer streams than the first one.
            let packet = match open.ready.get_mut(n) {
                Some(ready) => match ready.take() {
                    Some(p) => Some(p),
                    None => open.file.read(n)?,
                },
                None => None,
            };
            if let Some(mut p) = packet {
                p.time += open.shift;
                return Ok(Some(p));
            }
            self.go(n, number + 1);
        }
    }

    /// Sends a stream to another file, and closes those that no stream needs any more.
    fn go(&mut self, n: usize, number: usize) {
        self.places[n] = number;
        self.open.retain(|o| self.places.contains(&o.number));
    }

    fn seek(&mut self, n: usize, time: i64, how: Seek) -> Result<Option<i64>> {
        let last = self.list.segments.len().saturating_sub(1);
        let mut number = self.starts.partition_point(|s| *s <= time).saturating_sub(1).min(last);
        loop {
            self.go(n, number);
            let Some(open) = self.segment(number)? else { return Ok(None) };
            if let Some(ready) = open.ready.get_mut(n) {
                *ready = None;
                if let Some(found) = open.file.seek(n, time - open.shift, how)? {
                    return Ok(Some(found + open.shift));
                }
            }
            number += 1;
        }
    }
}

pub struct Film {
    flows: Vec<Flow>,
    tracks: Vec<Track>,
    /// The list and the number in it, for each stream.
    places: Vec<(usize, usize)>,
}

/// The best size that this program likes to play.
fn choose(all: &[playlist::Variant]) -> Option<&playlist::Variant> {
    let fits = |v: &&playlist::Variant| v.height.is_none_or(|h| h <= MOST_HEIGHT) && v.bits <= MOST_BITS;
    all.iter().filter(fits).max_by_key(|v| v.bits).or_else(|| all.iter().min_by_key(|v| v.bits))
}

impl Film {
    pub fn open(source: File) -> Result<Film> {
        let mut flows = Vec::new();
        match list_of(&source)? {
            Playlist::List(list) => flows.push(Flow::new(source, list)?),
            Playlist::Choice(variants, sounds) => {
                let chosen = choose(&variants).ok_or_else(|| BadMedia::new("a list without films"))?;
                let sound = sounds.iter().find(|s| Some(&s.0) == chosen.sound.as_ref()).map(|s| &s.1);
                for address in [Some(&chosen.address), sound].into_iter().flatten() {
                    let source = open_from(&source, address)?;
                    let Playlist::List(list) = list_of(&source)? else {
                        return Err(BadMedia::new("a list of lists of lists"));
                    };
                    flows.push(Flow::new(source, list)?);
                }
            }
        }
        let (mut tracks, mut places) = (Vec::new(), Vec::new());
        for (f, flow) in flows.iter_mut().enumerate() {
            let duration = flow.list.is_whole.then(|| flow.starts.last().copied().unwrap_or(0));
            let own = flow.segment(0)?.map(|o| o.file.tracks().to_vec()).unwrap_or_default();
            for (n, t) in own.into_iter().enumerate() {
                tracks.push(Track { duration, ..t });
                places.push((f, n));
            }
        }
        Ok(Film { flows, tracks, places })
    }

    fn place(&self, track: usize) -> Result<(usize, usize)> {
        self.places.get(track).copied().ok_or_else(|| BadMedia(format!("there is no stream {track}")))
    }
}

impl Container for Film {
    fn mime(&self) -> &'static str {
        "application/x-mpegURL"
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn read(&mut self, track: usize) -> Result<Option<Packet>> {
        let (flow, n) = self.place(track)?;
        self.flows[flow].read(n)
    }

    fn seek(&mut self, track: usize, time: i64, how: Seek) -> Result<Option<i64>> {
        let (flow, n) = self.place(track)?;
        self.flows[flow].seek(n, time, how)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use aes::cipher::BlockCipherEncrypt;
    use parking_lot::Mutex;

    use super::super::open;
    use super::super::ts::tests::film;
    use super::*;

    type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    /// A server with a folder of files.
    struct Web(String, Vec<u8>, Files);

    impl Source for Web {
        fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
            self.1.read_at(at, out)
        }

        fn size(&self) -> Option<u64> {
            Some(self.1.len() as u64)
        }

        fn other(&self, address: &str) -> io::Result<Arc<dyn Source>> {
            get(&self.2, if address.is_empty() { &self.0 } else { address })
        }
    }

    fn get(files: &Files, name: &str) -> io::Result<Arc<dyn Source>> {
        let data = files.lock().get(name).cloned().ok_or_else(|| io::Error::other("not found"))?;
        Ok(Arc::new(Web(name.to_owned(), data, files.clone())))
    }

    fn files(all: Vec<(&str, Vec<u8>)>) -> Files {
        Arc::new(Mutex::new(all.into_iter().map(|(n, d)| (n.to_owned(), d)).collect()))
    }

    fn encrypt(data: &[u8], key: &[u8; 16], start: u128) -> Vec<u8> {
        let extra = 16 - data.len() % 16;
        let mut all = [data, &vec![extra as u8; extra]].concat();
        let (cipher, mut last) = (Aes128::new(key.into()), start.to_be_bytes());
        for block in all.as_chunks_mut::<16>().0 {
            block.iter_mut().zip(last).for_each(|(b, l)| *b ^= l);
            cipher.encrypt_block((&mut *block).into());
            last = *block;
        }
        all
    }

    #[test]
    fn files_become_one_film() {
        let key = [9; 16];
        let list = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:5\n#EXTINF:4,\na\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n\
                    #EXTINF:4,\nb\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:2,\nc\n#EXT-X-ENDLIST";
        let main = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=90000000,RESOLUTION=7680x4320\nhuge\n\
                    #EXT-X-STREAM-INF:BANDWIDTH=900000\nlist\n#EXT-X-STREAM-INF:BANDWIDTH=90000\nsmall";
        let web = files(vec![
            ("main", main.into()),
            ("list", list.into()),
            ("key", key.to_vec()),
            ("a", film(1000, 4, 1)),
            // Its number in the list is the start value.
            ("b", encrypt(&film(361_000, 4, 3), &key, 6)),
            // The times of the last one have nothing to do with those before it.
            ("c", film(77, 2, 5)),
        ]);
        let mut f = open(get(&web, "main").unwrap()).unwrap();
        assert_eq!((f.mime(), f.tracks().len()), ("application/x-mpegURL", 2));
        assert_eq!(f.tracks()[0].duration, Some(10_000_000));
        let mut all = |n| std::iter::from_fn(|| f.read(n).unwrap()).collect::<Vec<_>>();
        let (pictures, sound) = (all(0), all(1));
        assert_eq!((pictures.len(), sound.len()), (250, (13 + 13 + 7) * 15));
        assert!(pictures.iter().enumerate().all(|(n, p)| p.time == n as i64 * 40_000), "times go on");
        assert_eq!((pictures[101].data[6], pictures[201].data[6]), (3, 5));
        assert_eq!(f.seek(0, 5_500_000, Seek::Before).unwrap(), Some(5_000_000));
        assert_eq!(f.read(0).unwrap().map(|p| (p.time, p.key)), Some((5_000_000, true)));
        // The next start lies in the next file.
        assert_eq!(f.seek(0, 7_500_000, Seek::After).unwrap(), Some(8_000_000));
        assert_eq!(f.read(0).unwrap().map(|p| p.time), Some(8_000_000));
    }

    #[test]
    fn a_live_list_grows() {
        let list = |first: usize, count: usize, end: &str| {
            let files: String = (first..first + count).map(|n| format!("#EXTINF:1,\n{n}\n")).collect();
            format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{first}\n{files}{end}")
                .into_bytes()
        };
        let names: Vec<String> = (0..8).map(|n| n.to_string()).collect();
        let mut all: Vec<(&str, Vec<u8>)> = names
            .iter()
            .enumerate()
            .map(|(n, name)| (name.as_str(), film(n as i64 * 90_000, 1, n as u8)))
            .collect();
        all.push(("list", list(0, 5, "")));
        let web = files(all);
        let mut f = open(get(&web, "list").unwrap()).unwrap();
        assert_eq!(f.tracks()[0].duration, None);
        // It starts with the third file, and the first two of the new list are gone.
        web.lock().insert("list".into(), list(3, 5, "#EXT-X-ENDLIST"));
        let pictures: Vec<_> = std::iter::from_fn(|| f.read(0).unwrap()).collect();
        assert_eq!(
            (pictures.len(), pictures[0].data.last(), pictures[149].time),
            (150, Some(&0x55), 149 * 40_000)
        );
        let last = pictures[149].data[6];
        assert_eq!(last, 7);
    }

    #[test]
    fn a_wrong_key_is_an_error() {
        let data = encrypt(&[7; 40], &[1; 16], 0);
        assert_eq!(decrypt(data.clone(), &[1; 16], 0).unwrap(), [7; 40]);
        assert!(decrypt(data[..40].to_vec(), &[1; 16], 0).is_err() && decrypt(data, &[1; 3], 0).is_err());
    }
}
