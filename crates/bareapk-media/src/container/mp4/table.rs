//! Where the packets of a stream lie, from the short tables of the file.

use super::super::reader::Bytes;
use super::{Stream, children};

/// A packet: its place, and its time in steps of the stream.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub at: u64,
    pub size: u32,
    pub key: bool,
    /// When it is decoded.
    pub time: i64,
    /// How much later it is shown.
    pub later: i32,
}

impl Place {
    pub fn shown(&self) -> i64 {
        self.time + i64::from(self.later)
    }
}

/// What packets of parts have when their list does not say it.
#[derive(Clone, Copy, Default)]
pub struct Defaults {
    pub duration: u32,
    pub size: u32,
    pub flags: u32,
}

/// Pairs of a count and a value, one value for each packet.
struct Runs<'a> {
    rest: Bytes<'a>,
    left: u32,
    value: u32,
}

impl<'a> Runs<'a> {
    fn new(table: &'a [u8]) -> Runs<'a> {
        Runs { rest: Bytes(table.get(8..).unwrap_or_default()), left: 0, value: 0 }
    }

    fn next(&mut self) -> u32 {
        while self.left == 0 && !self.rest.is_empty() {
            (self.left, self.value) = (self.rest.u32(), self.rest.u32());
        }
        self.left = self.left.saturating_sub(1);
        self.value
    }
}

/// Puts the tables of a stream together.
pub fn read(stbl: &[u8]) -> Vec<Place> {
    let find = |name: &[u8; 4]| children(stbl).find(|b| b.0 == *name).map(|b| b.1);
    let mut sizes = Bytes(find(b"stsz").and_then(|b| b.get(4..)).unwrap_or_default());
    let (same, count) = (sizes.u32(), sizes.u32() as usize);
    // The sizes can have 4, 8 or 16 bits, in another table.
    let mut short = Bytes(find(b"stz2").and_then(|b| b.get(4..)).unwrap_or_default());
    let (bits, short_count) = (short.u32() & 255, short.u32() as usize);
    let count = if short_count > 0 { short_count } else { count };
    let mut half = None;
    let mut size = || {
        if short_count == 0 {
            return if same > 0 { same } else { sizes.u32() };
        }
        match (bits, half.take()) {
            (4, Some(low)) => low,
            (4, None) => {
                let b = u32::from(short.u8());
                half = Some(b & 15);
                b >> 4
            }
            (8, _) => short.u8().into(),
            _ => short.u16().into(),
        }
    };
    let wide = find(b"co64");
    let mut chunks = Bytes(wide.or(find(b"stco")).and_then(|b| b.get(8..)).unwrap_or_default());
    let mut groups = Bytes(find(b"stsc").and_then(|b| b.get(8..)).unwrap_or_default());
    let (mut next_group, mut per_chunk) = (Bytes(groups.0).u32(), 0);
    let mut durations = Runs::new(find(b"stts").unwrap_or_default());
    let later_table = find(b"ctts");
    let mut later = Runs::new(later_table.unwrap_or_default());
    let mut keys = find(b"stss").map(|b| Bytes(b.get(8..).unwrap_or_default()));
    let mut next_key = keys.as_mut().map_or(0, Bytes::u32);
    // A file can claim any number, but each packet has a size or a chunk.
    let mut out = Vec::with_capacity(count.min(1 << 16));
    let (mut time, mut chunk) = (0i64, 0u32);
    while out.len() < count && !chunks.is_empty() {
        chunk += 1;
        if chunk == next_group {
            groups.u32();
            per_chunk = groups.u32();
            groups.u32();
            next_group = Bytes(groups.0).u32();
        }
        let mut at = if wide.is_some() { chunks.u64() } else { chunks.u32().into() };
        for _ in 0..per_chunk {
            if out.len() == count {
                break;
            }
            let number = out.len() as u32 + 1;
            let key = keys.is_none() || number == next_key;
            if key && let Some(k) = &mut keys {
                next_key = k.u32();
            }
            let size = size();
            out.push(Place {
                at,
                size,
                key,
                time,
                later: if later_table.is_some() { later.next() as i32 } else { 0 },
            });
            time += i64::from(durations.next());
            at += u64::from(size);
        }
    }
    out
}

/// Reads the list of one stream in a part. `start` is the place of the part.
pub fn read_part(traf: &[u8], start: u64, streams: &mut [Stream]) {
    let Some(head) = children(traf).find(|b| b.0 == *b"tfhd").map(|b| b.1) else { return };
    let mut b = Bytes(head);
    let flags = b.u32();
    let id = b.u32();
    let Some(s) = streams.iter_mut().find(|s| s.id == id) else { return };
    let mut base = start;
    let mut defaults = s.defaults;
    if flags & 1 != 0 {
        base = b.u64();
    }
    if flags & 2 != 0 {
        b.u32();
    }
    if flags & 8 != 0 {
        defaults.duration = b.u32();
    }
    if flags & 0x10 != 0 {
        defaults.size = b.u32();
    }
    if flags & 0x20 != 0 {
        defaults.flags = b.u32();
    }
    let known = children(traf).find(|b| b.0 == *b"tfdt").map(|b| {
        let mut t = Bytes(b.1);
        if t.u32() >> 24 == 1 { t.u64() as i64 } else { t.u32().into() }
    });
    let mut time =
        known.unwrap_or_else(|| s.places.last().map_or(0, |p| p.time + i64::from(defaults.duration)));
    let mut at = base;
    for (_, run) in children(traf).filter(|b| b.0 == *b"trun") {
        let mut b = Bytes(run);
        let flags = b.u32();
        let count = b.u32();
        if flags & 1 != 0 {
            at = base.wrapping_add_signed(i64::from(b.u32() as i32));
        }
        let first = (flags & 4 != 0).then(|| b.u32());
        for n in 0..count {
            // The list ends with its box, whatever it claims.
            if b.is_empty() && flags & 0xf00 != 0 {
                break;
            }
            let duration = if flags & 0x100 != 0 { b.u32() } else { defaults.duration };
            let size = if flags & 0x200 != 0 { b.u32() } else { defaults.size };
            let own = if flags & 0x400 != 0 { b.u32() } else { defaults.flags };
            let own = first.filter(|_| n == 0).unwrap_or(own);
            let later = if flags & 0x800 != 0 { b.u32() as i32 } else { 0 };
            if s.places.len() > 1 << 24 {
                return;
            }
            s.places.push(Place { at, size, key: own & 0x1_0000 == 0, time, later });
            time += i64::from(duration);
            at += u64::from(size);
        }
    }
}
