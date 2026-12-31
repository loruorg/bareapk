//! Packs memory that consists of words of 4 bytes: objects, tables, pictures. Most words of objects are zero, so a bit for each
//! word says whether it is. The bits, and then the other words, go through a search for what came before, as in an LZ4 block
//! but with whole words. That takes a fifth of the time of a search for bytes.
//!
//! What the search does not find are mostly references. [`squeeze`] makes them smaller for memory that stays packed for a long
//! time: a word that came not long ago, or one with an address next to it, takes one or two bytes.

use std::ops::Range;

type Word = [u8; 4];

/// Bits of the number of places that the search remembers.
const BITS: u32 = 12;
/// A match has at least so many words.
const LEAST: usize = 2;
/// Bytes with one mask, and how many words they are.
const LINE: usize = 64;
const WORDS: usize = LINE / 4;
/// More bytes than this do not go into one piece, because the places have 16 bits.
pub const MOST: usize = 128 << 10;

/// Room for the work. It can stay for the next piece.
pub struct Room {
    masks: Vec<Word>,
    kept: Vec<Word>,
    /// Words that the search did not find.
    plain: Vec<Word>,
    recent: Recent,
}

impl Room {
    /// Room for pieces of up to this many bytes.
    pub fn new(bytes: usize) -> Room {
        let words = bytes.div_ceil(4);
        // Behind the last word there is a line that the code below can write to.
        Room {
            masks: vec![[0; 4]; bytes.div_ceil(2 * LINE)],
            kept: vec![[0; 4]; words + WORDS],
            plain: vec![[0; 4]; words + WORDS],
            recent: Recent::new(),
        }
    }

    /// Gives the memory back until the next use.
    #[cfg(not(target_family = "wasm"))]
    pub fn empty(&mut self) {
        for words in [&mut self.masks, &mut self.kept, &mut self.plain] {
            crate::pages::empty(words.as_flattened_mut());
        }
    }
}

/// Words that came not long ago. Both directions keep the same ones.
struct Recent {
    whole: [u32; 256],
    near: [u32; 16],
}

/// The two bits of a word: its place in [`Recent::whole`], or that in [`Recent::near`] and its lower 12 bits, or 16 bits, or all.
const SEEN: u8 = 0;
const NEAR: u8 = 1;
const SHORT: u8 = 2;
const NEW: u8 = 3;
/// How many bytes follow for each.
const BYTES: [usize; 4] = [1, 2, 2, 4];

impl Recent {
    const fn new() -> Recent {
        Recent { whole: [0; 256], near: [0; 16] }
    }

    /// Keeps a word. Returns its places, and what was there.
    #[inline(always)]
    fn keep(&mut self, word: u32) -> ([u32; 2], [u32; 2]) {
        let whole = word.wrapping_mul(0x9e37_79b1) >> 24;
        let near = (word >> 12).wrapping_mul(0x9e37_79b1) >> 28;
        let seen = std::mem::replace(&mut self.whole[whole as usize], word);
        let beside = std::mem::replace(&mut self.near[near as usize], word);
        ([whole, near], [seen, beside])
    }

    #[inline(always)]
    fn pack(&mut self, word: u32) -> (u8, u32) {
        let ([whole, near], [seen, beside]) = self.keep(word);
        if seen == word {
            (SEEN, whole)
        } else if beside >> 12 == word >> 12 {
            (NEAR, near << 12 | word & 0xfff)
        } else if word < 1 << 16 {
            (SHORT, word)
        } else {
            (NEW, word)
        }
    }

    #[inline(always)]
    fn unpack(&mut self, kind: u8, bytes: u32) -> u32 {
        let word = match kind {
            SEEN => self.whole[bytes as usize & 0xff],
            NEAR => self.near[bytes as usize >> 12 & 0xf] & !0xfff | bytes & 0xfff,
            SHORT => bytes & 0xffff,
            _ => bytes,
        };
        self.keep(word);
        word
    }
}

/// Two bits for each word, and then the bytes of each.
fn put_plain(plain: &[Word], recent: &mut Recent, out: &mut Vec<u8>) {
    *recent = Recent::new();
    let start = out.len();
    out.resize(start + plain.len().div_ceil(4) + plain.len() * 4, 0);
    let (kinds, bytes) = out[start..].split_at_mut(plain.len().div_ceil(4));
    let mut n = 0;
    for (four, kinds) in plain.chunks(4).zip(kinds) {
        for (i, word) in four.iter().enumerate() {
            let (kind, value) = recent.pack(u32::from_le_bytes(*word));
            *kinds |= kind << (i * 2);
            // The next word overwrites what this one does not need.
            bytes[n..n + 4].copy_from_slice(&value.to_le_bytes());
            n += BYTES[usize::from(kind)];
        }
    }
    out.truncate(start + plain.len().div_ceil(4) + n);
}

/// The opposite of [`put_plain`]. None for damaged bytes.
fn take_plain(packed: &[u8], recent: &mut Recent, plain: &mut [Word]) -> Option<()> {
    *recent = Recent::new();
    let (kinds, mut rest) = packed.split_at_checked(plain.len().div_ceil(4))?;
    for (four, kinds) in plain.chunks_mut(4).zip(kinds) {
        for (i, word) in four.iter_mut().enumerate() {
            let kind = kinds >> (i * 2) & 3;
            let bytes = match rest.first_chunk::<4>() {
                Some(bytes) => *bytes,
                None => std::array::from_fn(|i| rest.get(i).copied().unwrap_or(0)),
            };
            *word = recent.unpack(kind, u32::from_le_bytes(bytes)).to_le_bytes();
            rest = rest.get(BYTES[usize::from(kind)]..)?;
        }
    }
    rest.is_empty().then_some(())
}

/// A bit for each word that is not zero.
#[inline(always)]
fn used_words(line: &[u8; LINE]) -> u16 {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: each processor of this kind has SSE2, and the four reads lie in the line.
    unsafe {
        use std::arch::x86_64::*;
        let from = line.as_ptr().cast::<__m128i>();
        let empty = |i| _mm_cmpeq_epi32(_mm_loadu_si128(from.add(i)), _mm_setzero_si128());
        let halves = [_mm_packs_epi32(empty(0), empty(1)), _mm_packs_epi32(empty(2), empty(3))];
        !(_mm_movemask_epi8(_mm_packs_epi16(halves[0], halves[1])) as u16)
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: each processor of this kind has NEON, and the four reads lie in the line.
    unsafe {
        use std::arch::aarch64::*;
        const BITS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
        let from = line.as_ptr().cast::<u32>();
        let used = |i: usize| {
            let words = vld1q_u32(from.add(i * 4));
            vmovn_u32(vtstq_u32(words, words))
        };
        let halves = [vcombine_u16(used(0), used(1)), vcombine_u16(used(2), used(3))];
        let all = vcombine_u8(vmovn_u16(halves[0]), vmovn_u16(halves[1]));
        let marks = vandq_u8(all, vld1q_u8(BITS.as_ptr()));
        u16::from(vaddv_u8(vget_low_u8(marks))) | u16::from(vaddv_u8(vget_high_u8(marks))) << 8
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    used_words_portable(line)
}

/// The same for each processor.
#[cfg(any(test, not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
fn used_words_portable(line: &[u8; LINE]) -> u16 {
    let words = line.as_chunks::<4>().0.iter().enumerate();
    words.fold(0, |bits, (i, word)| bits | u16::from(*word != [0; 4]) << i)
}

fn hash(two: u64) -> usize {
    (two.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - BITS)) as usize
}

/// The word at a place and the one behind it.
///
/// # Safety
/// `at + 1` is a place in `words`.
#[inline(always)]
unsafe fn two(words: &[Word], at: usize) -> u64 {
    debug_assert!(at + 1 < words.len());
    // SAFETY: the caller says that both words are there, and the read needs no alignment.
    unsafe { words.as_ptr().add(at).cast::<u64>().read_unaligned() }
}

fn put_length(out: &mut Vec<u8>, mut rest: usize) {
    while rest >= 255 {
        out.push(255);
        rest -= 255;
    }
    out.push(rest as u8);
}

/// A byte with both lengths, that is the number of words without a match and the length of the match, and where the match is.
fn put(out: &mut Vec<u8>, plain: usize, found: Option<(usize, usize)>) {
    let long = found.map_or(0, |(_, len)| len - LEAST);
    out.push((plain.min(15) << 4 | long.min(15)) as u8);
    if plain >= 15 {
        put_length(out, plain - 15);
    }
    if let Some((distance, _)) = found {
        out.extend_from_slice(&(distance as u16).to_le_bytes());
        if long >= 15 {
            put_length(out, long - 15);
        }
    }
}

/// How many words are equal from `a` and from the later `b` on.
fn same(words: &[Word], a: usize, b: usize) -> usize {
    let (one, two) = (&words[a..], &words[b..]);
    let (ones, twos) = (one.as_chunks::<8>().0, two.as_chunks::<8>().0);
    let n = 8 * ones.iter().zip(twos).take_while(|(x, y)| x == y).count();
    n + one[n..].iter().zip(&two[n..]).take_while(|(x, y)| x == y).count()
}

/// In the number of plain words: [`put_plain`] has written them.
const SQUEEZED: u32 = 1 << 31;

/// The length of what [`put`] has written, the number of plain words, and then both.
struct Part<'a> {
    found: &'a [u8],
    count: u32,
    plain: &'a [u8],
}

impl Part<'_> {
    fn of(packed: &[u8]) -> Option<Part<'_>> {
        let (len, rest) = packed.split_first_chunk()?;
        let (count, rest) = rest.split_first_chunk()?;
        let (found, plain) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
        Some(Part { found, count: u32::from_le_bytes(*count), plain })
    }
}

/// Appends a [`Part`]. False, with a part of it in `out`, as soon as `out` is longer than `most`.
fn search(words: &[Word], plain: &mut [Word], out: &mut Vec<u8>, most: usize) -> bool {
    let start = out.len();
    out.extend_from_slice(&[0; 8]);
    let mut count = 0;
    let mut keep = |words: &[Word]| {
        plain[count..count + words.len()].copy_from_slice(words);
        count += words.len();
        words.len()
    };
    let mut table = [0u16; 1 << BITS];
    let (mut at, mut after) = (0, 0);
    let end = words.len().saturating_sub(1);
    // Steps grow while nothing is found, so that noise takes little time.
    let mut misses = 0;
    while at < end {
        // SAFETY: `end` is one less than the number of words.
        let value = unsafe { two(words, at) };
        let before = usize::from(std::mem::replace(&mut table[hash(value)], at as u16));
        // Unused places say 0, and then the words there decide.
        // SAFETY: the place lies in front of `at`.
        if before >= at || unsafe { two(words, before) } != value {
            misses += 1;
            at += 1 + (misses >> 4);
            continue;
        }
        misses = 0;
        let len = same(words, before, at);
        put(out, keep(&words[after..at]), Some((at - before, len)));
        at += len;
        after = at;
        if out.len() > most {
            return false;
        }
    }
    put(out, keep(&words[after..]), None);
    let lengths = [out.len() - start - 8, count].map(|n| (n as u32).to_le_bytes());
    out[start..start + 8].copy_from_slice(lengths.as_flattened());
    out.extend_from_slice(plain[..count].as_flattened());
    out.len() <= most
}

/// Appends the packed bytes to `out`. False, with a part of them in `out`, as soon as there are more than `most`.
///
/// # Panics
/// When the data has no whole [lines](LINE), or more bytes than [`MOST`] or than the room is for.
#[must_use]
pub fn pack(data: &[u8], out: &mut Vec<u8>, most: usize, room: &mut Room) -> bool {
    let (lines, []) = data.as_chunks::<LINE>() else { panic!("{} bytes are no whole lines", data.len()) };
    assert!(data.len() <= MOST, "{} bytes are too many for one piece", data.len());
    let most = out.len() + most;
    let mut n = 0;
    for (line, mask) in lines.iter().zip(room.masks.as_flattened_mut().as_chunks_mut::<2>().0) {
        let bits = used_words(line);
        *mask = bits.to_le_bytes();
        if bits == 0 {
            continue;
        }
        let to: &mut [Word; WORDS] = room.kept[n..].first_chunk_mut().expect("the room has a line more");
        let mut k = 0;
        for (part, shift) in line.as_chunks::<4>().0.as_chunks::<4>().0.iter().zip([0, 4, 8, 12]) {
            match bits >> shift & 15 {
                0 => {}
                15 => {
                    to[k..k + 4].copy_from_slice(part);
                    k += 4;
                }
                some => {
                    for (i, word) in part.iter().enumerate() {
                        // Each word is written, and only one that is not zero counts.
                        to[k % WORDS] = *word;
                        k += usize::from(some >> i & 1);
                    }
                }
            }
        }
        n += k;
    }
    let at = out.len();
    out.extend_from_slice(&[0; 4]);
    let Room { masks, kept, plain, .. } = room;
    if !search(&masks[..lines.len().div_ceil(2)], plain, out, most) {
        return false;
    }
    let len = (out.len() - at) as u32;
    out[at..at + 4].copy_from_slice(&len.to_le_bytes());
    search(&kept[..n], plain, out, most)
}

/// Appends a smaller form of what [`pack`] has packed. It takes half of the time of [`pack`]. False, with a part of it in `out`,
/// for damaged bytes.
#[must_use]
pub fn squeeze(packed: &[u8], out: &mut Vec<u8>, room: &mut Room) -> bool {
    let start = out.len();
    let mut parts = || {
        let split = u32::from_le_bytes(*packed.first_chunk()?) as usize;
        out.extend_from_slice(&[0; 4]);
        for part in [packed.get(4..split)?, packed.get(split..)?] {
            let len = (out.len() - start) as u32;
            out[start..start + 4].copy_from_slice(&len.to_le_bytes());
            let Part { found, count, plain } = Part::of(part)?;
            if count & SQUEEZED != 0 {
                out.extend_from_slice(part);
                continue;
            }
            out.extend_from_slice(&(found.len() as u32).to_le_bytes());
            out.extend_from_slice(&(count | SQUEEZED).to_le_bytes());
            out.extend_from_slice(found);
            put_plain(plain.as_chunks().0, &mut room.recent, out);
        }
        Some(())
    };
    parts().is_some()
}

/// Fills `out` with what [`pack`] or [`squeeze`] has packed. False when the bytes are damaged or stand for another length. It takes no memory
/// from the allocator.
#[must_use]
pub fn unpack(packed: &[u8], out: &mut [u8], room: &mut Room) -> bool {
    unpack_parts(packed, out.as_chunks_mut::<LINE>().0, room).is_some()
}

fn unpack_parts(packed: &[u8], lines: &mut [[u8; LINE]], room: &mut Room) -> Option<()> {
    let split = u32::from_le_bytes(*packed.first_chunk()?) as usize;
    let count = lines.len().div_ceil(2);
    let Room { masks, kept, plain, recent } = room;
    let masks = masks.get_mut(..count)?;
    if undo(packed.get(4..split)?, plain, recent, masks)? != count {
        return None;
    }
    let n = undo(packed.get(split..)?, plain, recent, kept)?;
    let mut from = 0;
    for (line, mask) in lines.iter_mut().zip(masks.as_flattened().as_chunks::<2>().0) {
        let bits = u16::from_le_bytes(*mask);
        if bits == 0 {
            *line = [0; LINE];
            continue;
        }
        let kept: &[Word; WORDS] = kept.get(from..)?.first_chunk()?;
        let mut k = 0;
        for (part, shift) in line.as_chunks_mut::<4>().0.as_chunks_mut::<4>().0.iter_mut().zip([0, 4, 8, 12])
        {
            match bits >> shift & 15 {
                0 => *part = [[0; 4]; 4],
                15 => {
                    part.copy_from_slice(&kept[k..k + 4]);
                    k += 4;
                }
                some => {
                    for (i, word) in part.iter_mut().enumerate() {
                        let counts = u32::from(some >> i & 1);
                        *word = (u32::from_ne_bytes(kept[k % WORDS]) & counts.wrapping_neg()).to_ne_bytes();
                        k += counts as usize;
                    }
                }
            }
        }
        from += k;
    }
    (from == n).then_some(())
}

/// Bytes that go into one piece of a large array.
const PIECE: usize = 64 << 10;
/// In place of the length of a piece that did not get smaller.
const PLAIN: u32 = u32::MAX;

/// Like [`pack`], for arrays of any length, such as pictures. Pieces of noise stay as they are.
#[must_use]
pub fn pack_words(data: &[u8], out: &mut Vec<u8>, most: usize) -> bool {
    let (start, mut room) = (out.len(), Room::new(PIECE));
    let mut last = Vec::new();
    for piece in data.chunks(PIECE) {
        let mut whole = piece;
        if !piece.len().is_multiple_of(LINE) {
            last.extend_from_slice(piece);
            last.resize(piece.len().next_multiple_of(LINE), 0);
            whole = &last;
        }
        let at = out.len();
        out.extend_from_slice(&[0; 4]);
        let len = if pack(whole, out, piece.len() / 8 * 7, &mut room) {
            (out.len() - at - 4) as u32
        } else {
            out.truncate(at + 4);
            out.extend_from_slice(piece);
            PLAIN
        };
        out[at..at + 4].copy_from_slice(&len.to_le_bytes());
        if out.len() - start > most {
            return false;
        }
    }
    true
}

/// Fills `out` with what [`pack_words`] has packed. False when the bytes are damaged or stand for another length.
#[must_use]
pub fn unpack_words(packed: &[u8], out: &mut [u8]) -> bool {
    let (mut rest, mut room) = (packed, Room::new(PIECE));
    let mut whole = Vec::new();
    for piece in out.chunks_mut(PIECE) {
        let Some((len, next)) = rest.split_first_chunk::<4>() else { return false };
        let len = u32::from_le_bytes(*len);
        let count = if len == PLAIN { piece.len() } else { len as usize };
        let Some((bytes, next)) = next.split_at_checked(count) else { return false };
        rest = next;
        if len == PLAIN {
            piece.copy_from_slice(bytes);
        } else if piece.len().is_multiple_of(LINE) {
            if !unpack(bytes, piece, &mut room) {
                return false;
            }
        } else {
            whole.resize(piece.len().next_multiple_of(LINE), 0);
            if !unpack(bytes, &mut whole, &mut room) {
                return false;
            }
            piece.copy_from_slice(&whole[..piece.len()]);
        }
    }
    rest.is_empty()
}

/// The opposite of [`search`]. Returns how many words it has written, or None for damaged bytes.
fn undo(packed: &[u8], plain: &mut [Word], recent: &mut Recent, out: &mut [Word]) -> Option<usize> {
    let Part { found: packed, count, plain: rest } = Part::of(packed)?;
    let mut words = if count & SQUEEZED != 0 {
        let words = plain.get_mut(..(count & !SQUEEZED) as usize)?;
        take_plain(rest, recent, words)?;
        &*words
    } else {
        rest.as_chunks::<4>().0
    };
    let (mut from, mut to) = (0usize, 0usize);
    let length = |from: &mut usize, first: usize| {
        let mut n = first;
        if first == 15 {
            loop {
                let more = *packed.get(*from)?;
                *from += 1;
                n = n.checked_add(usize::from(more))?;
                if more != 255 {
                    break;
                }
            }
        }
        Some(n)
    };
    let range = |from: usize, len: usize| -> Option<Range<usize>> { Some(from..from.checked_add(len)?) };
    loop {
        let token = usize::from(*packed.get(from)?);
        from += 1;
        let plain = length(&mut from, token >> 4)?;
        // Most pieces are short. A copy of a fixed size takes few instructions, and what it writes too much comes again.
        if plain <= 4
            && let Some(piece) = words.first_chunk::<4>()
            && let Some(place) = out.get_mut(to..).and_then(|o| o.first_chunk_mut::<4>())
        {
            *place = *piece;
        } else {
            out.get_mut(range(to, plain)?)?.copy_from_slice(words.get(..plain)?);
        }
        (words, to) = (&words[plain..], to + plain);
        if from == packed.len() {
            return words.is_empty().then_some(to);
        }
        let distance = usize::from(u16::from_le_bytes([*packed.get(from)?, *packed.get(from + 1)?]));
        from += 2;
        let len = length(&mut from, token & 15)?.checked_add(LEAST)?;
        let end = to.checked_add(len).filter(|end| *end <= out.len())?;
        if distance == 0 || distance > to {
            return None;
        }
        let source = to - distance;
        if distance >= 4 && end + 4 <= out.len() {
            for at in (to..end).step_by(4) {
                let piece: [Word; 4] = *out[at - distance..].first_chunk()?;
                *out[at..].first_chunk_mut()? = piece;
            }
            to = end;
            continue;
        }
        // The source can reach into the target. Each round doubles what is there.
        while to < end {
            let n = (to - source).min(end - to);
            out.copy_within(source..source + n, to);
            to += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back(data: &[u8]) -> usize {
        let (mut packed, mut room) = (vec![1, 2, 3], Room::new(data.len()));
        assert!(pack(data, &mut packed, usize::MAX / 2, &mut room));
        assert_eq!(packed[..3], [1, 2, 3]);
        let mut squeezed = Vec::new();
        assert!(squeeze(&packed[3..], &mut squeezed, &mut room));
        for packed in [&packed[3..], &squeezed] {
            let mut out = vec![9; data.len()];
            assert!(unpack(packed, &mut out, &mut room));
            assert!(out == data, "{} bytes changed", data.len());
        }
        let mut again = Vec::new();
        assert!(squeeze(&squeezed, &mut again, &mut room) && again == squeezed);
        squeezed.len()
    }

    fn noise(len: usize, mut seed: u32) -> Vec<u8> {
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        };
        (0..len).map(|_| next()).collect()
    }

    #[test]
    fn bytes_come_back() {
        for lines in (0..40).chain([255, 256, 1024, 2048]) {
            let len = lines * LINE;
            there_and_back(&vec![7; len]);
            there_and_back(&vec![0; len]);
            there_and_back(&noise(len, lines as u32));
            // Some words are zero, some come again, and some are new.
            let mixed: Vec<u8> = noise(len, 9)
                .iter()
                .enumerate()
                .map(|(i, b)| match i / 4 % 7 {
                    0 | 3 => 0,
                    1 => (i / 400) as u8,
                    // An address near others, and a small number.
                    2 => [*b, *b & 15, 0x34, 0x12][i % 4],
                    4 => [*b, *b, 0, 0][i % 4],
                    _ => *b,
                })
                .collect();
            there_and_back(&mixed);
        }
    }

    #[test]
    fn processors_find_the_same_words() {
        let mut line = [0u8; LINE];
        for i in 0..5000u32 {
            for (n, word) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let hash = (i * 16 + n as u32).wrapping_mul(0x9e37_79b1);
                // One byte is enough, and it can be each of the four.
                *word = if hash >> 30 == 0 { (1u32 << (hash >> 5 & 31)).to_ne_bytes() } else { [0; 4] };
            }
            assert_eq!(used_words(&line), used_words_portable(&line), "{line:?}");
        }
        assert_eq!([used_words(&[0; LINE]), used_words(&[255; LINE])], [0, u16::MAX]);
    }

    #[test]
    fn arrays_of_any_length_come_back() {
        for len in [0, 1, 3, 64, 100, 65_536, 65_537, 200_000] {
            // Noise in the middle stays as it is.
            let mut data: Vec<u8> = (0..len).map(|i| (i / 300) as u8).collect();
            let middle = len / 4..len * 3 / 4;
            data[middle.clone()].copy_from_slice(&noise(middle.len(), 3));
            let (mut packed, mut out) = (vec![5], vec![1; len]);
            assert!(pack_words(&data, &mut packed, usize::MAX));
            assert!(unpack_words(&packed[1..], &mut out) && out == data, "{len} bytes");
            assert!(packed.len() < len + 200);
            if len > 0 {
                assert!(!unpack_words(&packed[1..packed.len() - 1], &mut out));
                assert!(!pack_words(&data, &mut Vec::new(), 3));
            }
            assert!(!unpack_words(&packed, &mut out));
        }
    }

    #[test]
    fn objects_become_small() {
        // A header, two small numbers, and references to places that come again.
        let words = (0..16_384u32).map(|i| match i % 8 {
            0 => 0x0030_1200 + i / 8 % 5 * 0x40,
            1 => 0,
            2 => i / 8 % 5,
            3 => 0x1000_0000 + i / 8 % 5 * 0x18,
            _ => 0,
        });
        let data: Vec<u8> = words.flat_map(u32::to_le_bytes).collect();
        let packed = there_and_back(&data);
        assert!(packed < data.len() / 8, "{packed}");
        assert!(there_and_back(&vec![0; 64 << 10]) < 64);
    }

    #[test]
    fn words_near_others_take_fewer_bytes() {
        // Addresses in two places, and nothing comes twice in a row.
        let mut seed = 1u32;
        let words = (0..16_384).map(|_| {
            seed = seed.wrapping_mul(0x9e37_79b1).wrapping_add(12_345);
            0x1000_0000 + (seed >> 31) * 0x1_6000 + (seed >> 12 & 0xffc)
        });
        let data: Vec<u8> = words.flat_map(u32::to_le_bytes).collect();
        let packed = there_and_back(&data);
        assert!(packed < data.len() / 8 * 5, "{packed}");
    }

    #[test]
    fn a_limit_ends_the_work() {
        let (data, mut room) = (noise(64_000, 1), Room::new(64_000));
        assert!(!pack(&data, &mut Vec::new(), 40_000, &mut room));
    }

    #[test]
    fn damaged_bytes_are_refused() {
        let (mut packed, mut room) = (Vec::new(), Room::new(4096));
        let data: Vec<u8> = (0..1024u32).flat_map(|i| (i / 10 % 7).to_le_bytes()).collect();
        assert!(pack(&data, &mut packed, usize::MAX / 2, &mut room));
        let mut squeezed = Vec::new();
        assert!(squeeze(&packed, &mut squeezed, &mut room));
        for packed in [packed, squeezed] {
            let mut out = vec![0; data.len()];
            assert!(!unpack(&packed[..packed.len() - 1], &mut out, &mut room));
            assert!(!unpack(&[], &mut out, &mut room));
            assert!(!unpack(&packed, &mut out[..192], &mut room));
            for i in 0..packed.len() {
                for bit in 0..8 {
                    let mut bad = packed.clone();
                    bad[i] ^= 1 << bit;
                    // It may give wrong bytes, but it stays inside of its memory and ends.
                    let _ = unpack(&bad, &mut out, &mut room);
                    let _ = squeeze(&bad, &mut Vec::new(), &mut room);
                }
            }
        }
    }
}
