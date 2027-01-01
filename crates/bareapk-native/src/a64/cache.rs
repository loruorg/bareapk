//! Files with translated code. A session that runs a library again takes its code from there and translates nothing.
//!
//! One file belongs to one library, and has the translations of all sessions so far. Nothing in it depends on where the file
//! or the library lies: code takes the address of its library from one place at the start of the code memory, see [`SLOTS`].
//! So sessions can map the file, and share its pages. All numbers are little-endian:
//!
//! | Part | Contents |
//! |---|---|
//! | head, 4096 bytes | see [`Head`] |
//! | code | room for the start of the code memory, 4096 bytes, then the code of the regions, up to a whole page |
//! | regions | [`Unit`]s in the order of their guest addresses |
//! | links | jumps from region to region, in the order of the guest addresses to which they go |
//! | near | places with distances to the start of the code memory |
//! | state | for each region what a fault in its code needs to know |

use std::collections::BTreeMap;

/// The length of the head, and of the room for the start of the code memory.
pub const HEAD: usize = 4096;
/// Where the start of the code memory has the addresses of libraries, with 8 bytes each. A file uses the first one.
pub const SLOTS: usize = 2560;
/// How many there are.
pub const MOST_LIBRARIES: usize = (HEAD - SLOTS) / 8;
const MAGIC: [u8; 8] = *b"BareGST\0";
/// Changes with each change of this format.
const VERSION: u32 = 5;
/// Regions begin at a multiple of this.
const ALIGN: usize = 32;

/// A distance of 4 bytes at `at` to something `to` bytes behind the start of the code memory. The instruction has `after`
/// more bytes behind the distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Near {
    pub at: u32,
    pub to: u16,
    pub after: u16,
}

/// What of the code of a region depends on where things lie.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    pub near: Vec<Near>,
    /// Addresses of instructions for the interpreter, with 8 bytes, and the instructions.
    pub helped: Vec<(u32, u32)>,
    /// The code has an address of the guest that does not count from its library.
    pub is_bound: bool,
}

/// The code of one region, ready for a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The guest address of the region, counted from the start of the library.
    pub entry: u32,
    pub code: Vec<u8>,
    pub near: Vec<Near>,
    /// Distances of 4 bytes that lead to other regions, and the guest addresses of those.
    pub links: Vec<(u32, u32)>,
    pub state: Vec<u8>,
}

/// A region in the file: its guest address, where its code and its state begin, and how long they are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unit {
    pub entry: u32,
    pub code: u32,
    pub code_len: u32,
    pub state: u32,
    pub state_len: u32,
}

const UNIT: usize = 20;
const LINK: usize = 8;

/// The numbers at the start of the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub code_len: u32,
    units: u32,
    links: u32,
    near: u32,
    state_len: u32,
    /// Of everything behind the head.
    sum: u64,
}

const HEAD_WORDS: usize = 7;
/// Where these numbers are, behind the mark, the version and the key, and where the sum of all of that is.
const NUMBERS: usize = 8 + 4 + 32;
const CHECK: usize = NUMBERS + 4 * HEAD_WORDS;

impl Head {
    fn words(&self) -> [u32; HEAD_WORDS] {
        let sum = [self.sum as u32, (self.sum >> 32) as u32];
        [self.code_len, self.units, self.links, self.near, self.state_len, sum[0], sum[1]]
    }

    /// Reads the head from the first bytes of a file with `len` bytes. `None` when the file is for something else, or not
    /// complete.
    pub fn read(first: &[u8], len: u64, key: &[u8; 32]) -> Option<Head> {
        let first = first.get(..CHECK + 8)?;
        let is_same =
            first[..8] == MAGIC && first[8..12] == VERSION.to_le_bytes() && first[12..NUMBERS] == *key;
        if !is_same || first[CHECK..] != sum(&first[..CHECK]).to_le_bytes() {
            return None;
        }
        let mut w = words(&first[NUMBERS..CHECK]);
        let mut next = || w.next().unwrap_or(0);
        let mut head = Head {
            code_len: next(),
            units: next(),
            links: next(),
            near: next(),
            state_len: next(),
            ..Head::default()
        };
        head.sum = next() as u64 | (next() as u64) << 32;
        let is_whole = head.code_len >= HEAD as u32 && head.code_len.is_multiple_of(4096);
        (is_whole && head.parts()[4] as u64 == len).then_some(head)
    }

    /// Where the parts behind the code begin, and where the file ends.
    fn parts(&self) -> [usize; 5] {
        let mut at = HEAD + self.code_len as usize;
        [
            UNIT * self.units as usize,
            LINK * self.links as usize,
            8 * self.near as usize,
            self.state_len as usize,
            0,
        ]
        .map(|len| {
            let start = at;
            at += len;
            start
        })
    }

    /// Where the tables of regions and links are in the file.
    pub fn tables(&self) -> std::ops::Range<usize> {
        self.parts()[0]..self.parts()[2]
    }

    /// Where the states of all regions begin.
    pub fn states(&self) -> usize {
        self.parts()[3]
    }
}

/// The tables that a session needs all the time. Their numbers can be wrong when nobody has compared the sum.
#[derive(Clone, Copy)]
pub struct Tables<'a> {
    units: &'a [[u8; UNIT]],
    links: &'a [[u8; LINK]],
}

impl<'a> Tables<'a> {
    /// `bytes` are those of [`Head::tables`].
    pub fn new(head: &Head, bytes: &'a [u8]) -> Tables<'a> {
        let (units, links) = bytes.split_at(bytes.len().min(UNIT * head.units as usize));
        Tables { units: units.as_chunks().0, links: links.as_chunks().0 }
    }

    pub fn units(self) -> impl Iterator<Item = Unit> + 'a {
        self.units.iter().map(unit)
    }

    /// The region at a guest address.
    pub fn find(self, entry: u32) -> Option<Unit> {
        let at = self.units.binary_search_by_key(&entry, |b| unit(b).entry).ok()?;
        Some(unit(&self.units[at]))
    }

    /// Where the distances of the jumps are that go to a guest address.
    pub fn links_to(self, entry: u32) -> impl Iterator<Item = u32> + 'a {
        let first = self.links.partition_point(|b| pair(b).0 < entry);
        self.links[first..].iter().map(pair).take_while(move |l| l.0 == entry).map(|l| l.1)
    }
}

fn unit(b: &[u8; UNIT]) -> Unit {
    let mut w = words(b);
    let mut next = || w.next().unwrap_or(0);
    Unit { entry: next(), code: next(), code_len: next(), state: next(), state_len: next() }
}

fn pair(b: &[u8; 8]) -> (u32, u32) {
    let v = u64::from_le_bytes(*b);
    (v as u32, (v >> 32) as u32)
}

/// A check for damage, not for bad will: whoever can write the file can do as much without it.
fn sum(bytes: &[u8]) -> u64 {
    let (all, rest) = bytes.as_chunks::<8>();
    let mix = |s: u64, v: u64| (s ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
    let s = all.iter().fold(bytes.len() as u64, |s, b| mix(s, u64::from_le_bytes(*b)));
    rest.iter().fold(s, |s, b| mix(s, *b as u64))
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b))
}

fn put(out: &mut Vec<u8>, words: &[u32]) {
    words.iter().for_each(|w| out.extend(w.to_le_bytes()));
}

fn set4(code: &mut [u8], at: usize, v: u32) {
    code[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// The bytes of a file for some regions of a library. `key` says for which library and which translator it is.
pub fn write(key: &[u8; 32], pieces: &BTreeMap<u32, Piece>) -> Vec<u8> {
    let mut starts = BTreeMap::new();
    let mut end = HEAD;
    for p in pieces.values() {
        starts.insert(p.entry, end);
        end = (end + p.code.len()).next_multiple_of(ALIGN);
    }
    let mut code = vec![0; end.next_multiple_of(4096)];
    let (mut units, mut links, mut near) = (vec![], vec![], vec![]);
    let mut state: Vec<u8> = vec![];
    for p in pieces.values() {
        let start = starts[&p.entry];
        let to = &mut code[start..start + p.code.len()];
        to.copy_from_slice(&p.code);
        for n in &p.near {
            let next = start + n.at as usize + 4 + n.after as usize;
            set4(to, n.at as usize, (n.to as u32).wrapping_sub(next as u32));
            near.push(Near { at: start as u32 + n.at, ..*n });
        }
        for (at, target) in &p.links {
            // Without a region there, the jump goes on behind itself, where the code asks for it.
            let next = start as u32 + at + 4;
            let distance = starts.get(target).map_or(0, |s| (*s as u32).wrapping_sub(next));
            set4(to, *at as usize, distance);
            links.push((*target, start as u32 + at));
        }
        units.push(Unit {
            entry: p.entry,
            code: start as u32,
            code_len: p.code.len() as u32,
            state: state.len() as u32,
            state_len: p.state.len() as u32,
        });
        state.extend(&p.state);
    }
    links.sort_unstable();
    let mut head = Head {
        code_len: code.len() as u32,
        units: units.len() as u32,
        links: links.len() as u32,
        near: near.len() as u32,
        state_len: state.len() as u32,
        sum: 0,
    };
    let mut out = vec![0; HEAD];
    out.extend(code);
    for u in &units {
        put(&mut out, &[u.entry, u.code, u.code_len, u.state, u.state_len]);
    }
    for (to, at) in &links {
        put(&mut out, &[*to, *at]);
    }
    for n in &near {
        put(&mut out, &[n.at, n.to as u32 | (n.after as u32) << 16]);
    }
    out.extend(state);
    head.sum = sum(&out[HEAD..]);
    let mut first = MAGIC.to_vec();
    put(&mut first, &[VERSION]);
    first.extend(key);
    put(&mut first, &head.words());
    first.extend(sum(&first).to_le_bytes());
    out[..first.len()].copy_from_slice(&first);
    out
}

/// A whole file whose tables are all right: every number in them leads to a place that exists.
pub struct Reader<'a> {
    bytes: &'a [u8],
    pub head: Head,
    pub tables: Tables<'a>,
}

impl<'a> Reader<'a> {
    /// `None` when the file is for something else, or damaged.
    pub fn new(bytes: &'a [u8], key: &[u8; 32]) -> Option<Reader<'a>> {
        let head = Head::read(bytes, bytes.len() as u64, key)?;
        if sum(&bytes[HEAD..]) != head.sum {
            return None;
        }
        let tables = Tables::new(&head, &bytes[head.tables()]);
        let r = Reader { bytes, head, tables };
        let code = HEAD as u64..head.code_len as u64;
        let inside = |at: u32, len: u32| at as u64 >= code.start && at as u64 + len as u64 <= code.end;
        let mut last = None;
        let right = tables.units().all(|u| {
            let in_order = last.is_none_or(|l| l < u.entry);
            last = Some(u.entry);
            in_order
                && inside(u.code, u.code_len)
                && u.state as u64 + u.state_len as u64 <= head.state_len as u64
        }) && r.near().all(|n| inside(n.at, 4))
            && tables.links.iter().map(pair).all(|(_, at)| inside(at, 4));
        right.then_some(r)
    }

    pub fn code(&self) -> &'a [u8] {
        &self.bytes[HEAD..HEAD + self.head.code_len as usize]
    }

    fn near(&self) -> impl Iterator<Item = Near> + 'a {
        let parts = self.head.parts();
        self.bytes[parts[2]..parts[3]].as_chunks().0.iter().map(pair).map(|(at, to)| Near {
            at,
            to: to as u16,
            after: (to >> 16) as u16,
        })
    }

    pub fn state(&self, u: &Unit) -> &'a [u8] {
        let start = self.head.states() + u.state as usize;
        &self.bytes[start..start + u.state_len as usize]
    }

    /// All regions as they were before they went into the file.
    pub fn pieces(&self) -> BTreeMap<u32, Piece> {
        let mut all: BTreeMap<u32, (u32, Piece)> = BTreeMap::new();
        for u in self.tables.units() {
            let code = self.code()[u.code as usize..(u.code + u.code_len) as usize].to_vec();
            let state = self.state(&u).to_vec();
            let piece = Piece { entry: u.entry, code, near: vec![], links: vec![], state };
            all.insert(u.code, (u.code + u.code_len, piece));
        }
        // The region with a place in the code, and the place counted from its start.
        fn owner(all: &mut BTreeMap<u32, (u32, Piece)>, at: u32) -> Option<(&mut Piece, u32)> {
            let (start, (end, piece)) = all.range_mut(..=at).next_back()?;
            (at < *end).then_some((piece, at - start))
        }
        for n in self.near() {
            if let Some((p, at)) = owner(&mut all, n.at) {
                p.near.push(Near { at, ..n });
            }
        }
        for (to, at) in self.tables.links.iter().map(pair) {
            if let Some((p, at)) = owner(&mut all, at) {
                p.links.push((at, to));
            }
        }
        for (_, p) in all.values_mut() {
            p.links.sort_unstable();
        }
        all.into_values().map(|(_, p)| (p.entry, p)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(entry: u32, links: Vec<(u32, u32)>) -> Piece {
        let near = vec![Near { at: 20, to: 16, after: 1 }];
        Piece { entry, code: vec![entry as u8; 40], near, links, state: vec![1, 2, 3] }
    }

    #[test]
    fn regions_come_back() {
        let key = [7; 32];
        let all = BTreeMap::from([
            (0x100, piece(0x100, vec![(30, 0x200), (36, 0x300)])),
            (0x200, piece(0x200, vec![])),
        ]);
        let bytes = write(&key, &all);
        let r = Reader::new(&bytes, &key).unwrap();
        let units: Vec<Unit> = r.tables.units().collect();
        assert_eq!(r.tables.find(0x200), Some(units[1]));
        assert_eq!(r.tables.find(0x201), None);
        let code = r.code();
        let four = |at: usize| i32::from_le_bytes(code[at..at + 4].try_into().unwrap());
        let start = units[0].code as usize;
        // The distance to the start of the code, to the other region, and none for a region that is not there.
        assert_eq!(start as i32 + 20 + 5 + four(start + 20), 16);
        assert_eq!(start as i32 + 34 + four(start + 30), units[1].code as i32);
        assert_eq!(four(start + 36), 0);
        let links = |to| r.tables.links_to(to).collect::<Vec<_>>();
        assert_eq!((links(0x200), links(0x300)), (vec![start as u32 + 30], vec![start as u32 + 36]));
        assert_eq!(links(0x100), []);
        assert_eq!(r.state(&units[1]), [1, 2, 3]);
        // Distances mean nothing in a piece, everything else is as before.
        let mut back = r.pieces();
        for (a, b) in back.values_mut().zip(all.values()) {
            for at in [20, 30, 36] {
                let from: [u8; 4] = b.code[at..at + 4].try_into().unwrap();
                a.code[at..at + 4].copy_from_slice(&from);
            }
        }
        assert_eq!(back, all);
        assert_eq!(write(&key, &r.pieces()), bytes);
    }

    #[test]
    fn damage_is_noticed() {
        let key = [7; 32];
        let bytes = write(&key, &BTreeMap::from([(0, piece(0, vec![(30, 8)]))]));
        assert!(Reader::new(&bytes, &key).is_some());
        assert!(Reader::new(&bytes, &[8; 32]).is_none());
        assert!((0..bytes.len()).step_by(97).all(|n| Reader::new(&bytes[..n], &key).is_none()));
        for at in (0..CHECK + 8).chain(HEAD..bytes.len()) {
            let mut other = bytes.clone();
            other[at] ^= 0x40;
            assert!(Reader::new(&other, &key).is_none(), "byte {at}");
        }
    }
}
