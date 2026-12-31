//! Packs memory that consists of words of 4 bytes: objects, tables, pictures. Most words of objects are zero, so a bit for each
//! word says whether it is. The bits, and then the other words, go through a search for what came before, as in an LZ4 block
//! but with whole words. That takes a fifth of the time of a search for bytes.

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
}

impl Room {
    /// Room for pieces of up to this many bytes.
    pub fn new(bytes: usize) -> Room {
        let words = bytes.div_ceil(4);
        // Behind the last word there is a line that the code below can write to.
        Room { masks: vec![[0; 4]; bytes.div_ceil(2 * LINE)], kept: vec![[0; 4]; words + WORDS] }
    }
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

/// A byte with both lengths, the words without a match, and where the match is.
fn put(out: &mut Vec<u8>, plain: &[Word], found: Option<(usize, usize)>) {
    let long = found.map_or(0, |(_, len)| len - LEAST);
    out.push((plain.len().min(15) << 4 | long.min(15)) as u8);
    if plain.len() >= 15 {
        put_length(out, plain.len() - 15);
    }
    out.extend_from_slice(plain.as_flattened());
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

/// False, with a part of the bytes in `out`, as soon as `out` is longer than `most`.
fn search(words: &[Word], out: &mut Vec<u8>, most: usize) -> bool {
    let mut table = [0u16; 1 << BITS];
    let (mut at, mut plain) = (0, 0);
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
        put(out, &words[plain..at], Some((at - before, len)));
        at += len;
        plain = at;
        if out.len() > most {
            return false;
        }
    }
    put(out, &words[plain..], None);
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
    if !search(&room.masks[..lines.len().div_ceil(2)], out, most) {
        return false;
    }
    let len = (out.len() - at) as u32;
    out[at..at + 4].copy_from_slice(&len.to_le_bytes());
    search(&room.kept[..n], out, most)
}

/// Fills `out` with what [`pack`] has packed. False when the bytes are damaged or stand for another length. It takes no memory
/// from the allocator.
#[must_use]
pub fn unpack(packed: &[u8], out: &mut [u8], room: &mut Room) -> bool {
    unpack_parts(packed, out.as_chunks_mut::<LINE>().0, room).is_some()
}

fn unpack_parts(packed: &[u8], lines: &mut [[u8; LINE]], room: &mut Room) -> Option<()> {
    let split = u32::from_le_bytes(*packed.first_chunk()?) as usize;
    let count = lines.len().div_ceil(2);
    let masks = room.masks.get_mut(..count)?;
    if undo(packed.get(4..split)?, masks)? != count {
        return None;
    }
    let n = undo(packed.get(split..)?, &mut room.kept)?;
    let mut from = 0;
    for (line, mask) in lines.iter_mut().zip(masks.as_flattened().as_chunks::<2>().0) {
        let bits = u16::from_le_bytes(*mask);
        if bits == 0 {
            *line = [0; LINE];
            continue;
        }
        let kept: &[Word; WORDS] = room.kept.get(from..)?.first_chunk()?;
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
fn undo(packed: &[u8], out: &mut [Word]) -> Option<usize> {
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
            && let Some(piece) = packed.get(from..).and_then(|p| p.first_chunk::<16>())
            && let Some(place) = out.get_mut(to..).and_then(|o| o.first_chunk_mut::<4>())
        {
            place.as_flattened_mut().copy_from_slice(piece);
        } else {
            let piece = packed.get(range(from, plain.checked_mul(4)?)?)?;
            out.get_mut(range(to, plain)?)?.as_flattened_mut().copy_from_slice(piece);
        }
        (from, to) = (from + plain * 4, to + plain);
        if from == packed.len() {
            return Some(to);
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
        let mut out = vec![9; data.len()];
        assert!(unpack(&packed[3..], &mut out, &mut room));
        assert!(out == data, "{} bytes changed", data.len());
        packed.len() - 3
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
                    0 | 3 | 4 => 0,
                    1 => (i / 400) as u8,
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
    fn a_limit_ends_the_work() {
        let (data, mut room) = (noise(64_000, 1), Room::new(64_000));
        assert!(!pack(&data, &mut Vec::new(), 40_000, &mut room));
    }

    #[test]
    fn damaged_bytes_are_refused() {
        let (mut packed, mut room) = (Vec::new(), Room::new(4096));
        let data: Vec<u8> = (0..1024u32).flat_map(|i| (i / 10 % 7).to_le_bytes()).collect();
        assert!(pack(&data, &mut packed, usize::MAX / 2, &mut room));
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
            }
        }
    }
}
