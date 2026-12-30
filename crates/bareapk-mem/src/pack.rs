//! Packs memory that rests. The form is that of LZ4 blocks: fast to read, and good for pictures of user interfaces.

/// A match has at least this many bytes.
const LEAST: usize = 4;
/// Matches end this many bytes before the end, and the last bytes are plain.
const TAIL: usize = 12;
const LAST: usize = 5;
const FARTHEST: usize = 0xffff;
const BITS: u32 = 12;
/// Bytes that are copied at once.
const STEP: usize = 16;

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn hash(value: u32) -> usize {
    (value.wrapping_mul(0x9e37_79b1) >> (32 - BITS)) as usize
}

/// How many bytes are equal from `a` and from `b` on, up to `end`.
fn same(data: &[u8], a: usize, b: usize, end: usize) -> usize {
    let (one, two) = (&data[a..a + (end - b)], &data[b..end]);
    let mut n = 0;
    for (x, y) in one.as_chunks::<16>().0.iter().zip(two.as_chunks::<16>().0) {
        let different = u128::from_le_bytes(*x) ^ u128::from_le_bytes(*y);
        if different != 0 {
            return n + different.trailing_zeros() as usize / 8;
        }
        n += 16;
    }
    n + one[n..].iter().zip(&two[n..]).take_while(|(x, y)| x == y).count()
}

fn put_length(out: &mut Vec<u8>, mut rest: usize) {
    out.resize(out.len() + rest / 255, 255);
    rest %= 255;
    out.push(rest as u8);
}

fn put(out: &mut Vec<u8>, plain: &[u8], found: Option<(usize, usize)>) {
    let long = found.map_or(0, |(_, len)| len - LEAST);
    out.push((plain.len().min(15) << 4 | long.min(15)) as u8);
    if plain.len() >= 15 {
        put_length(out, plain.len() - 15);
    }
    out.extend_from_slice(plain);
    if let Some((distance, _)) = found {
        out.extend_from_slice(&(distance as u16).to_le_bytes());
        if long >= 15 {
            put_length(out, long - 15);
        }
    }
}

/// Appends the packed bytes to `out`. False, with a part of them in `out`, as soon as there are more than `most`.
#[must_use]
pub fn pack(data: &[u8], out: &mut Vec<u8>, most: usize) -> bool {
    let start = out.len();
    let mut table = [0u32; 1 << BITS];
    let (mut at, mut plain) = (0, 0);
    let end = data.len().saturating_sub(TAIL);
    // Steps grow while nothing is found, so that noise takes little time.
    let mut misses = 0;
    while at < end {
        let value = u32_at(data, at);
        // Places are stored plus one.
        let before = std::mem::replace(&mut table[hash(value)], at as u32 + 1) as usize;
        if before == 0 || at + 1 - before > FARTHEST || u32_at(data, before - 1) != value {
            at += 1 + (misses >> 6);
            misses += 1;
            continue;
        }
        misses = 0;
        let mut from = before - 1;
        while at > plain && from > 0 && data[at - 1] == data[from - 1] {
            (at, from) = (at - 1, from - 1);
        }
        let len = same(data, from, at, data.len() - LAST);
        put(out, &data[plain..at], Some((at - from, len)));
        at += len;
        plain = at;
        if out.len() - start > most {
            return false;
        }
        if at < end {
            table[hash(u32_at(data, at - 2))] = at as u32 - 1;
        }
    }
    put(out, &data[plain..], None);
    out.len() - start <= most
}

/// Fills `out` with what [`pack`] has packed. False when the bytes are damaged or stand for another length.
#[must_use]
pub fn unpack(packed: &[u8], out: &mut [u8]) -> bool {
    unpack_parts(packed, out).is_some()
}

fn unpack_parts(packed: &[u8], out: &mut [u8]) -> Option<()> {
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
    loop {
        let token = usize::from(*packed.get(from)?);
        from += 1;
        let plain = length(&mut from, token >> 4)?;
        // Most pieces are short. A copy of a fixed size takes one instruction, and what it writes too much comes again.
        if plain <= STEP
            && let Some(piece) = packed.get(from..).and_then(|p| p.first_chunk::<STEP>())
            && let Some(place) = out.get_mut(to..).and_then(|o| o.first_chunk_mut::<STEP>())
        {
            *place = *piece;
        } else {
            let piece = packed.get(from..from.checked_add(plain)?)?;
            out.get_mut(to..to.checked_add(plain)?)?.copy_from_slice(piece);
        }
        (from, to) = (from + plain, to + plain);
        if from == packed.len() {
            return (to == out.len()).then_some(());
        }
        let distance = usize::from(u16::from_le_bytes([*packed.get(from)?, *packed.get(from + 1)?]));
        from += 2;
        let len = length(&mut from, token & 15)?.checked_add(LEAST)?;
        let end = to.checked_add(len).filter(|end| *end <= out.len())?;
        if distance == 0 || distance > to {
            return None;
        }
        let source = to - distance;
        if distance >= STEP && end + STEP <= out.len() {
            for at in (to..end).step_by(STEP) {
                let piece: [u8; STEP] = *out[at - distance..].first_chunk()?;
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
        let mut packed = vec![1, 2, 3];
        assert!(pack(data, &mut packed, usize::MAX));
        assert_eq!(packed[..3], [1, 2, 3]);
        let mut out = vec![0; data.len()];
        assert!(unpack(&packed[3..], &mut out));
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
        for len in (0..80).chain([255, 256, 4096, 70_000, 200_001]) {
            there_and_back(&vec![7; len]);
            there_and_back(&noise(len, len as u32));
            let mixed: Vec<u8> =
                noise(len, 9).iter().enumerate().map(|(i, b)| if i % 97 < 60 { 3 } else { *b }).collect();
            there_and_back(&mixed);
            let far: Vec<u8> = noise(66_000, 5).into_iter().cycle().take(len).collect();
            there_and_back(&far);
        }
    }

    #[test]
    fn still_screens_become_small() {
        const ROW: usize = 720 * 4;
        // A white screen with a dark bar and lines of something like text.
        let mut screen = vec![255u8; ROW * 1280];
        screen[..ROW * 112].as_chunks_mut::<4>().0.fill([33, 33, 33, 255]);
        for line in (200..1200).step_by(60) {
            for y in line..line + 24 {
                let text = noise(1200, (line * 7 + y) as u32);
                screen[y * ROW + 64..][..1200].copy_from_slice(&text);
            }
        }
        let packed = there_and_back(&screen);
        assert!(packed < screen.len() / 6, "{packed}");
        assert!(there_and_back(&vec![0; 1 << 20]) < 4200);
    }

    #[test]
    fn a_limit_ends_the_work() {
        let data = noise(100_000, 1);
        assert!(!pack(&data, &mut Vec::new(), 50_000));
    }

    #[test]
    fn damaged_bytes_are_refused() {
        let mut packed = Vec::new();
        let data: Vec<u8> = (0..4000u32).map(|i| (i / 40) as u8).collect();
        assert!(pack(&data, &mut packed, usize::MAX));
        let mut out = vec![0; data.len()];
        assert!(!unpack(&packed[..packed.len() - 1], &mut out));
        assert!(!unpack(&packed, &mut out[1..]));
        assert!(!unpack(&[], &mut out));
        for i in 0..packed.len() {
            for bit in 0..8 {
                let mut bad = packed.clone();
                bad[i] ^= 1 << bit;
                // It may give wrong bytes, but it stays inside of its memory and ends.
                let _ = unpack(&bad, &mut out);
            }
        }
    }
}
